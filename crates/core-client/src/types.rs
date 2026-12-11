//! Typed records for terminals. Field names and optionality follow `hc schema`.
//! Nothing here knows which program runs in a terminal: status words, `kind`
//! and `msg` stay as the program sent them.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

pub type Labels = BTreeMap<String, String>;

/// What to start with `terminal.run`.
#[derive(Clone, Debug)]
pub struct RunSpec {
    pub argv: Vec<String>,
    pub cwd: Option<String>,
    pub labels: Labels,
    pub env: Labels,
    /// The machine to run on, by its name in `hc machine ls`.
    pub on: Option<String>,
    pub size: Option<(u16, u16)>,
    pub display: Value,
    pub keep: bool,
}

impl RunSpec {
    pub fn new(argv: Vec<String>) -> Self {
        let env = [("TERM", "xterm-256color"), ("COLORTERM", "truecolor"), ("TERM_PROGRAM", "ktrlr")];
        Self { argv, cwd: None, labels: Labels::new(), env: env.into_iter().map(|(k, v)| (k.to_owned(), v.to_owned())).collect(), on: None, size: None, display: Value::Null, keep: true }
    }

    pub(crate) fn params(&self) -> Value {
        let mut params = json!({
            "argv": self.argv, "cwd": self.cwd, "env": self.env, "labels": self.labels,
            "on": self.on, "keep": self.keep, "display": self.display,
        });
        // Released cores ignore unknown parameters, including when forwarding to another machine.
        if let Some((cols, rows)) = self.size {
            params["size"] = json!({"cols": cols, "rows": rows});
        }
        params
    }
}

/// One OSC 7501 record.
#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
pub struct Status {
    pub state: String,
    #[serde(default)]
    pub app: Option<String>,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub msg: Option<String>,
    #[serde(default)]
    pub progress: Option<u8>,
    #[serde(default)]
    pub title: Option<String>,
}

/// The OSC 7501 state words. An unknown word is `Other`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StatusState {
    Idle,
    Working,
    Blocked,
    Done,
    Error,
    Other(String),
}

impl Status {
    pub fn state(&self) -> StatusState {
        match self.state.as_str() {
            "idle" => StatusState::Idle,
            "working" => StatusState::Working,
            "blocked" => StatusState::Blocked,
            "done" => StatusState::Done,
            "error" => StatusState::Error,
            other => StatusState::Other(other.to_owned()),
        }
    }
}

/// A terminal record. Fields the schema does not require default; the rest
/// (`created_ms`, `cols`, `title`, ...) stay in `extra`.
#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
pub struct Terminal {
    pub address: String,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub cwd: String,
    #[serde(default)]
    pub argv: Vec<String>,
    #[serde(default)]
    pub labels: Labels,
    #[serde(default)]
    pub status: Option<Status>,
    #[serde(default)]
    pub records: BTreeMap<String, Status>,
    #[serde(default)]
    pub reported: bool,
    #[serde(default)]
    pub status_ms: Option<u64>,
    #[serde(default)]
    pub turn: u64,
    #[serde(default)]
    pub exit_code: Option<i32>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Terminal {
    /// Core leaves `state` out of some records (a `labels` event's own): those count as live.
    pub fn is_live(&self) -> bool {
        self.state.is_empty() || self.state == "live"
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct ReadResult {
    pub text: String,
    pub complete: bool,
    pub how: String,
    #[serde(default)]
    pub why: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct SendOptions {
    pub force: bool,
    /// `"idle"` or `"working"`: type only when the status is exactly this.
    #[serde(rename = "if", skip_serializing_if = "Option::is_none")]
    pub only_if: Option<String>,
    pub wait: bool,
    /// Seconds the core waits for the turn to end; 180 when unset.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timeout: Option<f64>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct SendResult {
    pub turn: u64,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub started: Option<bool>,
    #[serde(default)]
    pub wait: Option<Value>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct KeysResult {
    pub turn: u64,
    #[serde(default)]
    pub status: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_run_spec_goes_out_as_the_app_sent_it() {
        let mut spec = RunSpec::new(vec!["sh".into()]);
        spec.labels.insert("a".into(), "b".into());
        spec.display = json!({"cell": [9, 18]});
        assert_eq!(
            spec.params(),
            json!({
                "argv": ["sh"], "cwd": null, "labels": {"a": "b"}, "on": null, "keep": true,
                "env": {"TERM": "xterm-256color", "COLORTERM": "truecolor", "TERM_PROGRAM": "ktrlr"},
                "display": {"cell": [9, 18]},
            })
        );
        spec.size = Some((80, 24));
        spec.cwd = Some("/tmp".into());
        spec.on = Some("box".into());
        let params = spec.params();
        assert_eq!(params["size"], json!({"cols": 80, "rows": 24}));
        assert_eq!((&params["cwd"], &params["on"]), (&json!("/tmp"), &json!("box")));
    }

    #[test]
    fn send_options_use_the_wire_names_and_leave_out_unset_values() {
        assert_eq!(serde_json::to_value(SendOptions::default()).unwrap(), json!({"force": false, "wait": false}));
        let options = SendOptions { force: true, only_if: Some("idle".into()), wait: true, timeout: Some(2.5) };
        assert_eq!(serde_json::to_value(options).unwrap(), json!({"force": true, "if": "idle", "wait": true, "timeout": 2.5}));
    }

    #[test]
    fn every_status_word_maps_and_unknown_words_stay_raw() {
        let state = |word: &str| Status { state: word.into(), ..Default::default() }.state();
        assert_eq!(state("idle"), StatusState::Idle);
        assert_eq!(state("working"), StatusState::Working);
        assert_eq!(state("blocked"), StatusState::Blocked);
        assert_eq!(state("done"), StatusState::Done);
        assert_eq!(state("error"), StatusState::Error);
        assert_eq!(state("dreaming"), StatusState::Other("dreaming".into()));
    }

    #[test]
    fn a_terminal_needs_little_and_keeps_the_rest() {
        let terminal: Terminal = serde_json::from_value(json!({
            "address": "t1", "state": "live", "cwd": "/w", "argv": ["sh"], "labels": {"k": "v"},
            "status": {"state": "blocked", "kind": "permission", "msg": "m"},
            "created_ms": 5, "title": "x",
        }))
        .unwrap();
        assert_eq!(terminal.labels["k"], "v");
        assert_eq!(terminal.status.unwrap().kind.as_deref(), Some("permission"));
        assert_eq!(terminal.extra["created_ms"], 5);
        assert!(!terminal.reported);
        assert_eq!(terminal.turn, 0);
    }
}
