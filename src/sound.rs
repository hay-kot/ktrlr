//! The notification sound: one chosen sound for every alert, or Ktrlr's two
//! bundled ones (blocked vs done) by default. A custom file is a copy in
//! `<app home>/sounds/`, so it survives the original moving.

use std::path::{Path, PathBuf};
#[cfg(not(windows))]
use std::process::Stdio;
use std::sync::Mutex;
#[cfg(not(windows))]
use std::time::{Duration, Instant};

use crate::settings::Sounds;

const DONE: &[u8] = include_bytes!("../assets/sounds/done.mp3");
const BLOCKED: &[u8] = include_bytes!("../assets/sounds/request.mp3");

/// What `sound.set` accepts: afplay plays all of them on macOS, ffplay and mpv on Linux do too
/// (paplay and pw-play only the first three, mpg123 only mp3), Windows plays wav and mp3.
/// A file the machine cannot play falls back to the bundled sound and says why in Settings.
pub const EXTENSIONS: &[&str] = &["wav", "aiff", "aif", "mp3", "m4a", "caf"];

/// The folder inside the app home that holds the chosen file.
const FOLDER: &str = "sounds";

/// Players that decode MP3, tried in order (never bare `aplay`: it plays MP3 bytes as noise).
#[cfg(not(windows))]
const PLAYERS: &[(&str, &[&str])] = &[
    #[cfg(target_os = "macos")]
    ("afplay", &[]),
    ("paplay", &[]),
    ("pw-play", &[]),
    ("ffplay", &["-nodisp", "-autoexit", "-loglevel", "quiet"]),
    ("mpg123", &["-q"]),
    ("mpv", &["--no-video", "--really-quiet"]),
];
#[cfg(not(windows))]
const PLAYER_LIMIT: Duration = Duration::from_secs(15);

/// Which bundled sound Default plays.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Alert {
    Blocked,
    Done,
}

/// What to play for one alert.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Plan {
    Silent,
    Bundled,
    Custom(PathBuf),
    /// The chosen file is unusable: the bundled sound plays, and this says why.
    Fallback(String),
}

/// Why the last custom sound did not play, for Settings. Playback runs off the UI thread, so a
/// player failure lands here and the settings frame reads it by polling `problem()`.
static PROBLEM: Mutex<Option<String>> = Mutex::new(None);

/// The reason the chosen file is not in use, or None. A missing file shows without a play.
pub fn problem() -> Option<String> {
    let sounds = crate::settings::get().sounds.clone();
    if !sounds.enabled || sounds.file.is_none() {
        return None;
    }
    if let Plan::Fallback(reason) = plan(&sounds, &crate::mods::app_dir(), Path::exists) {
        return Some(reason);
    }
    PROBLEM.lock().ok().and_then(|p| p.clone())
}

fn set_problem(reason: Option<String>) {
    if let Ok(mut slot) = PROBLEM.lock() {
        *slot = reason;
    }
}

/// The choice, without touching the disk (`exists` stands in for it).
pub fn plan(sounds: &Sounds, dir: &Path, exists: impl Fn(&Path) -> bool) -> Plan {
    if !sounds.enabled {
        return Plan::Silent;
    }
    let Some(file) = sounds.file.as_deref().filter(|f| !f.is_empty()) else {
        return Plan::Bundled;
    };
    let path = if Path::new(file).is_absolute() {
        PathBuf::from(file)
    } else {
        dir.join(file)
    };
    if exists(&path) {
        Plan::Custom(path)
    } else {
        Plan::Fallback(format!(
            "{} is missing. Playing Ktrlr's sound.",
            name_of(file)
        ))
    }
}

pub fn name_of(file: &str) -> String {
    Path::new(file)
        .file_name()
        .map_or_else(|| file.to_owned(), |n| n.to_string_lossy().into_owned())
}

/// Plays the sound for an alert, if sounds are on. Off the UI thread.
pub fn play(alert: Alert) {
    if std::env::var_os("KTRLR_APP_NO_SOUND").is_some() {
        return;
    }
    // Settings are local to the UI thread; resolve them before handing playback off.
    let plan = plan(
        &crate::settings::get().sounds,
        &crate::mods::app_dir(),
        Path::exists,
    );
    std::thread::spawn(move || perform(plan, alert));
}

/// For mods: "done" or "blocked" play what the person chose for notifications; anything else
/// is a sound file (absolute, or relative to the app home), played as it is.
pub fn play_named(sound: &str) {
    match sound {
        "done" => play(Alert::Done),
        "blocked" => play(Alert::Blocked),
        file if std::env::var_os("KTRLR_APP_NO_SOUND").is_none() => {
            let path = if Path::new(file).is_absolute() {
                PathBuf::from(file)
            } else {
                crate::mods::app_dir().join(file)
            };
            std::thread::spawn(move || {
                if let Err(e) = play_file(&path) {
                    tracing::warn!("sound {}: {e}", path.display());
                }
            });
        }
        _ => {}
    }
}

fn perform(plan: Plan, alert: Alert) {
    let (custom, reason) = match plan {
        Plan::Silent => return,
        Plan::Bundled => (None, None),
        Plan::Custom(path) => (Some(path), None),
        Plan::Fallback(reason) => (None, Some(reason)),
    };
    if let Some(path) = custom {
        match play_file(&path) {
            Ok(()) => return set_problem(None),
            Err(e) => {
                tracing::warn!("sound {}: {e}", path.display());
                set_problem(Some(format!(
                    "{} would not play. Playing Ktrlr's sound.",
                    name_of(&path.to_string_lossy())
                )));
            }
        }
    } else {
        set_problem(reason);
    }
    if let Err(e) = bundled(alert).and_then(|p| play_file(&p)) {
        tracing::warn!("sound {alert:?}: {e}");
    }
}

/// Copies `source` into `<dir>/sounds/` and returns the setting's value (`sounds/<name>`).
/// An older copy of the same name is replaced; the previously chosen copy goes when it
/// is a different file inside the folder.
pub fn adopt(source: &Path, dir: &Path, previous: Option<&str>) -> Result<String, String> {
    let name = source
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| format!("{} is not a file", source.display()))?;
    let extension = source
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    if !EXTENSIONS.contains(&extension.as_str()) {
        return Err(format!(
            "{name}: a sound must be a {} file",
            EXTENSIONS
                .iter()
                .map(|e| format!(".{e}"))
                .collect::<Vec<_>>()
                .join(" ")
        ));
    }
    if !source.is_file() {
        return Err(format!("{}: no such file", source.display()));
    }
    let folder = dir.join(FOLDER);
    std::fs::create_dir_all(&folder)
        .map_err(|e| format!("cannot make {}: {e}", folder.display()))?;
    let target = folder.join(name);
    // Choosing the copy again must not truncate it by copying it onto itself.
    let same = std::fs::canonicalize(source)
        .ok()
        .zip(std::fs::canonicalize(&target).ok())
        .is_some_and(|(a, b)| a == b);
    if !same {
        std::fs::copy(source, &target).map_err(|e| format!("cannot copy {name}: {e}"))?;
    }
    let chosen = format!("{FOLDER}/{name}");
    if previous != Some(chosen.as_str()) {
        discard(dir, previous);
    }
    set_problem(None);
    Ok(chosen)
}

/// Deletes a chosen copy, only when it is a plain file name inside `<dir>/sounds/`.
pub fn discard(dir: &Path, file: Option<&str>) {
    let Some(name) = file.and_then(|f| f.strip_prefix("sounds/")) else {
        return;
    };
    if name.is_empty() || name.contains(['/', '\\']) || name == ".." {
        return;
    }
    let _ = std::fs::remove_file(dir.join(FOLDER).join(name));
    set_problem(None);
}

/// The bundled sound, written once to a temp file players can open.
fn bundled(alert: Alert) -> Result<PathBuf, String> {
    let (name, bytes) = if alert == Alert::Done {
        ("done", DONE)
    } else {
        ("blocked", BLOCKED)
    };
    let path = std::env::temp_dir().join(format!("ktrlr-{}-{name}.mp3", std::process::id()));
    if !path.exists() {
        std::fs::write(&path, bytes)
            .map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    }
    Ok(path)
}

/// Windows plays MP3 itself (MCI): no player to find.
#[cfg(windows)]
fn play_file(path: &Path) -> Result<(), String> {
    use std::sync::atomic::{AtomicU32, Ordering};
    use windows_sys::Win32::Media::Multimedia::mciSendStringW;
    static NEXT: AtomicU32 = AtomicU32::new(0);
    // Its own alias, so two sounds can overlap.
    let alias = format!("ktrlr{}", NEXT.fetch_add(1, Ordering::Relaxed));
    let mci = |cmd: String| {
        let wide: Vec<u16> = cmd.encode_utf16().chain([0]).collect();
        match unsafe {
            mciSendStringW(wide.as_ptr(), std::ptr::null_mut(), 0, std::ptr::null_mut())
        } {
            0 => Ok(()),
            code => Err(format!("MCI error {code}")),
        }
    };
    mci(format!(
        "open \"{}\" type mpegvideo alias {alias}",
        path.display()
    ))?;
    let played = mci(format!("play {alias} wait"));
    let _ = mci(format!("close {alias}"));
    played
}

#[cfg(not(windows))]
fn play_file(path: &Path) -> Result<(), String> {
    let mut errors = Vec::new();
    for (program, args) in PLAYERS {
        match run(program, args, path) {
            Ok(()) => return Ok(()),
            Err(e) => errors.push(format!("{program}: {e}")),
        }
    }
    Err(format!("no player could play it ({})", errors.join("; ")))
}

#[cfg(not(windows))]
fn run(program: &str, args: &[&str], path: &Path) -> Result<(), String> {
    let mut child = crate::spawn::command(program)
        .args(args)
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| e.to_string())?;
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(()),
            Ok(Some(status)) => return Err(format!("exited with {status}")),
            Ok(None) if start.elapsed() > PLAYER_LIMIT => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("took too long".into());
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(25)),
            Err(e) => return Err(e.to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("ktrlr-sound-test-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn chosen(file: Option<&str>, enabled: bool) -> Sounds {
        Sounds {
            enabled,
            file: file.map(str::to_owned),
        }
    }

    #[test]
    fn plan_follows_the_setting_and_falls_back_for_a_missing_file() {
        let dir = Path::new("/app");
        assert_eq!(plan(&chosen(None, true), dir, |_| true), Plan::Bundled);
        assert_eq!(
            plan(&chosen(Some("sounds/a.wav"), false), dir, |_| true),
            Plan::Silent,
            "None wins over a file"
        );
        assert_eq!(
            plan(&chosen(Some("sounds/a.wav"), true), dir, |_| true),
            Plan::Custom(dir.join("sounds/a.wav"))
        );
        assert_eq!(
            plan(&chosen(Some("/abs/b.mp3"), true), dir, |_| true),
            Plan::Custom(PathBuf::from("/abs/b.mp3"))
        );
        assert_eq!(plan(&chosen(Some(""), true), dir, |_| false), Plan::Bundled);
        match plan(&chosen(Some("sounds/a.wav"), true), dir, |_| false) {
            Plan::Fallback(reason) => assert!(
                reason.contains("a.wav") && reason.contains("missing"),
                "{reason}"
            ),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn adopt_copies_into_the_sounds_folder_and_replaces_the_previous_copy() {
        let home = scratch("adopt-home");
        let elsewhere = scratch("adopt-source");
        let first = elsewhere.join("ping.WAV");
        let second = elsewhere.join("pong.mp3");
        std::fs::write(&first, b"one").unwrap();
        std::fs::write(&second, b"two").unwrap();

        assert_eq!(adopt(&first, &home, None).unwrap(), "sounds/ping.WAV");
        assert_eq!(std::fs::read(home.join("sounds/ping.WAV")).unwrap(), b"one");
        std::fs::write(&first, b"newer").unwrap();
        assert_eq!(
            adopt(&first, &home, Some("sounds/ping.WAV")).unwrap(),
            "sounds/ping.WAV"
        );
        assert_eq!(
            std::fs::read(home.join("sounds/ping.WAV")).unwrap(),
            b"newer",
            "the same name is replaced and kept"
        );
        assert_eq!(
            adopt(
                &home.join("sounds/ping.WAV"),
                &home,
                Some("sounds/ping.WAV")
            )
            .unwrap(),
            "sounds/ping.WAV"
        );
        assert_eq!(
            std::fs::read(home.join("sounds/ping.WAV")).unwrap(),
            b"newer",
            "choosing the copy again does not empty it"
        );

        assert_eq!(
            adopt(&second, &home, Some("sounds/ping.WAV")).unwrap(),
            "sounds/pong.mp3"
        );
        assert!(
            !home.join("sounds/ping.WAV").exists(),
            "the previous copy is removed"
        );
        assert!(first.exists(), "the original is never touched");
        discard(&home, Some("sounds/pong.mp3"));
        assert!(!home.join("sounds/pong.mp3").exists());
    }

    #[test]
    fn adopt_refuses_a_bad_extension_and_a_missing_file() {
        let home = scratch("refuse-home");
        let elsewhere = scratch("refuse-source");
        let text = elsewhere.join("notes.txt");
        std::fs::write(&text, b"x").unwrap();
        let error = adopt(&text, &home, None).unwrap_err();
        assert!(
            error.contains("notes.txt") && error.contains(".wav"),
            "{error}"
        );
        let error = adopt(&elsewhere.join("gone.wav"), &home, None).unwrap_err();
        assert!(error.contains("no such file"), "{error}");
        assert!(
            !home.join("sounds").exists(),
            "nothing is made for a refused file"
        );
    }

    #[test]
    fn discard_only_deletes_plain_names_inside_the_sounds_folder() {
        let home = scratch("discard-home");
        std::fs::create_dir_all(home.join("sounds")).unwrap();
        std::fs::write(home.join("settings.json"), b"{}").unwrap();
        std::fs::write(home.join("sounds/keep.wav"), b"x").unwrap();
        for risky in [
            "settings.json",
            "sounds/../settings.json",
            "/abs/keep.wav",
            "sounds/",
            "sounds/..",
            "sounds/a/b.wav",
        ] {
            discard(&home, Some(risky));
        }
        assert!(home.join("settings.json").exists() && home.join("sounds/keep.wav").exists());
    }
}
