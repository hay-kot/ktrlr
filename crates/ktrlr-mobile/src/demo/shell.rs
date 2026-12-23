//! One demo terminal's shell: input bytes in, output bytes out. It keeps what a screen needs to show it again: the lines
//! above the prompt, and the line being typed.

use super::commands::{self, Context, Outcome};
use super::keys::{Decoder, Key};
use super::style::{blue, columns, green};
use super::world::now_ms;
use std::collections::VecDeque;

const SCROLLBACK_BYTES: usize = 16 * 1024;
const LINE_BYTES: usize = 500;
const HISTORY: usize = 50;
/// The rows `terminal.read` counts as the screen, above which the caller asks for more.
const SCREEN_ROWS: usize = 24;
/// Turns on bracketed paste, and reverse wrap so that a backspace goes back up a line that wrapped on a narrow screen.
const MODES: &str = "\x1b[?2004h\x1b[?45h";
const CLEAR: &str = "\x1b[H\x1b[2J\x1b[3J";
const NEWLINE: &str = "\r\n";

pub(super) struct Shell {
    host: &'static str,
    /// Relative to the home folder.
    folder: String,
    branch: String,
    keys: Decoder,
    line: String,
    history: Vec<String>,
    /// Which history entry the line shows, and what was typed before the first Up.
    recalled: Option<usize>,
    draft: String,
    /// The lines the running command has yet to print.
    running: VecDeque<String>,
    scrollback: String,
}

impl Shell {
    pub(super) fn new(host: &'static str, folder: String, branch: String) -> Shell {
        Shell { host, folder, branch, keys: Decoder::default(), line: String::new(), history: Vec::new(), recalled: None, draft: String::new(), running: VecDeque::new(), scrollback: String::new() }
    }

    pub(super) fn running(&self) -> bool {
        !self.running.is_empty()
    }

    /// Takes what was typed and answers what the screen gets.
    pub(super) fn input(&mut self, bytes: &[u8]) -> String {
        let mut out = String::new();
        for key in self.keys.push(bytes) {
            self.press(key, &mut out);
        }
        out
    }

    /// The next line of the running command, and the prompt after its last one.
    pub(super) fn step(&mut self) -> String {
        let mut out = String::new();
        if let Some(line) = self.running.pop_front() {
            self.print(&line, &mut out);
            if !self.running() {
                out += &self.prompt();
            }
        }
        out
    }

    /// Runs `command` to its end, as work done before anyone looked.
    pub(super) fn ran(&mut self, command: &str) {
        self.line = command.to_owned();
        self.enter(&mut String::new());
        while self.running() {
            self.step();
        }
    }

    /// A line that no command printed.
    pub(super) fn note(&mut self, line: &str) {
        self.print(line, &mut String::new());
    }

    /// Everything a new screen needs to look like this one.
    pub(super) fn paint(&self) -> String {
        let mut out = format!("{MODES}{}", self.scrollback);
        if !self.running() {
            out += &self.prompt();
            out += &self.line;
        }
        out
    }

    /// The screen and `history` rows above it as plain text.
    pub(super) fn text(&self, history: usize) -> String {
        let plain = without_escapes(&self.paint());
        let rows: Vec<&str> = plain.lines().collect();
        rows[rows.len().saturating_sub(SCREEN_ROWS.saturating_add(history))..].join("\n")
    }

    fn prompt(&self) -> String {
        let folder = if self.folder.is_empty() { "~".to_owned() } else { format!("~/{}", self.folder) };
        format!("{} {} % ", green(&format!("demo@{}", self.host)), blue(&folder))
    }

    fn keep(&mut self, text: &str) {
        self.scrollback += text;
        let excess = self.scrollback.len().saturating_sub(SCROLLBACK_BYTES);
        if excess > 0 {
            // Whole lines go, so no escape sequence or character is cut.
            let end = self.scrollback.as_bytes()[excess..].iter().position(|byte| *byte == b'\n').map_or(self.scrollback.len(), |at| excess + at + 1);
            self.scrollback.drain(..end);
        }
    }

    fn print(&mut self, line: &str, out: &mut String) {
        let line = format!("{line}{NEWLINE}");
        *out += &line;
        self.keep(&line);
    }

    /// Leaves the typed line behind, with `mark` after it.
    fn commit(&mut self, mark: &str, out: &mut String) {
        let committed = format!("{}{}{mark}{NEWLINE}", self.prompt(), self.line);
        self.keep(&committed);
        *out += mark;
        *out += NEWLINE;
        self.line.clear();
        self.recalled = None;
    }

    fn press(&mut self, key: Key, out: &mut String) {
        if self.running() {
            if key == Key::Interrupt {
                self.running.clear();
                self.print("^C", out);
                *out += &self.prompt();
            }
            return;
        }
        match key {
            Key::Char(c) if self.line.len() < LINE_BYTES => {
                self.line.push(c);
                out.push(c);
            }
            Key::Char(_) => {}
            Key::Enter => self.enter(out),
            Key::Backspace => self.backspace(out),
            Key::ClearLine => self.replace_line(String::new(), out),
            Key::Up => self.recall_older(out),
            Key::Down => self.recall_newer(out),
            Key::Interrupt => {
                self.commit("^C", out);
                *out += &self.prompt();
            }
            Key::EndOfInput if self.line.is_empty() => {
                self.commit("", out);
                self.print("Close this terminal from the app.", out);
                *out += &self.prompt();
            }
            Key::EndOfInput => {}
            Key::ClearScreen => {
                self.scrollback.clear();
                *out += CLEAR;
                *out += &self.prompt();
                *out += &self.line;
            }
        }
    }

    fn enter(&mut self, out: &mut String) {
        let command = self.line.trim().to_owned();
        self.commit("", out);
        self.remember(&command);
        let outcome = commands::run(&Context { folder: &self.folder, branch: &self.branch, now_ms: now_ms() }, &command);
        match outcome {
            Outcome::Print(lines) => lines.iter().for_each(|line| self.print(line, out)),
            Outcome::Steps(lines) => {
                self.running = lines.into();
                *out += &self.step();
                return;
            }
            Outcome::ChangeFolder(folder) => self.folder = folder,
            Outcome::Clear => {
                self.scrollback.clear();
                *out += CLEAR;
            }
        }
        *out += &self.prompt();
    }

    fn backspace(&mut self, out: &mut String) {
        // A combining mark has no column of its own, so it goes with the character under it.
        while let Some(c) = self.line.pop() {
            if columns(c) > 0 {
                erase(columns(c), out);
                break;
            }
        }
    }

    fn replace_line(&mut self, line: String, out: &mut String) {
        erase(self.line.chars().map(columns).sum(), out);
        *out += &line;
        self.line = line;
    }

    fn remember(&mut self, command: &str) {
        if command.is_empty() || self.history.last().is_some_and(|last| last == command) {
            return;
        }
        self.history.push(command.to_owned());
        if self.history.len() > HISTORY {
            self.history.remove(0);
        }
    }

    fn recall_older(&mut self, out: &mut String) {
        let at = match self.recalled {
            Some(at) => at.saturating_sub(1),
            None if self.history.is_empty() => return,
            None => {
                self.draft = self.line.clone();
                self.history.len() - 1
            }
        };
        self.recalled = Some(at);
        self.replace_line(self.history[at].clone(), out);
    }

    fn recall_newer(&mut self, out: &mut String) {
        let Some(at) = self.recalled else { return };
        self.recalled = Some(at + 1).filter(|at| *at < self.history.len());
        let line = self.recalled.map_or_else(|| std::mem::take(&mut self.draft), |at| self.history[at].clone());
        self.replace_line(line, out);
    }
}

fn erase(cells: usize, out: &mut String) {
    for _ in 0..cells {
        *out += "\x08 \x08";
    }
}

/// Drops the colour and mode sequences the shell writes itself.
fn without_escapes(text: &str) -> String {
    let mut plain = String::new();
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        match c {
            '\x1b' => {
                chars.by_ref().skip(1).find(char::is_ascii_alphabetic);
            }
            '\r' => {}
            c => plain.push(c),
        }
    }
    plain
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo::style::WIDTH;

    fn shell() -> Shell {
        Shell::new("demo-mac", "code/recipes".into(), "main".into())
    }

    /// What the screen holds, without the prompts' colours.
    fn text(shell: &Shell) -> String {
        shell.text(1000)
    }

    fn last_line(shell: &Shell) -> String {
        text(shell).lines().last().unwrap_or_default().to_owned()
    }

    #[test]
    fn the_line_is_edited_before_it_runs() {
        let mut shell = shell();
        assert_eq!(shell.input(b"ecx"), "ecx");
        assert_eq!(shell.input(b"\x7f"), "\x08 \x08");
        shell.input(b"ho hi\r");
        assert!(text(&shell).contains("% echo hi\nhi\n"), "{}", text(&shell));

        shell.input(b"nonsense\x15pwd\r");
        assert!(text(&shell).contains("% pwd\n/Users/demo/code/recipes\n"));
        shell.input(b"half\x03");
        assert!(last_line(&shell).ends_with("% "));
        assert!(text(&shell).contains("% half^C\n"));
        shell.input(b"\x04");
        assert!(text(&shell).contains("Close this terminal from the app."));
        assert!(shell.input(b"\x0c").starts_with(CLEAR));
        assert!(!text(&shell).contains("pwd"), "cleared");
    }

    #[test]
    fn up_and_down_walk_the_history_and_return_to_what_was_typed() {
        let mut shell = shell();
        shell.input(b"echo one\recho two\rdra");
        for (keys, line) in [(&b"\x1b[A"[..], "echo two"), (b"\x1b[A", "echo one"), (b"\x1b[A", "echo one"), (b"\x1b[B", "echo two"), (b"\x1bOB", "dra"), (b"\x1b[B", "dra")] {
            shell.input(keys);
            assert!(last_line(&shell).ends_with(&format!("% {line}")), "{}", last_line(&shell));
        }
    }

    #[test]
    fn a_sequence_or_a_character_cut_in_two_waits_for_the_rest() {
        let mut shell = shell();
        shell.input(b"echo one\r");
        assert_eq!(shell.input(b"\x1b["), "");
        assert_eq!(shell.input(b"A"), "echo one");
        shell.input(b"\x15");

        let accented = "\u{e9}\u{1f35c}".as_bytes();
        assert_eq!(shell.input(&accented[..1]), "");
        assert_eq!(shell.input(&accented[1..4]), "\u{e9}");
        assert_eq!(shell.input(&accented[4..]), "\u{1f35c}");
        assert_eq!(shell.input(b"\x7f"), "\x08 \x08\x08 \x08", "a wide character takes two columns");
    }

    #[test]
    fn other_sequences_do_nothing_and_a_paste_does_not_run() {
        let mut shell = shell();
        assert_eq!(shell.input(b"\x1b[C\x1b[1;5D\x1b[3~\x1bb\x1bOP"), "");
        assert_eq!(shell.input(b"\x1b[200~echo a\rb\n\x1b[201~"), "echo a b ");
        shell.input(b"\r");
        assert!(text(&shell).contains("\na b\n"), "{}", text(&shell));
    }

    #[test]
    fn an_unknown_command_says_what_this_shell_is() {
        let mut shell = shell();
        shell.input(b"vim notes\r");
        let said = text(&shell).replace('\n', " ");
        assert!(said.contains("vim: this is a demo shell. Type help to see what it"), "{said}");
    }

    #[test]
    fn every_output_line_is_narrower_than_a_phone() {
        let mut shell = shell();
        let long = "word ".repeat(30) + &"x".repeat(150);
        let typed =
            ["help", "ls ~", "ls ~/code/recipes/src", "git status", "git log", "bun test", "date", "cat README.md", &format!("echo {long}"), &long, &format!("cat {long}"), &format!("cd {long}")];
        for command in typed {
            shell.note("--");
            shell.ran(command);
            let all = text(&shell);
            let output = all.rsplit_once("--\n").unwrap().1.lines().skip(1);
            for line in output.filter(|line| !line.contains(" % ")) {
                assert!(line.chars().map(columns).sum::<usize>() < WIDTH, "{command}: {line}");
            }
        }
    }

    #[test]
    fn cd_moves_the_prompt_through_the_made_up_folders() {
        let mut shell = shell();
        shell.input(b"cd src/units\r");
        assert!(last_line(&shell).contains("~/code/recipes/src/units %"));
        shell.input(b"cat convert.ts\rcd ../../..\r");
        assert!(text(&shell).contains("export function scale") && last_line(&shell).contains("~/code %"));
        shell.input(b"cd nowhere\rcd\r");
        assert!(text(&shell).contains("cd: nowhere: no such folder") && last_line(&shell).contains("demo@demo-mac ~ %"));
    }

    #[test]
    fn a_running_command_takes_only_ctrl_c() {
        let mut shell = shell();
        shell.input(b"bun test\r");
        assert!(shell.running() && shell.step().contains("(pass)"));
        assert_eq!(shell.input(b"ls\r"), "");
        assert!(shell.input(b"\x03").starts_with("^C\r\n"));
        assert!(!shell.running() && !text(&shell).contains("Ran 4 tests"));
    }

    #[test]
    fn the_screen_and_the_history_stay_bounded() {
        let mut shell = shell();
        for n in 0..2000 {
            shell.ran(&format!("echo line {n}"));
        }
        assert!(shell.scrollback.len() <= SCROLLBACK_BYTES && shell.history.len() == HISTORY);
        assert!(text(&shell).contains("line 1999") && !text(&shell).contains("line 3\n"));
        shell.input(&[b'x'; 2000]);
        assert_eq!(shell.line.len(), LINE_BYTES);
    }
}
