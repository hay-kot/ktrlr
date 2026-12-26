//! What each role lets a guest do. This is the one place that maps a role to the capabilities the host tells the guest.

use ::share::wire::{Can, HostMsg, Role};
use ktrlr_ops::agent::share::{ProposalState, ShareDecider, ShareDeciderKind, ShareGuestState, ShareRole};
use ktrlr_proto::{ErrorKind, RpcError};

use super::proposals::shown_name;
use super::{Guest, Hosted};

/// What the daemon does for an Editor on its own, one item at a time and in the order the guests asked. The state lock is never held while
/// it runs: it sends to the agent, which can wait.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RoleWork {
    /// Send the waiting proposal `proposal` of `share` as the Editor's own message, if the agent still asks the host before it changes anything.
    Approve { share: String, proposal: String },
    /// Stop the agent of `share` for guest `guest`, if it is still an allowed Editor.
    Stop { share: String, guest: u8 },
}

/// A mode in which an agent asks the host before it changes anything, with the words the host reads about what an Editor gets in it.
struct AskingMode {
    program: &'static str,
    mode: &'static str,
    /// The mode as its agent's own screen names it.
    label: &'static str,
    /// What the agent does without asking in this mode, as the host's confirm says it.
    unasked: &'static str,
}

/// The modes that ask before they change anything. `asks_before_changes` and `editor_effect` both read this table, so the rule and the words the
/// host reads before it makes an Editor change together.
const ASKING_MODES: &[AskingMode] = &[AskingMode {
    program: "codex",
    mode: "read-only",
    label: "Read only",
    unasked: "can run commands and read any file on this computer without asking, and {guest} sees what it reads. It cannot change files or reach the network.",
}];

/// What the host reads before it makes `guest` an Editor of a share of `program`: what an Editor's words do, and when they wait. The guest's name is
/// put in here so the app shows the text as it is.
pub(crate) fn editor_effect(program: &str, guest: &str) -> String {
    let guest = shown_name(guest);
    let Some(asking) = ASKING_MODES.iter().find(|asking| asking.program == program) else {
        return format!("{program} has no mode where an Editor skips approval yet, so {guest}'s messages still wait for your approval.");
    };
    let unasked = asking.unasked.replace("{guest}", &guest);
    format!(
        "What {guest} writes goes straight to {program} on this computer, without your approval, while {program} is in {label}. {program} {unasked} In any other mode, {guest}'s messages wait for your approval.",
        label = asking.label,
    )
}

/// Whether the agent `program` asks the host before it changes anything while in `mode`. Only then may an Editor's message skip the host's
/// approval: what the agent does on a guest's word stays what the host's own approval would have let it do.
///
/// This is the one table. It is true for codex's `read-only` alone. claude's `default` and `plan` are false on purpose: its Plan mode ran
/// curl and a web fetch unasked in a probe, and Default follows the host's own allow rules, so neither asks for every change. It is false for
/// every other mode, pi, ACP agents and any word this build does not know. It is a share fact, so `ModeInfo` and the locked API stay as they are.
pub(crate) fn asks_before_changes(program: &str, mode: &str) -> bool {
    ASKING_MODES.iter().any(|asking| asking.program == program && asking.mode == mode)
}

/// What a guest of `role` may send or do. A viewer only reads. An Editor's `Send` stands only while `brake_holds`: the agent asks the host
/// before it changes anything, so a message that skips the host's approval cannot do more than the host's approval would have let through.
pub(super) fn can_of(role: ShareRole, brake_holds: bool) -> Vec<Can> {
    match role {
        ShareRole::Viewer => Vec::new(),
        ShareRole::Participant => vec![Can::Propose, Can::Chat, Can::Typing],
        ShareRole::Editor if brake_holds => vec![Can::Propose, Can::Send, Can::Stop, Can::Chat, Can::Typing],
        ShareRole::Editor => vec![Can::Propose, Can::Stop, Can::Chat, Can::Typing],
    }
}

pub(super) fn wire_role(role: ShareRole) -> Role {
    match role {
        ShareRole::Viewer => Role::Viewer,
        ShareRole::Participant => Role::Participant,
        ShareRole::Editor => Role::Editor,
    }
}

/// The role a guest shows for what the host sent. A role this build does not know shows as none: the guest acts on `can` alone.
pub(super) fn role_of_wire(role: Role) -> Option<ShareRole> {
    match role {
        Role::Viewer => Some(ShareRole::Viewer),
        Role::Participant => Some(ShareRole::Participant),
        Role::Editor | Role::Admin => Some(ShareRole::Editor),
        Role::Other => None,
    }
}

pub(super) fn can_word(can: Can) -> &'static str {
    match can {
        Can::Propose => "propose",
        Can::Send => "send",
        Can::Stop => "stop",
        Can::Chat => "chat",
        Can::Typing => "typing",
        Can::Other => "other",
    }
}

/// The words a guest reads when its role stays and its `can` moves: the host switched the agent's mode, so its messages now go straight
/// to the agent or wait for the host again.
pub(super) fn send_note(can: &[Can]) -> String {
    if can.contains(&Can::Send) { "Your messages now go straight to the agent".to_owned() } else { "Your messages wait for the host's approval".to_owned() }
}

/// The words a guest reads when the host changes its role.
pub(super) fn role_note(by: &str, role: Role) -> String {
    let who = if by.trim().is_empty() { "The host" } else { by.trim() };
    match role {
        Role::Viewer => format!("{who} made you a Viewer"),
        Role::Participant => format!("{who} made you a Participant"),
        Role::Editor | Role::Admin => format!("{who} made you an Editor"),
        Role::Other => format!("{who} changed your role"),
    }
}

fn conflict(message: String) -> RpcError {
    RpcError::new(ErrorKind::Conflict, message)
}

impl Hosted {
    /// Marks proposal `id`, which `guest` just made, for the daemon to send when the guest is an allowed Editor whose messages skip approval now.
    /// Answers whether it did. The mark is only a request: `role_decider` and the conversation check again when the message is sent.
    pub(super) fn mark_by_role(&mut self, guest: u8, id: &str) -> bool {
        let sends = self.guests.iter().any(|g| g.id == guest && g.state == ShareGuestState::Allowed && g.role == ShareRole::Editor) && self.can(ShareRole::Editor).contains(&Can::Send);
        let Some(proposal) = self.proposals.iter_mut().find(|p| sends && p.view.id == id && p.view.guest == guest && p.view.state == ProposalState::Waiting) else { return false };
        proposal.view.by_role = true;
        true
    }

    /// Whether a stop from `guest` may reach the agent: it is allowed in and its role lists stop, at this moment.
    pub(super) fn may_stop(&self, guest: u8) -> bool {
        self.ended.is_none() && self.guests.iter().any(|g| g.id == guest && g.state == ShareGuestState::Allowed && can_of(g.role, false).contains(&Can::Stop))
    }

    /// Who the log names for the message of proposal `id` that the daemon sends by its own rule: the Editor, checked now. A proposal that was
    /// not marked, or whose guest is no longer an allowed Editor, is a conflict and stays an ordinary card.
    pub(super) fn role_decider(&self, id: &str) -> Result<ShareDecider, RpcError> {
        let Some(view) = self.proposals.iter().find(|p| p.view.id == id).map(|p| &p.view) else {
            return Err(conflict(format!("share {} has no proposal {id}", self.id)));
        };
        let name = shown_name(&view.author_name);
        if !view.by_role {
            return Err(conflict(format!("{name}'s message is not marked to go without your approval")));
        }
        if !self.guests.iter().any(|g| g.id == view.guest && g.state == ShareGuestState::Allowed && g.role == ShareRole::Editor) {
            return Err(conflict(format!("{name} is no longer an Editor")));
        }
        Ok(ShareDecider { kind: ShareDeciderKind::Role, name: format!("Editor {name}") })
    }

    /// Takes the mark off proposal `id` when it still waits, and keeps why: it is an ordinary card now. Answers whether the proposal changed.
    pub(super) fn decline_by_role(&mut self, id: &str, why: String) -> bool {
        let Some(proposal) = self.proposals.iter_mut().find(|p| p.view.id == id && p.view.state == ProposalState::Waiting && p.view.by_role) else { return false };
        proposal.view.by_role = false;
        proposal.view.declined = Some(why);
        true
    }

    /// What a guest of `role` may do in this share right now.
    pub(super) fn can(&self, role: ShareRole) -> Vec<Can> {
        can_of(role, self.brake.is_ok())
    }

    /// The line the host reads beside an Editor while its messages still wait for approval, with the reason. None for any other role, and
    /// while the Editor's messages go straight to the agent.
    pub(super) fn approval_on(&self, guest: &Guest) -> Option<String> {
        let in_share = matches!(guest.state, ShareGuestState::Requesting | ShareGuestState::Allowed | ShareGuestState::Lost);
        let why = self.brake.as_ref().err().filter(|_| guest.role == ShareRole::Editor && in_share)?;
        Some(format!("approval on: {why}"))
    }

    /// Moves the brake and, when an Editor's `Send` turns on or off, tells each allowed Editor its new `can` at once, so its screen never
    /// says "goes straight to the agent" while the message would wait. Whether the host's view changed (the reason is part of it).
    pub(super) fn set_brake(&mut self, brake: Result<(), String>, host: &str) -> bool {
        if self.brake == brake {
            return false;
        }
        let flipped = self.brake.is_ok() != brake.is_ok();
        self.brake = brake;
        if flipped {
            let can = can_of(ShareRole::Editor, self.brake.is_ok());
            for guest in self.guests.iter().filter(|g| g.state == ShareGuestState::Allowed && g.role == ShareRole::Editor) {
                if let Some(out) = &guest.out {
                    out.push(HostMsg::Role { role: Role::Editor, can: can.clone(), by: host.to_owned() });
                }
            }
        }
        true
    }

    /// Sets the role of guest `guest` and tells it. The caller holds the state lock, so a proposal that arrives after this is judged by
    /// the new role. Lowering to viewer drops what the guest has waiting and says so; raising a role releases nothing that waits. A guest
    /// that is only requesting has no welcome yet and reads its role from the welcome that `share.allow` sends, so it gets no frame.
    pub(super) fn set_role(&mut self, guest: u8, role: ShareRole, by: ShareDecider, now: u64, host: &str) -> Result<(), RpcError> {
        let (id, can) = (self.id.clone(), self.can(role));
        if self.ended.is_some() {
            return Err(RpcError::new(ErrorKind::Conflict, format!("share {id} has ended")));
        }
        let Some(found) = self.guests.iter_mut().find(|g| g.id == guest) else {
            return Err(RpcError::new(ErrorKind::NotFound, format!("share {id} has no guest {guest}")).hint("ktrl share show lists the guests"));
        };
        if !matches!(found.state, ShareGuestState::Requesting | ShareGuestState::Allowed | ShareGuestState::Lost) {
            return Err(RpcError::new(ErrorKind::Conflict, format!("guest {guest} of share {id} is not in the share")).hint("ktrl share show says where each guest stands"));
        }
        found.role = role;
        found.role_by = Some(by);
        if found.state == ShareGuestState::Allowed
            && let Some(out) = &found.out
        {
            out.push(HostMsg::Role { role: wire_role(role), can, by: host.to_owned() });
        }
        if role == ShareRole::Viewer {
            self.settle_waiting(now, |p| p.guest == guest, ProposalState::Dropped, true);
        }
        if !can_of(role, false).contains(&Can::Typing)
            && let Some(found) = self.guests.iter_mut().find(|g| g.id == guest)
        {
            found.typing_until = None;
        }
        self.typing_changed(now);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_viewer_can_do_nothing_and_a_participant_can_propose_and_type() {
        for holds in [false, true] {
            assert!(can_of(ShareRole::Viewer, holds).is_empty());
            assert_eq!(can_of(ShareRole::Participant, holds), [Can::Propose, Can::Chat, Can::Typing]);
        }
    }

    #[test]
    fn an_editor_can_send_only_while_the_agent_asks_and_can_always_stop() {
        assert_eq!(can_of(ShareRole::Editor, true), [Can::Propose, Can::Send, Can::Stop, Can::Chat, Can::Typing]);
        assert_eq!(can_of(ShareRole::Editor, false), [Can::Propose, Can::Stop, Can::Chat, Can::Typing]);
    }

    #[test]
    fn the_editor_effect_says_what_an_editor_gets_from_the_same_table_that_decides_it() {
        assert_eq!(
            editor_effect("codex", "Sam Ortiz"),
            "What Sam Ortiz writes goes straight to codex on this computer, without your approval, while codex is in Read only. codex can run commands and read any file on this computer without asking, and Sam Ortiz sees what it reads. It cannot change files or reach the network. In any other mode, Sam Ortiz's messages wait for your approval."
        );
        for program in ["claude", "pi", "gemini", ""] {
            assert_eq!(editor_effect(program, "Sam"), format!("{program} has no mode where an Editor skips approval yet, so Sam's messages still wait for your approval."));
        }
        assert!(editor_effect("claude", "Sam\u{202e}").contains("Sam's"), "a guest's name is cleaned like the host's card");
        assert!(editor_effect("claude", " ").starts_with("claude has no mode where an Editor skips approval yet, so A guest's"));
        for asking in ASKING_MODES {
            assert!(asks_before_changes(asking.program, asking.mode) && editor_effect(asking.program, "G").contains(asking.label), "{}", asking.program);
        }
    }

    #[test]
    fn asks_before_changes_matches_the_design_table() {
        assert!(asks_before_changes("codex", "read-only"));
        for (program, mode) in [
            ("codex", "auto"),
            ("codex", "full-access"),
            ("codex", "Read only"),
            ("claude", "default"),
            ("claude", "plan"),
            ("claude", "acceptEdits"),
            ("claude", "auto"),
            ("claude", "dontAsk"),
            ("claude", "bypassPermissions"),
            ("claude", "manual"),
            ("pi", "read-only"),
            ("pi", "default"),
            ("acp", "read-only"),
            ("gemini", "default"),
            ("opencode", "plan"),
            ("opencode", "build"),
            ("opencode", "read-only"),
            ("codex", ""),
            ("", "read-only"),
            ("something", "new"),
        ] {
            assert!(!asks_before_changes(program, mode), "{program} {mode}");
        }
    }
}
