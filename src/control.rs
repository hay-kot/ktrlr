//! `ktrlr do <command> [--arg value ... | json]`, `ktrlr ls`, `ktrlr commands`
//! and `ktrlr status`: drive a running window from a shell (agents, tests)
//! over `$KTRLR_APP_HOME/ktrlr.sock`, one JSON line each way.

use crate::mods::{self, Request};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
#[cfg(unix)]
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::time::Duration;
#[cfg(windows)]
use uds_windows::{UnixListener, UnixStream};

fn socket() -> PathBuf {
    mods::app_dir().join("ktrlr.sock")
}

#[cfg(unix)]
fn make_private(path: &std::path::Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
}

// Windows has no modes; the socket inherits the profile folder's ACL.
#[cfg(windows)]
fn make_private(_path: &std::path::Path) -> std::io::Result<()> {
    Ok(())
}

/// Serves the socket for this window. A live socket means another window owns this home.
pub fn listen(tx: async_channel::Sender<Request>) {
    let path = socket();
    if UnixStream::connect(&path).is_ok() {
        tracing::warn!("another Ktrlr is serving {}; `ktrlr do` goes there", path.display());
        return;
    }
    let _ = std::fs::remove_file(&path);
    let listener = match UnixListener::bind(&path) {
        Ok(l) => l,
        Err(e) => return tracing::warn!("cannot serve {}: {e}", path.display()),
    };
    // The socket drives the whole window; connecting needs write permission, so 0600 keeps other users out whatever the umask.
    if let Err(e) = make_private(&path) {
        tracing::warn!("cannot make {} private: {e}", path.display());
    }
    let _ = std::thread::Builder::new().name("ktrlr-control".into()).spawn(move || {
        for stream in listener.incoming().flatten() {
            let tx = tx.clone();
            std::thread::spawn(move || serve(stream, tx));
        }
    });
}

fn serve(stream: UnixStream, tx: async_channel::Sender<Request>) {
    let mut line = String::new();
    if BufReader::new(&stream).read_line(&mut line).is_err() {
        return;
    }
    let reply = match serde_json::from_str::<Value>(&line) {
        Ok(cmd) => {
            let name = request_name(&cmd);
            let command = cmd.get("do").and_then(Value::as_str);
            let starts = command.is_some_and(crate::commands::starts_terminals);
            let timeout = answer_timeout(&cmd);
            if name == "app.theme"
                && let Some(theme) = cmd.pointer("/args/name").and_then(Value::as_str)
            {
                crate::settings::learn_theme(theme);
            }
            let (reply_tx, reply_rx) = std::sync::mpsc::channel();
            let _ = tx.send_blocking(Request::Control { cmd, reply: reply_tx });
            match reply_rx.recv_timeout(timeout) {
                Ok(reply) => {
                    // A failed command is warned where it ran (`run_as`); a refusal here is the caller's to read.
                    if let Some(error) = reply.get("error").and_then(Value::as_str) {
                        tracing::debug!(command = %name, "ktrlr do failed: {}", ktrlr_proto::log::redact(error));
                    }
                    reply
                }
                Err(_) => {
                    tracing::warn!(command = %name, timeout_s = timeout.as_secs(), "ktrlr do: the window did not answer");
                    json!({ "error": if starts { "no answer after 30 s. The terminal may still start and then shows by itself: look before you ask again" } else { "the window did not answer" } })
                }
            }
        }
        Err(e) => {
            tracing::warn!("ktrlr do: bad request: {}", ktrlr_proto::log::redact(&e.to_string()));
            json!({ "error": format!("bad request: {e}") })
        }
    };
    let _ = (&stream).write_all(format!("{reply}\n").as_bytes());
}

/// How long the window gets to answer. A caller that is told too early that nothing answered asks again, and then both run.
fn answer_timeout(cmd: &Value) -> Duration {
    let command = cmd.get("do").and_then(Value::as_str);
    let waits = |name: &str| crate::commands::starts_terminals(name) || crate::commands::replies_later(name) || crate::commands::waits_for_diff_read(name);
    Duration::from_secs(if cmd.get("shot").is_some() || command.is_some_and(waits) { 30 } else { 5 })
}

/// What a control request asks for, for its log line: the command of a `do`, else its first key (`shot`, `dialog`, ...).
fn request_name(cmd: &Value) -> String {
    cmd.get("do").and_then(Value::as_str).map(str::to_owned).or_else(|| cmd.as_object().and_then(|o| o.keys().next().cloned())).unwrap_or_default()
}

/// One Ktrlr per home: a second launch brings the running window to the
/// front and quits. True when one is running (even one too busy to answer:
/// a second window would ring every alert twice).
pub fn raise_running() -> bool {
    raise_running_at(&socket(), None)
}

/// `raise_running` for a launch with a ktrlr link (Linux hands one over as an argument): the running window
/// opens it as it comes to the front.
pub fn open_link_in_running(link: &str) -> bool {
    raise_running_at(&socket(), Some(link))
}

fn raise_running_at(path: &std::path::Path, link: Option<&str>) -> bool {
    let Ok(mut stream) = UnixStream::connect(path) else { return false };
    let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
    let mut cmd = json!({ "raise": true });
    if let Some(link) = link {
        cmd["link"] = json!(link);
    }
    if stream.write_all(format!("{cmd}\n").as_bytes()).is_ok() {
        let _ = BufReader::new(&stream).read_line(&mut String::new());
    }
    true
}

/// The client side; returns the process exit code.
pub fn client(args: &[String]) -> i32 {
    if args.first().is_some_and(|v| v == "record") {
        return crate::record::main(&args[1..]);
    }
    if args == ["commands"] {
        println!("{}", serde_json::to_string_pretty(&crate::commands::listing()).unwrap());
        return 0;
    }
    let cmd = match args {
        [verb, rest @ ..] if verb == "shot" && rest.len() <= 1 => {
            let path = PathBuf::from(rest.first().map(String::as_str).unwrap_or("ktrlr-shot.png"));
            let path = match std::path::absolute(path) {
                Ok(path) => path,
                Err(e) => return fail(&format!("cannot resolve screenshot path: {e}")),
            };
            if path.extension().is_none_or(|ext| !ext.eq_ignore_ascii_case("png")) {
                return fail("screenshot path must end in .png");
            }
            json!({ "shot": path })
        }
        [verb] if verb == "status" => json!({ "status": true }),
        [verb] if verb == "ls" => json!({ "ls": true }),
        [verb, command, rest @ ..] if verb == "do" => match parse_args(rest) {
            Ok(a) => json!({ "do": command, "args": a }),
            Err(e) => return fail(&e),
        },
        _ => return fail("usage: ktrlr ls | ktrlr commands | ktrlr status | ktrlr shot [file.png] | ktrlr record <seconds> [file.mp4] [--fps n] | ktrlr do <command> [--arg value ... | json]"),
    };
    let reply = match request(&cmd) {
        Ok(reply) => reply,
        Err(e) => return fail(&e.to_string()),
    };
    if args.first().is_some_and(|v| v == "shot") {
        if let Some(error) = reply.get("error") {
            return fail(error.as_str().unwrap_or("screenshot failed"));
        }
        let Some(path) = reply.get("path").and_then(Value::as_str) else {
            return fail("the window returned no screenshot path");
        };
        println!("{path}");
    } else {
        println!("{}", serde_json::to_string_pretty(&reply).unwrap_or_default());
    }
    if reply.get("error").is_some() { 1 } else { 0 }
}

#[derive(Debug)]
pub enum RequestError {
    NoWindow(String),
    HungUp,
}

impl std::fmt::Display for RequestError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoWindow(e) => write!(f, "no Ktrlr window at {}: {e}", socket().display()),
            Self::HungUp => f.write_str("the window hung up"),
        }
    }
}

/// One round trip with the window on `$KTRLR_APP_HOME/ktrlr.sock`. The reply
/// may itself carry an `error`.
pub fn request(cmd: &Value) -> Result<Value, RequestError> {
    let mut stream = UnixStream::connect(socket()).map_err(|e| RequestError::NoWindow(e.to_string()))?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(35)));
    let mut line = String::new();
    if stream.write_all(format!("{cmd}\n").as_bytes()).is_err() || BufReader::new(&stream).read_line(&mut line).is_err() {
        return Err(RequestError::HungUp);
    }
    Ok(serde_json::from_str(&line).unwrap_or(Value::Null))
}

/// `--name api --argv '["pi"]'` (values that parse as JSON are JSON), or one JSON object.
fn parse_args(rest: &[String]) -> Result<Value, String> {
    match rest {
        [] => Ok(Value::Null),
        [raw] if raw.trim_start().starts_with('{') => serde_json::from_str(raw).map_err(|e| format!("args are not JSON: {e}")),
        _ => {
            let mut out = serde_json::Map::new();
            let mut it = rest.iter();
            while let Some(flag) = it.next() {
                let key = flag.strip_prefix("--").ok_or_else(|| format!("expected --<arg>, got {flag:?}"))?;
                let value = it.next().ok_or_else(|| format!("--{key} needs a value"))?;
                let v = serde_json::from_str::<Value>(value).ok().filter(|v| !v.is_string()).unwrap_or_else(|| Value::String(value.clone()));
                out.insert(key.to_owned(), v);
            }
            Ok(Value::Object(out))
        }
    }
}

/// How often a window that draws while hidden checks for updates to draw.
pub const HIDDEN_DRAW_INTERVAL: std::time::Duration = std::time::Duration::from_millis(100);

/// Whether this app draws its updates while its window is covered. A covered macOS window gets no frames, so without
/// it a shot or a recording of the scratch capture app shows each async update (a loaded image, a daemon reply) only
/// after later shots force draws. `scripts/capture` sets it; an installed app never does, as drawing for nobody
/// costs power.
pub fn draws_while_hidden() -> bool {
    std::env::var_os("KTRLR_DRAW_WHILE_HIDDEN").is_some()
}

/// `scripts/bench.py` runs beside a person at work: its window must not take the keyboard from them.
pub fn opens_inactive() -> bool {
    std::env::var_os("KTRLR_OPEN_INACTIVE").is_some()
}

/// Encode before opening the destination: GPU errors must not truncate a good shot.
pub fn save_shot<C: gpui::AppContext>(window: gpui::AnyWindowHandle, cx: &mut C, path: &std::path::Path) -> anyhow::Result<()> {
    let image = window.render_current_to_image(cx)?;
    let mut bytes = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut bytes, image.width(), image.height());
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_source_srgb(png::SrgbRenderingIntent::Perceptual);
        encoder.write_header()?.write_image_data(image.as_raw())?;
    }
    let (temporary, mut file) = shot_temporary(path)?;
    let result = (|| -> anyhow::Result<()> {
        file.write_all(&bytes)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&temporary, path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    result
}

/// A new file beside `path`, so publishing it is a rename on one filesystem. A killed app leaves its file behind and
/// pids come back, and two shots can run at once: a random part keeps the names apart, and a taken name is drawn again.
fn shot_temporary(path: &std::path::Path) -> std::io::Result<(std::path::PathBuf, std::fs::File)> {
    use std::hash::{BuildHasher, Hasher};
    let mut last = None;
    for attempt in 0..8u64 {
        let mut nonce = std::collections::hash_map::RandomState::new().build_hasher();
        nonce.write_u64(attempt);
        let temporary = path.with_file_name(format!(".ktrlr-shot-{}-{:016x}.png", std::process::id(), nonce.finish()));
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&temporary) {
            Ok(file) => return Ok((temporary, file)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => last = Some(e),
            Err(e) => return Err(e),
        }
    }
    Err(last.unwrap_or_else(|| std::io::Error::other("no free name for the shot")))
}

/// Whether a control call takes a person's path, which opens the dialogs and confirms a click opens. Recordings use it,
/// so it is off unless the app starts with `KTRLR_CONTROL_AS_PERSON`. A call that asks for it in an app started
/// without the variable is refused: running it as an agent's call would skip the confirm, and a delete would delete.
pub fn person_call(cmd: &Value) -> Result<bool, String> {
    person_call_when(cmd, std::env::var_os("KTRLR_CONTROL_AS_PERSON").is_some())
}

fn person_call_when(cmd: &Value, enabled: bool) -> Result<bool, String> {
    match cmd.get("person").and_then(Value::as_bool) {
        Some(true) if !enabled => Err("\"person\": true needs the app started with KTRLR_CONTROL_AS_PERSON=1; this one was not, so nothing ran".to_owned()),
        Some(true) => Ok(true),
        _ => Ok(false),
    }
}

pub fn fail(message: &str) -> i32 {
    eprintln!("ktrlr: {message}");
    2
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn a_shot_finds_a_free_temporary_beside_a_dead_apps_leftover_and_beside_another_shot() {
        let dir = crate::test_scratch("shot-temporary");
        let out = dir.join("shot.png");
        std::fs::write(dir.join(format!(".ktrlr-shot-{}.png", std::process::id())), "left by a killed app").unwrap();
        let (first, _a) = shot_temporary(&out).unwrap();
        let (second, _b) = shot_temporary(&out).unwrap();
        assert_ne!(first, second);
        assert_eq!(first.parent(), out.parent(), "beside the shot, so publishing it is a rename");
    }

    #[test]
    fn the_control_socket_is_private_whatever_the_umask_left() {
        use std::os::unix::fs::PermissionsExt;
        let dir = crate::test_scratch("ctl-mode");
        let path = dir.join("ktrlr.sock");
        let _ = std::fs::remove_file(&path);
        let _listener = UnixListener::bind(&path).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o777)).unwrap();
        make_private(&path).unwrap();
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
    }

    #[test]
    fn a_command_that_waits_for_a_diff_panes_first_read_gets_the_long_timeout() {
        let secs = |name: &str| answer_timeout(&json!({ "do": name })).as_secs();
        assert_eq!((secs("diff.comment"), secs("tab.new"), secs("drive.move")), (30, 30, 30));
        assert_eq!((secs("diff.target"), secs("diff.target:staged"), secs("tab.select")), (5, 5, 5), "these answer at once");
    }

    #[test]
    fn a_control_request_is_named_by_its_command_or_first_key() {
        assert_eq!(request_name(&json!({ "do": "pane.split", "args": { "dir": "right" } })), "pane.split");
        assert_eq!(request_name(&json!({ "shot": "/tmp/a.png" })), "shot");
        assert_eq!(request_name(&json!([])), "");
    }

    #[test]
    fn flag_values_that_parse_as_json_are_json() {
        let args: Vec<String> = ["--name", "eng-123", "--focus", "false", "--argv", r#"["claude"]"#].map(String::from).into();
        assert_eq!(parse_args(&args).unwrap(), json!({ "name": "eng-123", "focus": false, "argv": ["claude"] }));
    }

    #[test]
    fn a_person_call_is_refused_when_the_app_started_without_the_variable() {
        let person = json!({ "do": "drive.delete", "args": { "path": "a.md" }, "person": true });
        assert_eq!(person_call_when(&person, true), Ok(true));
        assert!(person_call_when(&person, false).unwrap_err().contains("KTRLR_CONTROL_AS_PERSON=1"));
        let agent = json!({ "do": "drive.delete", "args": { "path": "a.md" } });
        assert_eq!(person_call_when(&agent, true), Ok(false));
        assert_eq!(person_call_when(&agent, false), Ok(false));
    }

    #[test]
    fn a_second_launch_raises_the_running_window() {
        let dir = crate::test_scratch("raise");
        let path = dir.join("ktrlr.sock");
        // Nothing running: this launch opens its own window.
        assert!(!raise_running_at(&path, None));
        // One running: it gets asked to come to the front.
        let listener = UnixListener::bind(&path).unwrap();
        let asked = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut line = String::new();
            BufReader::new(&stream).read_line(&mut line).unwrap();
            (&stream).write_all(b"{\"ok\":true}\n").unwrap();
            serde_json::from_str::<Value>(&line).unwrap()
        });
        assert!(raise_running_at(&path, None));
        assert_eq!(asked.join().unwrap(), json!({ "raise": true }));
    }

    #[test]
    fn a_launch_with_a_link_hands_it_to_the_running_window() {
        let dir = crate::test_scratch("raise-link");
        let path = dir.join("ktrlr.sock");
        let link = "ktrlr://file/box/srv/notes/plan.md";
        assert!(!raise_running_at(&path, Some(link)), "nothing running: this launch opens the link itself");
        let listener = UnixListener::bind(&path).unwrap();
        let asked = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut line = String::new();
            BufReader::new(&stream).read_line(&mut line).unwrap();
            (&stream).write_all(b"{\"ok\":true}\n").unwrap();
            serde_json::from_str::<Value>(&line).unwrap()
        });
        assert!(raise_running_at(&path, Some(link)));
        assert_eq!(asked.join().unwrap(), json!({ "raise": true, "link": link }));
    }
}
