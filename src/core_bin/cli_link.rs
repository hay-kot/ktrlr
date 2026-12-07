//! The DMG has no installer to put the app's CLIs on PATH: `ktrlr` and the
//! `ktrl` the bundle carries beside it.

use std::io;
use std::path::Path;

/// `exe` is the program `name` inside some Ktrlr.app.
fn in_ktrlr_bundle(exe: &Path, name: &str) -> bool {
    exe.ends_with(Path::new("Ktrlr.app/Contents/MacOS").join(name))
}

fn ktrlr_bundle(exe: &Path) -> bool {
    exe.is_absolute() && in_ktrlr_bundle(exe, "Ktrlr")
}

fn installed_bundle(exe: &Path) -> bool {
    ktrlr_bundle(exe)
        && !exe.starts_with("/Volumes")
        && !exe
            .components()
            .any(|c| c.as_os_str() == "AppTranslocation" || c.as_os_str() == "target")
}

pub(super) fn ensure(home: &Path, exe: &Path) -> io::Result<()> {
    if !installed_bundle(exe) {
        return Ok(());
    }
    let bin = home.join(".local/bin");
    link(&bin.join("ktrlr"), exe, "Ktrlr")?;
    let ktrl = exe.with_file_name("ktrl");
    if ktrl.is_file() {
        link(&bin.join("ktrl"), &ktrl, "ktrl")?;
    }
    Ok(())
}

/// Points `link` at `target`, replacing only a link into another Ktrlr
/// bundle: a file or a link elsewhere is the person's own.
fn link(link: &Path, target: &Path, name: &str) -> io::Result<()> {
    match std::fs::symlink_metadata(link) {
        Ok(meta) if meta.file_type().is_symlink() => {
            let current = std::fs::read_link(link)?;
            if current == target {
                return Ok(());
            }
            let resolved = if current.is_absolute() {
                current
            } else {
                link.parent().unwrap().join(current)
            };
            if !in_ktrlr_bundle(&resolved, name) {
                return Ok(());
            }
            std::fs::remove_file(link)?;
        }
        Ok(_) => return Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    std::fs::create_dir_all(link.parent().unwrap())?;
    std::os::unix::fs::symlink(target, link)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn repairs_only_our_cli_link() {
        let home = std::env::temp_dir().join(format!("ktrlr-cli-link-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let exe = home.join("Applications/Ktrlr.app/Contents/MacOS/Ktrlr");
        let link = home.join(".local/bin/ktrlr");
        ensure(&home, &exe).unwrap();
        assert_eq!(std::fs::read_link(&link).unwrap(), exe);
        // Running it again leaves the same link alone.
        ensure(&home, &exe).unwrap();
        assert_eq!(std::fs::read_link(&link).unwrap(), exe);

        for old in [
            home.join("old/Ktrlr.app/Contents/MacOS/Ktrlr"),
            "../../Applications/Ktrlr.app/Contents/MacOS/Ktrlr".into(),
            "/Volumes/Ktrlr/Ktrlr.app/Contents/MacOS/Ktrlr".into(),
            "/private/var/folders/AppTranslocation/old/d/Ktrlr.app/Contents/MacOS/Ktrlr".into(),
        ] {
            std::fs::remove_file(&link).unwrap();
            symlink(old, &link).unwrap();
            ensure(&home, &exe).unwrap();
            assert_eq!(std::fs::read_link(&link).unwrap(), exe);
        }
        let old = home.join("previous/Ktrlr.app/Contents/MacOS/Ktrlr");
        std::fs::create_dir_all(old.parent().unwrap()).unwrap();
        std::fs::write(&old, "previous executable").unwrap();
        std::fs::remove_file(&link).unwrap();
        symlink(&old, &link).unwrap();
        ensure(&home, &exe).unwrap();
        assert_eq!(std::fs::read_link(&link).unwrap(), exe);
        assert_eq!(
            std::fs::read_to_string(&old).unwrap(),
            "previous executable"
        );

        std::fs::remove_file(&link).unwrap();
        std::fs::write(&link, "personal CLI").unwrap();
        ensure(&home, &exe).unwrap();
        assert_eq!(std::fs::read_to_string(&link).unwrap(), "personal CLI");
        std::fs::remove_file(&link).unwrap();
        let foreign = home.join("other-app");
        symlink(&foreign, &link).unwrap();
        ensure(&home, &exe).unwrap();
        assert_eq!(std::fs::read_link(&link).unwrap(), foreign);
        std::fs::remove_file(&link).unwrap();

        for skipped in [
            "/Volumes/Ktrlr/Ktrlr.app/Contents/MacOS/Ktrlr",
            "/private/var/folders/AppTranslocation/random/d/Ktrlr.app/Contents/MacOS/Ktrlr",
            "/work/target/debug/Ktrlr.app/Contents/MacOS/Ktrlr",
            "/work/target/debug/ktrlr",
            "/Applications/Other.app/Contents/MacOS/Ktrlr",
        ] {
            ensure(&home, Path::new(skipped)).unwrap();
            assert!(link.symlink_metadata().is_err(), "{skipped}");
        }
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn links_the_bundled_ktrl_when_the_bundle_has_one() {
        let home = std::env::temp_dir().join(format!("ktrlr-ktrl-link-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let exe = home.join("Applications/Ktrlr.app/Contents/MacOS/Ktrlr");
        let link = home.join(".local/bin/ktrl");
        std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
        ensure(&home, &exe).unwrap();
        assert!(
            link.symlink_metadata().is_err(),
            "no ktrl in the bundle, no link"
        );

        let ktrl = exe.with_file_name("ktrl");
        std::fs::write(&ktrl, "ktrl").unwrap();
        ensure(&home, &exe).unwrap();
        assert_eq!(std::fs::read_link(&link).unwrap(), ktrl);

        std::fs::remove_file(&link).unwrap();
        symlink("/old/Ktrlr.app/Contents/MacOS/ktrl", &link).unwrap();
        ensure(&home, &exe).unwrap();
        assert_eq!(
            std::fs::read_link(&link).unwrap(),
            ktrl,
            "an older bundle's link moves"
        );

        std::fs::remove_file(&link).unwrap();
        symlink(home.join("src/target/release/ktrl"), &link).unwrap();
        ensure(&home, &exe).unwrap();
        assert_eq!(
            std::fs::read_link(&link).unwrap(),
            home.join("src/target/release/ktrl"),
            "a build from source stays"
        );
        std::fs::remove_dir_all(home).unwrap();
    }
}
