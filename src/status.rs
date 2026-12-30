//! One owner for each kind of status the app shows: an agent's, a notification's level, a pull
//! request's state, its CI, one of its checks and a review, a changed file's, a run's and a machine link's. Each family turns the
//! daemon's word into one value, and that value names its theme token, its words and its chip tone,
//! so a status reads the same in the sidebar, a tab, a chip and a toast. Mods read the same table
//! from `shell().status` (`spec`).
//!
//! A view never matches on a status word itself: it parses here and asks the value.

use serde_json::{Map, Value, json};

use crate::ui::{Icon, Tone};

/// An agent's status as a person should see it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AgentStatus {
    Working,
    /// Waiting on the person: a question, a permission, or an error.
    Blocked,
    /// Finished a turn the person hasn't looked at.
    Done,
    Idle,
}

impl AgentStatus {
    pub const ALL: [AgentStatus; 4] = [AgentStatus::Working, AgentStatus::Blocked, AgentStatus::Done, AgentStatus::Idle];

    /// A shown status word (`model::State::status`, a daemon terminal's `status`). An agent in error
    /// needs the person as much as a blocked one, so `error` is `Blocked`.
    pub fn parse(word: &str) -> Option<AgentStatus> {
        Some(match word {
            "working" => AgentStatus::Working,
            "blocked" | "error" => AgentStatus::Blocked,
            "done" => AgentStatus::Done,
            "idle" => AgentStatus::Idle,
            _ => return None,
        })
    }

    pub fn as_str(self) -> &'static str {
        match self {
            AgentStatus::Working => "working",
            AgentStatus::Blocked => "blocked",
            AgentStatus::Done => "done",
            AgentStatus::Idle => "idle",
        }
    }

    /// How much it needs the person: blocked > done > working > idle. Lists sort by it and a group
    /// shows its highest.
    pub fn rank(self) -> u8 {
        match self {
            AgentStatus::Blocked => 4,
            AgentStatus::Done => 3,
            AgentStatus::Working => 2,
            AgentStatus::Idle => 1,
        }
    }

    /// The theme token its mark is drawn in. Done follows the accent unless a theme sets it, so a finished
    /// turn stands out until it is seen; idle is quiet.
    pub fn token(self) -> &'static str {
        match self {
            AgentStatus::Working => "working",
            AgentStatus::Blocked => "blocked",
            AgentStatus::Done => "done",
            AgentStatus::Idle => "dim",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            AgentStatus::Working => "Working",
            AgentStatus::Blocked => "Needs you",
            AgentStatus::Done => "Done",
            AgentStatus::Idle => "Idle",
        }
    }

    pub fn tone(self) -> Tone {
        match self {
            AgentStatus::Working => Tone::Success,
            AgentStatus::Blocked => Tone::Warm,
            AgentStatus::Done | AgentStatus::Idle => Tone::Neutral,
        }
    }
}

/// The rank of a status word, 0 for none or a word that is not a status.
pub fn rank(word: Option<&str>) -> u8 {
    word.and_then(AgentStatus::parse).map_or(0, AgentStatus::rank)
}

/// How loud a notification or a toast is. Needing the person and something failing are different
/// things: the first is the agent colour `blocked`, the second `danger`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Level {
    NeedsYou,
    Error,
    Warning,
    Info,
    Success,
}

impl Level {
    pub const ALL: [Level; 5] = [Level::NeedsYou, Level::Error, Level::Warning, Level::Info, Level::Success];

    pub fn parse(word: &str) -> Option<Level> {
        Some(match word {
            "needs" | "needs_you" => Level::NeedsYou,
            "error" => Level::Error,
            "warning" => Level::Warning,
            "info" => Level::Info,
            "success" => Level::Success,
            _ => return None,
        })
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Level::NeedsYou => "needs",
            Level::Error => "error",
            Level::Warning => "warning",
            Level::Info => "info",
            Level::Success => "success",
        }
    }

    pub fn token(self) -> &'static str {
        match self {
            Level::NeedsYou => "blocked",
            Level::Error => "danger",
            Level::Warning => "warning",
            Level::Info => "muted",
            Level::Success => "working",
        }
    }

    /// How a card says it went well or wrong. The other levels say nothing about an outcome.
    pub fn outcome(self) -> Option<&'static str> {
        ktrlr_card::outcome(self.as_str())
    }

    pub fn tone(self) -> Tone {
        match self {
            Level::NeedsYou => Tone::Warm,
            Level::Error => Tone::Danger,
            Level::Warning | Level::Info => Tone::Neutral,
            Level::Success => Tone::Success,
        }
    }
}

/// A pull request's state, with a draft counted apart from an open one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PrState {
    Open,
    Draft,
    Merged,
    Closed,
}

impl PrState {
    pub const ALL: [PrState; 4] = [PrState::Open, PrState::Draft, PrState::Merged, PrState::Closed];

    /// The daemon's `state`, and its `review` when that says draft.
    pub fn parse(state: &str, review: &str) -> Option<PrState> {
        Some(match (state, review) {
            ("merged", _) => PrState::Merged,
            ("closed", _) => PrState::Closed,
            ("open", "draft") | ("draft", _) => PrState::Draft,
            ("open", _) => PrState::Open,
            _ => return None,
        })
    }

    pub fn as_str(self) -> &'static str {
        match self {
            PrState::Open => "open",
            PrState::Draft => "draft",
            PrState::Merged => "merged",
            PrState::Closed => "closed",
        }
    }

    pub fn token(self) -> &'static str {
        match self {
            PrState::Open => "working",
            PrState::Draft => "dim",
            PrState::Merged => "accent_text",
            PrState::Closed => "danger",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            PrState::Open => "Open",
            PrState::Draft => "Draft",
            PrState::Merged => "Merged",
            PrState::Closed => "Closed",
        }
    }

    /// The state's icon on a pull request, or on an issue, which is open or closed.
    pub fn icon(self, issue: bool) -> Icon {
        match (self, issue) {
            (PrState::Closed | PrState::Merged, true) => Icon::IssueClosed,
            (_, true) => Icon::Issue,
            (PrState::Open, false) => Icon::PullRequest,
            (PrState::Draft, false) => Icon::PullRequestDraft,
            (PrState::Merged, false) => Icon::PullRequestMerged,
            (PrState::Closed, false) => Icon::PullRequestClosed,
        }
    }

    pub fn tone(self) -> Tone {
        match self {
            PrState::Open => Tone::Success,
            PrState::Merged => Tone::Accent,
            PrState::Closed => Tone::Danger,
            PrState::Draft => Tone::Neutral,
        }
    }
}

/// A pull request's checks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CiState {
    Passing,
    Failing,
    Pending,
}

impl CiState {
    pub const ALL: [CiState; 3] = [CiState::Passing, CiState::Failing, CiState::Pending];

    pub fn parse(word: &str) -> Option<CiState> {
        Some(match word {
            "passing" | "pass" | "success" => CiState::Passing,
            "failing" | "fail" | "failure" => CiState::Failing,
            "pending" => CiState::Pending,
            _ => return None,
        })
    }

    pub fn as_str(self) -> &'static str {
        match self {
            CiState::Passing => "passing",
            CiState::Failing => "failing",
            CiState::Pending => "pending",
        }
    }

    pub fn token(self) -> &'static str {
        match self {
            CiState::Passing => "ci_pass",
            CiState::Failing => "ci_fail",
            CiState::Pending => "ci_pending",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            CiState::Passing => "CI passing",
            CiState::Failing => "CI failing",
            CiState::Pending => "CI pending",
        }
    }

    pub fn tone(self) -> Tone {
        match self {
            CiState::Passing => Tone::Success,
            CiState::Failing => Tone::Danger,
            CiState::Pending => Tone::Neutral,
        }
    }

    pub fn icon(self) -> Icon {
        match self {
            CiState::Passing => Icon::Check,
            CiState::Failing => Icon::Close,
            CiState::Pending => Icon::Clock,
        }
    }
}

/// One check of a pull request (a check run or a commit status), as `inbox_item.pr` words it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Check {
    Passing,
    Failing,
    Pending,
    Skipped,
}

impl Check {
    pub const ALL: [Check; 4] = [Check::Passing, Check::Failing, Check::Pending, Check::Skipped];

    pub fn parse(word: &str) -> Option<Check> {
        Some(match word {
            "passing" => Check::Passing,
            "failing" => Check::Failing,
            "pending" => Check::Pending,
            "skipped" => Check::Skipped,
            _ => return None,
        })
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Check::Passing => "passing",
            Check::Failing => "failing",
            Check::Pending => "pending",
            Check::Skipped => "skipped",
        }
    }

    /// A check draws in the same colours as the pull request's whole CI state.
    pub fn token(self) -> &'static str {
        match self {
            Check::Passing => CiState::Passing.token(),
            Check::Failing => CiState::Failing.token(),
            Check::Pending => CiState::Pending.token(),
            Check::Skipped => "dim",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Check::Passing => "Passing",
            Check::Failing => "Failing",
            Check::Pending => "Pending",
            Check::Skipped => "Skipped",
        }
    }

    pub fn icon(self) -> Icon {
        match self {
            Check::Passing => Icon::Check,
            Check::Failing => Icon::Close,
            Check::Pending => Icon::Clock,
            Check::Skipped => Icon::Minus,
        }
    }
}

/// Where a review stands: a pull request's review decision, or one reviewer's latest review.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Review {
    Approved,
    ChangesRequested,
    /// The pull request still needs an approving review.
    Required,
    Draft,
    Commented,
    Dismissed,
    /// The reviewer was asked and has not answered since.
    Requested,
}

impl Review {
    pub const ALL: [Review; 7] = [Review::Approved, Review::ChangesRequested, Review::Required, Review::Draft, Review::Commented, Review::Dismissed, Review::Requested];

    pub fn parse(word: &str) -> Option<Review> {
        Some(match word {
            "approved" => Review::Approved,
            "changes_requested" => Review::ChangesRequested,
            "review_required" => Review::Required,
            "draft" => Review::Draft,
            "commented" => Review::Commented,
            "dismissed" => Review::Dismissed,
            "requested" => Review::Requested,
            _ => return None,
        })
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Review::Approved => "approved",
            Review::ChangesRequested => "changes_requested",
            Review::Required => "review_required",
            Review::Draft => "draft",
            Review::Commented => "commented",
            Review::Dismissed => "dismissed",
            Review::Requested => "requested",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Review::Approved => "Approved",
            Review::ChangesRequested => "Changes requested",
            Review::Required => "Review required",
            Review::Draft => "Draft",
            Review::Commented => "Commented",
            Review::Dismissed => "Dismissed",
            Review::Requested => "Requested",
        }
    }

    /// The colour of its icon where a review shows without a chip.
    pub fn token(self) -> &'static str {
        match self {
            Review::Approved => CiState::Passing.token(),
            Review::ChangesRequested => "danger",
            Review::Required | Review::Requested => "accent_text",
            Review::Draft | Review::Commented | Review::Dismissed => "dim",
        }
    }

    pub fn icon(self) -> Icon {
        match self {
            Review::Approved => Icon::Check,
            Review::ChangesRequested => Icon::Alert,
            Review::Required | Review::Requested => Icon::User,
            Review::Draft => Icon::PullRequest,
            Review::Commented => Icon::Chat,
            Review::Dismissed => Icon::Ban,
        }
    }

    pub fn tone(self) -> Tone {
        match self {
            Review::Approved => Tone::Success,
            Review::ChangesRequested => Tone::Danger,
            Review::Required => Tone::Accent,
            Review::Draft | Review::Commented | Review::Dismissed => Tone::Neutral,
            Review::Requested => Tone::Outline,
        }
    }
}

/// How a file changed in a diff.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FileChange {
    Added,
    Modified,
    Deleted,
    Renamed,
}

impl FileChange {
    pub const ALL: [FileChange; 4] = [FileChange::Added, FileChange::Modified, FileChange::Deleted, FileChange::Renamed];

    /// A git status letter. Untracked counts as added and a type change as renamed, as the diff view
    /// shows them.
    pub fn parse(letter: &str) -> Option<FileChange> {
        Some(match letter {
            "A" | "U" | "?" => FileChange::Added,
            "M" => FileChange::Modified,
            "D" => FileChange::Deleted,
            "R" | "T" | "C" => FileChange::Renamed,
            _ => return None,
        })
    }

    pub fn letter(self) -> &'static str {
        match self {
            FileChange::Added => "A",
            FileChange::Modified => "M",
            FileChange::Deleted => "D",
            FileChange::Renamed => "R",
        }
    }

    pub fn token(self) -> &'static str {
        match self {
            FileChange::Added => "git_added",
            FileChange::Modified => "git_modified",
            FileChange::Deleted => "git_removed",
            FileChange::Renamed => "git_renamed",
        }
    }

    /// The token a line count draws in: its change's, or `dim` for a zero, so "-0" stays in place
    /// without reading as a removal.
    pub fn count_token(self, count: u32) -> &'static str {
        if count == 0 { "dim" } else { self.token() }
    }

    pub fn label(self) -> &'static str {
        match self {
            FileChange::Added => "Added",
            FileChange::Modified => "Modified",
            FileChange::Deleted => "Deleted",
            FileChange::Renamed => "Renamed",
        }
    }
}

/// A run's or a run step's status.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RunStatus {
    Queued,
    Running,
    Succeeded,
    Failed,
    Cancelled,
}

impl RunStatus {
    pub const ALL: [RunStatus; 5] = [RunStatus::Queued, RunStatus::Running, RunStatus::Succeeded, RunStatus::Failed, RunStatus::Cancelled];

    pub fn parse(word: &str) -> Option<RunStatus> {
        Some(match word {
            "queued" | "pending" => RunStatus::Queued,
            "running" => RunStatus::Running,
            "succeeded" => RunStatus::Succeeded,
            "failed" => RunStatus::Failed,
            "cancelled" => RunStatus::Cancelled,
            _ => return None,
        })
    }

    pub fn as_str(self) -> &'static str {
        match self {
            RunStatus::Queued => "queued",
            RunStatus::Running => "running",
            RunStatus::Succeeded => "succeeded",
            RunStatus::Failed => "failed",
            RunStatus::Cancelled => "cancelled",
        }
    }

    /// A running step is live work, the agents' working colour, not the accent.
    pub fn token(self) -> &'static str {
        match self {
            RunStatus::Running | RunStatus::Succeeded => "working",
            RunStatus::Failed => "danger",
            RunStatus::Queued | RunStatus::Cancelled => "dim",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            RunStatus::Queued => "Queued",
            RunStatus::Running => "Running",
            RunStatus::Succeeded => "Succeeded",
            RunStatus::Failed => "Failed",
            RunStatus::Cancelled => "Cancelled",
        }
    }

    pub fn tone(self) -> Tone {
        match self {
            RunStatus::Running | RunStatus::Succeeded => Tone::Success,
            RunStatus::Failed => Tone::Danger,
            RunStatus::Queued | RunStatus::Cancelled => Tone::Neutral,
        }
    }
}

/// Whether the app can reach a machine's daemon.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Link {
    Connected,
    Connecting,
    /// Unreachable, or not installed there: its rows stay, faded (`tokens::fade::INACTIVE`).
    Offline,
}

impl Link {
    pub const ALL: [Link; 3] = [Link::Connected, Link::Connecting, Link::Offline];

    /// A daemon machine's `state`.
    pub fn parse(word: &str) -> Link {
        match word {
            "connected" => Link::Connected,
            "connecting" | "starting" => Link::Connecting,
            _ => Link::Offline,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Link::Connected => "connected",
            Link::Connecting => "connecting",
            Link::Offline => "offline",
        }
    }

    pub fn token(self) -> &'static str {
        match self {
            Link::Connected => "working",
            Link::Connecting => "blocked",
            Link::Offline => "dim",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Link::Connected => "Connected",
            Link::Connecting => "Connecting",
            Link::Offline => "Offline",
        }
    }
}

/// A release channel (settings.json `updates.channel`): what Settings > Updates names and tints it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Channel {
    Stable,
    Dev,
}

impl Channel {
    pub const ALL: [Channel; 2] = [Channel::Stable, Channel::Dev];

    #[cfg(test)]
    pub fn parse(word: &str) -> Option<Channel> {
        match word {
            "stable" => Some(Channel::Stable),
            "dev" => Some(Channel::Dev),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Channel::Stable => "stable",
            Channel::Dev => "dev",
        }
    }

    pub fn token(self) -> &'static str {
        match self {
            Channel::Stable => "working",
            Channel::Dev => "dim",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Channel::Stable => "Stable",
            Channel::Dev => "Dev",
        }
    }

    /// Stable reads as the calm, checked one; dev is a plain label, not a warning.
    pub fn tone(self) -> Tone {
        match self {
            Channel::Stable => Tone::Success,
            Channel::Dev => Tone::Neutral,
        }
    }
}

/// Every theme token a status is drawn in, for the test that every theme has them.
#[cfg(test)]
pub fn tokens() -> Vec<&'static str> {
    let mut all: Vec<&'static str> = AgentStatus::ALL.iter().map(|s| s.token()).collect();
    all.extend(Level::ALL.iter().map(|l| l.token()));
    all.extend(PrState::ALL.iter().map(|s| s.token()));
    all.extend(CiState::ALL.iter().map(|s| s.token()));
    all.extend(Check::ALL.iter().map(|s| s.token()));
    all.extend(Review::ALL.iter().map(|s| s.token()));
    all.extend(FileChange::ALL.iter().map(|s| s.token()));
    all.extend(RunStatus::ALL.iter().map(|s| s.token()));
    all.extend(Link::ALL.iter().map(|s| s.token()));
    all.extend(Channel::ALL.iter().map(|s| s.token()));
    all.sort_unstable();
    all.dedup();
    all
}

fn tone_name(tone: Tone) -> &'static str {
    match tone {
        Tone::Neutral => "neutral",
        Tone::Outline => "outline",
        Tone::Accent => "accent",
        Tone::Warm => "warm",
        Tone::Success => "success",
        Tone::Danger => "danger",
    }
}

fn table<T: Copy>(all: &[T], key: impl Fn(T) -> &'static str, entry: impl Fn(T) -> Value) -> Value {
    Value::Object(all.iter().map(|&s| (key(s).to_owned(), entry(s))).collect::<Map<_, _>>())
}

/// The status tables as `shell().status` gives them to a mod: each family keyed by its word, with
/// the theme token, the words, the chip tone and (for agents) the rank.
pub fn spec() -> Value {
    json!({
        "agent": table(&AgentStatus::ALL, AgentStatus::as_str, |s| json!({ "token": s.token(), "label": s.label(), "tone": tone_name(s.tone()), "rank": s.rank() })),
        "level": table(&Level::ALL, Level::as_str, |l| json!({ "token": l.token(), "tone": tone_name(l.tone()) })),
        "pr": table(&PrState::ALL, PrState::as_str, |s| json!({ "token": s.token(), "label": s.label(), "tone": tone_name(s.tone()) })),
        "ci": table(&CiState::ALL, CiState::as_str, |s| json!({ "token": s.token(), "label": s.label(), "tone": tone_name(s.tone()) })),
        "check": table(&Check::ALL, Check::as_str, |s| json!({ "token": s.token(), "label": s.label() })),
        "review": table(&Review::ALL, Review::as_str, |s| json!({ "token": s.token(), "label": s.label(), "tone": tone_name(s.tone()) })),
        "file": table(&FileChange::ALL, FileChange::letter, |s| json!({ "token": s.token(), "label": s.label() })),
        "run": table(&RunStatus::ALL, RunStatus::as_str, |s| json!({ "token": s.token(), "label": s.label(), "tone": tone_name(s.tone()) })),
        "link": table(&Link::ALL, Link::as_str, |s| json!({ "token": s.token(), "label": s.label() })),
        "channel": table(&Channel::ALL, Channel::as_str, |s| json!({ "token": s.token(), "label": s.label(), "tone": tone_name(s.tone()) })),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_zero_line_count_draws_dim_and_a_real_one_in_its_change_token() {
        assert_eq!(FileChange::Deleted.count_token(0), "dim");
        assert_eq!(FileChange::Added.count_token(0), "dim");
        assert_eq!(FileChange::Deleted.count_token(2), "git_removed");
        assert_eq!(FileChange::Added.count_token(7), "git_added");
    }

    #[test]
    fn an_agent_in_error_needs_the_person() {
        assert_eq!(AgentStatus::parse("error"), Some(AgentStatus::Blocked));
        assert_eq!(rank(Some("error")), rank(Some("blocked")));
    }

    #[test]
    fn every_agent_status_round_trips_and_ranks_blocked_first() {
        for s in AgentStatus::ALL {
            assert_eq!(AgentStatus::parse(s.as_str()), Some(s));
        }
        let mut by_rank = AgentStatus::ALL;
        by_rank.sort_by_key(|s| std::cmp::Reverse(s.rank()));
        assert_eq!(by_rank, [AgentStatus::Blocked, AgentStatus::Done, AgentStatus::Working, AgentStatus::Idle]);
        assert_eq!(rank(None), 0);
        assert_eq!(rank(Some("sleeping")), 0);
    }

    #[test]
    fn every_family_round_trips_its_word() {
        for l in Level::ALL {
            assert_eq!(Level::parse(l.as_str()), Some(l));
        }
        for s in PrState::ALL {
            assert_eq!(PrState::parse(s.as_str(), ""), Some(s));
        }
        for s in CiState::ALL {
            assert_eq!(CiState::parse(s.as_str()), Some(s));
        }
        for s in Check::ALL {
            assert_eq!(Check::parse(s.as_str()), Some(s));
        }
        for s in Review::ALL {
            assert_eq!(Review::parse(s.as_str()), Some(s));
        }
        for s in FileChange::ALL {
            assert_eq!(FileChange::parse(s.letter()), Some(s));
        }
        for s in RunStatus::ALL {
            assert_eq!(RunStatus::parse(s.as_str()), Some(s));
        }
        for s in Link::ALL {
            assert_eq!(Link::parse(s.as_str()), s);
        }
        for s in Channel::ALL {
            assert_eq!(Channel::parse(s.as_str()), Some(s));
        }
    }

    #[test]
    fn each_pull_request_and_issue_state_has_its_own_shape() {
        let pr: Vec<_> = PrState::ALL.iter().map(|s| s.icon(false)).collect();
        assert!(pr.iter().enumerate().all(|(i, a)| pr[i + 1..].iter().all(|b| a != b)), "merged, closed, draft and open read apart without their colour");
        assert_ne!(PrState::Open.icon(true), PrState::Closed.icon(true));
    }

    #[test]
    fn needing_the_person_and_failing_are_different_colours() {
        assert_ne!(Level::NeedsYou.token(), Level::Error.token());
        assert_eq!(Level::Error.token(), "danger");
        assert_eq!(Level::NeedsYou.token(), AgentStatus::Blocked.token());
        let warm = [PrState::ALL.map(PrState::tone).as_slice(), &CiState::ALL.map(CiState::tone), &Review::ALL.map(Review::tone)].concat();
        assert!(!warm.contains(&Tone::Warm), "a pull request waits for no answer to an agent");
    }

    #[test]
    fn an_open_pr_with_a_draft_review_is_a_draft() {
        assert_eq!(PrState::parse("open", "draft"), Some(PrState::Draft));
        assert_eq!(PrState::parse("open", "approved"), Some(PrState::Open));
    }

    /// The status words of every family as the iOS app reads them (`ios/Ktrlr/Generated/StatusTable.swift`).
    fn render_swift_status_table() -> String {
        use crate::swift_gen::{header, quote};
        let spec = spec();
        let mut out = header("src/status.rs", "swift_status_table_is_current");
        out.push_str(
            "\nstruct StatusEntry: Sendable {\n    let word: String\n    /// The theme token its mark is drawn in.\n    let token: String\n    let label: String?\n    let tone: String?\n    let rank: Int?\n}\n\nenum StatusTable {\n",
        );
        for (family, entries) in spec.as_object().unwrap() {
            out.push_str(&format!("    static let {family}: [String: StatusEntry] = [\n"));
            for (word, entry) in entries.as_object().unwrap() {
                let text = |key: &str| entry.get(key).and_then(|v| v.as_str()).map_or("nil".to_owned(), quote);
                // A level has no label in the shared table: only a card says it, and only for an outcome.
                let label = if family == "level" { Level::parse(word).and_then(Level::outcome).map_or("nil".to_owned(), quote) } else { text("label") };
                let rank = entry.get("rank").and_then(|v| v.as_u64()).map_or("nil".to_owned(), |r| r.to_string());
                out.push_str(&format!("        {}: StatusEntry(word: {}, token: {}, label: {}, tone: {}, rank: {rank}),\n", quote(word), quote(word), text("token"), label, text("tone")));
            }
            out.push_str("    ]\n");
        }
        let agent_words = ["working", "blocked", "error", "done", "idle"].map(|word| (word, AgentStatus::parse(word).unwrap().as_str()));
        out.push_str("\n    /// An agent's status word from the daemon and the status it shows as (`AgentStatus::parse`): an error needs the person like a block.\n    static let agentWords: [String: String] = [\n");
        for (word, status) in agent_words {
            out.push_str(&format!("        {}: {},\n", quote(word), quote(status)));
        }
        out.push_str("    ]\n\n    /// A machine's link state word from `machine.list` and the link it shows as (`Link::parse`): every state but connecting and connected is offline.\n    static let linkWords: [String: String] = [\n");
        for word in ["connecting", "connected", "offline", "incompatible", "identity_changed", "needs_login", "host_key", "not_installed"] {
            out.push_str(&format!("        {}: {},\n", quote(word), quote(Link::parse(word).as_str())));
        }
        out.push_str("    ]\n}\n");
        out
    }

    #[test]
    fn swift_status_table_is_current() {
        crate::swift_gen::assert_current("ios/Ktrlr/Generated/StatusTable.swift", &render_swift_status_table());
    }

    #[test]
    fn the_mod_table_has_every_family_and_word() {
        let spec = spec();
        assert_eq!(spec["agent"]["blocked"]["label"], "Needs you");
        assert_eq!(spec["agent"]["blocked"]["rank"], 4);
        assert_eq!(spec["level"]["error"]["token"], "danger");
        assert_eq!(spec["file"]["M"]["token"], "git_modified");
        for family in ["agent", "level", "pr", "ci", "file", "run", "link", "channel"] {
            assert!(spec[family].as_object().is_some_and(|m| !m.is_empty()), "{family}");
        }
    }
}
