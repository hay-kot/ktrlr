//! A numbered-choice question read from a terminal's visible text, for the terminals of blocked agents.
//!
//! Agents that run in a terminal (claude's question tool and permission dialog) draw a menu: a question line, then
//! options numbered from 1, one selected with a marker, and a footer of key hints. Pressing an option's digit picks it. This
//! module finds the last such menu on a screen and gives the question and the options with their digits. The desktop has
//! no reader of this kind (it shows the agent's question through the conversation or an ask card), so the rules are
//! written here; the cases in the tests are the shapes the agents draw, and `tests/fixtures/claude-ask` holds screens
//! recorded from claude's question tool.
//!
//! One digit is one key, so a menu has at most nine options and a longer one is cut at nine.

use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

const SELECTORS: [char; 8] = ['❯', '>', '›', '▶', '→', '*', SCROLLED_UP, '↓'];
/// Marks the first visible option when claude had to scroll the ones above it out of a short terminal.
const SCROLLED_UP: char = '↑';
const RULES: [char; 4] = ['─', '━', '═', '-'];
const BARS: [char; 3] = ['│', '┃', '║'];
const CORNERS: [char; 18] = ['╭', '╮', '╰', '╯', '┌', '┐', '└', '┘', '├', '┤', '┏', '┓', '┗', '┛', '╔', '╗', '╚', '╝'];
/// Lines that may follow the last option: a blank line, a rule, a footer of key hints, a prompt.
const TAIL_LINES: usize = 8;

#[derive(Clone, Debug, PartialEq)]
pub struct TerminalOption {
    /// The key that picks it: 1 to 9.
    pub digit: u8,
    pub label: String,
    /// The explanation under the option, when the agent draws one, joined over the lines it wraps to.
    pub detail: Option<String>,
    /// Whether its checkbox is on. None for an option with no checkbox.
    pub picked: Option<bool>,
}

impl TerminalOption {
    /// What the option says, the same in a terminal of any width. A label that wraps continues where the explanation starts, so only both
    /// together stay the same.
    pub fn words(&self) -> String {
        option_words(&self.label, self.detail.as_deref())
    }
}

pub fn option_words(label: &str, detail: Option<&str>) -> String {
    squeezed(label.chars().chain(detail.unwrap_or_default().chars()))
}

#[derive(Clone, Debug, PartialEq)]
pub struct TerminalQuestion {
    pub question: String,
    /// The options that one key picks. The row for an answer of the person's own is not among them.
    pub options: Vec<TerminalOption>,
    /// The digit of the row that takes a typed answer ("Type something else").
    pub other: Option<u8>,
    /// The options have checkboxes, and a digit only turns one on or off.
    pub multi: bool,
    /// The selection is on the row that sends the checked options.
    pub on_submit: bool,
    /// The typed answer's row takes text now, so a digit would be typed into it.
    pub typing: bool,
    /// How many options the terminal has no room for.
    pub hidden: u32,
    /// What this question is told apart by: the words above the options, so that two dialogs with the same last line ("Do you want to
    /// proceed?") and another command over it differ. The same in a terminal of any width.
    pub seen: String,
}

/// What a blocked terminal's screen says about its question.
#[derive(Clone, Debug, PartialEq)]
pub enum Screen {
    Menu(TerminalQuestion),
    /// A question is open, but it is no menu that can be read: the terminal is too short for it, or it wants words.
    Unreadable,
    /// The words that a person types into the menu's row take so much room that the menu is not on the screen any more.
    Typing,
    /// Nothing on the screen asks.
    Quiet,
}

pub fn read_screen(text: &str) -> Screen {
    match parse_screen(text) {
        Some(question) if question.typing || !takes_words(text) => Screen::Menu(question),
        // A list among those words reads as a menu too.
        _ if takes_words(text) => Screen::Typing,
        _ if last_words(text).contains("esctocancel") || ends_in_a_prompt(text) => Screen::Unreadable,
        _ => Screen::Quiet,
    }
}

/// Whether claude's key hints are the ones it shows while its row for words is open.
fn takes_words(text: &str) -> bool {
    let hints = last_words(text);
    // It names the editor only on a machine that has one.
    hints.contains("entertosubmitctrl+gtoedit") || hints.contains("entertosubmitesctocancel")
}

/// Whether the screen stops at a question of a program that draws no menu, such as `Overwrite? [y/N]` or `Password:`.
fn ends_in_a_prompt(text: &str) -> bool {
    let last = text.lines().rev().map(str::trim).find(|l| !l.is_empty()).unwrap_or_default().to_lowercase();
    ["?", ":", "[y/n]", "(y/n)", "(yes/no)", "[yes/no]"].iter().any(|end| last.ends_with(end))
}

/// The end of the screen without its spaces, in lower case: a footer of key hints wraps anywhere in a narrow terminal.
fn last_words(text: &str) -> String {
    let mut lines: Vec<&str> = text.lines().rev().filter(|l| !l.trim().is_empty()).take(4).collect();
    lines.reverse();
    squeezed(lines.iter().flat_map(|l| l.chars())).to_lowercase()
}

/// Text without spaces, frames and marks. ASCII signs stay: they tell one command from another.
fn squeezed(text: impl Iterator<Item = char>) -> String {
    text.filter(|c| c.is_alphanumeric() || c.is_ascii_graphic()).collect()
}

/// The last menu on the screen, or None when it shows none. Asks for at least two options, numbered in order from 1, or from
/// the first one in sight when the menu says that it is scrolled.
pub fn parse_screen(text: &str) -> Option<TerminalQuestion> {
    let lines: Vec<&str> = text.lines().collect();
    let mut found: Option<Menu> = None;
    let mut open: Option<Menu> = None;
    for (at, line) in lines.iter().enumerate() {
        let cells = cells_of(line);
        let typed = open.as_ref().is_some_and(|menu| menu.holds_typed(line));
        let numbered: Vec<&Cell> = cells.iter().filter(|c| c.number.is_some() && !typed).collect();
        let continues = open.as_ref().is_some_and(|menu| numbered.first().is_some_and(|c| c.number == Some(menu.last + 1)));
        let starts = numbered.first().is_some_and(|c| c.number == Some(1) || line.trim_start().starts_with(SCROLLED_UP));
        if starts && !continues {
            if let Some(menu) = open.take().filter(Menu::is_menu) {
                found = Some(menu);
            }
            open = Some(Menu::start(at, line, &cells));
        } else if continues {
            open.as_mut().expect("continues implies open").extend(at, line, &cells);
        } else if let Some(menu) = open.as_mut() {
            if !menu.absorb(at, line) {
                if let Some(done) = open.take().filter(Menu::is_menu) {
                    found = Some(done);
                }
            }
        }
    }
    if let Some(menu) = open.filter(Menu::is_menu) {
        found = Some(menu);
    }
    let menu = found?;
    let after = lines.iter().skip(menu.end + 1).filter(|l| !l.trim().is_empty()).count();
    (after <= TAIL_LINES).then(|| menu.into_question(&lines))
}

/// The question and option labels of a blocked terminal's report: `answer: Which lands first? (#88 first · Catalog first)`. The labels carry no
/// digits the screen would confirm, so a client uses this for words only.
pub fn parse_report(msg: &str) -> Option<(String, Vec<String>)> {
    let body = msg.strip_prefix("answer:")?.trim();
    let Some(open) = opening_paren(body) else { return Some((body.to_owned(), Vec::new())) };
    let options = body[open + 1..body.len() - 1].split(" · ").map(|o| o.trim().to_owned()).filter(|o| !o.is_empty()).collect();
    Some((body[..open].trim().to_owned(), options))
}

/// The index of the paren that closes the text's last character, when the text ends in one and that paren follows a space.
fn opening_paren(body: &str) -> Option<usize> {
    if !body.ends_with(')') {
        return None;
    }
    let mut depth = 0;
    for (at, c) in body.char_indices().rev() {
        match c {
            ')' => depth += 1,
            '(' => {
                depth -= 1;
                if depth == 0 {
                    return body[..at].ends_with(' ').then_some(at);
                }
            }
            _ => {}
        }
    }
    None
}

struct Cell {
    number: Option<u8>,
    text: String,
}

/// A line split at its option markers: text before the first one, then each `N. label`. A marker is a number and a dot or paren after
/// the line's start (and its selector) or after a space.
fn cells_of(line: &str) -> Vec<Cell> {
    let line = strip_frame(line);
    let bytes: Vec<(usize, char)> = line.char_indices().collect();
    let mut starts = Vec::new();
    for (i, &(at, c)) in bytes.iter().enumerate() {
        if !c.is_ascii_digit() || (i > 0 && !bytes[i - 1].1.is_whitespace()) {
            continue;
        }
        let digits: String = bytes[i..].iter().map(|&(_, c)| c).take_while(char::is_ascii_digit).collect();
        let mark = bytes.get(i + digits.len()).map(|&(_, c)| c);
        let gap = bytes.get(i + digits.len() + 1).map(|&(_, c)| c);
        if digits.len() <= 2 && matches!(mark, Some('.' | ')')) && gap.is_some_and(char::is_whitespace) {
            starts.push((at, digits.len(), digits.parse::<u8>().unwrap_or(0)));
        }
    }
    if starts.is_empty() {
        return vec![Cell { number: None, text: line.trim().to_owned() }];
    }
    let mut cells = Vec::new();
    let head = line[..starts[0].0].trim();
    if !head.is_empty() {
        cells.push(Cell { number: None, text: head.to_owned() });
    }
    for (n, &(at, digits, number)) in starts.iter().enumerate() {
        let end = starts.get(n + 1).map_or(line.len(), |next| next.0);
        cells.push(Cell { number: Some(number), text: line[at + digits + 1..end].trim().to_owned() });
    }
    cells
}

/// A line without its box borders and selector marker.
fn strip_frame(line: &str) -> &str {
    let line = line.trim().trim_matches(BARS).trim();
    let line = line.strip_prefix(|c| SELECTORS.contains(&c)).map_or(line, |rest| if rest.starts_with(char::is_whitespace) || rest.starts_with(|c: char| c.is_ascii_digit()) { rest } else { line });
    line.trim_start_matches(' ').trim()
}

fn is_rule(line: &str) -> bool {
    let line = line.trim();
    !line.is_empty() && line.chars().all(|c| RULES.contains(&c) || c.is_whitespace())
}

/// Whether the line is a rule or a box border with a title in it, such as `── Order ─────`.
fn is_titled_rule(line: &str) -> bool {
    let line = strip_frame(line).trim_matches(CORNERS);
    let drawn = |c: &char| RULES.contains(c);
    line.chars().take_while(drawn).count() >= 3 || line.chars().rev().take_while(drawn).count() >= 3
}

struct Menu {
    /// The line of the first option, and of the last thing that belongs to the menu.
    first: usize,
    end: usize,
    /// The number of the last option, and its line.
    last: u8,
    last_line: usize,
    on_submit: bool,
    /// The number of the option with the selector before it.
    selected: Option<u8>,
    /// The column of the last option's number.
    column: usize,
    options: Vec<TerminalOption>,
    /// The words before option 1 on its own line ("Which first?" in an inline menu).
    lead: Option<String>,
}

impl Menu {
    fn start(at: usize, line: &str, cells: &[Cell]) -> Menu {
        let lead = cells.first().filter(|c| c.number.is_none()).map(|c| c.text.clone());
        let first = cells.iter().find_map(|c| c.number).unwrap_or(1);
        let mut menu = Menu { first: at, end: at, last: first.saturating_sub(1), last_line: at, on_submit: false, selected: None, column: 0, options: Vec::new(), lead };
        menu.extend(at, line, cells);
        menu
    }

    fn extend(&mut self, at: usize, line: &str, cells: &[Cell]) {
        self.end = at;
        self.last_line = at;
        self.column = column_of(line, strip_frame(line));
        if line.trim_matches(|c: char| c.is_whitespace() || BARS.contains(&c)).starts_with(SELECTORS) {
            self.selected = cells.iter().find_map(|c| c.number);
        }
        for cell in cells {
            let Some(number) = cell.number else { continue };
            if number != self.last + 1 {
                break;
            }
            if number <= 9 {
                let (label, picked) = checkbox(&cell.text);
                self.options.push(TerminalOption { digit: number, label: label.to_owned(), detail: None, picked });
            }
            self.last = number;
        }
    }

    /// Whether the line is inside the selected last option: a list that a person types into the row for words has numbers too.
    fn holds_typed(&self, line: &str) -> bool {
        self.is_menu() && self.selected == Some(self.last) && column_of(line, strip_frame(line)) > self.column
    }

    /// Takes a line that is not an option when it belongs to the menu: an explanation under an option, the row that sends the checked
    /// options, or a blank line or rule between options. False ends the menu.
    fn absorb(&mut self, at: usize, line: &str) -> bool {
        if line.trim().is_empty() || is_rule(line) {
            return true;
        }
        let text = strip_frame(line);
        if matches!(text, "Submit" | "Next") && self.options.iter().any(|o| o.picked.is_some()) {
            self.on_submit = line.trim() != text;
            self.end = at;
            return true;
        }
        let indented = line.len() - line.trim_start().len() >= 3;
        if indented && !self.options.is_empty() {
            let option = self.options.last_mut().expect("checked non-empty");
            match &mut option.detail {
                None => option.detail = Some(text.to_owned()),
                Some(detail) if self.end + 1 == at => {
                    if !(detail.ends_with(breaks_anywhere) && text.starts_with(breaks_anywhere)) {
                        detail.push(' ');
                    }
                    detail.push_str(text);
                }
                Some(_) => {}
            }
            self.end = at;
            true
        } else {
            false
        }
    }

    fn is_menu(&self) -> bool {
        self.options.len() >= 2
    }

    fn into_question(self, lines: &[&str]) -> TerminalQuestion {
        let lead = self.lead.clone().filter(|l| !l.is_empty());
        let mut options = self.options;
        let labels: Vec<&str> = options.iter().map(|o| o.label.as_str()).collect();
        let above = if labels == ["Submit answers", "Cancel"] { answers_above(lines, self.first) } else { question_above(lines, self.first) };
        let after = squeezed(lines[self.end + 1..].iter().flat_map(|l| l.chars())).to_lowercase();
        let row = squeezed(lines[self.last_line..=self.end].iter().flat_map(|l| l.chars())).to_lowercase();
        let typing = self.selected == Some(self.last) && row_takes_words(options.last().is_some_and(|o| o.picked.is_some()), &row, &after);
        let other = options.iter().position(|o| o.label.starts_with("Type something")).map(|at| options.remove(at).digit);
        let mut seen = lead.as_ref().map(|l| squeezed(l.chars())).unwrap_or_default();
        seen.insert_str(0, &words_above(lines, self.first));
        TerminalQuestion {
            question: lead.or(above).unwrap_or_else(|| "Choose an option".to_owned()),
            other,
            multi: options.iter().any(|o| o.picked.is_some()),
            on_submit: self.on_submit,
            typing,
            hidden: hidden_options(&after),
            seen,
            options,
        }
    }
}

/// Whether claude's last row, while it is selected, takes words: a digit would be typed into it. `row` is the row with what stands in and
/// under it, `after` is what stands under the menu, both squeezed.
fn row_takes_words(has_checkbox: bool, row: &str, after: &str) -> bool {
    // Claude offers the editor under other dialogs too, and there a digit still picks. It names it only on a machine that has one. Without
    // it the hints under a checkbox question are those of a plain dialog, and a plan approval has none, only the words under its row.
    after.contains("ctrl+gtoedit") || after.contains("entertosubmitesc") || (has_checkbox && after.contains("entertoconfirmesc")) || row.contains("shift+tabtoapprovewiththisfeedback")
}

/// A label without the checkbox before it, and whether that one is on.
fn checkbox(label: &str) -> (&str, Option<bool>) {
    let mut chars = label.chars();
    let (Some('['), Some(mark), Some(']')) = (chars.next(), chars.next(), chars.next()) else { return (label, None) };
    let rest = chars.as_str();
    if rest.starts_with(char::is_whitespace) && matches!(mark, ' ' | 'x' | 'X' | '✔' | '✓') { (rest.trim(), Some(mark != ' ')) } else { (label, None) }
}

/// The number of a `+3 more options` line.
fn hidden_options(after: &str) -> u32 {
    let Some((before, _)) = after.split_once("moreoption") else { return 0 };
    before.rsplit_once('+').and_then(|(_, n)| n.parse().ok()).unwrap_or(0)
}

/// The answers that claude lists over its last step, one per line.
fn answers_above(lines: &[&str], first: usize) -> Option<String> {
    let says_something = |line: &&str| !strip_frame(line).is_empty() && !is_rule(line);
    let last = lines[..first].iter().rposition(says_something)?;
    let top = lines[..last].iter().rposition(|l| !says_something(l)).map_or(0, |blank| blank + 1);
    let answers: Vec<String> = lines[top..=last].iter().map(|l| strip_frame(l).split_whitespace().collect::<Vec<_>>().join(" ")).collect();
    Some(answers.join("\n"))
}

/// The words above the menu, back to the rule or box border its dialog starts with. A rule right over the question belongs inside the
/// dialog (it closes a diff or a command), so the words over that one count too. A line of hyphens is part of the command or the diff
/// that is asked about: what stands over it can be the only difference between two dialogs.
fn words_above(lines: &[&str], first: usize) -> String {
    let border = |line: &str| {
        let line = line.replace('-', " ");
        is_rule(&line) || is_titled_rule(&line)
    };
    let Some(last) = lines[..first].iter().rposition(|l| !squeezed(l.chars()).is_empty() && !border(l)) else { return String::new() };
    let question = lines[..=last].iter().rposition(|l| strip_frame(l).is_empty() || border(l)).map_or(0, |at| at + 1);
    let mut top = question;
    while top > 0 {
        let line = lines[top - 1];
        let has_more = lines[top..question].iter().any(|l| !border(l) && !squeezed(l.chars()).is_empty());
        if border(line) && has_more {
            break;
        }
        top -= 1;
    }
    squeezed(lines[top..=last].iter().filter(|l| !border(l)).flat_map(|l| l.chars()))
}

/// The closest words above the menu, with the lines they wrap over.
fn question_above(lines: &[&str], first: usize) -> Option<String> {
    let says_something = |line: &&str| !strip_frame(line).is_empty() && !is_rule(line);
    let last = lines[..first].iter().rposition(says_something)?;
    let width = lines.iter().map(|l| l.trim_end().width()).max().unwrap_or(0);
    let mut top = last;
    while top > 0 && says_something(&lines[top - 1]) && !is_titled_rule(lines[top - 1]) && wraps_into(lines[top - 1], lines[top], width) {
        top -= 1;
    }
    let mut question = without_mark(strip_frame(lines[top])).to_owned();
    for line in &lines[top + 1..=last] {
        let text = strip_frame(line);
        if !(question.ends_with(breaks_anywhere) && text.starts_with(breaks_anywhere)) {
            question.push(' ');
        }
        question.push_str(text);
    }
    Some(question).filter(|q| !q.is_empty())
}

/// How far from the widest line's end an agent may wrap: it keeps room for a box border and padding.
const WRAP_MARGIN: usize = 6;
/// A line that ends well before this column ended there by itself. The phone's own terminal is about 50 columns wide, and under 40 with
/// a larger font.
const NARROWEST_TERMINAL: usize = 30;

/// Whether `next` carries on the sentence of `line`: it starts under the same words, and its first word had no room left on `line`.
/// The screen's text does not say how wide the terminal is, so the widest line on it stands in.
fn wraps_into(line: &str, next: &str, width: usize) -> bool {
    let text = strip_frame(line);
    let start = column_of(line, text);
    let words = column_of(line, without_mark(text));
    let next_text = strip_frame(next);
    let next_start = column_of(next, next_text);
    let next_end = next_start + next_text.width();
    let end_with_word = start + text.width() + room_for_first_word(next_text);
    (next_start == start || next_start == words) && end_with_word > next_end.max(NARROWEST_TERMINAL) && end_with_word + WRAP_MARGIN > width
}

/// The columns a line needs free to take the first word of `text`, with the space before it.
fn room_for_first_word(text: &str) -> usize {
    match text.chars().next() {
        Some(c) if breaks_anywhere(c) => c.width().unwrap_or(0),
        _ => 1 + text.chars().take_while(|&c| !c.is_whitespace() && !breaks_anywhere(c)).filter_map(|c| c.width()).sum::<usize>(),
    }
}

/// Chinese and Japanese text has no spaces, so a line of it can end after any character. Korean wraps at its spaces.
fn breaks_anywhere(c: char) -> bool {
    matches!(c, '\u{3000}'..='\u{30ff}' | '\u{3400}'..='\u{4dbf}' | '\u{4e00}'..='\u{9fff}' | '\u{f900}'..='\u{faff}' | '\u{ff00}'..='\u{ff60}' | '\u{20000}'..='\u{3ffff}')
}

/// The column where `part`, a slice of `line`, starts.
fn column_of(line: &str, part: &str) -> usize {
    let at = part.as_ptr() as usize - line.as_ptr() as usize;
    line[..at].width()
}

/// The text without the bullet or other mark before its first word, always a slice of `text` (`column_of` needs that). A mark has a space after it: the `#` of `#88` is part of the word.
fn without_mark(text: &str) -> &str {
    let mut rest = text.trim();
    while !rest.is_empty() && !rest.starts_with(['(', '[', '{', '"', '\'']) {
        let (word, after) = rest.split_at(rest.find(char::is_whitespace).unwrap_or(rest.len()));
        if word.contains(char::is_alphanumeric) {
            break;
        }
        rest = after.trim_start();
    }
    rest
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(text: &str) -> Option<(String, Vec<(u8, String)>)> {
        parse_screen(text).map(|q| (q.question, q.options.into_iter().map(|o| (o.digit, o.label)).collect()))
    }

    fn pairs(items: &[(u8, &str)]) -> Vec<(u8, String)> {
        items.iter().map(|(d, l)| (*d, (*l).to_owned())).collect()
    }

    #[test]
    fn a_menu_with_a_selector_and_a_prompt_gives_its_question_and_digits() {
        let screen = "Which first?
  1. Add the endpoint
  2. Write the tests
  3. Neither
> ";
        assert_eq!(read(screen), Some(("Which first?".into(), pairs(&[(1, "Add the endpoint"), (2, "Write the tests"), (3, "Neither")]))));
    }

    #[test]
    fn claudes_question_menu_has_descriptions_a_rule_and_a_footer() {
        let screen = "
 ☐ Order

Which lands first: PR #88 or the catalog?

❯ 1. #88 first (Recommended)
     Ships the fix now
  2. Catalog first
     Waits on review
  3. Type something.
────────────────────
  4. Chat about this

Enter to select · ↑/↓ to navigate · Esc to cancel
";
        let question = parse_screen(screen).unwrap();
        assert_eq!(question.question, "Which lands first: PR #88 or the catalog?");
        let labels: Vec<_> = question.options.iter().map(|o| (o.digit, o.label.as_str())).collect();
        assert_eq!(labels, [(1, "#88 first (Recommended)"), (2, "Catalog first"), (4, "Chat about this")]);
        assert_eq!(question.other, Some(3), "the row for typed text is no option");
        assert_eq!(question.options[0].detail.as_deref(), Some("Ships the fix now"));
        assert_eq!(question.options[2].detail, None);
    }

    #[test]
    fn claudes_permission_dialog_is_a_menu_too() {
        let screen = " Bash command

   touch perm-claude.txt

 Do you want to proceed?
 ❯ 1. Yes
   2. Yes, and don't ask again for touch commands
   3. No, and tell Claude what to do differently (esc)
";
        assert_eq!(
            read(screen),
            Some(("Do you want to proceed?".into(), pairs(&[(1, "Yes"), (2, "Yes, and don't ask again for touch commands"), (3, "No, and tell Claude what to do differently (esc)")])))
        );
    }

    #[test]
    fn a_menu_drawn_on_one_line_reads_like_one_on_many() {
        assert_eq!(
            read(
                "history
Which first? 1. #88 first  2. Catalog first  3. Neither
"
            ),
            Some(("Which first?".into(), pairs(&[(1, "#88 first"), (2, "Catalog first"), (3, "Neither")])))
        );
        assert_eq!(
            read(
                "1. #88 first  2. Catalog first
"
            ),
            Some(("Choose an option".into(), pairs(&[(1, "#88 first"), (2, "Catalog first")])))
        );
    }

    #[test]
    fn a_box_around_the_menu_is_dropped() {
        let screen = "╭──────────────────╮
│ Pick a branch   │
│ ❯ 1. main       │
│   2. develop    │
╰──────────────────╯
";
        assert_eq!(read(screen), Some(("Pick a branch".into(), pairs(&[(1, "main"), (2, "develop")]))));
    }

    #[test]
    fn the_last_menu_wins_and_a_list_that_does_not_start_at_one_is_no_menu() {
        let screen = "Old question?
1. a
2. b

New question?
1. c
2. d
";
        assert_eq!(read(screen), Some(("New question?".into(), pairs(&[(1, "c"), (2, "d")]))));
        assert_eq!(
            read(
                "Notes
2. second
3. third
"
            ),
            None
        );
        assert_eq!(
            read(
                "Only one?
1. alone
"
            ),
            None
        );
        assert_eq!(
            read(
                "1. one
3. three
"
            ),
            None
        );
    }

    #[test]
    fn a_numbered_list_far_above_the_bottom_is_not_a_question() {
        let mut screen = String::from(
            "Steps:
1. install
2. run
",
        );
        screen.push_str(
            &"working...
"
            .repeat(20),
        );
        assert_eq!(read(&screen), None);
    }

    #[test]
    fn prose_with_numbers_and_empty_text_give_nothing() {
        assert_eq!(
            read(
                "The build took 2. seconds and exited 0.
"
            ),
            None
        );
        assert_eq!(
            read(
                "version 1.2 shipped
"
            ),
            None
        );
        assert_eq!(read(""), None);
    }

    #[test]
    fn a_menu_of_more_than_nine_options_is_cut_at_nine() {
        let screen: String = std::iter::once(
            "Pick:
"
            .to_owned(),
        )
        .chain((1..=12).map(|n| {
            format!(
                "  {n}. option {n}
"
            )
        }))
        .collect();
        let (_, options) = read(&screen).unwrap();
        assert_eq!(options.len(), 9);
        assert_eq!(options[8], (9, "option 9".into()));
    }

    fn question(screen: &str) -> String {
        parse_screen(screen).unwrap().question
    }

    #[test]
    fn a_question_that_wraps_keeps_all_its_lines() {
        let two = "
Reviewed crates/search/src/rank.rs

Should search match aliases, or only the
ingredient name?

❯ 1. Name and aliases
  2. Name only

Enter to select
";
        assert_eq!(question(two), "Should search match aliases, or only the ingredient name?");
        let three = "────────────────────────────────────────────────────────
 ☐ Order

 Two changes are ready and both touch the search.
 Which one lands first, the endpoint from PR #87 or
 #88 with the catalog behind a setting?

 ❯ 1. #87
   2. #88
";
        assert_eq!(question(three), "Two changes are ready and both touch the search. Which one lands first, the endpoint from PR #87 or #88 with the catalog behind a setting?");
        let narrow = "Should search match aliases, or only
the ingredient name?

1. Both
2. Name only
";
        assert_eq!(question(narrow), "Should search match aliases, or only the ingredient name?", "a phone with a large font");
        let marked = "• Should search match aliases, or only
  the ingredient name?

  1. Both
  2. Name only
";
        assert_eq!(question(marked), "Should search match aliases, or only the ingredient name?");
        let boxed = "╭──────────────────────────────────────────────╮
│ Which branch should the fix for the upload   │
│ land on first?                               │
│ ❯ 1. main                                    │
│   2. develop                                 │
╰──────────────────────────────────────────────╯
";
        assert_eq!(question(boxed), "Which branch should the fix for the upload land on first?");
    }

    #[test]
    fn lines_above_the_question_that_are_not_part_of_it_stay_out() {
        let output = "Compiled 214 crates in the release profile in 41 s
Wrote target/release/ktrl
Overwrite the installed one?
1. yes
2. no
";
        assert_eq!(question(output), "Overwrite the installed one?", "a short line ended there by itself");
        let no_wide_line = "Build finished in 12 s
Overwrite the one installed today?
1. yes
2. no
";
        assert_eq!(question(no_wide_line), "Overwrite the one installed today?", "the question itself is wider than where that line ended");
        let short_lines = "Wrote out/ktrl
Overwrite it?
1. yes
2. no
";
        assert_eq!(question(short_lines), "Overwrite it?", "no terminal is that narrow");
        let heading = "────────────────────────────────────────
 ☐ The order of the two pull requests
Which one lands first?
❯ 1. #87
  2. #88
";
        assert_eq!(question(heading), "Which one lands first?", "a heading starts at another column");
        let paragraph = "I looked at the ranking code and at its tests.

Should search match aliases?

1. yes
2. no
";
        assert_eq!(question(paragraph), "Should search match aliases?", "a blank line ends the question");
    }

    #[test]
    fn a_question_keeps_the_symbol_its_first_word_starts_with() {
        for asked in ["#88 or #87?", "--force or --force-with-lease?", "`main` or `develop`?", "¿Cuál va primero?"] {
            assert_eq!(question(&format!("{asked}\n1. a\n2. b\n")), asked);
            assert_eq!(question(&format!("• {asked}\n  1. a\n  2. b\n")), asked, "a mark with a space after it still goes");
        }
        assert_eq!(question("? Pick a branch\n1. a\n2. b\n"), "Pick a branch");
    }

    #[test]
    fn a_rule_with_a_label_above_the_question_stays_out() {
        let asked = "Which of the two pull requests lands first?";
        let long = "─".repeat(40);
        for rule in [format!("── Order {long}"), format!("{long} Order ──"), format!("Order {long}"), format!("--- Order {}", "-".repeat(40))] {
            assert_eq!(question(&format!("{rule}\n{asked}\n1. #87\n2. #88\n")), asked, "{rule}");
        }
        for title in [format!("╭─ Order {long}╮"), format!("┏━ Order {}┓", "━".repeat(40)), format!("├─ Order {long}┤")] {
            assert_eq!(question(&format!("{title}\n│  {asked}     │\n│  1. #87\n│  2. #88\n")), asked, "{title}");
        }
    }

    #[test]
    fn a_line_of_symbols_above_the_question_stays_out() {
        for symbols in ["✻", "…", "***", "· · ·", "⎿", "└──┘", "│ • │"] {
            assert_eq!(question(&format!("{symbols}\nWhich lands first?\n1. #87\n2. #88\n")), "Which lands first?", "{symbols}");
        }
    }

    #[test]
    fn a_wrapped_question_without_spaces_keeps_all_its_lines() {
        let japanese = "──────────────────────────────────────────────────
検索は別名にも一致させるべきですか、それとも材料
の名前だけにしますか?

1. 両方
2. 名前だけ
";
        assert_eq!(question(japanese), "検索は別名にも一致させるべきですか、それとも材料の名前だけにしますか?");
    }

    #[test]
    fn a_wrapped_question_in_korean_keeps_all_its_lines() {
        let korean = "──────────────────────────────────────────────────
검색이 별칭에도 일치해야 합니까, 아니면 재료의
이름에만 일치해야 합니까?

1. 둘 다
2. 이름만
";
        assert_eq!(question(korean), "검색이 별칭에도 일치해야 합니까, 아니면 재료의 이름에만 일치해야 합니까?");
    }

    #[test]
    fn short_output_above_a_question_in_wide_characters_stays_out() {
        let screen = "编译完成
是否覆盖已安装的版本并且重新启动正在运行的所有后台服务和终端?
1. 是
2. 否
";
        assert_eq!(question(screen), "是否覆盖已安装的版本并且重新启动正在运行的所有后台服务和终端?");
    }

    #[test]
    fn a_report_message_gives_the_question_and_labels() {
        assert_eq!(
            parse_report("answer: Which lands first: PR #2268 or the catalog? (#2268 first (Recommended) · Catalog first)"),
            Some(("Which lands first: PR #2268 or the catalog?".into(), vec!["#2268 first (Recommended)".into(), "Catalog first".into()]))
        );
        assert_eq!(parse_report("answer: Open question"), Some(("Open question".into(), vec![])));
        assert_eq!(parse_report("approve Bash: touch x"), None);
    }

    fn recorded(name: &str) -> String {
        std::fs::read_to_string(format!("{}/tests/fixtures/claude-ask/{name}.txt", env!("CARGO_MANIFEST_DIR"))).unwrap()
    }

    fn menu(name: &str) -> TerminalQuestion {
        match read_screen(&recorded(name)) {
            Screen::Menu(question) => question,
            other => panic!("{name}: {other:?}"),
        }
    }

    fn labels(question: &TerminalQuestion) -> Vec<(u8, &str)> {
        question.options.iter().map(|o| (o.digit, o.label.as_str())).collect()
    }

    #[test]
    fn a_recorded_question_gives_its_options_and_the_row_for_typed_text() {
        let one = menu("one");
        assert_eq!(one.question, "Which lands first: the search endpoint or the catalog?");
        assert_eq!(labels(&one), [(1, "Endpoint first"), (2, "Catalog first")]);
        assert_eq!((one.other, one.multi, one.typing, one.hidden), (Some(3), false, false, 0));
        let four = menu("four-1");
        assert_eq!(four.question, "Two changes are ready and both touch the search. Which one lands first, the endpoint or the catalog behind a setting?");
        assert_eq!(four.options[0].detail.as_deref(), Some("Ships the fix now, and the catalog follows after its review is done"), "an explanation keeps the lines it wraps to");
    }

    #[test]
    fn each_question_of_one_recorded_ask_is_told_from_the_others() {
        let asks = ["three-1-wide", "three-2-multi-wide", "three-3-wide", "three-review-wide"].map(menu);
        assert_eq!(
            asks.each_ref().map(|q| q.question.as_str()),
            [
                "Which lands first: the search endpoint or the catalog?",
                "Which checks should run before the merge?",
                "When does it ship?",
                "Order: Endpoint first\nChecks: Unit tests, Lint\nRelease: Monday"
            ]
        );
        assert_eq!(labels(&asks[3]), [(1, "Submit answers"), (2, "Cancel")]);
        for (at, ask) in asks.iter().enumerate() {
            assert!(asks[at + 1..].iter().all(|other| other.seen != ask.seen), "{}", ask.question);
        }
    }

    #[test]
    fn recorded_checkboxes_say_which_are_on_and_turning_one_on_is_the_same_question() {
        let (empty, picked) = (menu("three-2-multi-wide"), menu("three-2-multi-picked-wide"));
        assert!(empty.multi && picked.multi);
        assert_eq!(empty.options.iter().map(|o| o.picked).collect::<Vec<_>>(), [Some(false); 3]);
        assert_eq!(picked.options.iter().map(|o| o.picked).collect::<Vec<_>>(), [Some(true), Some(false), Some(true)]);
        assert_eq!(labels(&picked), [(1, "Unit tests"), (2, "UI tests"), (3, "Lint")]);
        assert_eq!(picked.options[2].detail.as_deref(), Some("Style only"), "the row after the options is not an explanation");
        assert_eq!(empty.seen, picked.seen);
    }

    #[test]
    fn the_recorded_row_that_sends_the_checks_is_told_from_the_options() {
        assert!(!menu("one-multi").on_submit);
        let ready = menu("one-multi-on-submit");
        assert!(ready.on_submit && !ready.typing);
        assert_eq!(ready.seen, menu("one-multi").seen);
    }

    #[test]
    fn a_recorded_row_that_takes_text_says_so_because_a_digit_would_be_typed() {
        for name in ["one-typing", "one-multi-typing-row"] {
            assert!(menu(name).typing, "{name}");
        }
        assert_eq!(menu("one-typing").seen, menu("one").seen);
    }

    #[test]
    fn a_recorded_row_that_takes_text_says_so_on_a_machine_with_no_editor() {
        for (name, words, typed) in [("one-multi-typing-row-no-editor", "[ ] Type something else", "[✔] 1"), ("plan-approval-typing-row-no-editor-wide", "Tell Claude what to change", "1")] {
            assert!(menu(name).typing, "{name}");
            let typed = parse_screen(&recorded(name).replace(words, typed)).unwrap();
            assert!(typed.typing, "{name}, with a digit typed into it");
        }
        assert!(menu("two-multi-typing-row-no-editor").typing);
        assert!(menu("plan-approval-typed-lines-no-editor").typing, "an empty line stands between the words and claude's hint");
        let with_editor = recorded("plan-approval-typing-row-no-editor-wide").replace("esc to cancel", "ctrl+g to edit in Vim · ~/.claude/plans/a.md · esc to cancel");
        assert!(parse_screen(&with_editor).unwrap().typing, "the hints are indented as far as the rows");
        let plan = recorded("plan-approval-typing-row-no-editor-wide").replace("❯ 3.", "  3.").replace("  1. Yes", "❯ 1. Yes");
        assert!(!parse_screen(&plan).unwrap().typing);
        for hints in ["Enter to confirm · Esc to cancel", "Esc to cancel · Tab to amend"] {
            let dialog = parse_screen(&format!("Do you want to proceed?\n  1. Yes\n❯ 2. No\n\n{hints}\n")).unwrap();
            assert!(!dialog.typing, "a digit still picks under {hints:?}");
        }
    }

    #[test]
    fn a_recorded_short_terminal_says_how_many_options_it_hides() {
        let clipped = menu("short-clipped");
        assert_eq!((labels(&clipped), clipped.hidden, clipped.other), (vec![(1, "Today"), (2, "Monday")], 3, None));
        let scrolled = menu("short-scrolled");
        assert_eq!((labels(&scrolled), scrolled.hidden), (vec![(2, "Monday"), (3, "Friday")], 3), "the digits stay the ones claude takes");
        assert_eq!(scrolled.question, "When does it ship?");
        assert_eq!(scrolled.seen, clipped.seen);
    }

    #[test]
    fn a_dialog_is_told_apart_by_the_command_over_the_same_question() {
        let dialog = |command: &str, rule: &str| {
            let screen = format!("● Working on it\n{rule}\n Bash command\n\n   {command}\n\n Do you want to proceed?\n ❯ 1. Yes\n   2. No\n\n Esc to cancel\n");
            parse_screen(&screen).unwrap()
        };
        let long = "─".repeat(60);
        assert_eq!(dialog("rm a", &long).question, dialog("rm a*", &long).question);
        assert_ne!(dialog("rm a", &long).seen, dialog("rm a*", &long).seen);
        assert_eq!(dialog("rm a", &long).seen, dialog("rm a", &long[..90]).seen, "a narrower terminal shows the same dialog");
        let diff = |line: &str| parse_screen(&format!("{long}\n Edit file\n{long}\n 1 {line}\n{long}\n Do you want to make this edit?\n 1. Yes\n 2. No\n")).unwrap().seen;
        assert_ne!(diff("a = 1"), diff("a = 2"), "a rule between the change and the question does not hide the change");
    }

    #[test]
    fn a_line_of_dashes_in_a_command_does_not_hide_the_words_over_it() {
        let rule = "─".repeat(50);
        for line in ["# ---", "---", "--- a/list.txt", "# ─── cleanup"] {
            let dialog = |target: &str| {
                parse_screen(&format!("{rule}\n Bash command\n\n   drop {target}\n   {line}\n   print done\n\n Do you want to proceed?\n ❯ 1. Yes\n   2. No\n\n Esc to cancel\n")).unwrap().seen
            };
            assert_ne!(dialog("prod"), dialog("scratch"), "{line}");
        }
    }

    #[test]
    fn a_long_command_is_told_apart_by_its_first_line() {
        let dialog = |target: &str| parse_screen(&format!(" rm {target}\n{} Do you want to proceed?\n ❯ 1. Yes\n   2. No\n", " echo the same words again\n".repeat(80))).unwrap().seen;
        assert_ne!(dialog("prod"), dialog("scratch"));
    }

    #[test]
    fn a_question_on_the_line_of_its_options_tells_it_apart() {
        let seen = |file: &str| parse_screen(&format!("Delete {file}?  1. Yes  2. No\n")).unwrap().seen;
        assert_ne!(seen("a"), seen("b"));
    }

    #[test]
    fn a_list_typed_into_the_row_for_words_is_no_menu() {
        for list in ["1. endpoint\n       2. catalog", "Do both:\n       1. endpoint\n       2. catalog", "Then:\n       4. endpoint\n       5. catalog"] {
            let typed = parse_screen(&recorded("one-typing").replace("Type something else", list)).unwrap();
            assert!(typed.typing, "{list}");
            assert_eq!((typed.question, typed.seen), (menu("one").question, menu("one").seen), "{list}");
            assert_eq!(typed.options.iter().filter(|o| o.digit != 3).map(|o| o.label.as_str()).collect::<Vec<_>>(), ["Endpoint first", "Catalog first"], "{list}");
        }
    }

    #[test]
    fn a_hint_for_the_editor_is_no_typing_until_the_row_for_words_is_selected() {
        let plan = menu("plan-approval-wide");
        assert_eq!(plan.question, "Would you like to proceed?");
        assert!(!plan.typing);
        assert!(!parse_screen("Deploy?\n❯ 1. Yes\n  2. No\n\nenter to submit answer | esc to interrupt\n").unwrap().typing);
        let on_words = recorded("plan-approval-wide").replace(" ❯ 1.", "   1.").replace("   3. Tell", " ❯ 3. Tell");
        assert!(parse_screen(&on_words).unwrap().typing, "a digit would go into the words");
    }

    #[test]
    fn every_recorded_question_of_the_longer_asks_reads_whole() {
        for (name, question, options) in [
            ("two-1", "When does it ship?", vec![(1, "Today"), (2, "Monday")]),
            ("four-2-multi", "Which checks should run before the merge?", vec![(1, "Unit tests"), (2, "UI tests"), (3, "Lint")]),
            ("four-3", "When does it ship?", vec![(1, "Today"), (2, "Monday")]),
            ("four-4", "Who writes the notes?", vec![(1, "Agent"), (2, "Person")]),
            ("four-review", "Order: Catalog first\nChecks: UI tests\nRelease: Next week\nNotes: Agent", vec![(1, "Submit answers"), (2, "Cancel")]),
            ("short-clipped-second", "When does it ship?", vec![(1, "Today"), (2, "Monday")]),
        ] {
            let read = menu(name);
            assert_eq!((read.question.as_str(), labels(&read)), (question, options), "{name}");
        }
    }

    #[test]
    fn a_question_that_wraps_is_the_same_one_in_another_width() {
        let wide = "Should search match aliases, or only the ingredient name?\n1. Name and aliases of it\n2. Name only\n";
        let narrow = "Should search match aliases, or\nonly the ingredient name?\n1. Name and\n   aliases of it\n2. Name only\n";
        let (wide, narrow) = (parse_screen(wide).unwrap(), parse_screen(narrow).unwrap());
        assert_eq!(wide.seen, narrow.seen);
        assert_eq!(wide.options[0].words(), narrow.options[0].words());
    }

    #[test]
    fn a_question_too_tall_to_read_is_not_a_quiet_screen() {
        assert_eq!(read_screen("  Ask  Release   Notes\n\n  +5 more options\n  enter to select · esc to\n  cancel\n"), Screen::Unreadable);
        assert_eq!(read_screen(&recorded("one-typing-long")), Screen::Typing);
        let list = recorded("one-typing-long").replace("Line 35", "1. Line").replace("Line 36", "2. Line");
        assert_eq!(read_screen(&list), Screen::Typing, "a list among the words is no menu");
        assert_eq!(read_screen(&list.replace(" · ctrl+g to edit in Vim", "")), Screen::Typing, "claude found no editor");
        assert_eq!(read_screen("Overwrite the file? [y/N] "), Screen::Unreadable, "a prompt with no menu still asks");
        assert_eq!(read_screen("● Done. Catalog first.\n\n❯ \n"), Screen::Quiet);
        assert_eq!(read_screen(""), Screen::Quiet);
    }
}
