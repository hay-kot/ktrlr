//! Where ktrlr has no sandboxed web view (Linux, Windows), an HTML document opens in the
//! system browser instead. The document can live on another machine, so the browser gets a
//! copy of the text the daemon sent, never a path into the Drive root.

use std::path::{Path, PathBuf};

use super::data::Document;

/// Writes `doc` under `root` and opens it with the system's default app for HTML.
pub fn open(doc: &Document, root: &Path) -> Result<(), String> {
    let copy = write_copy(doc, root)?;
    crate::links::open_path(&copy)
}

/// `<root>/<project>/<path>`, with every part reduced to safe file names, so one document always
/// lands on the same file and an open browser tab picks up a newer copy on reload.
fn write_copy(doc: &Document, root: &Path) -> Result<PathBuf, String> {
    let mut path = root.join(safe(&doc.project));
    for part in doc
        .path
        .split('/')
        .filter(|p| !p.is_empty() && *p != "." && *p != "..")
    {
        path.push(safe(part));
    }
    if path
        .extension()
        .is_none_or(|e| !e.eq_ignore_ascii_case("html") && !e.eq_ignore_ascii_case("htm"))
    {
        path.set_extension("html");
    }
    let folder = path.parent().ok_or("no folder for the copy")?;
    std::fs::create_dir_all(folder)
        .map_err(|e| format!("cannot create {}: {e}", folder.display()))?;
    std::fs::write(&path, &doc.body)
        .map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    Ok(path)
}

fn safe(name: &str) -> String {
    name.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drive_view::data::Kind;

    fn root(test: &str) -> PathBuf {
        let root =
            std::env::temp_dir().join(format!("ktrlr-drive-browser-{test}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        root
    }

    fn doc(path: &str) -> Document {
        Document {
            project: "box/drive/acme/web".into(),
            path: path.into(),
            kind: Kind::Html,
            title: None,
            front_matter: None,
            body: "<h1>x</h1>".into(),
            modified: String::new(),
            pixels: None,
        }
    }

    #[test]
    fn a_copy_lands_under_the_root_by_project_and_path() {
        let root = root("path");
        let copy = write_copy(&doc("plans/My Plan.html"), &root).unwrap();
        assert_eq!(copy, root.join("box_drive_acme_web/plans/My_Plan.html"));
        assert_eq!(std::fs::read_to_string(&copy).unwrap(), "<h1>x</h1>");
        assert_eq!(
            write_copy(&doc("plans/My Plan.html"), &root).unwrap(),
            copy,
            "the same document reuses its file"
        );
    }

    #[test]
    fn a_copy_never_leaves_the_root_and_always_opens_as_html() {
        let root = root("escape");
        let copy = write_copy(&doc("../../etc/x.htm"), &root).unwrap();
        assert!(copy.starts_with(&root));
        assert_eq!(
            write_copy(&doc("page"), &root)
                .unwrap()
                .extension()
                .unwrap(),
            "html"
        );
    }
}
