//! A link in a checkout to its Drive project folder (`.hive` by default), so agents and skills
//! write Drive documents through a plain path in the repo.

use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkState {
    Created,
    /// The link already pointed at the folder; nothing changed.
    Kept,
    /// The link pointed elsewhere and `force` replaced it.
    Replaced,
}

impl Root {
    /// The absolute path of `project`'s folder, made first when it is missing. The bool says it was made.
    pub fn project_folder(&self, project: &str) -> Result<(PathBuf, bool), DriveError> {
        let made = !self.ensure_projects(&[project.to_owned()])?.is_empty();
        Ok((project.split('/').fold(self.path.clone(), |folder, part| folder.join(part)), made))
    }
}

/// Makes `dir/name` a link to the folder `target`. A link that already points there is kept. A link
/// to anywhere else is replaced only with `force`. Anything that is not a link (a folder, a file) is
/// never touched, even with `force`, because it may hold someone's work.
pub fn link_folder(dir: &Path, name: &str, target: &Path, force: bool) -> Result<LinkState, DriveError> {
    check_link_name(name)?;
    if !dir.is_dir() {
        return Err(DriveError::NotFound(format!("{} is not a folder", dir.display())));
    }
    let link = dir.join(name);
    let meta = match fs::symlink_metadata(&link) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            make_link(target, &link)?;
            return Ok(LinkState::Created);
        }
        Err(e) => return Err(io_error(&link, e)),
    };
    if !is_link(&meta) {
        let what = if meta.is_dir() { "a folder" } else { "a file" };
        return Err(DriveError::Conflict(format!("{} is {what}, not a link: move it away first, it is never replaced", link.display())));
    }
    let current = fs::read_link(&link).map_err(|e| io_error(&link, e))?;
    if same_folder(&dir.join(&current), target) {
        return Ok(LinkState::Kept);
    }
    if !force {
        return Err(DriveError::Conflict(format!("{} points to {}, not {}: force replaces it", link.display(), current.display(), target.display())));
    }
    remove_link(&link)?;
    make_link(target, &link)?;
    Ok(LinkState::Replaced)
}

fn check_link_name(name: &str) -> Result<(), DriveError> {
    if name.is_empty() || name == "." || name == ".." || name.contains(['/', '\\', '\0']) {
        return Err(DriveError::Invalid(format!("{name:?} is not a link name: give one plain name, such as .hive")));
    }
    Ok(())
}

/// A dangling link cannot be resolved, so compare the text then.
fn same_folder(a: &Path, b: &Path) -> bool {
    match (fs::canonicalize(a), fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

fn is_link(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::FileTypeExt;
        meta.file_type().is_symlink_dir() || meta.file_type().is_symlink()
    }
    #[cfg(not(windows))]
    {
        meta.file_type().is_symlink()
    }
}

#[cfg(unix)]
fn make_link(target: &Path, link: &Path) -> Result<(), DriveError> {
    std::os::unix::fs::symlink(target, link).map_err(|e| io_error(link, e))
}

/// Windows lets a user make a directory symlink only with Developer Mode on (or as an admin).
#[cfg(windows)]
fn make_link(target: &Path, link: &Path) -> Result<(), DriveError> {
    std::os::windows::fs::symlink_dir(target, link).map_err(|e| match e.raw_os_error() {
        Some(1314) => DriveError::Invalid(format!("cannot make the link {}: Windows needs Developer Mode on (Settings > System > For developers) to make a folder symlink", link.display())),
        _ => io_error(link, e),
    })
}

#[cfg(unix)]
fn remove_link(link: &Path) -> Result<(), DriveError> {
    fs::remove_file(link).map_err(|e| io_error(link, e))
}

/// A directory symlink on Windows is removed as a directory; removing it never touches its target.
#[cfg(windows)]
fn remove_link(link: &Path) -> Result<(), DriveError> {
    fs::remove_dir(link).or_else(|_| fs::remove_file(link)).map_err(|e| io_error(link, e))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn setup() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let checkout = dir.path().join("checkout");
        let target = dir.path().join("vault/acme/app");
        fs::create_dir_all(&checkout).unwrap();
        fs::create_dir_all(&target).unwrap();
        (dir, checkout, target)
    }

    #[test]
    fn a_fresh_checkout_gets_the_link_and_a_second_run_keeps_it() {
        let (_dir, checkout, target) = setup();
        assert_eq!(link_folder(&checkout, ".hive", &target, false).unwrap(), LinkState::Created);
        assert_eq!(fs::read_link(checkout.join(".hive")).unwrap(), target);
        fs::write(target.join("plan.md"), "# Plan\n").unwrap();
        assert!(checkout.join(".hive/plan.md").is_file());
        assert_eq!(link_folder(&checkout, ".hive", &target, false).unwrap(), LinkState::Kept);
        assert_eq!(link_folder(&checkout, ".hive", &target, true).unwrap(), LinkState::Kept, "force changes nothing when the link is right");
    }

    #[test]
    fn a_relative_link_to_the_same_folder_is_kept() {
        let (dir, checkout, target) = setup();
        std::os::unix::fs::symlink("../vault/acme/app", checkout.join(".hive")).unwrap();
        assert_eq!(link_folder(&checkout, ".hive", &target, false).unwrap(), LinkState::Kept);
        drop(dir);
    }

    #[test]
    fn a_link_elsewhere_is_replaced_only_with_force() {
        let (dir, checkout, target) = setup();
        let other = dir.path().join("other");
        fs::create_dir_all(&other).unwrap();
        fs::write(other.join("keep.md"), "x").unwrap();
        std::os::unix::fs::symlink(&other, checkout.join(".hive")).unwrap();

        let refused = link_folder(&checkout, ".hive", &target, false).unwrap_err();
        assert!(matches!(refused, DriveError::Conflict(_)), "{refused}");
        assert!(refused.to_string().contains("points to"), "{refused}");
        assert_eq!(fs::read_link(checkout.join(".hive")).unwrap(), other, "a refusal changes nothing");

        assert_eq!(link_folder(&checkout, ".hive", &target, true).unwrap(), LinkState::Replaced);
        assert_eq!(fs::read_link(checkout.join(".hive")).unwrap(), target);
        assert!(other.join("keep.md").is_file(), "the old target's files stay");
    }

    #[test]
    fn a_dangling_link_elsewhere_needs_force_too() {
        let (dir, checkout, target) = setup();
        std::os::unix::fs::symlink(dir.path().join("gone"), checkout.join(".hive")).unwrap();
        assert!(matches!(link_folder(&checkout, ".hive", &target, false), Err(DriveError::Conflict(_))));
        assert_eq!(link_folder(&checkout, ".hive", &target, true).unwrap(), LinkState::Replaced);
    }

    #[test]
    fn a_regular_folder_or_file_is_never_replaced() {
        let (_dir, checkout, target) = setup();
        fs::create_dir_all(checkout.join(".hive/plans")).unwrap();
        fs::write(checkout.join(".hive/plans/a.md"), "mine").unwrap();
        for force in [false, true] {
            let refused = link_folder(&checkout, ".hive", &target, force).unwrap_err();
            assert!(matches!(refused, DriveError::Conflict(_)) && refused.to_string().contains("is a folder, not a link"), "{refused}");
        }
        assert!(checkout.join(".hive/plans/a.md").is_file());

        fs::write(checkout.join("notes"), "mine").unwrap();
        let refused = link_folder(&checkout, "notes", &target, true).unwrap_err();
        assert!(refused.to_string().contains("is a file, not a link"), "{refused}");
    }

    #[test]
    fn the_name_is_one_plain_name_and_the_checkout_must_exist() {
        let (dir, checkout, target) = setup();
        for name in ["", ".", "..", "a/b", "../x", "a\\b"] {
            assert!(matches!(link_folder(&checkout, name, &target, false), Err(DriveError::Invalid(_))), "{name:?}");
        }
        assert!(matches!(link_folder(&dir.path().join("none"), ".hive", &target, false), Err(DriveError::NotFound(_))));
        assert_eq!(link_folder(&checkout, "docs", &target, false).unwrap(), LinkState::Created, "another name works");
    }

    #[test]
    fn project_folder_makes_a_missing_project_once() {
        let dir = tempfile::tempdir().unwrap();
        let root = Root::new(dir.path());
        let (path, made) = root.project_folder("acme/app").unwrap();
        assert_eq!((path.clone(), made), (dir.path().join("acme/app"), true));
        assert!(path.is_dir());
        assert!(!root.project_folder("acme/app").unwrap().1);
        assert!(matches!(root.project_folder("acme"), Err(DriveError::Invalid(_))));
        assert!(matches!(root.project_folder("../x/y"), Err(DriveError::Invalid(_))));
    }
}
