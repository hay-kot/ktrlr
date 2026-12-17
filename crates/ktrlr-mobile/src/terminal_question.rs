//! A numbered-choice question read from a terminal's visible text, for the terminals of blocked agents.
//!
//! Agents that run in a terminal (claude's question tool and permission dialog) draw a menu: a question line, then
//! options numbered from 1, one selected with a marker, and a footer of key hints. Pressing an option's digit picks it. This
//! module finds the last such menu on a screen and gives the question and the options with their digits. The desktop has
//! no reader of this kind (it shows the agent's question through the conversation or an ask card), so the rules are
//! written here; the cases in the tests are the shapes the agents draw.
//!
//! One digit is one key, so a menu has at most nine options and a longer one is cut at nine.

use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

const SELECTORS: [char; 6] = ['❯', '>', '›', '▶', '→', '*'];
const RULES: [char; 4] = ['─', '━', '═', '-'];
const CORNERS: [char; 18] = ['╭', '╮', '╰', '╯', '┌', '┐', '└', '┘', '├', '┤', '┏', '┓', '┗', '┛', '╔', '╗', '╚', '╝'];
/// Lines that may follow the last option: a blank line, a rule, a footer of key hints, a prompt.
const TAIL_LINES: usize = 8;

#[derive(Clone, Debug, PartialEq)]
pub struct TerminalOption {
    /// The key that picks it: 1 to 9.
    pub digit: u8,
    pub label: String,
    /// The line of explanation under the option, when the agent draws one.
    pub detail: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TerminalQuestion {
    pub question: String,
    pub options: Vec<TerminalOption>,
}

/// The last menu on the screen, or None when it shows none. Asks for at least two options, numbered 1, 2, 3 in order.
pub fn parse_screen(text: &str) -> Option<TerminalQuestion> {
    let lines: Vec<&str> = text.lines().collect();
    let mut found: Option<Menu> = None;
    let mut open: Option<Menu> = None;
    for (at, line) in lines.iter().enumerate() {
        let cells = cells_of(line);
        let numbered: Vec<&Cell> = cells.iter().filter(|c| c.number.is_some()).collect();
        let continues = open.as_ref().is_some_and(|menu| numbered.first().is_some_and(|c| c.number == Some(menu.last + 1)));
        if numbered.first().is_some_and(|c| c.number == Some(1)) && !continues {
            if let Some(menu) = open.take().filter(Menu::is_menu) {
                found = Some(menu);
            }
            open = Some(Menu::start(at, &cells));
        } else if continues {
            open.as_mut().expect("continues implies open").extend(at, &cells);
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
    let line = line.trim().trim_matches(|c| matches!(c, '│' | '┃' | '║')).trim();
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
    last: u8,
    options: Vec<TerminalOption>,
    /// The words before option 1 on its own line ("Which first?" in an inline menu).
    lead: Option<String>,
}

impl Menu {
    fn start(at: usize, cells: &[Cell]) -> Menu {
        let lead = cells.first().filter(|c| c.number.is_none()).map(|c| c.text.clone());
        let mut menu = Menu { first: at, end: at, last: 0, options: Vec::new(), lead };
        menu.extend(at, cells);
        menu
    }

    fn extend(&mut self, at: usize, cells: &[Cell]) {
        self.end = at;
        for cell in cells {
            let Some(number) = cell.number else { continue };
            if number as usize != self.options.len() + 1 {
                break;
            }
            if number <= 9 {
                self.options.push(TerminalOption { digit: number, label: cell.text.clone(), detail: None });
            }
            self.last = number;
        }
    }

    /// Takes a line that is not an option when it belongs to the menu: an explanation under an option, or a blank line or
    /// rule between options. False ends the menu.
    fn absorb(&mut self, at: usize, line: &str) -> bool {
        if line.trim().is_empty() || is_rule(line) {
            return true;
        }
        let indented = line.len() - line.trim_start().len() >= 3;
        if indented && !self.options.is_empty() {
            let option = self.options.last_mut().expect("checked non-empty");
            if option.detail.is_none() {
                option.detail = Some(strip_frame(line).to_owned());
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
        let question = self.lead.clone().filter(|l| !l.is_empty()).or_else(|| question_above(lines, self.first)).unwrap_or_else(|| "Choose an option".to_owned());
        TerminalQuestion { question, options: self.options }
    }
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
        assert_eq!(labels, [(1, "#88 first (Recommended)"), (2, "Catalog first"), (3, "Type something."), (4, "Chat about this")]);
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
}
