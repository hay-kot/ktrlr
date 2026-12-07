//! Embeds the default mods (defaults/mods/**), the program icons
//! (defaults/icons/*) and the frame's mods (defaults/frame/**) so Ktrlr can
//! install them.
//!
//! Worktrees may share one target dir, and with it this script and its output.
//! So nothing here names this checkout: paths are relative to the package and
//! the generated code includes files through the compiling crate's
//! `CARGO_MANIFEST_DIR`.

use std::path::Path;

fn walk(dir: &Path, base: &Path, root: &Path, out: &mut Vec<String>) {
    let mut entries: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .collect();
    entries.sort();
    for p in entries {
        if p.is_dir() {
            walk(&p, base, root, out);
        } else {
            let path = p
                .strip_prefix(base)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            println!("cargo:rerun-if-changed={path}");
            let rel = p
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            out.push(format!(
                "    ({rel:?}, include_bytes!(concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/{path}\"))),"
            ));
        }
    }
}

fn embed(base: &Path, folder: &str, name: &str, file: &str) {
    println!("cargo:rerun-if-changed={folder}");
    let mut lines = Vec::new();
    let root = base.join(folder);
    walk(&root, base, &root, &mut lines);
    let code = format!(
        "pub const {name}: &[(&str, &[u8])] = &[\n{}\n];\n",
        lines.join("\n")
    );
    std::fs::write(
        Path::new(&std::env::var("OUT_DIR").unwrap()).join(file),
        code,
    )
    .unwrap();
}

/// The socket of the daemon that started this session's shell, when one answers there. That daemon sits
/// at the default paths (`Paths::from_lookup` in crates/ktrlr-proto/src/paths.rs, with no home of its own):
/// a build run by scripts/capture has a scratch `KTRLR_APP_HOME`, whose daemon never heard of the session.
/// Any `ktrl` op starts a daemon when none answers, and a build must never do that, so it asks only a live one.
fn session_daemon() -> Option<std::path::PathBuf> {
    let var = |key: &str| {
        std::env::var_os(key)
            .filter(|v| !v.is_empty())
            .map(std::path::PathBuf::from)
    };
    let home = std::env::home_dir()?;
    let run_dir = var("XDG_RUNTIME_DIR")
        .map(|runtime| runtime.join("ktrlr"))
        .unwrap_or_else(|| {
            var("XDG_DATA_HOME")
                .unwrap_or_else(|| home.join(".local/share"))
                .join("ktrlr")
                .join("run")
        });
    let socket = run_dir.join("daemon.sock");
    #[cfg(unix)]
    return std::os::unix::net::UnixStream::connect(&socket)
        .ok()
        .map(|_| socket);
    #[cfg(not(unix))]
    None
}

/// `ktrl` pinned to the daemon at `socket`, with no scratch home in its way.
fn output_with(
    program: &str,
    args: &[&str],
    dir: &Path,
    secs: u64,
    socket: &Path,
) -> Option<String> {
    let mut command = std::process::Command::new(program);
    command
        .args(args)
        .current_dir(dir)
        .env_remove("KTRLR_APP_HOME")
        .env_remove("KTRLR_DATA_HOME")
        .env("KTRLR_SOCKET", socket);
    run(&mut command, secs)
}

/// A command's trimmed stdout, or None when it fails or runs past `secs`: a build never waits on a
/// stuck daemon or git.
fn run(command: &mut std::process::Command, secs: u64) -> Option<String> {
    use std::process::Stdio;
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(secs);
    loop {
        match child.try_wait().ok()? {
            Some(status) if status.success() => break,
            Some(_) => return None,
            None if std::time::Instant::now() > deadline => {
                let _ = child.kill();
                return None;
            }
            None => std::thread::sleep(std::time::Duration::from_millis(20)),
        }
    }
    let mut text = String::new();
    std::io::Read::read_to_string(&mut child.stdout.take()?, &mut text).ok()?;
    Some(text.trim().to_owned()).filter(|s| !s.is_empty())
}

/// Names the build for `build_info`: a release build (`scripts/package` sets `KTRLR_APP_RELEASE`) names
/// nothing; a dev build gets the session that built it and the short commit, so a dev window says
/// whose work it shows (t-tbho00ml).
fn stamp(base: &Path) {
    for key in ["KTRLR_APP_RELEASE", "KTRLR_SESSION", "KTRLR_BUILD_SESSION"] {
        println!("cargo:rerun-if-env-changed={key}");
    }
    if std::env::var_os("KTRLR_APP_RELEASE").is_some() {
        return;
    }
    if let Some(head) = Head::read(base) {
        for file in &head.watch {
            println!("cargo:rerun-if-changed={}", file.display());
        }
        if let Some(commit) = head.commit {
            println!(
                "cargo:rustc-env=KTRLR_BUILD_COMMIT={}",
                &commit[..commit.len().min(8)]
            );
        }
    }
    let session = std::env::var("KTRLR_BUILD_SESSION")
        .ok()
        .filter(|s| !s.is_empty())
        .or_else(|| {
            let id = std::env::var("KTRLR_SESSION").ok()?;
            let id = id.rsplit('/').next()?.to_owned();
            let shown = session_daemon().and_then(|socket| {
                output_with("ktrl", &["session", "show", &id], base, 3, &socket)
            });
            let name = shown.and_then(|json| {
                let at = json.find("\"name\"")?;
                let rest = json[at + 6..]
                    .trim_start()
                    .strip_prefix(':')?
                    .trim_start()
                    .strip_prefix('"')?;
                Some(rest[..rest.find('"')?].to_owned())
            });
            Some(name.filter(|n| !n.is_empty()).unwrap_or(id))
        });
    if let Some(session) = session {
        println!("cargo:rustc-env=KTRLR_BUILD_SESSION={session}");
    }
}

/// The checkout's commit and the files that move when it does, read from `.git` itself. Asking git
/// with a deadline lost the watch list whenever a loaded machine made git slow, and the chip then kept
/// an old commit until some other watched file changed.
struct Head {
    commit: Option<String>,
    watch: Vec<std::path::PathBuf>,
}

impl Head {
    fn read(base: &Path) -> Option<Head> {
        let dot_git = base
            .ancestors()
            .map(|dir| dir.join(".git"))
            .find(|p| p.exists())?;
        // A linked worktree's `.git` is a file that names its git dir; its refs live in the common dir.
        let git_dir = if dot_git.is_file() {
            let line = std::fs::read_to_string(&dot_git).ok()?;
            let named = Path::new(line.trim().strip_prefix("gitdir:")?.trim()).to_path_buf();
            if named.is_absolute() {
                named
            } else {
                dot_git.parent()?.join(named)
            }
        } else {
            dot_git
        };
        let common = std::fs::read_to_string(git_dir.join("commondir"))
            .ok()
            .map(|c| git_dir.join(c.trim()))
            .unwrap_or_else(|| git_dir.clone());
        let head = std::fs::read_to_string(git_dir.join("HEAD")).ok()?;
        // A commit moves HEAD's ref, not HEAD itself, while a checkout stays on its branch; a missing
        // loose ref (packed) makes cargo rerun every build, which is only slower.
        let mut watch = vec![git_dir.join("HEAD"), common.join("packed-refs")];
        let commit = match head.trim().strip_prefix("ref:") {
            Some(name) => {
                let name = name.trim();
                watch.push(common.join(name));
                std::fs::read_to_string(common.join(name))
                    .ok()
                    .map(|c| c.trim().to_owned())
                    .or_else(|| {
                        let packed = std::fs::read_to_string(common.join("packed-refs")).ok()?;
                        packed.lines().find_map(|l| {
                            l.split_once(' ')
                                .filter(|(_, r)| *r == name)
                                .map(|(sha, _)| sha.to_owned())
                        })
                    })
            }
            None => Some(head.trim().to_owned()),
        };
        Some(Head {
            commit: commit.filter(|c| c.len() >= 7 && c.bytes().all(|b| b.is_ascii_hexdigit())),
            watch,
        })
    }
}

fn main() {
    let base = std::path::PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    stamp(&base);
    embed(&base, "defaults/mods", "DEFAULT_MODS", "default_mods.rs");
    embed(&base, "defaults/icons", "DEFAULT_ICONS", "default_icons.rs");
    embed(&base, "defaults/ui-icons", "UI_ICONS", "ui_icons.rs");
    embed(&base, "defaults/frame", "FRAME_MODS", "frame_mods.rs");

    // Windows takes the window, taskbar and Start menu icon from the program file.
    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        println!("cargo:rerun-if-changed=assets/icons/ktrlr.ico");
        winresource::WindowsResource::new()
            .set_icon("assets/icons/ktrlr.ico")
            .compile()
            .expect("cannot embed the icon");
    }
}
