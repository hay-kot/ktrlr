//! Ops for who answers the agent in a share: `share.level` sets the share's command level on the host, and `share.answer` answers the host's
//! agent from a joined share.

use std::collections::BTreeMap;

use clap::{Args, ValueEnum};
use ktrlr_proto::RpcError;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::share::{JoinedView, MAX_PROPOSAL_BYTES, ShareDecider, ShareView};
use crate::invalid;
use crate::{Effect, Layer, Op, Spec, Validate};

const TOOLSET: &str = "share";

/// Who answers the agent's questions and command approvals in a share.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, ValueEnum)]
#[serde(rename_all = "snake_case")]
#[value(rename_all = "snake_case")]
pub enum CommandLevel {
    /// Only the host answers. Guests see the asks faded.
    OnlyMe,
    /// The host and the share's Editors answer. A share starts here.
    Editors,
    /// The agent runs in its own mode that never asks (claude: Bypass permissions, codex: Full access). Editors answer what it still asks.
    Skip,
}

/// Where the switch to or from the agent's skip mode stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SkipState {
    /// The level is Skip and the agent has not reported the skip mode yet.
    Starting,
    /// The agent runs in the skip mode.
    On,
    /// The agent refused the switch: the level went back, and `level_note` says why.
    Refused,
    /// The level left Skip while codex runs a turn: it finishes that turn in the skip mode, then goes back.
    Finishing,
    /// The level left Skip or the share ended, and the agent has not reported its earlier mode within the limit. The daemon does not stop it;
    /// `level_note` says so and the host may stop the agent.
    Stuck,
}

// `share.level`: who answers the agent in a share.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct ShareLevelIn {
    /// The share's id, `sh-1a2b3c4d`, or with its machine, `box/sh-1a2b3c4d`.
    #[arg(index = 1)]
    pub share: String,
    /// `only_me`, `editors` or `skip`.
    #[arg(index = 2, value_enum)]
    pub level: CommandLevel,
    /// Who made the call. The daemon that took the call from its client writes it and replaces any value the client sent; a hub passes on
    /// the one its own edge wrote. Leave it out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(skip)]
    pub by: Option<ShareDecider>,
}

impl Validate for ShareLevelIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.share.trim().is_empty() {
            return Err(invalid("give the share's id"));
        }
        Ok(())
    }
}

pub struct ShareLevel;

impl Op for ShareLevel {
    const SPEC: Spec = Spec {
        name: "share.level",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Set who answers the agent's questions and command approvals in a share",
        guidance: "only_me: only the host answers. editors (where a share starts): the host and every Editor a person made answer. skip: the agent switches to its own mode that never asks (claude: Bypass permissions, codex: Full access), \
                   and Editors answer what it still asks. The daemon keeps the agent's earlier mode and puts it back when the level leaves skip or the share ends, also after a crash or a restart. codex switches when its turn ends. \
                   Only a person at the host changes the level: a call from an agent session, an unverified claim or a call relayed for one fails with kind conflict. \
                   Fails with kind conflict for an ended share, and with kind invalid for skip with an agent that has no such mode and for a share of an agent that never asks (pi), which has no level. \
                   Answers the share, with level, skip_state and level_note. Sharing is off by default and not usable yet.",
    };
    type In = ShareLevelIn;
    type Out = ShareView;
}

// `share.answer`: this guest answers the host's agent.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct ShareAnswerIn {
    /// The joined share's id, `sj-1a2b3c4d`, or with its machine, `box/sj-1a2b3c4d`.
    #[arg(index = 1)]
    pub joined: String,
    /// The share's id for the ask: `share_ask` of the tool call in `share.joined`.
    #[arg(index = 2)]
    pub ask: String,
    /// Let the tool run. Without it the tool is declined.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[arg(long)]
    pub allow: bool,
    /// Answers to the agent's questions: by question id, the picked option labels, for example '{"Which database?": ["Postgres"]}'. Typed text needs
    /// the host's yes for Editors.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    #[arg(long, value_name = "JSON", value_parser = parse_answers, default_value = "{}")]
    pub answers: BTreeMap<String, Vec<String>>,
    /// Why it is declined, for the agent to read. Needs the host's yes for Editors.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub message: Option<String>,
}

fn parse_answers(text: &str) -> Result<BTreeMap<String, Vec<String>>, String> {
    serde_json::from_str(text).map_err(|e| format!("answers must be a JSON object of string lists, for example '{{\"q1\": [\"Yes\"]}}': {e}"))
}

/// The most questions one `share.answer` answers. The same limit as `share::wire::MAX_ANSWER_QUESTIONS`, which a test in the daemon holds equal.
pub const MAX_ANSWER_QUESTIONS: usize = 8;
/// The most picks for one question. The same limit as `share::wire::MAX_ANSWER_PICKS`.
pub const MAX_ANSWER_PICKS: usize = 16;

impl Validate for ShareAnswerIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.joined.trim().is_empty() {
            return Err(invalid("give the joined share's id"));
        }
        if self.ask.trim().is_empty() {
            return Err(invalid("give the ask's id"));
        }
        if self.answers.len() > MAX_ANSWER_QUESTIONS || self.answers.values().any(|picks| picks.is_empty() || picks.len() > MAX_ANSWER_PICKS) {
            return Err(invalid(format!("answers: at most {MAX_ANSWER_QUESTIONS} questions, each with one to {MAX_ANSWER_PICKS} answers")));
        }
        let bytes: usize = self.answers.iter().map(|(q, picks)| q.len() + picks.iter().map(String::len).sum::<usize>()).sum::<usize>() + self.message.as_ref().map_or(0, String::len);
        if bytes > MAX_PROPOSAL_BYTES {
            return Err(invalid(format!("the answer is over {MAX_PROPOSAL_BYTES} bytes")));
        }
        Ok(())
    }
}

pub struct ShareAnswer;

impl Op for ShareAnswer {
    const SPEC: Spec = Spec {
        name: "share.answer",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Answer a question or a command approval of the host's agent from a joined share, as an Editor",
        guidance: "Sends the answer to the host only while the host's last can for this guest lists answer, which an Editor's does at the levels editors and skip; for any other role it fails with kind conflict and sends nothing. \
                   The host decides it when it arrives: the guest must still be an Editor a person at the host made, the level must let Editors answer, and the ask must still be open. Nothing reaches the agent otherwise. \
                   allow comes only from allow: answers never turn a decline into an allow. An Editor picks the options the agent offered; typed text and a decline's message need the host's yes for Editors. \
                   A guest may decline an ask marked host_only but not allow it. answer_note in share.joined says how the last answer went. Sharing is off by default and not usable yet.",
    };
    type In = ShareAnswerIn;
    type Out = JoinedView;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answer(answers: &[(&str, &[&str])], message: Option<&str>) -> ShareAnswerIn {
        ShareAnswerIn {
            joined: "sj-1".into(),
            ask: "a1".into(),
            allow: true,
            answers: answers.iter().map(|(q, picks)| ((*q).to_owned(), picks.iter().map(|p| (*p).to_owned()).collect())).collect(),
            message: message.map(str::to_owned),
        }
    }

    #[test]
    fn an_answer_outside_its_limits_is_refused() {
        assert!(answer(&[], None).validate().is_ok());
        assert!(answer(&[("q", &["Yes"])], Some("why")).validate().is_ok());
        assert!(answer(&[("q", &[])], None).validate().is_err());
        assert!(answer(&[("q", &["y"; MAX_ANSWER_PICKS + 1])], None).validate().is_err());
        assert!(answer(&[], Some(&"x".repeat(MAX_PROPOSAL_BYTES + 1))).validate().is_err());
        let many: Vec<String> = (0..=MAX_ANSWER_QUESTIONS).map(|q| format!("q{q}")).collect();
        let many: Vec<(&str, &[&str])> = many.iter().map(|q| (q.as_str(), &["y"][..])).collect();
        assert!(answer(&many, None).validate().is_err());
        assert!(ShareAnswerIn { ask: " ".into(), ..answer(&[], None) }.validate().is_err());
    }

    #[test]
    fn a_level_call_reads_its_words_and_carries_no_caller_by_default() {
        let input: ShareLevelIn = serde_json::from_value(serde_json::json!({"share": "sh-1", "level": "only_me"})).unwrap();
        assert_eq!((input.level, input.by), (CommandLevel::OnlyMe, None));
        assert!(serde_json::from_value::<ShareLevelIn>(serde_json::json!({"share": "sh-1", "level": "root"})).is_err());
        assert_eq!(serde_json::to_value(CommandLevel::Skip).unwrap(), "skip");
    }
}
