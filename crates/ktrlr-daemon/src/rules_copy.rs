//! The `copy` of rules: files from a repository's main folder into a new
//! checkout. A file is copied only when it is a regular file in the source and
//! absent in the checkout, and only through folders that are not symlinks, so
//! a copy never writes outside the checkout or over a file the repository tracks.

use std::fs;
use std::io;
use std::path::Path;

use ktrlr_proto::glob::glob_match;

/// What a copy did, one line per file or glob, for the step's log.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct CopyReport {
    pub copied: usize,
    pub lines: Vec<String>,
}

/// Copies the files of `source` that match `globs` into `dest`, keeping their relative paths.
pub fn copy_matching(source: &Path, dest: &Path, globs: &[String]) -> io::Result<CopyReport> {
    let mut report = CopyReport::default();
    for glob in globs {
        let files = find(source, glob)?;
        if files.is_empty() {
            report.lines.push(format!("no file matches {glob}"));
        }
        for relative in files {
            copy_one(source, dest, &relative, &mut report)?;
        }
    }
    Ok(report)
}

fn copy_one(source: &Path, dest: &Path, relative: &str, report: &mut CopyReport) -> io::Result<()> {
    let target = dest.join(relative);
    if !stays_inside(dest, relative) {
        report.lines.push(format!("skipped {relative}: a folder on its way in the checkout is a symlink"));
        return Ok(());
    }
    if fs::symlink_metadata(&target).is_ok() {
        report.lines.push(format!("skipped {relative}: the checkout already has it"));
        return Ok(());
    }
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::copy(source.join(relative), &target)?;
    report.copied += 1;
    report.lines.push(format!("copied {relative}"));
    Ok(())
}

/// Whether every existing folder between `root` and the file is a real folder.
fn stays_inside(root: &Path, relative: &str) -> bool {
    let mut at = root.to_path_buf();
    let parts: Vec<&str> = relative.split('/').collect();
    for part in &parts[..parts.len() - 1] {
        at.push(part);
        match fs::symlink_metadata(&at) {
            Ok(meta) if meta.file_type().is_symlink() => return false,
            Ok(meta) if !meta.is_dir() => return false,
            _ => {}
        }
    }
    true
}

/// The relative paths under `source` that match `glob`, sorted. A glob with no wildcard names one file.
fn find(source: &Path, glob: &str) -> io::Result<Vec<String>> {
    let wild = |s: &str| s.contains(['*', '?']);
    if !wild(glob) {
        let path = source.join(glob);
        return Ok(if is_plain_file(&path) && stays_inside(source, glob) && !under_git(glob) { vec![glob.to_owned()] } else { Vec::new() });
    }
    let literal: Vec<&str> = glob.split('/').take_while(|part| !wild(part)).collect();
    let mut found = Vec::new();
    walk(&source.join(literal.join("/")), &literal.join("/"), glob, &mut found)?;
    found.sort();
    Ok(found)
}

fn is_plain_file(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| meta.is_file())
}

fn under_git(relative: &str) -> bool {
    relative.split('/').any(|part| part == ".git")
}

fn walk(dir: &Path, relative_dir: &str, glob: &str, found: &mut Vec<String>) -> io::Result<()> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound || e.kind() == io::ErrorKind::NotADirectory => return Ok(()),
        Err(e) => return Err(e),
    };
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let relative = if relative_dir.is_empty() { name.clone() } else { format!("{relative_dir}/{name}") };
        let kind = entry.file_type()?;
        if kind.is_dir() {
            if name != ".git" {
                walk(&entry.path(), &relative, glob, found)?;
            }
        } else if kind.is_file() && glob_match(glob, &relative, false) {
            found.push(relative);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(root: &Path, relative: &str, text: &str) {
        let path = root.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn read(root: &Path, relative: &str) -> Option<String> {
        fs::read_to_string(root.join(relative)).ok()
    }

    #[test]
    fn a_literal_and_a_wildcard_glob_copy_regular_files() {
        let (source, dest) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        write(source.path(), ".env", "a");
        write(source.path(), "config/dev.local", "b");
        write(source.path(), "config/deep/x.local", "c");
        write(source.path(), "config/keep.yml", "d");
        write(source.path(), ".git/config.local", "secret");
        let report = copy_matching(source.path(), dest.path(), &[".env".into(), "config/*.local".into(), "**/*.local".into()]).unwrap();
        assert_eq!(read(dest.path(), ".env").as_deref(), Some("a"));
        assert_eq!(read(dest.path(), "config/dev.local").as_deref(), Some("b"));
        assert_eq!(read(dest.path(), "config/deep/x.local").as_deref(), Some("c"), "{:?}", report.lines);
        assert_eq!(read(dest.path(), "config/keep.yml"), None);
        assert_eq!(read(dest.path(), ".git/config.local"), None, ".git is never walked");
        assert_eq!(report.copied, 3);
    }

    #[test]
    fn a_file_the_checkout_has_is_not_overwritten() {
        let (source, dest) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        write(source.path(), ".env", "from main");
        write(dest.path(), ".env", "tracked");
        let report = copy_matching(source.path(), dest.path(), &[".env".into()]).unwrap();
        assert_eq!((read(dest.path(), ".env").as_deref(), report.copied), (Some("tracked"), 0));
        assert!(report.lines[0].contains("already has it"), "{:?}", report.lines);
    }

    #[test]
    fn a_glob_with_no_match_says_so() {
        let (source, dest) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let report = copy_matching(source.path(), dest.path(), &[".env".into(), "x/*.y".into()]).unwrap();
        assert_eq!(report.lines, ["no file matches .env", "no file matches x/*.y"]);
    }

    #[cfg(unix)]
    #[test]
    fn nothing_is_copied_through_a_symlink() {
        use std::os::unix::fs::symlink;
        let (source, dest, outside) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        write(source.path(), "link/secret.env", "s");
        symlink(outside.path(), dest.path().join("link")).unwrap();
        symlink(source.path().join(".env"), source.path().join("alias.env")).unwrap();
        write(source.path(), ".env", "e");
        let report = copy_matching(source.path(), dest.path(), &["link/secret.env".into(), "*.env".into()]).unwrap();
        assert!(!outside.path().join("secret.env").exists(), "a copy never lands outside the checkout: {:?}", report.lines);
        assert_eq!(read(dest.path(), ".env").as_deref(), Some("e"));
        assert_eq!(read(dest.path(), "alias.env"), None, "a symlink in the source is not copied");
    }
}
