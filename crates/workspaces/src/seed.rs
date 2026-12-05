//! The workspace root and its seeded library files.

use std::fs;
use std::io::{self, Write};
use std::path::Path;

use std::collections::BTreeSet;

use crate::error::Error;
use crate::fsx::{self, create_dir_all_private};
use crate::manifest::Workspace;
use crate::skills::{SKILLS_LIBRARY_FILE, SkillPackage, parse_skill_library, shared_skills_dir};
use crate::store::LIBRARY_FILE;
use crate::write::create_workspace;

/// Lists what ktrlr seeded into a root, one `<kind> <name>` per line. It
/// lives in the root so it travels with it: once a line is here, ktrlr
/// never seeds that thing again, so deleting or renaming it sticks. Deleting
/// the line asks for it back at the next seed.
pub const SEED_MARKER: &str = ".ktrlr-seeded";
const MARKER_MODE: u32 = 0o600;

const DEFAULT_MCPS_YAML: &str = r#"version: 1

# This is your own MCP server library -- the escape hatch beyond the shipped
# catalogue (chrome-devtools and playwright). Add a server here and reference
# its id from a workspace's "mcps:" list to enable it. A user id can also
# replace a shipped one of the same name.
#
# servers:
#   home-assistant:
#     title: Home Assistant
#     type: http
#     url: http://homeassistant.local:8123/mcp
#     headers:
#       Authorization: "Bearer op://vault/item/token"
servers: {}
"#;

const DEFAULT_SKILLS_YAML: &str = r#"version: 1

# Skill packages: a named set of skills a workspace enables as a unit. A
# package is glob patterns over skill names, never copies of the skills, so
# one skill can belong to several packages and a new skill joins every
# workspace that wants it by matching a pattern already here.
#
# Names come from two places: the skills this build ships (ktrlr-*, ktrl-*)
# and the ones you author under .shared/skills/<name>/SKILL.md.
# A pattern with no wildcard is just an exact name.
#
#   infra:
#     title: Infrastructure
#     include: ["terraform-*", "k8s-*", "runbook"]
#     exclude: ["terraform-experimental"]
packages: {}
"#;

/// Creates `root` when its parent exists, reporting whether this call
/// created it. It fails with [`Error::RootUnavailable`] when the parent does
/// not exist and [`Error::RootNotADirectory`] when the path is occupied by a
/// file.
///
/// Auto-create applies only when the parent is reachable: a configured root
/// on an unmounted volume or a signed-out cloud drive is reported rather than
/// silently replaced with a second empty root elsewhere.
pub fn ensure_root(root: &Path) -> Result<bool, Error> {
    match fs::metadata(root) {
        Ok(metadata) if metadata.is_dir() => return Ok(false),
        Ok(_) => return Err(Error::RootNotADirectory(root.to_owned())),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => {
            return Err(Error::io(
                format!("stat workspace root {}", root.display()),
                e,
            ));
        }
    }

    let parent = match root.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    match fs::metadata(parent) {
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return Err(Error::RootUnavailable(root.to_owned()));
        }
        Err(e) => {
            return Err(Error::io(
                format!("stat workspace root parent {}", parent.display()),
                e,
            ));
        }
    }

    create_private_dir(root)
        .map_err(|e| Error::io(format!("create workspace root {}", root.display()), e))?;
    Ok(true)
}

fn create_private_dir(dir: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dir)
}

/// Installs a commented `mcps.yaml` (an empty servers map) and a `skills.yml`
/// (no packages), each only if it does not already exist, and creates the
/// shared skills directory unconditionally. It never interprets or replaces a
/// present file, including an empty or invalid one.
pub fn seed_defaults_if_missing(root: &Path) -> Result<(), Error> {
    let shared = shared_skills_dir(root);
    create_dir_all_private(&shared)
        .map_err(|e| Error::io(format!("create {}", shared.display()), e))?;
    seed_file_if_missing(root, LIBRARY_FILE, DEFAULT_MCPS_YAML)?;
    seed_file_if_missing(root, SKILLS_LIBRARY_FILE, DEFAULT_SKILLS_YAML)
}

/// Installs `content` at `<root>/<name>` only when nothing is there: write a
/// temp file, then hard-link it into place, so a concurrent writer that wins
/// the race keeps its own bytes intact.
fn seed_file_if_missing(root: &Path, name: &str, content: &str) -> Result<(), Error> {
    let path = root.join(name);
    match fs::symlink_metadata(&path) {
        Ok(_) => return Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(Error::io(format!("stat {name} seed target"), e)),
    }

    create_dir_all_private(root).map_err(|e| Error::io("create workspace root", e))?;
    let mut tmp = tempfile::Builder::new()
        .prefix(".seed-")
        .tempfile_in(root)
        .map_err(|e| Error::io(format!("create {name} seed temp"), e))?;
    tmp.write_all(content.as_bytes())
        .and_then(|()| tmp.as_file().sync_all())
        .map_err(|e| Error::io(format!("write {name} seed"), e))?;
    match fs::hard_link(tmp.path(), &path) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => return Ok(()),
        Err(e) => return Err(Error::io(format!("install {name} seed"), e)),
    }
    sync_dir(root).map_err(|e| Error::io("sync workspace root", e))
}

fn read_marks(root: &Path) -> Result<BTreeSet<String>, Error> {
    match fs::read_to_string(root.join(SEED_MARKER)) {
        Ok(text) => Ok(text.lines().map(str::trim).filter(|l| !l.is_empty()).map(str::to_owned).collect()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(BTreeSet::new()),
        Err(e) => Err(Error::io(format!("read {SEED_MARKER}"), e)),
    }
}

fn add_marks(root: &Path, entries: &[String]) -> Result<(), Error> {
    let mut marks = read_marks(root)?;
    if entries.iter().all(|e| marks.contains(e)) {
        return Ok(());
    }
    marks.extend(entries.iter().cloned());
    let text: String = marks.iter().map(|m| format!("{m}\n")).collect();
    fsx::write_atomic(&root.join(SEED_MARKER), text.as_bytes(), MARKER_MODE)
        .map_err(|e| Error::io(format!("write {SEED_MARKER}"), e))
}

/// Creates workspace `dir` under `root` with `workspace` as its manifest and
/// `agents_md` as its `AGENTS.md`, unless [`SEED_MARKER`] already lists it.
/// A folder already named `dir` is kept as it is and only marked. Reports
/// whether this call created the folder.
pub fn seed_workspace_once(root: &Path, dir: &str, workspace: &Workspace, agents_md: &str) -> Result<bool, Error> {
    let mark = format!("workspace {dir}");
    if read_marks(root)?.contains(&mark) {
        return Ok(false);
    }
    let path = root.join(dir);
    let exists = |p: &Path| fsx::exists_lstat(p).map_err(|e| Error::io(format!("stat {}", p.display()), e));
    let created = if exists(&path)? {
        false
    } else {
        match create_workspace(root, dir, workspace) {
            Ok(_) => {
                fsx::write_atomic(&path.join("AGENTS.md"), agents_md.as_bytes(), MARKER_MODE)
                    .map_err(|e| Error::io(format!("write {}/AGENTS.md", path.display()), e))?;
                true
            }
            // Another daemon sharing the root made it first.
            Err(_) if exists(&path)? => false,
            Err(e) => return Err(e),
        }
    };
    add_marks(root, &[mark])?;
    Ok(created)
}

/// Adds each `(name, package)` to `skills.yml` (creating the file when it is
/// missing) unless [`SEED_MARKER`] lists it or the file already defines that
/// name, and reports the names it added. A package the user defined is never
/// replaced.
///
/// The packages go in as text so the file keeps its comments and layout. The
/// result must parse to the old packages plus the new ones; when it does not
/// (a layout this cannot extend), the file is left alone and the error says
/// so, and the next call tries again.
pub fn seed_skill_packages(root: &Path, packages: &[(&str, SkillPackage)]) -> Result<Vec<String>, Error> {
    let marks = read_marks(root)?;
    let wanted: Vec<&(&str, SkillPackage)> = packages.iter().filter(|(name, _)| !marks.contains(&format!("package {name}"))).collect();
    if wanted.is_empty() {
        return Ok(Vec::new());
    }
    seed_file_if_missing(root, SKILLS_LIBRARY_FILE, DEFAULT_SKILLS_YAML)?;
    let path = root.join(SKILLS_LIBRARY_FILE);
    let raw = fs::read_to_string(&path).map_err(|e| Error::io(format!("read {}", path.display()), e))?;
    let library = parse_skill_library(raw.as_bytes())?;
    let missing: Vec<&(&str, SkillPackage)> = wanted.iter().copied().filter(|(name, _)| !library.packages.contains_key(*name)).collect();
    if !missing.is_empty() {
        let text = insert_packages(&raw, &missing);
        let mut expected = library.packages.clone();
        expected.extend(missing.iter().map(|(name, package)| ((*name).to_owned(), package.clone())));
        match parse_skill_library(text.as_bytes()) {
            Ok(after) if after.packages == expected => {}
            _ => return Err(Error::invalid(format!("{}: cannot add the {} package without rewriting the file; add it by hand", path.display(), missing.iter().map(|(n, _)| *n).collect::<Vec<_>>().join(" and ")))),
        }
        let mode = fsx::file_mode(&path).unwrap_or(MARKER_MODE);
        fsx::write_atomic(&path, text.as_bytes(), mode).map_err(|e| Error::io(format!("write {}", path.display()), e))?;
    }
    add_marks(root, &wanted.iter().map(|(name, _)| format!("package {name}")).collect::<Vec<_>>())?;
    Ok(missing.iter().map(|(name, _)| (*name).to_owned()).collect())
}

fn package_yaml(name: &str, package: &SkillPackage, indent: &str) -> String {
    let quote = |s: &str| serde_json::to_string(s).expect("a string is JSON");
    let mut out = format!("{indent}{name}:\n");
    for (key, value) in [("title", &package.title), ("description", &package.description)] {
        if !value.is_empty() {
            out.push_str(&format!("{indent}{indent}{key}: {}\n", quote(value)));
        }
    }
    for (key, patterns) in [("include", &package.include), ("exclude", &package.exclude)] {
        if !patterns.is_empty() {
            out.push_str(&format!("{indent}{indent}{key}:\n"));
            for pattern in patterns {
                out.push_str(&format!("{indent}{indent}  - {}\n", quote(pattern)));
            }
        }
    }
    out
}

/// `raw` with the packages written at the end of its top-level `packages:`
/// mapping, in the indent the file already uses.
fn insert_packages(raw: &str, packages: &[&(&str, SkillPackage)]) -> String {
    let lines: Vec<&str> = raw.lines().collect();
    let is_top_key = |line: &str| !line.is_empty() && !line.starts_with([' ', '\t', '#']);
    let header = lines.iter().position(|line| {
        let rest = line.strip_prefix("packages:").map(str::trim);
        rest.is_some_and(|r| r.is_empty() || r == "{}" || r.starts_with('#'))
    });
    let Some(header) = header else {
        let blocks: String = packages.iter().map(|(n, p)| package_yaml(n, p, "  ")).collect();
        let sep = if raw.is_empty() || raw.ends_with('\n') { "" } else { "\n" };
        return format!("{raw}{sep}packages:\n{blocks}");
    };
    let body_end = lines[header + 1..].iter().position(|l| is_top_key(l)).map_or(lines.len(), |i| header + 1 + i);
    let indent = lines[header + 1..body_end]
        .iter()
        .find(|l| !l.trim().is_empty() && !l.trim_start().starts_with('#'))
        .map_or("  ", |l| &l[..l.len() - l.trim_start().len()]);
    let blocks: String = packages.iter().map(|(n, p)| package_yaml(n, p, indent)).collect();
    // After the mapping's last entry line, so trailing comments stay where they were.
    let last_entry = lines[header + 1..body_end].iter().rposition(|l| !l.trim().is_empty() && !l.trim_start().starts_with('#')).map_or(header, |i| header + 1 + i);
    let mut out: Vec<String> = Vec::with_capacity(lines.len() + 1);
    for (i, line) in lines.iter().enumerate() {
        if i == header && line.trim_end().ends_with("{}") {
            out.push("packages:".to_owned());
        } else {
            out.push((*line).to_owned());
        }
        if i == last_entry {
            out.push(blocks.trim_end_matches('\n').to_owned());
        }
    }
    let mut text = out.join("\n");
    text.push('\n');
    text
}

#[cfg(unix)]
fn sync_dir(dir: &Path) -> io::Result<()> {
    fs::File::open(dir)?.sync_all()
}

/// Windows cannot open a directory as a file to flush it.
#[cfg(not(unix))]
fn sync_dir(_dir: &Path) -> io::Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::load_library;
    use crate::skills::{load_skill_library, skill_library_path};

    #[test]
    fn ensure_root_creates_a_default_root() {
        let parent = tempfile::tempdir().unwrap();
        let root = parent.path().join("workspaces");
        assert!(ensure_root(&root).unwrap());
        assert!(root.is_dir());
    }

    #[test]
    fn a_second_call_reports_already_present() {
        let parent = tempfile::tempdir().unwrap();
        let root = parent.path().join("workspaces");
        ensure_root(&root).unwrap();
        assert!(!ensure_root(&root).unwrap());
    }

    #[test]
    fn a_missing_parent_is_unavailable_and_creates_nothing() {
        let parent = tempfile::tempdir().unwrap();
        let root = parent.path().join("no-such-parent").join("workspaces");
        assert!(matches!(ensure_root(&root), Err(Error::RootUnavailable(_))));
        assert!(!root.exists());
    }

    #[test]
    fn a_regular_file_is_not_a_directory() {
        let parent = tempfile::tempdir().unwrap();
        let root = parent.path().join("workspaces");
        fs::write(&root, "x").unwrap();
        assert!(matches!(
            ensure_root(&root),
            Err(Error::RootNotADirectory(_))
        ));
    }

    #[cfg(unix)]
    #[test]
    fn a_read_only_parent_reports_the_write_error() {
        use std::os::unix::fs::PermissionsExt;
        let parent = tempfile::tempdir().unwrap();
        let root = parent.path().join("workspaces");
        fs::set_permissions(parent.path(), fs::Permissions::from_mode(0o500)).unwrap();
        let result = ensure_root(&root);
        fs::set_permissions(parent.path(), fs::Permissions::from_mode(0o700)).unwrap();
        // Root can write anywhere, so the failure only shows for other users.
        if let Err(err) = result {
            assert!(matches!(err, Error::Io { .. }), "{err}");
            assert!(!root.exists(), "a failed create must leave nothing behind");
        }
    }

    #[cfg(unix)]
    #[test]
    fn the_root_is_private() {
        use std::os::unix::fs::PermissionsExt;
        let parent = tempfile::tempdir().unwrap();
        let root = parent.path().join("workspaces");
        ensure_root(&root).unwrap();
        assert_eq!(fs::metadata(&root).unwrap().permissions().mode() & 0o077, 0);
    }

    #[test]
    fn seeds_both_libraries_and_the_shared_skills_dir() {
        let root = tempfile::tempdir().unwrap();
        seed_defaults_if_missing(root.path()).unwrap();

        let library = load_library(&root.path().join(LIBRARY_FILE)).unwrap();
        assert_eq!(library.version, 1);
        assert!(library.servers.is_empty());

        let skills = load_skill_library(&skill_library_path(root.path())).unwrap();
        assert_eq!(skills.version, 1);
        assert!(skills.packages.is_empty());

        assert!(shared_skills_dir(root.path()).is_dir());
        assert!(!root.path().join(".shared/prompts").exists());
        let leftovers: Vec<_> = fs::read_dir(root.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .filter(|name| name.to_string_lossy().starts_with(".seed-"))
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
    }

    #[test]
    fn seeding_never_replaces_an_existing_file() {
        for name in [LIBRARY_FILE, SKILLS_LIBRARY_FILE] {
            let root = tempfile::tempdir().unwrap();
            let path = root.path().join(name);
            fs::write(&path, "not even valid yaml: [").unwrap();
            seed_defaults_if_missing(root.path()).unwrap();
            assert_eq!(
                fs::read_to_string(&path).unwrap(),
                "not even valid yaml: [",
                "{name} was replaced"
            );
        }
    }

    fn package(include: &str) -> SkillPackage {
        SkillPackage { title: "Ktrlr".into(), description: "Configure it -- \"all\" of it.".into(), include: vec![include.into()], exclude: Vec::new() }
    }

    fn packages() -> Vec<(&'static str, SkillPackage)> {
        vec![("ktrlr", package("ktrlr-*")), ("ktrlr-mcp-only", package("ktrlr-mcp"))]
    }

    fn library(root: &Path) -> crate::skills::SkillLibrary {
        load_skill_library(&skill_library_path(root)).unwrap()
    }

    #[test]
    fn packages_seed_into_a_fresh_root_and_keep_the_default_comments() {
        let root = tempfile::tempdir().unwrap();
        assert_eq!(seed_skill_packages(root.path(), &packages()).unwrap(), ["ktrlr", "ktrlr-mcp-only"]);
        let lib = library(root.path());
        assert_eq!(lib.packages["ktrlr"], package("ktrlr-*"));
        assert_eq!(lib.packages["ktrlr-mcp-only"], package("ktrlr-mcp"));
        assert!(fs::read_to_string(skill_library_path(root.path())).unwrap().contains("# Skill packages"));
        assert_eq!(fs::read_to_string(root.path().join(SEED_MARKER)).unwrap(), "package ktrlr\npackage ktrlr-mcp-only\n");
    }

    #[test]
    fn packages_append_to_a_user_file_in_its_indent_and_never_replace_a_user_package() {
        let root = tempfile::tempdir().unwrap();
        let user = "version: 1\n# mine\npackages:\n    ktrlr:\n        include: [\"mine\"]\n    dnd:\n        include:\n            - \"dnd-*\"\n    # trailing note\n";
        fs::write(skill_library_path(root.path()), user).unwrap();
        assert_eq!(seed_skill_packages(root.path(), &packages()).unwrap(), ["ktrlr-mcp-only"]);
        let text = fs::read_to_string(skill_library_path(root.path())).unwrap();
        assert!(text.starts_with("version: 1\n# mine\npackages:\n    ktrlr:\n        include: [\"mine\"]\n"), "{text}");
        assert!(text.contains("    ktrlr-mcp-only:\n        title: \"Ktrlr\""), "{text}");
        assert!(text.ends_with("    # trailing note\n"), "{text}");
        let lib = library(root.path());
        assert_eq!(lib.packages["ktrlr"].include, ["mine"]);
        assert_eq!(lib.packages.len(), 3);
    }

    #[test]
    fn a_seeded_package_the_user_deleted_stays_deleted_until_its_mark_goes() {
        let root = tempfile::tempdir().unwrap();
        seed_skill_packages(root.path(), &packages()).unwrap();
        fs::write(skill_library_path(root.path()), "version: 1\npackages: {}\n").unwrap();
        assert!(seed_skill_packages(root.path(), &packages()).unwrap().is_empty());
        assert!(library(root.path()).packages.is_empty());

        fs::write(root.path().join(SEED_MARKER), "package ktrlr-mcp-only\n").unwrap();
        assert_eq!(seed_skill_packages(root.path(), &packages()).unwrap(), ["ktrlr"]);
        assert_eq!(library(root.path()).packages.keys().collect::<Vec<_>>(), ["ktrlr"]);
    }

    #[test]
    fn a_file_that_cannot_be_extended_is_left_alone_and_unmarked() {
        let root = tempfile::tempdir().unwrap();
        let user = "version: 1\npackages: {dnd: {include: [\"dnd-*\"]}}\n";
        fs::write(skill_library_path(root.path()), user).unwrap();
        assert!(seed_skill_packages(root.path(), &packages()).is_err());
        assert_eq!(fs::read_to_string(skill_library_path(root.path())).unwrap(), user);
        assert!(!root.path().join(SEED_MARKER).exists());
    }

    fn ktrlr_workspace() -> Workspace {
        Workspace { version: crate::manifest::WORKSPACE_VERSION, name: "Ktrlr".into(), command: "claude".into(), mcps: vec!["ktrl".into()], skills: vec!["ktrlr".into()], ..Workspace::default() }
    }

    #[test]
    fn the_workspace_is_seeded_once_and_a_delete_sticks() {
        let root = tempfile::tempdir().unwrap();
        assert!(seed_workspace_once(root.path(), "ktrlr", &ktrlr_workspace(), "# Ktrlr\n\nFor setup.\n").unwrap());
        let dir = root.path().join("ktrlr");
        assert_eq!(fs::read_to_string(dir.join("AGENTS.md")).unwrap(), "# Ktrlr\n\nFor setup.\n");
        let manifest = crate::manifest::load_workspace(&dir.join(crate::store::MANIFEST_FILE)).unwrap();
        assert_eq!(manifest.mcps, ["ktrl"]);

        fs::remove_dir_all(&dir).unwrap();
        assert!(!seed_workspace_once(root.path(), "ktrlr", &ktrlr_workspace(), "x").unwrap());
        assert!(!dir.exists());

        fs::write(root.path().join(SEED_MARKER), "").unwrap();
        assert!(seed_workspace_once(root.path(), "ktrlr", &ktrlr_workspace(), "x").unwrap());
    }

    #[test]
    fn a_folder_already_there_is_kept_and_marked() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir(root.path().join("ktrlr")).unwrap();
        fs::write(root.path().join("ktrlr/AGENTS.md"), "mine").unwrap();
        assert!(!seed_workspace_once(root.path(), "ktrlr", &ktrlr_workspace(), "x").unwrap());
        assert_eq!(fs::read_to_string(root.path().join("ktrlr/AGENTS.md")).unwrap(), "mine");
        assert_eq!(fs::read_to_string(root.path().join(SEED_MARKER)).unwrap(), "workspace ktrlr\n");
    }
}
