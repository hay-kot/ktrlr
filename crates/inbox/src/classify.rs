//! What a change of an item means: its lifecycle, whether it ended or came back, and whether it deserves an event.
//! The rules follow Hive's GitHub classifier. Everything here is a pure function of the stored item and the new observation.

use serde_json::{Value, json};

use crate::Observation;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lifecycle {
    Active,
    Terminal,
    Unknown,
}

impl Lifecycle {
    pub fn of(state: &str) -> Lifecycle {
        match state {
            "open" => Lifecycle::Active,
            "closed" | "merged" => Lifecycle::Terminal,
            _ => Lifecycle::Unknown,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Lifecycle::Active => "active",
            Lifecycle::Terminal => "terminal",
            Lifecycle::Unknown => "unknown",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transition {
    None,
    EnteredTerminal,
    LeftTerminal,
}

impl Transition {
    pub fn as_str(self) -> &'static str {
        match self {
            Transition::None => "none",
            Transition::EnteredTerminal => "entered-terminal",
            Transition::LeftTerminal => "left-terminal",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Attention {
    Activity,
    Trivial,
}

impl Attention {
    pub fn as_str(self) -> &'static str {
        match self {
            Attention::Activity => "activity",
            Attention::Trivial => "trivial",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Classification {
    pub kind: &'static str,
    pub transition: Transition,
    pub attention: Attention,
    pub lifecycle: Lifecycle,
    /// Why entering a terminal state archives the item: the state itself, `merged` or `closed`.
    pub archived_reason: Option<String>,
    /// Names this occurrence, so seeing it twice writes one event. Set only for an event that is written.
    pub occurrence_key: Option<String>,
    pub summary: String,
    pub detail: Value,
}

impl Classification {
    /// An event is written only for a state change or for activity: a trivial change leaves no row.
    pub fn is_event(&self) -> bool {
        self.transition != Transition::None || self.attention == Attention::Activity
    }
}

/// Classifies `current` against what was stored. `previous` is None for a thing never seen.
pub fn github(previous: Option<&Observation>, current: &Observation) -> Classification {
    let mut out = Classification {
        kind: "updated",
        transition: Transition::None,
        attention: Attention::Trivial,
        lifecycle: Lifecycle::of(&current.state),
        archived_reason: None,
        occurrence_key: None,
        summary: String::new(),
        detail: Value::Null,
    };
    let Some(previous) = previous else {
        out.kind = "observed";
        out.attention = Attention::Activity;
        out.summary = "Added to workspace".to_owned();
        out.occurrence_key = Some(occurrence_key(current));
        out.detail = detail(None, current);
        return out;
    };
    let was_terminal = Lifecycle::of(&previous.state) == Lifecycle::Terminal;
    let is_terminal = out.lifecycle == Lifecycle::Terminal;
    let (before, after) = (labels(previous), labels(current));
    if !was_terminal && is_terminal {
        out.kind = if current.state == "merged" { "merged" } else { "closed" };
        out.summary = if current.state == "merged" { "Merged" } else { "Closed" }.to_owned();
        out.transition = Transition::EnteredTerminal;
        out.attention = Attention::Activity;
        out.archived_reason = Some(current.state.clone());
    } else if was_terminal && current.state == "open" {
        out.kind = "reopened";
        out.summary = "Reopened".to_owned();
        out.transition = Transition::LeftTerminal;
        out.attention = Attention::Activity;
    } else if before != after {
        out.kind = "labels";
        out.summary = label_change_summary(&before, &after);
        out.attention = Attention::Activity;
    } else if current.updated_at > previous.updated_at {
        out.summary = "Updated on GitHub".to_owned();
        out.attention = Attention::Activity;
    }
    if out.is_event() {
        out.occurrence_key = Some(occurrence_key(current));
        out.detail = detail(Some(previous), current);
    }
    out
}

fn occurrence_key(current: &Observation) -> String {
    format!("{}:{}:{}", current.key_id, current.state, current.updated_at)
}

/// The label names of a payload, sorted, so the order GitHub lists them in is no change.
fn labels(observation: &Observation) -> Vec<String> {
    let mut names: Vec<String> = observation.payload["labels"].as_array().into_iter().flatten().filter_map(|label| label.as_str().map(str::to_owned)).collect();
    names.sort();
    names
}

fn detail(previous: Option<&Observation>, current: &Observation) -> Value {
    let mut detail = json!({ "state": current.state, "updatedAt": current.updated_at, "labels": labels(current) });
    if let Some(previous) = previous {
        detail["previousState"] = json!(previous.state);
        detail["previousLabels"] = json!(labels(previous));
    }
    detail
}

fn label_change_summary(before: &[String], after: &[String]) -> String {
    let added: Vec<&str> = after.iter().filter(|label| !before.contains(label)).map(String::as_str).collect();
    let removed: Vec<&str> = before.iter().filter(|label| !after.contains(label)).map(String::as_str).collect();
    match (added.is_empty(), removed.is_empty()) {
        (false, true) => format!("Labels added: {}", added.join(", ")),
        (true, false) => format!("Labels removed: {}", removed.join(", ")),
        _ => "Labels changed".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn observation(state: &str, updated_at: i64, labels: &[&str]) -> Observation {
        Observation { key_kind: "github".into(), key_scope: "github.com".into(), key_id: "a/b#1".into(), title: "T".into(), url: "u".into(), kind: "pr".into(), state: state.into(), updated_at, payload: json!({"state": state, "labels": labels}) }
    }

    #[test]
    fn a_new_thing_is_observed_with_activity() {
        let c = github(None, &observation("open", 10, &[]));
        assert_eq!((c.kind, c.transition, c.attention, c.lifecycle), ("observed", Transition::None, Attention::Activity, Lifecycle::Active));
        assert_eq!(c.occurrence_key.as_deref(), Some("a/b#1:open:10"));
    }

    #[test]
    fn open_to_closed_or_merged_enters_terminal_and_reopening_leaves_it() {
        let open = observation("open", 10, &[]);
        let merged = github(Some(&open), &observation("merged", 20, &[]));
        assert_eq!((merged.kind, merged.transition, merged.archived_reason.as_deref()), ("merged", Transition::EnteredTerminal, Some("merged")));
        let closed = github(Some(&open), &observation("closed", 20, &[]));
        assert_eq!((closed.kind, closed.archived_reason.as_deref()), ("closed", Some("closed")));
        let reopened = github(Some(&observation("closed", 20, &[])), &observation("open", 30, &[]));
        assert_eq!((reopened.kind, reopened.transition, reopened.lifecycle), ("reopened", Transition::LeftTerminal, Lifecycle::Active));
        let still = github(Some(&observation("closed", 20, &[])), &observation("merged", 30, &[]));
        assert_eq!(still.transition, Transition::None, "closed to merged stays terminal");
    }

    #[test]
    fn labels_and_newer_updates_are_activity_and_the_rest_is_trivial() {
        let base = observation("open", 10, &["a", "b"]);
        let relabeled = github(Some(&base), &observation("open", 10, &["b", "c"]));
        assert_eq!((relabeled.kind, relabeled.summary.as_str(), relabeled.attention), ("labels", "Labels changed", Attention::Activity));
        assert_eq!(github(Some(&base), &observation("open", 10, &["b", "a", "c"])).summary, "Labels added: c");
        assert_eq!(github(Some(&base), &observation("open", 10, &["a"])).summary, "Labels removed: b");
        let newer = github(Some(&base), &observation("open", 11, &["a", "b"]));
        assert_eq!((newer.kind, newer.attention, newer.transition), ("updated", Attention::Activity, Transition::None));
        let same = github(Some(&base), &observation("open", 10, &["b", "a"]));
        assert_eq!((same.attention, same.is_event(), same.occurrence_key), (Attention::Trivial, false, None));
        assert_eq!(Lifecycle::of("draft"), Lifecycle::Unknown);
    }
}
