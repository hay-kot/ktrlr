//! Routing and pasting paths without treating another machine's files as local.

use ktrlr_shell::DraggedPaths;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

fn validate_paths(paths: impl IntoIterator<Item = impl AsRef<str>>) -> Result<(), &'static str> {
    let mut any = false;
    for path in paths {
        any = true;
        let path = path.as_ref();
        // Even inside shell quotes, a newline becomes Enter in an unbracketed paste.
        if path.is_empty() || path.chars().any(char::is_control) {
            return Err("Paths containing control characters cannot be pasted safely");
        }
    }
    if any {
        Ok(())
    } else {
        Err("No files were dropped")
    }
}

pub(super) fn same_machine(paths: &DraggedPaths, target: &str) -> Result<bool, &'static str> {
    validate_paths(&paths.paths)?;
    match paths.on.as_deref() {
        None => Ok(false),
        Some(source) if target.split_once('/').map(|(machine, _)| machine) == Some(source) => {
            Ok(true)
        }
        Some(_) => Err(
            "Drop these files into a terminal on their own machine. Copying from another machine is not supported yet.",
        ),
    }
}

pub(super) fn validate_upload(paths: &[PathBuf]) -> Result<(), &'static str> {
    validate_paths(paths.iter().map(|p| p.to_string_lossy()))
}

/// A local folder packed for `hc put` as one tar file named exactly like the folder. Core keeps
/// the name and makes it free there, also against a directory (`proj` -> `proj-2`), so the folder
/// [`UNPACK`] makes under that name never merges into an earlier drop. Drop the result with
/// [`discard_pack`].
pub(super) fn pack_folder(folder: &Path) -> Result<PathBuf, String> {
    static PACKS: AtomicU64 = AtomicU64::new(0);
    let name = folder.file_name().ok_or("the folder has no name")?;
    let dir = std::env::temp_dir().join("ktrlr-drops").join(format!(
        "{}-{}",
        std::process::id(),
        PACKS.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let pack = dir.join(name);
    // `-C folder .` keeps the folder's name out of the entries; COPYFILE_DISABLE keeps macOS tar from adding `._` files.
    let packed = Command::new("tar")
        .env("COPYFILE_DISABLE", "1")
        .arg("-cf")
        .arg(&pack)
        .arg("-C")
        .arg(folder)
        .arg(".")
        .output();
    match packed {
        Ok(out) if out.status.success() => Ok(pack),
        failed => {
            discard_pack(&pack);
            Err(match failed {
                Ok(out) => format!(
                    "tar could not pack it: {}",
                    String::from_utf8_lossy(&out.stderr).trim()
                ),
                Err(e) => format!("cannot run tar: {e}"),
            })
        }
    }
}

pub(super) fn discard_pack(pack: &Path) {
    if let Some(dir) = pack.parent() {
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// Run by `sh` on the terminal's machine with the path `hc put` gave the pack as `$1`: makes it a
/// folder of that name. A failed unpack leaves nothing behind.
const UNPACK: &str = r#"set -e
mv -- "$1" "$1.tar"
trap 'rm -f -- "$1.tar"' EXIT
mkdir -- "$1"
tar -xf "$1.tar" -C "$1" || { rm -rf -- "$1"; exit 1; }"#;

/// `hc exec` argv that unpacks the pack `hc put` landed at `landed` on `machine`.
pub(super) fn unpack_args(machine: &str, landed: &str) -> Vec<String> {
    [
        "exec", "--json", "--on", machine, "--", "sh", "-c", UNPACK, "sh", landed,
    ]
    .map(str::to_owned)
    .to_vec()
}

/// `hc exec --json`'s answer: ok when the program exited 0, else what it or hc said.
pub(super) fn exec_answer(stdout: &[u8], stderr: &[u8]) -> Result<(), String> {
    use base64::Engine;
    let reply: serde_json::Value = serde_json::from_slice(stdout).unwrap_or_default();
    if reply["code"] == 0 {
        return Ok(());
    }
    let said = reply["stderr"]
        .as_str()
        .and_then(|b| base64::engine::general_purpose::STANDARD.decode(b).ok())
        .map(|b| String::from_utf8_lossy(&b).trim().to_owned())
        .unwrap_or_default();
    let hc_said = String::from_utf8_lossy(stderr).trim().to_owned();
    Err(match (said.is_empty(), hc_said.is_empty()) {
        (false, _) => format!("unpacking it there failed: {said}"),
        (true, false) => hc_said,
        (true, true) => "unpacking it there failed".to_owned(),
    })
}

/// Paths as the destination shell reads them, with a trailing space, never Enter.
pub(super) fn quote_paths(
    paths: impl IntoIterator<Item = String>,
    target: &str,
    local_windows: bool,
) -> Result<String, &'static str> {
    let paths: Vec<_> = paths.into_iter().collect();
    validate_paths(&paths)?;
    // Remote Files and file transfers currently target Unix machines, even from Windows.
    let windows = local_windows && !target.contains('/');
    let quote = |p: String| {
        if p.chars().all(|c| {
            c.is_ascii_alphanumeric() || "/._-+=:@%~".contains(c) || (!windows && c == ',')
        }) {
            return p;
        }
        if windows {
            format!("'{}'", p.replace('\'', "''"))
        } else {
            format!("'{}'", p.replace('\'', "'\\''"))
        }
    };
    let mut out = paths.into_iter().map(quote).collect::<Vec<_>>().join(" ");
    out.push(' ');
    Ok(out)
}

pub(super) fn unavailable(body: &str) {
    crate::mods::request(crate::mods::Request::OpenOverlay {
        id: crate::mods::new_overlay_id(),
        spec: serde_json::json!({"kind":"toast", "notification":{"title":"File drop unavailable", "body":body, "level":"info"}}),
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths(on: Option<&str>) -> DraggedPaths {
        DraggedPaths {
            paths: vec![
                "/work/中文 O'Brien/notes.txt".into(),
                "/work/a folder".into(),
            ],
            on: on.map(str::to_owned),
        }
    }

    #[test]
    fn local_sources_keep_existing_local_or_upload_handling() {
        assert_eq!(same_machine(&paths(None), "t1"), Ok(false));
        assert_eq!(same_machine(&paths(None), "remote/t1"), Ok(false));
    }

    #[test]
    fn remote_paths_are_pasted_only_on_their_source_machine() {
        assert_eq!(same_machine(&paths(Some("remote")), "remote/t1"), Ok(true));
        for target in ["t1", "another/t1", "remote-copy/t1"] {
            assert!(
                same_machine(&paths(Some("remote")), target).is_err(),
                "{target}"
            );
        }
    }

    #[test]
    fn dropped_paths_are_typed_as_the_shell_reads_them() {
        let q = |v: &[&str]| quote_paths(v.iter().map(|s| s.to_string()), "t1", false).unwrap();
        assert_eq!(q(&["/tmp/shot.png"]), "/tmp/shot.png ");
        assert_eq!(q(&["/tmp/my shot.png", "/a/b"]), "'/tmp/my shot.png' /a/b ");
        assert_eq!(q(&["/tmp/it's.png"]), "'/tmp/it'\\''s.png' ");
        assert_eq!(q(&["/tmp/a,b.txt"]), "/tmp/a,b.txt ");
    }

    #[test]
    fn remote_paths_use_posix_quoting_from_either_viewer() {
        for local_windows in [false, true] {
            assert_eq!(
                quote_paths(
                    vec!["/remote/O'Brien.png".into()],
                    "remote/t1",
                    local_windows
                )
                .unwrap(),
                "'/remote/O'\\''Brien.png' ",
            );
        }
    }

    #[test]
    fn powershell_paths_quote_apostrophes_and_commas() {
        let q = |p: &str| quote_paths(vec![p.into()], "t1", true).unwrap();
        assert_eq!(q("C:/Project/O'Brien.png"), "'C:/Project/O''Brien.png' ");
        assert_eq!(q("C:/Project/a,b.txt"), "'C:/Project/a,b.txt' ");
        assert_eq!(q("C:/Project/notes.txt"), "C:/Project/notes.txt ");
        assert_eq!(q("C:\\Project\\a,b.txt"), "'C:\\Project\\a,b.txt' ");
    }

    #[test]
    fn path_pastes_quote_special_names_without_enter_in_either_paste_mode() {
        let files = paths(None);
        for local_windows in [false, true] {
            for target in ["t1", "remote/t1"] {
                let text = quote_paths(files.paths.clone(), target, local_windows).unwrap();
                let apostrophe = if local_windows && target == "t1" {
                    "''"
                } else {
                    "'\\''"
                };
                assert_eq!(
                    text,
                    format!("'/work/中文 O{apostrophe}Brien/notes.txt' '/work/a folder' ")
                );
                let mut vt = crate::vt::Vt::new(80, 24);
                for bracketed in [false, true] {
                    if bracketed {
                        vt.write(b"\x1b[?2004h");
                    }
                    let bytes = vt.paste_bytes(&text);
                    assert!(!bytes.contains(&b'\r') && !bytes.contains(&b'\n'));
                    let expected = if bracketed {
                        format!("\x1b[200~{text}\x1b[201~").into_bytes()
                    } else {
                        text.as_bytes().to_vec()
                    };
                    assert_eq!(bytes, expected);
                }
            }
        }
    }

    #[test]
    fn control_characters_are_rejected_at_the_shared_paste_boundary() {
        for path in [
            "/work/a\nb",
            "/work/a\rb",
            "/work/\x1b[201~",
            "/work/\tfile",
            "/work/\x7ffile",
            "",
        ] {
            let files = DraggedPaths {
                paths: vec![path.into()],
                on: None,
            };
            assert!(same_machine(&files, "t1").is_err(), "{path:?}");
            assert!(validate_upload(&[PathBuf::from(path)]).is_err(), "{path:?}");
            for target in ["t1", "remote/t1"] {
                for local_windows in [false, true] {
                    assert!(
                        quote_paths(files.paths.clone(), target, local_windows).is_err(),
                        "{path:?}"
                    );
                    assert!(
                        quote_paths(
                            vec!["/work/safe.txt".into(), path.into()],
                            target,
                            local_windows
                        )
                        .is_err(),
                        "{path:?}"
                    );
                }
            }
        }
        assert!(
            same_machine(
                &DraggedPaths {
                    paths: vec![],
                    on: None
                },
                "t1"
            )
            .is_err()
        );
        assert!(quote_paths(vec![], "t1", false).is_err());
        assert!(validate_upload(&[]).is_err());
    }

    #[test]
    fn a_folder_packs_under_its_own_name_and_unpacks_into_a_folder_of_the_landed_name() {
        struct Scratch(PathBuf);
        impl Drop for Scratch {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = Scratch(
            std::env::temp_dir().join(format!("ktrlr-paths-{}-{stamp}", std::process::id())),
        );
        let folder = root.0.join("O'Brien 中文");
        std::fs::create_dir_all(folder.join("sub")).unwrap();
        std::fs::write(folder.join("sub/a.txt"), "test").unwrap();
        std::fs::write(folder.join(".hidden"), "h").unwrap();
        assert!(validate_upload(&[folder.clone()]).is_ok());

        let pack = pack_folder(&folder).unwrap();
        assert_eq!(
            pack.file_name(),
            folder.file_name(),
            "the pack keeps the folder's name for hc put"
        );
        let landed = root.0.join("landed");
        std::fs::copy(&pack, &landed).unwrap();
        discard_pack(&pack);
        assert!(!pack.exists());

        #[cfg(unix)]
        {
            let args = unpack_args("box", &landed.to_string_lossy());
            assert_eq!(&args[..5], ["exec", "--json", "--on", "box", "--"]);
            let unpacked = Command::new(&args[5]).args(&args[6..]).status().unwrap();
            assert!(unpacked.success());
            assert_eq!(
                std::fs::read_to_string(landed.join("sub/a.txt")).unwrap(),
                "test"
            );
            assert_eq!(
                std::fs::read_to_string(landed.join(".hidden")).unwrap(),
                "h"
            );
            assert!(
                !root.0.join("landed.tar").exists(),
                "the pack is gone once unpacked"
            );

            let broken = root.0.join("broken");
            std::fs::write(&broken, "not a tar").unwrap();
            let args = unpack_args("box", &broken.to_string_lossy());
            assert!(
                !Command::new(&args[5])
                    .args(&args[6..])
                    .status()
                    .unwrap()
                    .success()
            );
            assert!(
                !broken.exists() && !root.0.join("broken.tar").exists(),
                "a failed unpack leaves nothing"
            );
        }
        // Local and same-machine remote folder paths still paste as paths.
        assert!(
            quote_paths(
                vec![folder.to_string_lossy().into_owned()],
                "t1",
                cfg!(windows)
            )
            .is_ok()
        );
        assert!(quote_paths(vec!["/remote/a folder".into()], "remote/t1", true).is_ok());
    }

    #[test]
    fn exec_answer_says_why_an_unpack_failed() {
        assert_eq!(
            exec_answer(br#"{"code":0,"stdout":"","stderr":""}"#, b""),
            Ok(())
        );
        // "tar: bad\n"
        let failed = exec_answer(br#"{"code":1,"stdout":"","stderr":"dGFyOiBiYWQK"}"#, b"");
        assert_eq!(
            failed,
            Err("unpacking it there failed: tar: bad".to_owned())
        );
        assert_eq!(
            exec_answer(b"", b"error: no machine box"),
            Err("error: no machine box".to_owned())
        );
    }
}
