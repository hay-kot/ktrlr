//! Where a link inside a document points. The rules are pure: they take the file lists of the
//! projects, so they are tested without a disk. `Root::resolve_links` feeds them from disk.

use super::{DriveError, EntryKind, Root, walk};

/// Every file of one project, as paths relative to it.
pub struct ProjectFiles {
    pub project: String,
    pub files: Vec<String>,
    /// The Markdown and HTML files among `files`.
    pub documents: Vec<String>,
}

/// A document or file a link points at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub project: String,
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Resolved {
    pub names: Vec<Option<Found>>,
    pub paths: Vec<Option<Found>>,
}

impl Root {
    /// Resolves wikilink `names` against the documents of every project and relative `paths` against
    /// the file `from` of `project`, one answer per input in the same order.
    pub fn resolve_links(&self, project: &str, from: Option<&str>, names: &[String], paths: &[String]) -> Result<Resolved, DriveError> {
        self.resolve_links_with(project, from, names, paths, |_| None)
    }

    /// `resolve_links`, taking a project's file lists from `files` when it has them. None walks that project, so the answers
    /// match `resolve_links` whenever `files` lists a project as the walk would.
    pub fn resolve_links_with(&self, project: &str, from: Option<&str>, names: &[String], paths: &[String], files: impl Fn(&str) -> Option<ProjectFiles>) -> Result<Resolved, DriveError> {
        let files_of = |project: &str| match files(project) {
            Some(found) => Ok(found),
            None => self.project_files(project),
        };
        let own = files_of(project)?;
        let others = if names.is_empty() { Vec::new() } else { self.project_paths()?.into_iter().filter(|path| path != project).map(|path| files_of(&path)).collect::<Result<_, _>>()? };
        let ordered: Vec<&ProjectFiles> = std::iter::once(&own).chain(others.iter()).collect();
        Ok(Resolved {
            names: names.iter().map(|name| resolve_name(name, &ordered)).collect(),
            paths: paths.iter().map(|link| resolve_path(link, from, &own).map(|path| Found { project: own.project.clone(), path })).collect(),
        })
    }

    fn project_files(&self, project: &str) -> Result<ProjectFiles, DriveError> {
        let dir = self.resolve(project, "")?;
        let mut found = ProjectFiles { project: project.to_owned(), files: Vec::new(), documents: Vec::new() };
        walk(&dir, "", &mut |walked| match walked.kind {
            EntryKind::Dir => {}
            EntryKind::Markdown | EntryKind::Html => {
                found.files.push(walked.rel.clone());
                found.documents.push(walked.rel.clone());
            }
            EntryKind::Image | EntryKind::Other => found.files.push(walked.rel.clone()),
        })?;
        Ok(found)
    }
}

/// The document a wikilink target names. `projects` is in search order: the document's own project first.
pub fn resolve_name(name: &str, projects: &[&ProjectFiles]) -> Option<Found> {
    let name = name.split('#').next().unwrap_or("").trim();
    if name.is_empty() {
        return None;
    }
    let extension_given = has_document_extension(name);
    // Exact case wins over a case-insensitive match anywhere, so a second pass runs only when the first found nothing.
    [false, true].into_iter().find_map(|ignore_case| {
        projects.iter().find_map(|project| {
            let best = project.documents.iter().filter(|path| matches_name(path, name, extension_given, ignore_case)).min_by(|a, b| (a.len(), a.as_str()).cmp(&(b.len(), b.as_str())))?;
            Some(Found { project: project.project.clone(), path: best.clone() })
        })
    })
}

fn has_document_extension(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.ends_with(".md") || lower.ends_with(".html")
}

fn matches_name(path: &str, name: &str, extension_given: bool, ignore_case: bool) -> bool {
    let key = if extension_given { path } else { path.rsplit_once('.').map_or(path, |(stem, _)| stem) };
    let equal = |a: &str, b: &str| if ignore_case { a.eq_ignore_ascii_case(b) } else { a == b };
    if !name.contains('/') {
        return equal(key.rsplit('/').next().unwrap_or(key), name);
    }
    // A folder-qualified name may sit anywhere in the tree, but only on whole folder names.
    equal(key, name)
        || (key.len() > name.len() && key.is_char_boundary(key.len() - name.len() - 1) && key.as_bytes()[key.len() - name.len() - 1] == b'/' && equal(&key[key.len() - name.len()..], name))
}

/// The file of `project` that a relative link in the document `from` points at. A link with a scheme, an absolute
/// path, a bare fragment, or a path that climbs above the project folder points at nothing here.
pub fn resolve_path(link: &str, from: Option<&str>, project: &ProjectFiles) -> Option<String> {
    let link = link.trim();
    if has_scheme(link) || link.starts_with('/') || link.starts_with('#') {
        return None;
    }
    let target = link.split(['#', '?']).next().unwrap_or("");
    let target = percent_decode(target)?;
    if target.is_empty() || target.contains('\\') {
        return None;
    }
    let mut parts: Vec<&str> = from.map(|from| from.split('/').collect()).unwrap_or_default();
    parts.pop();
    for segment in target.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            other => parts.push(other),
        }
    }
    let path = parts.join("/");
    project.files.iter().any(|file| *file == path).then_some(path)
}

/// `http:`, `mailto:`, `file:` and the like: letters, digits, `+`, `-` or `.` up to a colon that comes before any slash.
fn has_scheme(link: &str) -> bool {
    let Some((scheme, _)) = link.split_once(':') else { return false };
    scheme.chars().next().is_some_and(|c| c.is_ascii_alphabetic()) && scheme.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
}

fn percent_decode(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = text.get(i + 1..i + 3)?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files(project: &str, paths: &[&str]) -> ProjectFiles {
        let files: Vec<String> = paths.iter().map(|p| (*p).to_owned()).collect();
        let documents = files.iter().filter(|p| has_document_extension(p)).cloned().collect();
        ProjectFiles { project: project.to_owned(), files, documents }
    }

    fn found(project: &str, path: &str) -> Option<Found> {
        Some(Found { project: project.to_owned(), path: path.to_owned() })
    }

    fn name(name: &str, projects: &[&ProjectFiles]) -> Option<Found> {
        resolve_name(name, projects)
    }

    #[test]
    fn a_plain_name_matches_the_file_stem_at_any_depth() {
        let p = files("a/b", &["design-docs/audit.md", "plans/other.md"]);
        assert_eq!(name("audit", &[&p]), found("a/b", "design-docs/audit.md"));
        assert_eq!(name("  audit  ", &[&p]), found("a/b", "design-docs/audit.md"));
        assert_eq!(name("udit", &[&p]), None);
    }

    #[test]
    fn the_own_project_comes_before_the_others() {
        let own = files("shared", &["deep/er/x.md"]);
        let other = files("a/b", &["x.md"]);
        assert_eq!(name("x", &[&own, &other]), found("shared", "deep/er/x.md"));
        assert_eq!(name("x", &[&other, &own]), found("a/b", "x.md"));
    }

    #[test]
    fn the_shortest_path_wins_then_alphabetical() {
        let p = files("p", &["zz/x.md", "aa/bb/x.md", "mm/x.md", "dd/x.md"]);
        assert_eq!(name("x", &[&p]), found("p", "dd/x.md"));
    }

    #[test]
    fn exact_case_beats_a_case_insensitive_match_in_an_earlier_project() {
        let own = files("own", &["Notes.md"]);
        let other = files("other", &["notes.md"]);
        assert_eq!(name("notes", &[&own, &other]), found("other", "notes.md"));
        assert_eq!(name("NOTES", &[&own, &other]), found("own", "Notes.md"));
    }

    #[test]
    fn a_folder_qualified_name_matches_whole_folders_only() {
        let p = files("p", &["design-docs/x.md", "old/design-docs/y.md", "my-design-docs/z.md", "design-docs/sub/x.md"]);
        assert_eq!(name("design-docs/x", &[&p]), found("p", "design-docs/x.md"));
        assert_eq!(name("design-docs/y", &[&p]), found("p", "old/design-docs/y.md"));
        assert_eq!(name("design-docs/z", &[&p]), None);
        assert_eq!(name("sub/x", &[&p]), found("p", "design-docs/sub/x.md"));
        assert_eq!(name("Design-Docs/X", &[&p]), found("p", "design-docs/x.md"));
    }

    #[test]
    fn a_given_extension_must_match_that_file() {
        let p = files("p", &["a/x.html", "x.md", "y.md.html"]);
        assert_eq!(name("x.md", &[&p]), found("p", "x.md"));
        assert_eq!(name("x.html", &[&p]), found("p", "a/x.html"));
        assert_eq!(name("a/x.html", &[&p]), found("p", "a/x.html"));
        assert_eq!(name("y.md", &[&p]), None);
        assert_eq!(name("x", &[&p]), found("p", "x.md"));
    }

    #[test]
    fn a_fragment_and_blank_names_are_handled() {
        let p = files("p", &["x.md"]);
        assert_eq!(name("x#heading", &[&p]), found("p", "x.md"));
        assert_eq!(name("x.md#heading", &[&p]), found("p", "x.md"));
        assert_eq!(name("#heading", &[&p]), None);
        assert_eq!(name("  ", &[&p]), None);
    }

    #[test]
    fn a_name_never_matches_a_file_that_is_not_a_document() {
        let p = files("p", &["pic.png", "data.json"]);
        assert_eq!(name("pic", &[&p]), None);
        assert_eq!(name("data", &[&p]), None);
    }

    fn path(link: &str, from: Option<&str>, p: &ProjectFiles) -> Option<String> {
        resolve_path(link, from, p)
    }

    #[test]
    fn a_relative_path_resolves_against_the_folder_of_the_document() {
        let p = files("p", &["plans/a.md", "plans/b.md", "research/x.md", "top.md", "img/p.png"]);
        assert_eq!(path("../research/x.md", Some("plans/a.md"), &p).as_deref(), Some("research/x.md"));
        assert_eq!(path("./b.md", Some("plans/a.md"), &p).as_deref(), Some("plans/b.md"));
        assert_eq!(path("b.md", Some("plans/a.md"), &p).as_deref(), Some("plans/b.md"));
        assert_eq!(path("top.md", None, &p).as_deref(), Some("top.md"));
        assert_eq!(path("../img/p.png", Some("plans/a.md"), &p).as_deref(), Some("img/p.png"), "any file, not only documents");
        assert_eq!(path("plans/../top.md", Some("a.md"), &p).as_deref(), Some("top.md"));
    }

    #[test]
    fn a_fragment_a_query_and_percent_escapes_are_dropped_or_decoded() {
        let p = files("p", &["plans/b.md", "plans/my doc.md"]);
        assert_eq!(path("b.md#section", Some("plans/a.md"), &p).as_deref(), Some("plans/b.md"));
        assert_eq!(path("b.md?x=1#s", Some("plans/a.md"), &p).as_deref(), Some("plans/b.md"));
        assert_eq!(path("my%20doc.md", Some("plans/a.md"), &p).as_deref(), Some("plans/my doc.md"));
        assert_eq!(path("my%2", Some("plans/a.md"), &p), None);
    }

    #[test]
    fn a_path_above_the_project_root_is_a_miss() {
        let p = files("p", &["a.md", "plans/b.md"]);
        assert_eq!(path("../a.md", Some("plans/b.md"), &p).as_deref(), Some("a.md"));
        assert_eq!(path("../../a.md", Some("plans/b.md"), &p), None);
        assert_eq!(path("../a.md", None, &p), None);
        assert_eq!(path("../a.md", Some("b.md"), &p), None);
    }

    #[test]
    fn schemes_absolute_paths_and_fragments_are_misses() {
        let p = files("p", &["a.md", "x.md"]);
        for link in ["http://x.md", "https://example.com/a.md", "mailto:a@b.c", "file:///a.md", "/a.md", "#a", "", "dir/"] {
            assert_eq!(path(link, None, &p), None, "{link}");
        }
    }

    #[test]
    fn a_scheme_or_a_backslash_misses_even_when_a_file_has_that_name() {
        let p = files("p", &["mailto:a.md", "web+app:a.md", "1x:a.md", "dir\\a.md"]);
        assert_eq!(path("mailto:a.md", None, &p), None);
        assert_eq!(path("web+app:a.md", None, &p), None);
        assert_eq!(path("dir\\a.md", None, &p), None);
        assert_eq!(path("1x:a.md", None, &p).as_deref(), Some("1x:a.md"), "a scheme starts with a letter");
    }

    #[test]
    fn a_missing_file_or_a_folder_is_a_miss() {
        let p = files("p", &["plans/b.md"]);
        assert_eq!(path("none.md", Some("plans/a.md"), &p), None);
        assert_eq!(path("plans", None, &p), None);
    }

    #[test]
    fn resolve_links_reads_the_disk_and_keeps_the_input_order() {
        let dir = tempfile::tempdir().unwrap();
        for (rel, text) in [("shared/a.md", "x"), ("shared/img/p.png", "x"), ("hay/repo/plans/t.md", "x"), ("hay/repo/.hidden/h.md", "x"), ("hay/repo/node_modules/n.md", "x")] {
            let full = dir.path().join(rel);
            std::fs::create_dir_all(full.parent().unwrap()).unwrap();
            std::fs::write(full, text).unwrap();
        }
        let root = Root::new(dir.path());
        let names = ["t", "a", "h", "n", "nope"].map(String::from);
        let paths = ["img/p.png", "../a.md", "missing.md"].map(String::from);
        let got = root.resolve_links("shared", Some("a.md"), &names, &paths).unwrap();
        assert_eq!(got.names, [found("hay/repo", "plans/t.md"), found("shared", "a.md"), None, None, None]);
        assert_eq!(got.paths, [found("shared", "img/p.png"), None, None]);
        assert!(root.resolve_links("shared/none", None, &[], &[]).is_err());
    }
}
