//! What a change of an item means: its lifecycle, whether it ended or came back, and whether it deserves an event.
//! The rules follow Hive's GitHub classifier. Everything here is a pure function of the stored item and the new observation.

use serde_json::{Value, json};

use crate::Observation;
use crate::POST;
use crate::card::{Card, Kind};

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

/// Classifies by where the state comes from: GitHub's has its own rules, also for a pull request someone posted, and the rest the
/// canonical ones.
pub fn classify(previous: Option<&Observation>, current: &Observation) -> Classification {
    let posted_pull = current.key_kind == POST && current.card.kind == Kind::Pr;
    if current.key_kind == "github" || posted_pull { github(previous, current) } else { canonical(previous, current) }
}

/// Classifies `current` against what was stored. `previous` is None for a thing never seen.
pub fn github(previous: Option<&Observation>, current: &Observation) -> Classification {
    let mut out = Classification {
        kind: "updated",
        transition: Transition::None,
        attention: Attention::Trivial,
        lifecycle: Lifecycle::of(&current.card.state),
        archived_reason: None,
        occurrence_key: None,
        summary: String::new(),
        detail: Value::Null,
    };
    let Some(previous) = previous else {
        out.kind = "observed";
        out.attention = Attention::Activity;
        out.summary = "Added".to_owned();
        out.occurrence_key = Some(occurrence_key(current));
        out.detail = detail(None, current);
        return out;
    };
    let was_terminal = Lifecycle::of(&previous.card.state) == Lifecycle::Terminal;
    let is_terminal = out.lifecycle == Lifecycle::Terminal;
    let (before, after) = (labels(previous), labels(current));
    if !was_terminal && is_terminal {
        out.kind = if current.card.state == "merged" { "merged" } else { "closed" };
        out.summary = if current.card.state == "merged" { "Merged" } else { "Closed" }.to_owned();
        out.transition = Transition::EnteredTerminal;
        out.attention = Attention::Activity;
        out.archived_reason = Some(current.card.state.clone());
    } else if was_terminal && current.card.state == "open" {
        out.kind = "reopened";
        out.summary = "Reopened".to_owned();
        out.transition = Transition::LeftTerminal;
        out.attention = Attention::Activity;
    } else if before != after {
        out.kind = "labels";
        out.summary = label_change_summary(&before, &after);
        out.attention = Attention::Activity;
    } else if current.updated_at > previous.updated_at {
        out.summary = if current.key_kind == POST { change_summary(&previous.card, &current.card) } else { "Updated on GitHub".to_owned() };
        out.attention = Attention::Activity;
    }
    if out.is_event() {
        out.occurrence_key = Some(occurrence_key(current));
        out.detail = detail(Some(previous), current);
    }
    out
}

/// Classifies an item of a source with no rules of its own, from its `state` alone. `resolved`, `closed` and `done` (in any case)
/// end an item and every other state is live. Entering an end state archives the item and leaving it brings the item back, as for
/// GitHub; other changes are activity only when `updated_at` moves forward. An observation with no time of its own has the
/// time it was seen as `updated_at` (the store sets it), which makes the occurrence key `<id>@<updated_at>` unique per change.
pub fn canonical(previous: Option<&Observation>, current: &Observation) -> Classification {
    let lifecycle = |observation: &Observation| if is_ended(&observation.card.state) { Lifecycle::Terminal } else { Lifecycle::Active };
    let mut out = Classification {
        kind: "updated",
        transition: Transition::None,
        attention: Attention::Trivial,
        lifecycle: lifecycle(current),
        archived_reason: None,
        occurrence_key: None,
        summary: String::new(),
        detail: Value::Null,
    };
    match previous {
        None => {
            out.kind = "observed";
            out.attention = Attention::Activity;
            out.summary = "Added".to_owned();
        }
        Some(previous) => {
            let (was_ended, is_ended) = (lifecycle(previous) == Lifecycle::Terminal, out.lifecycle == Lifecycle::Terminal);
            if !was_ended && is_ended {
                out.kind = "resolved";
                out.summary = "Resolved".to_owned();
                out.transition = Transition::EnteredTerminal;
                out.attention = Attention::Activity;
                out.archived_reason = Some(current.card.state.to_lowercase());
            } else if was_ended && !is_ended {
                out.kind = "reopened";
                out.summary = "Reopened".to_owned();
                out.transition = Transition::LeftTerminal;
                out.attention = Attention::Activity;
            } else if current.updated_at > previous.updated_at {
                out.summary = change_summary(&previous.card, &current.card);
                out.attention = Attention::Activity;
            }
        }
    }
    if out.is_event() {
        out.occurrence_key = Some(format!("{}@{}", current.key_id, current.updated_at));
        out.detail = json!({ "state": current.card.state, "updatedAt": current.updated_at });
        if let Some(previous) = previous {
            out.detail["previousState"] = json!(previous.card.state);
        }
    }
    out
}

/// What an update changed, in the words of the card.
fn change_summary(before: &Card, now: &Card) -> String {
    let changed: Vec<&str> = [
        ("title", before.title != now.title),
        ("text", before.body != now.body),
        ("level", before.level != now.level),
        ("urgency", before.urgent != now.urgent),
        ("link", before.url != now.url),
        (if now.kind == Kind::Note { "data" } else { now.kind.as_str() }, before.kind != now.kind || before.data != now.data),
    ]
    .into_iter()
    .filter_map(|(word, changed)| changed.then_some(word))
    .collect();
    if changed.is_empty() { "Updated".to_owned() } else { format!("Updated: {}", changed.join(", ")) }
}

/// Whether the thing behind a card in this state is over, whatever source said so.
pub fn is_over(state: &str) -> bool {
    is_ended(state) || Lifecycle::of(state) == Lifecycle::Terminal
}

fn is_ended(state: &str) -> bool {
    ["resolved", "closed", "done"].iter().any(|ended| state.eq_ignore_ascii_case(ended))
}

fn occurrence_key(current: &Observation) -> String {
    format!("{}:{}:{}", current.key_id, current.card.state, current.updated_at)
}

/// The label names of an item, sorted, so the order GitHub lists them in is no change.
fn labels(observation: &Observation) -> Vec<String> {
    let mut names: Vec<String> = observation.card.data.get("labels").and_then(Value::as_array).into_iter().flatten().filter_map(|label| label.as_str().map(str::to_owned)).collect();
    names.sort();
    names
}

fn detail(previous: Option<&Observation>, current: &Observation) -> Value {
    let mut detail = json!({ "state": current.card.state, "updatedAt": current.updated_at, "labels": labels(current) });
    if let Some(previous) = previous {
        detail["previousState"] = json!(previous.card.state);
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
    use crate::card::Level;

    #[test]
    fn an_update_says_what_it_changed_and_a_commands_pull_request_ends_by_the_commands_words() {
        let posted = |level, title: &str, updated_at| Observation {
            key_kind: POST.into(),
            key_scope: "in-1".into(),
            key_id: "k".into(),
            updated_at,
            card: Card { level, title: title.into(), ..Card::default() },
        };
        let (before, now) = (posted(Level::Info, "Backup", 1), posted(Level::Error, "Backup failed", 2));
        assert_eq!(classify(Some(&before), &now).summary, "Updated: title, level");
        let run = |state: &str| Observation { key_kind: "exec".into(), card: Card { kind: Kind::Pr, state: state.into(), ..Card::default() }, ..before.clone() };
        assert_eq!(classify(Some(&run("open")), &run("done")).archived_reason.as_deref(), Some("done"));
        let pull = |state: &str| Observation { card: run(state).card, ..before.clone() };
        assert_eq!(classify(Some(&pull("open")), &pull("merged")).archived_reason.as_deref(), Some("merged"));
    }

    fn observation(state: &str, updated_at: i64, labels: &[&str]) -> Observation {
        Observation {
            key_kind: "github".into(),
            key_scope: "github.com".into(),
            key_id: "a/b#1".into(),
            updated_at,
            card: Card::from_message(&json!({"title": "T", "url": "u", "kind": "pr", "state": state, "labels": labels})),
        }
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

    #[test]
    fn canonical_ends_an_item_in_resolved_closed_or_done_in_any_case() {
        let live = observation("open", 10, &[]);
        for state in ["resolved", "Closed", "DONE"] {
            let ended = canonical(Some(&live), &observation(state, 20, &[]));
            assert_eq!((ended.kind, ended.summary.as_str(), ended.transition, ended.lifecycle), ("resolved", "Resolved", Transition::EnteredTerminal, Lifecycle::Terminal), "{state}");
            assert_eq!(ended.archived_reason.as_deref(), Some(state.to_lowercase().as_str()));
            assert_eq!(ended.occurrence_key.as_deref(), Some("a/b#1@20"));
        }
        let ended = observation("done", 20, &[]);
        let back = canonical(Some(&ended), &observation("in progress", 30, &[]));
        assert_eq!((back.kind, back.summary.as_str(), back.transition, back.lifecycle), ("reopened", "Reopened", Transition::LeftTerminal, Lifecycle::Active));
        assert_eq!(canonical(Some(&ended), &observation("closed", 30, &[])).transition, Transition::None, "one end state to another is no change of life");
        assert_eq!(canonical(Some(&observation("triage", 10, &[])), &observation("in progress", 10, &[])).is_event(), false, "a state that is not an end state is live");
    }

    #[test]
    fn canonical_new_items_and_newer_updates_are_activity_and_the_rest_is_trivial() {
        let new = canonical(None, &observation("open", 10, &[]));
        assert_eq!((new.kind, new.attention, new.lifecycle, new.occurrence_key.as_deref()), ("observed", Attention::Activity, Lifecycle::Active, Some("a/b#1@10")));
        let base = observation("open", 10, &[]);
        let newer = canonical(Some(&base), &observation("open", 11, &[]));
        assert_eq!((newer.kind, newer.attention, newer.transition, newer.occurrence_key.as_deref()), ("updated", Attention::Activity, Transition::None, Some("a/b#1@11")));
        let same = canonical(Some(&base), &observation("open", 10, &["labels do not count"]));
        assert_eq!((same.attention, same.is_event(), same.occurrence_key), (Attention::Trivial, false, None));
    }
}
