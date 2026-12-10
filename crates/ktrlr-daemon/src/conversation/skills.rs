//! A skill's loaded Markdown, which the agents put in the conversation as a message. The view folds it into the row of
//! the skill call or the command that loaded it, never a message of the person's.

use ktrlr_ops::agent::conversation::{CommandChoice, EventKind, HarnessEvent, Item, ItemKind};

use super::adapter::{self, clip};

/// How claude starts the SKILL.md it hands the model, for a `Skill` tool call and a typed `/skill` alike.
const CLAUDE_BODY: &str = "Base directory for this skill:";

/// A skill body is read whole, so it gets more room than a tool's output.
pub(crate) const MAX_BODY: usize = 64 * 1024;

/// The text claude sent the model when it loaded a skill, if `text` is one.
pub(crate) fn claude_body(text: &str) -> Option<&str> {
    text.trim_start().starts_with(CLAUDE_BODY).then(|| text.trim())
}

/// The skill's name as claude's body names its folder (`.../skills/review` is `review`).
pub(crate) fn claude_body_name(body: &str) -> String {
    let dir = body.lines().next().and_then(|l| l.strip_prefix(CLAUDE_BODY)).unwrap_or_default().trim();
    dir.trim_end_matches('/').rsplit('/').next().unwrap_or(dir).to_owned()
}

/// What the person typed, from claude's record of a slash command: `/name args`.
pub(crate) fn claude_command(text: &str) -> Option<String> {
    let tag = |name: &str| {
        let open = format!("<{name}>");
        let start = text.find(&open)? + open.len();
        let end = text[start..].find(&format!("</{name}>"))? + start;
        Some(text[start..end].trim().to_owned())
    };
    let name = tag("command-name")?;
    let args = tag("command-args").unwrap_or_default();
    let name = if name.starts_with('/') { name } else { format!("/{name}") };
    Some(if args.is_empty() { name } else { format!("{name} {args}") })
}

/// pi's message for `/skill:name args`: `<skill name="name" location="...">body</skill>` and then the args. Answers what
/// the person typed and the body.
pub(crate) fn pi_message(text: &str) -> Option<(String, String)> {
    let rest = text.trim_start().strip_prefix("<skill name=\"")?;
    let (name, rest) = rest.split_once('"')?;
    let rest = &rest[rest.find('>')? + 1..];
    let (body, args) = rest.split_once("</skill>")?;
    let args = args.trim();
    let typed = if args.is_empty() { format!("/skill:{name}") } else { format!("/skill:{name} {args}") };
    Some((typed, body.trim().to_owned()))
}

/// Whether the person's message runs one of the agent's skills: its first word is a skill's `insert`.
pub(crate) fn runs_skill(commands: &[CommandChoice], text: &str) -> bool {
    let first = text.trim_start().split_whitespace().next().unwrap_or_default();
    !first.is_empty() && commands.iter().any(|c| c.kind == "skill" && c.insert == first)
}

/// Whether the person's message runs one of the agent's own commands: its first word is a `command` entry's `insert`.
pub(crate) fn runs_command(commands: &[CommandChoice], text: &str) -> bool {
    let first = text.trim_start().split_whitespace().next().unwrap_or_default();
    !first.is_empty() && commands.iter().any(|c| c.kind == "command" && c.insert == first)
}

/// The row of a command of the agent's own the person ran: `summary` is what they typed, `text` its output.
pub(crate) fn command_item(id: &str, typed: &str) -> Item {
    Item { event: Some(HarnessEvent { kind: EventKind::Slash, summary: typed.trim().to_owned(), failed: false }), ..adapter::item(id, ItemKind::Event) }
}

/// The row of a skill the person ran: `summary` is what they typed, `text` the Markdown the agent got (empty until it
/// is known; a live claude stream never sends it).
pub(crate) fn item(id: &str, typed: &str, body: &str) -> Item {
    Item { text: clip(body, MAX_BODY), event: Some(HarnessEvent { kind: EventKind::Skill, summary: typed.trim().to_owned(), failed: false }), ..adapter::item(id, ItemKind::Event) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claude_names_the_command_and_its_args_and_the_skill_by_its_folder() {
        assert_eq!(claude_command("<command-message>review</command-message>\n<command-name>/review</command-name>\n<command-args>12</command-args>").as_deref(), Some("/review 12"));
        assert_eq!(claude_command("<command-message>probe</command-message>\n<command-name>/probe</command-name>").as_deref(), Some("/probe"));
        assert_eq!(claude_command("just words"), None);
        let body = "Base directory for this skill: /home/me/.claude/skills/review\n\n# Review";
        assert_eq!((claude_body(body).is_some(), claude_body_name(body).as_str()), (true, "review"));
        assert!(claude_body("Review the Base directory for this skill: x").is_none());
    }

    #[test]
    fn pi_splits_its_skill_message_into_the_command_and_the_body() {
        let text = "<skill name=\"wrap\" location=\"/home/me/.pi/agent/skills/wrap/SKILL.md\">\nReferences are relative to /x.\n\n# Wrap\n</skill>\n\nship it";
        assert_eq!(pi_message(text), Some(("/skill:wrap ship it".to_owned(), "References are relative to /x.\n\n# Wrap".to_owned())));
        assert_eq!(pi_message("<skill name=\"wrap\" location=\"l\">\nbody\n</skill>").map(|(t, _)| t), Some("/skill:wrap".to_owned()));
        assert_eq!(pi_message("tell me about <skill name=\"x\">"), None);
    }

    #[test]
    fn a_message_runs_a_skill_only_when_its_first_word_is_a_skills_command() {
        let commands = [
            CommandChoice { name: "review".into(), description: String::new(), hint: None, kind: "skill".into(), insert: "/review".into() },
            CommandChoice { name: "compact".into(), description: String::new(), hint: None, kind: "command".into(), insert: "/compact".into() },
        ];
        assert!(runs_skill(&commands, "/review 12"));
        assert!(!runs_skill(&commands, "/compact"), "a built-in command is not a skill");
        assert!(!runs_skill(&commands, "please /review"));
        assert!(!runs_skill(&commands, "/reviewer"));
    }
}
