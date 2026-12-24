/// The messages the agent was sent that name a command which may leave the conversation (`AgentAdapter::leaves_conversation`), until
/// something answers them: a reset the person's command made, a loss on the way, or a new process.
///
/// No turn's end answers one. The agent can end the turn before a `/clear` and stay silent for seconds before the `/clear` runs, it can
/// take several messages into one turn, and it can start a turn nobody sent, so neither its status nor a count of turns tells that a
/// command ran.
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

    /// The agent ran a command that left. It runs them in the order they were sent, so the ones before it are done too.
    pub(super) fn left(&mut self, leaves: impl Fn(&str) -> bool) {
        if let Some(ran) = self.0.iter().position(|command| leaves(&command.text)) {
            self.0.drain(..=ran);
        }
    }

    /// `message` never reached the agent.
    pub(super) fn lost(&mut self, message: &str) {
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
        leaving.left(|_| true);
        assert!(leaving.waiting(|_| true), "the second one still waits");
        leaving.left(|_| true);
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
        leaving.left(|text| text == "/clear");
        assert!(!leaving.waiting(|_| true), "the person's own ran before it");
    }

    #[test]
    fn a_command_the_agent_never_got_is_not_waited_for() {
        let mut leaving = leaving(&[("c1", "/clear"), ("c2", "/clear")]);
        leaving.lost("c1");
        assert!(leaving.waiting(|_| true), "the other one still waits");
        leaving.lost("c2");
        assert!(!leaving.waiting(|_| true));
    }
}
