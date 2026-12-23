/// The commands that leave the conversation (`AgentAdapter::leaves_conversation`) which the agent has not run yet.
///
/// The agent says nothing about such a command until it leaves, and it can be idle in the view before that: it runs its queue one turn at
/// a time, and claude waits for `SessionEnd` hooks between the turn before a `/clear` and the `/clear`. So the status does not tell that a
/// command ran. A person's own `/new` command runs as a turn and never leaves, which only the end of that turn tells.
///
/// Turns are counted for that. The agent can take several messages into one turn, so the count is at times too high, never too low for
/// that reason: a command then counts as waiting for longer than it does.
#[derive(Default)]
pub(super) struct Leaving {
    /// Turns the agent has yet to end for all it was sent.
    turns_due: usize,
    commands: Vec<Command>,
}

struct Command {
    message: String,
    /// Turns until its own has ended.
    turns_due: usize,
}

impl Leaving {
    /// `in_turn`: a turn runs, which may be one that no message began.
    pub(super) fn sent(&mut self, message: &str, leaves: bool, in_turn: bool) {
        self.turns_due = self.turns_due.max(usize::from(in_turn)) + 1;
        if leaves {
            self.commands.push(Command { message: message.to_owned(), turns_due: self.turns_due });
        }
    }

    pub(super) fn turn_ended(&mut self) {
        self.turns_due = self.turns_due.saturating_sub(1);
        self.commands.iter_mut().for_each(|command| command.turns_due -= 1);
        self.commands.retain(|command| command.turns_due > 0);
    }

    pub(super) fn left(&mut self) {
        if !self.commands.is_empty() {
            self.commands.remove(0);
        }
    }

    /// `message`, which `sent` counted, never reached the agent.
    pub(super) fn lost(&mut self, message: &str) {
        self.turns_due = self.turns_due.saturating_sub(1);
        self.commands.retain(|command| command.message != message);
    }

    pub(super) fn waiting(&self) -> bool {
        !self.commands.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_waits_until_the_agent_leaves_and_not_only_until_the_turn_before_it_ends() {
        let mut leaving = Leaving::default();
        leaving.sent("m1", false, false);
        leaving.sent("m2", false, true);
        leaving.sent("c1", true, true);
        leaving.turn_ended();
        leaving.turn_ended();
        assert!(leaving.waiting());
        leaving.left();
        assert!(!leaving.waiting());
    }

    #[test]
    fn a_command_that_never_leaves_is_done_when_its_own_turn_ends() {
        let mut leaving = Leaving::default();
        leaving.sent("c1", true, false);
        leaving.turn_ended();
        assert!(!leaving.waiting());
    }

    #[test]
    fn a_running_turn_that_no_message_began_counts() {
        let mut leaving = Leaving::default();
        leaving.sent("c1", true, true);
        leaving.turn_ended();
        assert!(leaving.waiting(), "the turn that ended was not the command's");
        leaving.turn_ended();
        assert!(!leaving.waiting());
    }

    #[test]
    fn a_command_the_agent_never_got_is_not_waited_for() {
        let mut leaving = Leaving::default();
        leaving.sent("c1", true, false);
        leaving.sent("c2", true, true);
        leaving.lost("c1");
        assert!(leaving.waiting(), "the other one still waits");
        leaving.lost("c2");
        assert!(!leaving.waiting());
    }
}
