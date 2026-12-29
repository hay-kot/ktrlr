//! How an ask that did not wait (`ktrl ask create --wait 0`) reads in the transcript of the agent that asked: the call that asked, and the
//! message that brings the answer later (`Ask::late_answer` in `ktrlr-ops` writes it).

use serde_json::Value;

/// What a call that asked and went on says as one line, None for every other call.
pub fn asked_line(tool: &Value) -> Option<String> {
    let command = tool["input"]["command"].as_str().and_then(|command| command.split_once("ktrl ask create")).map(|(_, rest)| rest);
    let is_mcp = tool["name"].as_str().is_some_and(|name| name.ends_with("ask_create"));
    if command.is_none() && !is_mcp || matches!(tool["status"].as_str(), Some("running" | "asking" | "failed" | "denied")) {
        return None;
    }
    let (question, others) = match record(tool["output"].as_str().unwrap_or_default()) {
        Some(ask) if ask["nonblocking"] == true => first_question(&ask),
        Some(_) => return None,
        // An agent that moves a command to the background answers the call before ktrl printed the ask.
        None => match command {
            Some(_) => {
                let arguments = arguments(tool["input"]["command"].as_str()?).filter(|rest| does_not_wait(rest))?;
                (quoted(arguments), 0)
            }
            None if tool["input"]["wait"].as_f64() == Some(0.0) => first_question(&tool["input"]),
            _ => return None,
        },
    };
    let question = question.map(|text| one_line(&text)).filter(|text| !text.is_empty());
    let line = question.map_or_else(|| "Asked you a question".to_owned(), |question| format!("Asked you: {question}"));
    Some(if others == 0 { line } else { format!("{line} (and {others} more)") })
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn record(output: &str) -> Option<Value> {
    let ask = |text: &str| serde_json::from_str::<Value>(text).ok().filter(|v| v["questions"].is_array());
    ask(output.trim()).or_else(|| output.lines().find_map(|line| ask(line.trim())))
}

/// The first question of an ask or of what `ask.create` takes, and how many follow it.
fn first_question(ask: &Value) -> (Option<String>, usize) {
    let questions = ask["questions"].as_array().map_or(&[][..], Vec::as_slice);
    let first = questions.first().map_or(&ask["question"], |q| &q["question"]);
    (first.as_str().map(str::to_owned), questions.len().saturating_sub(1))
}

/// What follows `ktrl ask create` where the shell runs it. A commit message or a search can hold the same words.
fn arguments(command: &str) -> Option<&str> {
    const CALL: &str = "ktrl ask create";
    const ENDS_A_COMMAND: [char; 6] = ['\n', ';', '&', '|', '(', '`'];
    let blank = [' ', '\t'];
    let runs = |before: &str| {
        let folder = |c: char| !c.is_whitespace() && !ENDS_A_COMMAND.contains(&c) && !matches!(c, '"' | '\'');
        let mut before = before.trim_end_matches(folder).trim_end_matches(blank);
        while let Some((rest, _)) = before.rsplit_once(char::is_whitespace).or(Some(("", before))).filter(|(_, word)| word.contains('=') && !word.starts_with('-')) {
            before = rest.trim_end_matches(blank);
        }
        let script = before.strip_suffix(['"', '\'']).map(str::trim_end);
        before.is_empty() || before.ends_with(ENDS_A_COMMAND) || script.is_some_and(|shell| shell.ends_with(" -c") || shell.ends_with(" -lc"))
    };
    command.match_indices(CALL).find(|(at, _)| runs(&command[..*at])).map(|(at, _)| &command[at + CALL.len()..])
}

fn does_not_wait(arguments: &str) -> bool {
    let words: Vec<&str> = arguments.split_whitespace().map(|word| word.trim_end_matches(['"', '\'', ')', ';'])).collect();
    words.contains(&"--wait=0") || words.windows(2).any(|pair| pair == ["--wait", "0"])
}

/// The quoted question right after `ktrl ask create`.
fn quoted(arguments: &str) -> Option<String> {
    let rest = arguments.trim_start();
    let quote = rest.chars().next().filter(|c| matches!(c, '"' | '\''))?;
    let mut text = String::new();
    let mut chars = rest[1..].chars();
    while let Some(c) = chars.next() {
        match c {
            _ if c == quote => return Some(text),
            '\\' if quote == '"' => text.extend(chars.next()),
            _ => text.push(c),
        }
    }
    None
}

/// The message that brings a late answer, taken apart.
#[derive(Debug, PartialEq)]
pub struct LateAnswer {
    /// Each question with its answer, None for one that was left out and for every question of a reply.
    pub questions: Vec<(String, Option<String>)>,
    /// The note, or the reply's text.
    pub words: Option<String>,
    pub replied: bool,
    /// Another agent settled the ask, not the person.
    pub by_agent: bool,
}

/// Reads the message of a late answer. None for any other message, and for one that does not read as the daemon writes it, so no word of it is lost.
pub fn late_answer(text: &str) -> Option<LateAnswer> {
    let (first, body) = text.trim().strip_prefix("Late answer to ")?.split_once("\n\n")?;
    let (id, how) = first.split_once(": ")?;
    let (replied, by_agent) = match how {
        "the person answered your question." | "your question was answered." => (false, false),
        "an agent answered your question, not the person." => (false, true),
        "the person replied and did not pick an answer." | "a reply came with no picked answer." => (true, false),
        "an agent replied, not the person, and did not pick an answer." => (true, true),
        _ => return None,
    };
    if id.contains(char::is_whitespace) {
        return None;
    }
    let body = body.strip_prefix("Question: ")?;
    // Off before the questions: the person's own words can look like one.
    let (asked, words) = match body.split_once(if replied { "\n\nReply: " } else { "\n\nNote: " }) {
        Some((asked, words)) => (asked, Some(words.to_owned())),
        None if replied => return None,
        None => (body, None),
    };
    let questions = asked.split("\n\nQuestion: ").map(|block| {
        if replied {
            return Some((block.to_owned(), None));
        }
        let (question, answer) = block.split_once("\nAnswer: ")?;
        Some((question.to_owned(), Some(answer.to_owned()).filter(|answer| answer != "(left out)")))
    });
    Some(LateAnswer { questions: questions.collect::<Option<_>>()?, words, replied, by_agent })
}

impl LateAnswer {
    /// The message as the feed shows it: each text that was written, with the line that says what it answers. A left out question has only the line.
    pub fn said(&self) -> Vec<(Option<String>, Option<String>)> {
        if self.replied {
            let first = self.questions.first().map_or("", |(question, _)| question);
            let more = self.questions.len().saturating_sub(1);
            let to = self.caption("Reply", first);
            let to = if more == 0 { to } else { format!("{to} (and {more} more)") };
            return vec![(self.words.clone(), Some(to))];
        }
        let mut said: Vec<(Option<String>, Option<String>)> = self
            .questions
            .iter()
            .map(|(question, answer)| (answer.clone(), Some(if answer.is_some() { self.caption("Answer", question) } else { format!("Left out: {}", one_line(question)) })))
            .collect();
        match (said.as_mut_slice(), &self.words) {
            (_, None) => {}
            ([(Some(answer), _)], Some(note)) => *answer = format!("{answer}\n\n{note}"),
            _ => said.push((self.words.clone(), None)),
        }
        said
    }

    fn caption(&self, what: &str, question: &str) -> String {
        let question = one_line(question);
        if self.by_agent { format!("{what} by an agent to: {question}") } else { format!("{what} to: {question}") }
    }
}

#[cfg(test)]
mod tests {
    use super::{LateAnswer, asked_line, late_answer};
    use serde_json::{Value, json};

    const PRINTED: &str = r#"{"agent":"claude","id":"local/ask-1","nonblocking":true,"questions":[{"id":"q1","question":"Which\ncolor?"}],"status":"pending"}"#;

    fn shell(command: &str, output: &str) -> Value {
        json!({"name": "Bash", "kind": "shell", "status": "completed", "input": {"command": command}, "output": output})
    }

    #[test]
    fn a_call_that_asked_and_went_on_says_its_question() {
        assert_eq!(asked_line(&shell("ktrl ask create --input ask.json", PRINTED)).as_deref(), Some("Asked you: Which color?"), "the printed ask has the question");
        let backgrounded = "Command continues in the background as shell-1.";
        assert_eq!(asked_line(&shell(r#"/opt/ktrl ask create "Which \"blue\"?" --option A --wait 0"#, backgrounded)).as_deref(), Some(r#"Asked you: Which "blue"?"#));
        assert_eq!(asked_line(&shell("ktrl ask create --wait=0 --input a.json", "")).as_deref(), Some("Asked you a question"));
        let mcp = json!({"name": "mcp__ktrl__ask_create", "status": "completed", "input": {"wait": 0, "questions": [{"question": "Which store?"}, {"question": "Ship it?"}]}});
        assert_eq!(asked_line(&mcp).as_deref(), Some("Asked you: Which store? (and 1 more)"));
    }

    #[test]
    fn a_call_that_waited_failed_or_only_read_an_ask_says_nothing() {
        let waited = PRINTED.replace(r#""nonblocking":true,"#, "");
        assert_eq!(asked_line(&shell("ktrl ask create 'Which?'", &waited)), None);
        assert_eq!(asked_line(&shell("ktrl ask create 'Which?'", "")), None);
        assert_eq!(asked_line(&shell("ktrl ask show ask-1", PRINTED)), None);
        for status in ["running", "asking", "failed", "denied"] {
            let mut call = shell("ktrl ask create 'Which?' --wait 0", "");
            call["status"] = json!(status);
            assert_eq!(asked_line(&call), None, "{status}");
        }
    }

    #[test]
    fn a_late_answer_comes_apart_as_the_daemon_wrote_it() {
        let late = late_answer(include_str!("../tests/late-answer.txt")).unwrap();
        let questions = vec![("Which store?".to_owned(), Some("Table, with[31m an index".to_owned())), ("Ship it?".to_owned(), None)];
        assert_eq!(late, LateAnswer { questions, words: Some("after lunch".to_owned()), replied: false, by_agent: false });
        let some = |text: &str| Some(text.to_owned());
        assert_eq!(late.said(), [(some("Table, with[31m an index"), some("Answer to: Which store?")), (None, some("Left out: Ship it?")), (some("after lunch"), None)]);
    }

    #[test]
    fn one_answer_carries_its_note_and_a_reply_names_the_first_question() {
        let one = late_answer("Late answer to ask-1: the person answered your question.\n\nQuestion: Which?\nAnswer: Teal\n\nNote: the dark one").unwrap();
        assert_eq!(one.said(), [(Some("Teal\n\nthe dark one".to_owned()), Some("Answer to: Which?".to_owned()))]);
        let reply = late_answer("Late answer to ask-1: the person replied and did not pick an answer.\n\nQuestion: A?\n\nQuestion: B?\n\nReply: tomorrow").unwrap();
        assert_eq!(reply.said(), [(Some("tomorrow".to_owned()), Some("Reply to: A? (and 1 more)".to_owned()))]);
    }

    #[test]
    fn the_answer_of_an_agent_does_not_read_as_the_persons() {
        let said = |how: &str, end: &str| late_answer(&format!("Late answer to ask-1: {how}\n\nQuestion: A?{end}")).expect(how).said()[0].1.clone().unwrap();
        assert_eq!(said("an agent answered your question, not the person.", "\nAnswer: Teal"), "Answer by an agent to: A?");
        assert_eq!(said("an agent replied, not the person, and did not pick an answer.", "\n\nReply: later"), "Reply by an agent to: A?");
        assert_eq!(said("your question was answered.", "\nAnswer: Teal"), "Answer to: A?");
        assert_eq!(said("a reply came with no picked answer.", "\n\nReply: later"), "Reply to: A?");
    }

    #[test]
    fn a_reply_that_looks_like_a_question_keeps_every_word() {
        let late = late_answer("Late answer to ask-1: the person replied and did not pick an answer.\n\nQuestion: A?\n\nReply: see below\n\nQuestion: why not B?").unwrap();
        assert_eq!(late.said(), [(Some("see below\n\nQuestion: why not B?".to_owned()), Some("Reply to: A?".to_owned()))]);
        assert_eq!(late_answer("Late answer to ask-1: the person replied and did not pick an answer.\n\nQuestion: A?"), None, "no reply in it");
    }

    #[test]
    fn a_command_that_only_names_the_call_asked_nothing() {
        for command in [r#"git commit -m "docs: say that ktrl ask create --wait 0 returns at once""#, r#"echo "ktrl ask create 'Which?' --wait 0""#, "rg 'ktrl ask create' --wait 0"] {
            assert_eq!(asked_line(&shell(command, "done")), None, "{command}");
        }
        for command in [
            "cd /r/app && ktrl ask create 'Which?' --wait 0",
            "make test\n  ktrl ask create 'Which?' --wait 0",
            "KTRLR_TOKEN=a B=c ~/bin/ktrl ask create 'Which?' --wait 0",
            r#"/bin/zsh -lc "ktrl ask create 'Which?' --wait 0""#,
        ] {
            assert_eq!(asked_line(&shell(command, "")).as_deref(), Some("Asked you: Which?"), "{command}");
        }
    }

    #[test]
    fn other_messages_stay_as_they_are() {
        for text in [
            "Late answer to your mail: yes",
            "Late answer to ask-1: the person answered your question.",
            "Late answer to ask-1: the person answered your question.\n\nQuestion: no answer line",
            "Add limits",
        ] {
            assert_eq!(late_answer(text), None, "{text}");
        }
    }
}
