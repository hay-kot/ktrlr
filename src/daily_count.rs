//! The daily active count (t-c8v1udtj, `.hive/design-docs/2026-12-10-ktrlr-daily-active-users.md`).
//!
//! An installed release sends one `App active` event per UTC day to the ktrlr.app Plausible site.
//! It carries version, OS, architecture and channel, and nothing else: no install id, so the
//! day's event count is the day's active installs only because this module sends at most once per
//! day, keeping the last day it sent in `<app home>/daily-count.json`.
//!
//! On by default (opt-out). `updates.daily_count: false` in settings.json turns it off, read at
//! every tick so a change applies without a restart. `DO_NOT_TRACK`, `KTRLR_DAILY_COUNT=0` and a
//! set `CI` turn it off for one run. Builds from source never send: the same gate as updates.
//!
//! It never waits on anything the app needs: its own thread, one short request, and a failure
//! only means the next tick tries again. A day that never gets through is lost.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde_json::{Value, json};

/// Off until the ktrlr.app site has its goal and the docs, welcome line and Settings switch say
/// what is sent (t-psczg0ev turns it on). Releases go out several times a day, so a sender that
/// landed on would send before any of that shipped.
const SENDING: bool = false;

const ENDPOINT: &str = "https://analytics.hay-kot.dev/api/event";
const EVERY: Duration = Duration::from_secs(60 * 60);

/// What one day's event says. A new key here is a change to what ktrlr sends: the docs say
/// exactly these, and `the_event_carries_only_the_documented_fields` pins them.
fn event(channel: &str) -> Value {
    json!({
        "domain": "ktrlr.app",
        "name": "App active",
        "url": "app://ktrlr/active",
        "interactive": false,
        "props": {
            "version": env!("CARGO_PKG_VERSION"),
            "os": std::env::consts::OS,
            "arch": std::env::consts::ARCH,
            "channel": channel,
        },
    })
}

/// Why this run sends nothing, or None when it may send.
fn off_reason(setting_on: bool, env: impl Fn(&str) -> Option<String>) -> Option<&'static str> {
    let set = |key: &str| env(key).is_some_and(|value| !value.is_empty());
    if !setting_on {
        Some("settings.json updates.daily_count is false")
    } else if set("DO_NOT_TRACK") && env("DO_NOT_TRACK").as_deref() != Some("0") {
        Some("DO_NOT_TRACK is set")
    } else if env("KTRLR_DAILY_COUNT").as_deref() == Some("0") {
        Some("KTRLR_DAILY_COUNT=0")
    } else if set("CI") {
        Some("CI is set")
    } else {
        None
    }
}

/// `YYYY-MM-DD` in UTC.
fn utc_day(unix_seconds: i64) -> String {
    let (y, m, d) = crate::ui::time::civil_from_days(unix_seconds.div_euclid(86_400));
    format!("{y:04}-{m:02}-{d:02}")
}

fn state_path() -> PathBuf {
    crate::mods::app_dir().join("daily-count.json")
}

fn last_sent(state: &Path) -> Option<String> {
    let text = std::fs::read_to_string(state).ok()?;
    serde_json::from_str::<Value>(&text).ok()?.get("day")?.as_str().map(str::to_owned)
}

#[derive(Debug, PartialEq)]
enum Tick {
    Off,
    AlreadySent,
    Sent,
    Failed(String),
}

/// One look: send today's event unless it is off or already went.
fn tick(state: &Path, today: &str, sending: bool, off: Option<&str>, send: impl FnOnce(&Value) -> Result<(), String>, channel: &str) -> Tick {
    if !sending || off.is_some() {
        return Tick::Off;
    }
    if last_sent(state).as_deref() == Some(today) {
        return Tick::AlreadySent;
    }
    match send(&event(channel)) {
        Ok(()) => {
            // A failed write sends the day again on the next tick: one extra count, not a lost one.
            if let Err(e) = std::fs::write(state, json!({ "day": today }).to_string()) {
                tracing::warn!("daily count: cannot write {}: {e}", state.display());
            }
            Tick::Sent
        }
        Err(e) => Tick::Failed(e),
    }
}

fn post(event: &Value) -> Result<(), String> {
    let out = crate::spawn::command(crate::update::system("curl"))
        .args(["-sS", "--max-time", "30", "-w", "\n%{http_code}", "-X", "POST"])
        .args(["-H", "Content-Type: application/json", "-A", concat!("ktrlr/", env!("CARGO_PKG_VERSION")), "--data", &event.to_string(), ENDPOINT])
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("curl: {e}"))?;
    let text = String::from_utf8_lossy(&out.stdout);
    let code = text.rsplit_once('\n').map_or(text.as_ref(), |(_, code)| code).trim().to_owned();
    if out.status.success() && code.starts_with('2') { Ok(()) } else { Err(format!("HTTP {code}: {}", String::from_utf8_lossy(&out.stderr).trim())) }
}

/// For Settings > Updates: whether this build sends at all, and the environment switch that
/// turned it off for this run, if any. The settings.json key is the page's own to read.
pub fn status() -> Value {
    json!({
        "sends": SENDING && crate::update::checks_app().is_some(),
        "off": off_reason(true, |key| std::env::var(key).ok()),
    })
}

/// Starts the hourly look on an installed release. A source build, or a run with the count off
/// for good, starts nothing.
pub fn start() {
    if !SENDING || crate::update::checks_app().is_none() {
        return;
    }
    std::thread::Builder::new()
        .name("daily-count".into())
        .spawn(|| {
            std::thread::sleep(Duration::from_secs(20));
            loop {
                let setting = crate::settings::load_person().map(|person| person.updates.daily_count()).unwrap_or(true);
                let off = off_reason(setting, |key| std::env::var(key).ok());
                let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
                let channel = crate::update::picked_channel();
                match tick(&state_path(), &utc_day(now), SENDING, off, post, channel.as_str()) {
                    Tick::Failed(e) => tracing::warn!("daily count: {e}"),
                    Tick::Sent => tracing::info!("daily count: sent"),
                    Tick::Off | Tick::AlreadySent => {}
                }
                std::thread::sleep(EVERY);
            }
        })
        .ok();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    /// A state file of its own per test, so parallel tests never share one.
    fn state(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ktrlr-daily-count-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("daily-count.json")
    }

    fn env<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |key| pairs.iter().find(|(k, _)| *k == key).map(|(_, v)| (*v).to_owned())
    }

    #[test]
    fn the_sender_stays_off_until_t_psczg0ev_turns_it_on() {
        assert!(!SENDING, "turning it on is t-psczg0ev, after the Plausible goal, the docs and the Settings switch");
    }

    #[test]
    fn the_event_carries_only_the_documented_fields() {
        let event = event("dev");
        let keys = |value: &Value| {
            let mut keys = value.as_object().unwrap().keys().cloned().collect::<Vec<_>>();
            keys.sort();
            keys
        };
        assert_eq!(keys(&event), ["domain", "interactive", "name", "props", "url"]);
        assert_eq!(keys(&event["props"]), ["arch", "channel", "os", "version"]);
        assert_eq!((event["domain"].as_str(), event["name"].as_str(), event["url"].as_str()), (Some("ktrlr.app"), Some("App active"), Some("app://ktrlr/active")));
        assert_eq!(event["interactive"], Value::Bool(false));
        assert_eq!(event["props"]["channel"], "dev");
        assert_eq!(event["props"]["version"], env!("CARGO_PKG_VERSION"));
    }

    #[test]
    fn each_off_switch_stops_it_and_nothing_else_does() {
        for (setting, pairs, off) in [
            (true, &[][..], false),
            (false, &[][..], true),
            (true, &[("DO_NOT_TRACK", "1")][..], true),
            (true, &[("DO_NOT_TRACK", "0")][..], false),
            (true, &[("DO_NOT_TRACK", "")][..], false),
            (true, &[("KTRLR_DAILY_COUNT", "0")][..], true),
            (true, &[("KTRLR_DAILY_COUNT", "1")][..], false),
            (true, &[("CI", "true")][..], true),
            (true, &[("CI", "")][..], false),
        ] {
            assert_eq!(off_reason(setting, env(pairs)).is_some(), off, "setting {setting}, env {pairs:?}");
        }
    }

    #[test]
    fn an_unset_setting_means_on() {
        let person: crate::settings::Person = serde_json::from_str("{}").unwrap();
        assert!(person.updates.daily_count());
        let person: crate::settings::Person = serde_json::from_str(r#"{"updates": {"daily_count": false}}"#).unwrap();
        assert!(!person.updates.daily_count());
    }

    #[test]
    fn utc_days_turn_at_midnight() {
        assert_eq!(utc_day(0), "1970-01-01");
        assert_eq!(utc_day(1_765_411_199), "2025-12-10");
        assert_eq!(utc_day(1_765_411_200), "2025-12-11");
    }

    #[test]
    fn it_sends_once_a_day_across_restarts_and_again_the_next_day() {
        let state = state("once");
        let sends = Cell::new(0);
        let send = |_: &Value| {
            sends.set(sends.get() + 1);
            Ok(())
        };

        assert_eq!(tick(&state, "2026-12-10", true, None, send, "dev"), Tick::Sent);
        // A restart reads the same file: the day already went.
        assert_eq!(tick(&state, "2026-12-10", true, None, send, "dev"), Tick::AlreadySent);
        assert_eq!(tick(&state, "2026-12-11", true, None, send, "dev"), Tick::Sent);
        assert_eq!(tick(&state, "2026-12-11", true, None, send, "dev"), Tick::AlreadySent);
        assert_eq!(sends.get(), 2);
    }

    #[test]
    fn a_failed_send_tries_again_that_day_and_the_day_is_lost_after_midnight() {
        let state = state("failed");
        let sent = std::cell::RefCell::new(Vec::new());
        let fail = |_: &Value| Err("offline".to_owned());
        let succeed = |event: &Value| {
            sent.borrow_mut().push(event.clone());
            Ok(())
        };

        assert_eq!(tick(&state, "2026-12-10", true, None, fail, "dev"), Tick::Failed("offline".into()));
        assert_eq!(tick(&state, "2026-12-10", true, None, fail, "dev"), Tick::Failed("offline".into()));
        assert_eq!(last_sent(&state), None, "a failure records nothing");
        assert_eq!(tick(&state, "2026-12-11", true, None, succeed, "dev"), Tick::Sent);
        assert_eq!(sent.borrow().len(), 1, "the 10th is never sent late");
        assert_eq!(last_sent(&state).as_deref(), Some("2026-12-11"));
    }

    #[test]
    fn nothing_is_sent_while_off() {
        let state = state("off");
        let never = |_: &Value| -> Result<(), String> { panic!("sent while off") };

        assert_eq!(tick(&state, "2026-12-10", false, None, never, "dev"), Tick::Off);
        assert_eq!(tick(&state, "2026-12-10", true, Some("CI is set"), never, "dev"), Tick::Off);
        assert!(!state.exists());
    }
}
