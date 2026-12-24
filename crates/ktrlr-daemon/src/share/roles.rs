//! What each role lets a guest do. This is the one place that maps a role to the capabilities the host tells the guest.

use ::share::wire::{Can, HostMsg, Role};
use ktrlr_ops::agent::share::{ProposalState, ShareDecider, ShareGuestState, ShareRole};
use ktrlr_proto::{ErrorKind, RpcError};

use super::Hosted;

/// What a guest of `role` may send or do. A viewer only reads. Receiving needs no entry.
pub(super) fn can_of(role: ShareRole) -> Vec<Can> {
    match role {
        ShareRole::Viewer => Vec::new(),
        ShareRole::Participant | ShareRole::Editor => vec![Can::Propose, Can::Typing],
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

impl Hosted {
    /// Sets the role of guest `guest` and tells it. The caller holds the state lock, so a proposal that arrives after this is judged by
    /// the new role. Lowering to viewer drops what the guest has waiting and says so; raising a role releases nothing that waits. A guest
    /// that is only requesting has no welcome yet and reads its role from the welcome that `share.allow` sends, so it gets no frame.
    pub(super) fn set_role(&mut self, guest: u8, role: ShareRole, by: ShareDecider, now: u64, host: &str) -> Result<(), RpcError> {
        let id = self.id.clone();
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
            out.push(HostMsg::Role { role: wire_role(role), can: can_of(role), by: host.to_owned() });
        }
        if role == ShareRole::Viewer {
            self.settle_waiting(now, |p| p.guest == guest, ProposalState::Dropped, true);
        }
        if !can_of(role).contains(&Can::Typing)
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
        assert!(can_of(ShareRole::Viewer).is_empty());
        assert_eq!(can_of(ShareRole::Participant), [Can::Propose, Can::Typing]);
    }
}
