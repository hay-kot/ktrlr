/// The messages the agent was sent that name a command which may leave the conversation (`AgentAdapter::leaves_conversation`), until
/// something answers them: a reset the person's command made, the end of a turn that names them, a loss on the way, or a new process.
///
/// A turn's end that names no message answers none. The agent can end the turn before a `/clear` and stay silent for seconds before the
/// `/clear` runs, it can take several messages into one turn, and it can start a turn nobody sent, so neither its status nor a count of turns
/// tells that a command ran.
///
/// A person can have a command of the same name, which runs as a turn and never leaves. Whose command runs is decided when it runs, not
/// when it is sent, so each question here goes by the `leaves` of now: what the agent's newest command list says of the text.
#[derive(Default)]
pub(super) struct Leaving(Vec<Command>);

struct Command {
    message: String,
    text: String,
}

impl Leaving {
    pub(super) fn sent(&mut self, message: &str, text: &str) {
        self.0.push(Command { message: message.to_owned(), text: text.to_owned() });
    }

    /// The agent ran a command that left, of the message `named` when it says which. It runs them in the order they were sent, so the ones
    /// before it are done too. claude names a uuid of its own for a message that came without one, as an earlier daemon sent them: then it is
    /// the first command that leaves.
    pub(super) fn left(&mut self, named: Option<&str>, leaves: impl Fn(&str) -> bool) {
        let by_name = self.0.iter().position(|command| named == Some(command.message.as_str()));
        if let Some(ran) = by_name.or_else(|| self.0.iter().position(|command| leaves(&command.text))) {
            self.0.drain(..=ran);
        }
    }

    /// `message` never reached the agent, or the turn that took it in ended. A command that leaves is gone by that end: its reset comes first.
    pub(super) fn settled(&mut self, message: &str) {
        self.0.retain(|command| command.message != message);
    }

    pub(super) fn waiting(&self, leaves: impl Fn(&str) -> bool) -> bool {
        self.0.iter().any(|command| leaves(&command.text))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn leaving(sent: &[(&str, &str)]) -> Leaving {
        let mut leaving = Leaving::default();
        sent.iter().for_each(|(message, text)| leaving.sent(message, text));
        leaving
    }

    #[test]
    fn each_reset_answers_one_command() {
        let mut leaving = leaving(&[("c1", "/clear"), ("c2", "/clear")]);
        leaving.left(None, |_| true);
        assert!(leaving.waiting(|_| true), "the second one still waits");
        leaving.left(None, |_| true);
        assert!(!leaving.waiting(|_| true));
    }

    #[test]
    fn a_persons_own_command_waits_for_nothing_until_the_agents_own_takes_its_name() {
        let leaving = leaving(&[("c1", "/new")]);
        assert!(!leaving.waiting(|text| text == "/clear"));
        assert!(leaving.waiting(|_| true));
    }

    #[test]
    fn a_reset_answers_the_command_that_leaves_and_not_a_persons_own_before_it() {
        let mut leaving = leaving(&[("c1", "/new"), ("c2", "/clear")]);
        leaving.left(None, |text| text == "/clear");
        assert!(!leaving.waiting(|_| true), "the person's own ran before it");
    }

    #[test]
    fn a_reset_that_names_its_command_answers_that_one_whatever_the_list_says() {
        let mut leaving = leaving(&[("c1", "/new"), ("c2", "/new"), ("c3", "/clear")]);
        leaving.left(Some("c2"), |text| text == "/clear");
        assert!(leaving.waiting(|text| text == "/clear"), "the last one still waits");
        assert!(!leaving.waiting(|text| text == "/new"));
    }

    #[test]
    fn a_reset_that_names_a_message_nobody_knows_answers_the_first_command_that_leaves() {
        let mut leaving = leaving(&[("c1", "/clear"), ("c2", "/clear")]);
        leaving.left(Some("claudes-own"), |_| true);
        assert!(leaving.waiting(|_| true), "the second one still waits");
        leaving.left(Some("c2"), |_| true);
        assert!(!leaving.waiting(|_| true));
    }

    #[test]
    fn a_turn_that_ends_answers_only_the_command_it_took_in() {
        let mut leaving = leaving(&[("c1", "/new"), ("c2", "/clear")]);
        leaving.settled("c1");
        assert!(!leaving.waiting(|text| text == "/new"));
        assert!(leaving.waiting(|text| text == "/clear"));
    }

    #[test]
    fn a_command_the_agent_never_got_is_not_waited_for() {
        let mut leaving = leaving(&[("c1", "/clear"), ("c2", "/clear")]);
        leaving.settled("c1");
        assert!(leaving.waiting(|_| true), "the other one still waits");
        leaving.settled("c2");
        assert!(!leaving.waiting(|_| true));
    }
}
