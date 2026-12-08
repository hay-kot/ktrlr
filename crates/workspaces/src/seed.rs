//! The workspace root and its seeded library files.

use std::fs;
use std::io::{self, Write};
use std::path::Path;

use crate::error::Error;
use crate::fsx::create_dir_all_private;
use crate::skills::{SKILLS_LIBRARY_FILE, shared_skills_dir};
use crate::store::LIBRARY_FILE;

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
}
