//! `skills.yml` (skill packages) and the shared skills directory.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use schemars::JsonSchema;
use serde::Deserialize;

use crate::error::Error;
use crate::fsx::valid_slug;
use crate::gocompat::{go_quote, path_match};
use crate::yamlx::{decode, null_default};

const LIBRARY_VERSION: u32 = 1;
pub(crate) const SKILLS_LIBRARY_FILE: &str = "skills.yml";
const SHARED_DIR: &str = ".shared";
pub(crate) const SKILLS_DIR: &str = "skills";
pub(crate) const SKILL_FILE: &str = "SKILL.md";

/// A skill body ready to install, keyed by the slug it installs under. The
/// body is raw bytes because a shared skill installs verbatim.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderedSkill {
    pub slug: String,
    pub body: Vec<u8>,
}

impl RenderedSkill {
    pub fn new(slug: impl Into<String>, body: impl Into<Vec<u8>>) -> Self {
        RenderedSkill {
            slug: slug.into(),
            body: body.into(),
        }
    }
}

/// One skill authored in the shared skills directory,
/// `<root>/.shared/skills/<slug>/SKILL.md`. `body` is the file verbatim: the
/// directory is authored in the format agents already read, so a workspace
/// that a package brings it to installs those exact bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SharedSkill {
    pub slug: String,
    pub description: String,
    pub body: Vec<u8>,
}

/// `skills.yml`: the packages a workspace can enable. A package is a named
/// set of glob patterns over skill names, never a copy of the skills, which
/// is what lets one skill belong to several packages.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(description = "Skill packages a workspace can enable. A package is a named set of patterns over skill names.")]
pub struct SkillLibrary {
    /// The file version. Must be 1.
    #[serde(default)]
    #[schemars(extend("const" = 1))]
    pub version: u32,
    /// The packages by name. A name is one path-safe segment (no `/`), and a workspace lists it under `skills`.
    #[serde(default, deserialize_with = "null_default")]
    #[schemars(with = "Option<BTreeMap<String, SkillPackage>>")]
    pub packages: BTreeMap<String, SkillPackage>,
}

/// Selects skills by name. Include patterns admit, exclude patterns then
/// carve out, and a pattern with no wildcard is an exact name.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(description = "One skill package. Include patterns admit skills, then exclude patterns carve out. A pattern with no wildcard is an exact skill name.")]
pub struct SkillPackage {
    /// The name to show.
    #[serde(default, deserialize_with = "null_default")]
    #[schemars(with = "Option<String>")]
    pub title: String,
    /// What the package is for.
    #[serde(default, deserialize_with = "null_default")]
    #[schemars(with = "Option<String>")]
    pub description: String,
    /// Glob patterns over skill names, such as `lab-*`. At least one is required, and none may be empty.
    #[serde(default, deserialize_with = "null_default")]
    #[schemars(with = "Vec<String>", extend("minItems" = 1))]
    pub include: Vec<String>,
    /// Glob patterns that remove skills the include patterns admitted.
    #[serde(default, deserialize_with = "null_default")]
    #[schemars(with = "Option<Vec<String>>")]
    pub exclude: Vec<String>,
}

/// One entry in the name-space packages glob over: a skill the caller ships
/// or one authored in the shared directory. Packages match names, not
/// sources, so a single pattern can select both.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillName {
    pub slug: String,
    pub shipped: bool,
}

impl SkillLibrary {
    /// Checks every package's id and patterns.
    pub fn validate(&self) -> Result<(), Error> {
        for (id, package) in &self.packages {
            if id.is_empty() {
                return Err(Error::invalid("skills.yml: package name must not be empty"));
            }
            if !valid_slug(id) {
                return Err(Error::invalid(format!(
                    "skills.yml: package name {} must be a single path-safe segment",
                    go_quote(id)
                )));
            }
            package.validate().map_err(|message| {
                Error::invalid(format!("skills.yml: package {}: {message}", go_quote(id)))
            })?;
        }
        Ok(())
    }
}

impl SkillPackage {
    /// Rejects a package that could never select anything, and patterns that
    /// do not compile. Both are silent no-ops at generation time, and a
    /// package that quietly selects nothing is worse than one that fails to
    /// load.
    pub fn validate(&self) -> Result<(), String> {
        if self.include.is_empty() {
            return Err("at least one include pattern is required".into());
        }
        for pattern in self.include.iter().chain(&self.exclude) {
            if pattern.is_empty() {
                return Err("patterns must not be empty".into());
            }
            if let Err(e) = path_match(pattern, "") {
                return Err(format!("pattern {}: {e}", go_quote(pattern)));
            }
        }
        Ok(())
    }

    /// The names this package selects, sorted by slug.
    pub fn members(&self, names: &[SkillName]) -> Vec<SkillName> {
        let mut out: Vec<SkillName> = names
            .iter()
            .filter(|name| {
                matches_any(&self.include, &name.slug) && !matches_any(&self.exclude, &name.slug)
            })
            .cloned()
            .collect();
        out.sort_by(|a, b| a.slug.cmp(&b.slug));
        out
    }
}

/// A pattern that does not compile cannot match: `validate` is what reports
/// it, so matching stays total and callers need no error path.
fn matches_any(patterns: &[String], slug: &str) -> bool {
    patterns
        .iter()
        .any(|pattern| path_match(pattern, slug) == Ok(true))
}

/// The name-space packages glob over: every shipped skill plus every skill
/// authored in the shared directory, sorted. A shared skill of the same name
/// wins, because a slug is one skill and the authored copy is the one the
/// user can see and edit.
pub fn skill_names(shipped: &[RenderedSkill], shared: &[SharedSkill]) -> Vec<SkillName> {
    let mut names: BTreeMap<&str, bool> = BTreeMap::new();
    for skill in shipped {
        names.insert(&skill.slug, true);
    }
    for skill in shared {
        names.insert(&skill.slug, false);
    }
    names
        .into_iter()
        .map(|(slug, shipped)| SkillName {
            slug: slug.to_owned(),
            shipped,
        })
        .collect()
}

/// The union of the enabled packages' members sorted by slug, and the
/// enabled names `skills.yml` does not define, sorted. A name selected by
/// two packages appears once: the identity is the skill, and the same skill
/// from two packages is the same file either way, which is why packages need
/// no collision rule of their own.
pub fn select_skills(
    library: &SkillLibrary,
    enabled: &[String],
    names: &[SkillName],
) -> (Vec<SkillName>, Vec<String>) {
    let mut seen = BTreeSet::new();
    let mut selected = Vec::new();
    let mut missing = Vec::new();
    for id in enabled {
        let Some(package) = library.packages.get(id) else {
            missing.push(id.clone());
            continue;
        };
        for member in package.members(names) {
            if seen.insert(member.slug.clone()) {
                selected.push(member);
            }
        }
    }
    selected.sort_by(|a, b| a.slug.cmp(&b.slug));
    missing.sort();
    (selected, missing)
}

pub fn shared_skills_dir(root: &Path) -> PathBuf {
    root.join(SHARED_DIR).join(SKILLS_DIR)
}

pub fn skill_library_path(root: &Path) -> PathBuf {
    root.join(SKILLS_LIBRARY_FILE)
}

/// Strictly decodes a `skills.yml` document already in hand, checks its
/// version and validates it.
pub(crate) fn parse_skill_library(data: &[u8]) -> Result<SkillLibrary, Error> {
    let library: SkillLibrary =
        decode(data).map_err(|e| Error::invalid(format!("skills.yml: {e}")))?;
    if library.version != LIBRARY_VERSION {
        return Err(Error::invalid(format!(
            "skills.yml: version must be {LIBRARY_VERSION}, got {}",
            library.version
        )));
    }
    library.validate()?;
    Ok(library)
}

/// Reads and validates `skills.yml` at `path`. A missing file returns an
/// error for which [`Error::is_not_found`] is true.
pub fn load_skill_library(path: &Path) -> Result<SkillLibrary, Error> {
    let raw =
        fs::read(path).map_err(|e| Error::io(format!("read skills.yml {}", path.display()), e))?;
    parse_skill_library(&raw)
        .map_err(|e| Error::invalid(format!("skills.yml {}: {e}", path.display())))
}

/// Reads every `<slug>/SKILL.md` under `dir`, sorted by slug. A missing
/// directory is an empty set. A directory carrying no `SKILL.md`, or named
/// something no package could select, is skipped: this is a directory a user
/// drops files into, so one stray entry must not fail the read every
/// workspace open depends on. Symlinked entries are skipped as well.
pub fn load_shared_skills(dir: &Path) -> Result<Vec<SharedSkill>, Error> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        // Windows reports a path through a file as not found, where Unix says ENOTDIR.
        Err(e) if e.kind() == io::ErrorKind::NotFound && !dir.parent().is_some_and(Path::is_file) => {
            return Ok(Vec::new())
        }
        Err(e) => return Err(Error::io("read shared skills", e)),
    };
    let mut out = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| Error::io("read shared skills", e))?;
        let Ok(slug) = entry.file_name().into_string() else {
            continue;
        };
        let is_dir = entry
            .file_type()
            .map_err(|e| Error::io("read shared skills", e))?
            .is_dir();
        if !is_dir || !valid_slug(&slug) {
            continue;
        }
        let body = match fs::read(dir.join(&slug).join(SKILL_FILE)) {
            Ok(body) => body,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => {
                return Err(Error::io(
                    format!("read shared skill {}", go_quote(&slug)),
                    e,
                ));
            }
        };
        out.push(SharedSkill {
            description: skill_description(&body),
            slug,
            body,
        });
    }
    out.sort_by(|a, b| a.slug.cmp(&b.slug));
    Ok(out)
}

/// The description in a `SKILL.md`'s YAML frontmatter, or "" when the file
/// has none. A file with no frontmatter is still a usable skill (every agent
/// reads the body), so an unparseable header costs the entry its description,
/// never its place in a package.
fn skill_description(body: &[u8]) -> String {
    #[derive(Default, Deserialize)]
    struct Frontmatter {
        #[serde(default, deserialize_with = "null_default")]
        description: String,
    }

    const FENCE: &[u8] = b"---\n";
    let Some(rest) = body.strip_prefix(FENCE) else {
        return String::new();
    };
    let Some(end) = rest.windows(4).position(|window| window == b"\n---") else {
        return String::new();
    };
    decode::<Frontmatter>(&rest[..end])
        .map(|meta| meta.description)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, content: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    fn shipped(slugs: &[&str]) -> Vec<RenderedSkill> {
        slugs
            .iter()
            .map(|slug| RenderedSkill::new(*slug, ""))
            .collect()
    }

    fn shared(slugs: &[&str]) -> Vec<SharedSkill> {
        slugs
            .iter()
            .map(|slug| SharedSkill {
                slug: (*slug).to_owned(),
                description: String::new(),
                body: Vec::new(),
            })
            .collect()
    }

    fn test_names() -> Vec<SkillName> {
        skill_names(
            &shipped(&["ship-mcp", "ship-flows", "ship-settings"]),
            &shared(&["terraform-plan", "terraform-apply", "runbook"]),
        )
    }

    fn package(include: &[&str], exclude: &[&str]) -> SkillPackage {
        SkillPackage {
            include: include.iter().map(|s| (*s).to_owned()).collect(),
            exclude: exclude.iter().map(|s| (*s).to_owned()).collect(),
            ..SkillPackage::default()
        }
    }

    fn library(packages: &[(&str, SkillPackage)]) -> SkillLibrary {
        SkillLibrary {
            version: 1,
            packages: packages
                .iter()
                .map(|(id, pkg)| ((*id).to_owned(), pkg.clone()))
                .collect(),
        }
    }

    fn strings(values: &[&str]) -> Vec<String> {
        values.iter().map(|s| (*s).to_owned()).collect()
    }

    fn slugs(names: &[SkillName]) -> Vec<&str> {
        names.iter().map(|name| name.slug.as_str()).collect()
    }

    #[test]
    fn select_skills_unions_packages() {
        let lib = library(&[
            ("ship", package(&["ship-*"], &[])),
            ("infra", package(&["terraform-*", "runbook"], &[])),
            // Overlaps infra deliberately: a skill two packages select is
            // still one skill.
            ("terraform", package(&["terraform-*"], &[])),
        ]);
        let (selected, missing) = select_skills(
            &lib,
            &strings(&["infra", "terraform", "ghost"]),
            &test_names(),
        );
        assert_eq!(
            slugs(&selected),
            ["runbook", "terraform-apply", "terraform-plan"]
        );
        assert_eq!(missing, ["ghost"]);
    }

    #[test]
    fn package_members_respect_exclude() {
        let pkg = package(&["ship-*"], &["ship-settings"]);
        assert_eq!(
            slugs(&pkg.members(&test_names())),
            ["ship-flows", "ship-mcp"]
        );
    }

    #[test]
    fn select_skills_carries_provenance() {
        let lib = library(&[("everything", package(&["*"], &[]))]);
        let (selected, missing) = select_skills(&lib, &strings(&["everything"]), &test_names());
        assert_eq!(selected.len(), 6);
        assert!(missing.is_empty());
        let by_slug: BTreeMap<&str, bool> = selected
            .iter()
            .map(|n| (n.slug.as_str(), n.shipped))
            .collect();
        assert!(by_slug["ship-mcp"]);
        assert!(!by_slug["runbook"]);
    }

    #[test]
    fn skill_names_prefer_the_authored_copy() {
        let names = skill_names(&shipped(&["ship-mcp"]), &shared(&["ship-mcp"]));
        assert_eq!(names.len(), 1);
        assert!(!names[0].shipped);
    }

    #[test]
    fn skill_names_are_sorted() {
        assert_eq!(
            slugs(&test_names()),
            [
                "runbook",
                "ship-flows",
                "ship-mcp",
                "ship-settings",
                "terraform-apply",
                "terraform-plan"
            ]
        );
    }

    #[test]
    fn a_pattern_that_does_not_compile_selects_nothing() {
        let pkg = package(&["ship-["], &[]);
        assert!(pkg.members(&test_names()).is_empty());
    }

    #[test]
    fn library_validate_rejects_a_package_that_could_never_select_anything() {
        let lib = library(&[("empty", SkillPackage::default())]);
        let err = lib.validate().unwrap_err().to_string();
        assert!(err.contains("at least one include pattern"), "{err}");
    }

    #[test]
    fn library_validate_rejects_a_pattern_that_cannot_compile() {
        let lib = library(&[("broken", package(&["hive-["], &[]))]);
        let err = lib.validate().unwrap_err().to_string();
        assert!(err.contains("pattern \"hive-[\""), "{err}");
    }

    #[test]
    fn library_validate_rejects_a_package_name_that_is_not_a_segment() {
        let lib = library(&[("../escape", package(&["*"], &[]))]);
        let err = lib.validate().unwrap_err().to_string();
        assert!(err.contains("path-safe"), "{err}");
    }

    #[test]
    fn load_skill_library_reads_packages() {
        let root = tempfile::tempdir().unwrap();
        let path = skill_library_path(root.path());
        write(
            &path,
            "version: 1\npackages:\n  infra:\n    title: Infra\n    include: [\"terraform-*\"]\n    exclude: [\"terraform-apply\"]\n",
        );
        let lib = load_skill_library(&path).unwrap();
        let infra = &lib.packages["infra"];
        assert_eq!(infra.title, "Infra");
        assert_eq!(infra.exclude, ["terraform-apply"]);
    }

    #[test]
    fn load_skill_library_rejects_an_unknown_key() {
        let root = tempfile::tempdir().unwrap();
        let path = skill_library_path(root.path());
        write(
            &path,
            "version: 1\npackages:\n  infra:\n    includes: [\"terraform-*\"]\n",
        );
        assert!(
            load_skill_library(&path).is_err(),
            "a typo'd key must fail the load"
        );
    }

    #[test]
    fn missing_skill_library_is_not_found() {
        let root = tempfile::tempdir().unwrap();
        assert!(
            load_skill_library(&skill_library_path(root.path()))
                .unwrap_err()
                .is_not_found()
        );
    }

    #[test]
    fn load_shared_skills_reads_slugs_and_descriptions() {
        let root = tempfile::tempdir().unwrap();
        let dir = shared_skills_dir(root.path());
        write(
            &dir.join("release-notes").join(SKILL_FILE),
            "---\nname: release-notes\ndescription: \"Draft release notes: from the merged PRs.\"\n---\n# Release notes\n",
        );
        write(
            &dir.join("bare").join(SKILL_FILE),
            "# Bare\n\nNo frontmatter here.\n",
        );

        let skills = load_shared_skills(&dir).unwrap();
        assert_eq!(skills.len(), 2);
        assert_eq!(skills[0].slug, "bare", "entries are sorted by slug");
        assert!(skills[0].description.is_empty());
        assert_eq!(skills[0].body, b"# Bare\n\nNo frontmatter here.\n");
        assert_eq!(skills[1].slug, "release-notes");
        assert_eq!(
            skills[1].description,
            "Draft release notes: from the merged PRs."
        );
        assert!(
            String::from_utf8_lossy(&skills[1].body).contains("---\nname: release-notes"),
            "the body installs verbatim, frontmatter included"
        );
    }

    #[test]
    fn missing_shared_directory_is_empty() {
        let root = tempfile::tempdir().unwrap();
        assert!(
            load_shared_skills(&shared_skills_dir(root.path()))
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn load_shared_skills_skips_entries_that_cannot_be_installed() {
        let root = tempfile::tempdir().unwrap();
        let dir = shared_skills_dir(root.path());
        fs::create_dir_all(dir.join("no-skill-file")).unwrap();
        write(&dir.join("loose.md"), "# not a skill directory\n");
        write(&dir.join("good").join(SKILL_FILE), "# Good\n");

        let skills = load_shared_skills(&dir).unwrap();
        assert_eq!(slugs_of(&skills), ["good"]);
    }

    #[cfg(unix)]
    #[test]
    fn load_shared_skills_skips_symlinked_directories() {
        let root = tempfile::tempdir().unwrap();
        let dir = shared_skills_dir(root.path());
        write(&dir.join("real").join(SKILL_FILE), "# Real\n");
        std::os::unix::fs::symlink(dir.join("real"), dir.join("link")).unwrap();

        assert_eq!(slugs_of(&load_shared_skills(&dir).unwrap()), ["real"]);
    }

    #[test]
    fn frontmatter_without_a_closing_fence_has_no_description() {
        assert_eq!(skill_description(b"---\ndescription: x\n"), "");
        assert_eq!(skill_description(b"---\n: [broken\n---\n"), "");
    }

    fn slugs_of(skills: &[SharedSkill]) -> Vec<&str> {
        skills.iter().map(|skill| skill.slug.as_str()).collect()
    }
}
