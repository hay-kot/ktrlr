//! How a card of an inbox reads: the words of its lead line, what the column shows of its body, the day it sits under, and the words of a
//! feed's settings. The Mac app and the iPhone app both draw cards, and this is where they agree. What a card holds is checked by the
//! daemon (`inbox::card`).

mod ask;
mod late;

pub use ask::{NOT_ANSWERED, Settled, settled, who_asks};
pub use late::{LateAnswer, asked_line, late_answer};
use serde_json::Value;

/// One choice of a feed's setting: the daemon's word, the label, and what it does.
pub struct Choice {
    pub word: &'static str,
    pub label: &'static str,
    pub about: &'static str,
}

pub const NOTIFY: [Choice; 3] = [
    Choice { word: "every", label: "Every card", about: "The bell and a desktop notification for each card" },
    Choice { word: "urgent", label: "Urgent cards only", about: "The other cards wait here, unread" },
    Choice { word: "muted", label: "Muted", about: "No card notifies, urgent or not" },
];

pub fn kind_label(kind: &str) -> &'static str {
    match kind {
        "pr" => "Pull request",
        "issue" => "Issue",
        "release" => "Release",
        "chart" => "Chart",
        "image" => "Image",
        "question" => "Question",
        _ => "Note",
    }
}

/// A text field of a card's data, empty when it has none.
pub fn field<'a>(data: &'a Value, key: &str) -> &'a str {
    data[key].as_str().unwrap_or_default()
}

/// The texts of a list in a card's data, such as its `highlights` or `labels`.
pub fn texts<'a>(data: &'a Value, key: &str) -> Vec<&'a str> {
    data[key].as_array().into_iter().flatten().filter_map(Value::as_str).collect()
}

/// The kind, with a release's version and who opened a pull request or issue.
pub fn about(kind: &str, data: &Value) -> String {
    let more = field(data, if kind == "release" { "version" } else { "author" });
    [kind_label(kind), more].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" \u{b7} ")
}

/// How a level says the thing went: `Done` or `Problem`. The other levels say nothing about an outcome.
pub fn outcome(level: &str) -> Option<&'static str> {
    match level {
        "success" => Some("Done"),
        "error" => Some("Problem"),
        _ => None,
    }
}

/// The one label of a card's lead line, beside its one icon. A note says how it went, or `Note` when its level does not say, so
/// "Note" never stands beside a level. Another kind keeps its own label, and its level shows only in the icon's shape and colour.
pub fn lead_label(kind: &str, level: &str, data: &Value) -> String {
    match outcome(level) {
        Some(word) if kind_label(kind) == "Note" => word.to_owned(),
        _ => about(kind, data),
    }
}

/// Whether the lead's label is the level's own word, which then takes the level's colour as the icon does.
pub fn lead_says_level(kind: &str, level: &str) -> bool {
    kind_label(kind) == "Note" && outcome(level).is_some()
}

/// `repo #num`, as Hive writes an item's place.
pub fn place(data: &Value) -> String {
    match (data["repo"].as_str(), data["num"].as_u64()) {
        (Some(repo), Some(num)) if num > 0 => format!("{repo} #{num}"),
        (Some(repo), _) => repo.to_owned(),
        _ => String::new(),
    }
}

/// Whether the card has a page to open.
pub fn can_open(url: &str) -> bool {
    url.starts_with("https://") || url.starts_with("http://")
}

/// The quiet badge an archived card wears: why it left the open list.
pub fn archived_badge(reason: Option<&str>) -> &'static str {
    match reason {
        Some("merged") => "Merged",
        Some("closed") => "Closed",
        Some("answered") => "Answered",
        Some("replied") => "Replied",
        Some("cancelled") => "Cancelled",
        Some("withdrawn") => "Withdrawn",
        Some("expired") => "Expired",
        _ => "Archived",
    }
}

/// What an event did to the card's life, from its `transition`: it finished or it came back.
pub fn update_marker(transition: &str) -> Option<&'static str> {
    match transition {
        "entered-terminal" => Some("Finished"),
        "left-terminal" => Some("Reopened"),
        _ => None,
    }
}

/// A count of unread cards: nothing at zero, `99+` past two digits.
pub fn unread_label(unread: u64) -> String {
    match unread {
        0 => String::new(),
        1..=99 => unread.to_string(),
        _ => "99+".to_owned(),
    }
}

/// How much of a card a feed's list shows: the daemon's word, the label, and what it does.
pub const CARDS: [Choice; 2] = [Choice { word: "full", label: "Full", about: "The whole card in the list" }, Choice { word: "short", label: "Short", about: "The title and two lines" }];

/// What a full card shows of its body in the list, and how many lines it leaves out. Pull requests and issues keep to their facts: their
/// descriptions are written for a reviewer.
pub fn full_body(kind: &str, body: &str) -> (String, usize) {
    if matches!(kind, "pr" | "issue") { (String::new(), 0) } else { excerpt(body) }
}

/// What a short card says under its title, as plain text the list cuts at two lines. A pull request or an issue says it with its facts.
pub fn short_text(kind: &str, data: &Value, body: &str) -> String {
    if matches!(kind, "pr" | "issue") {
        return String::new();
    }
    match texts(data, "highlights").as_slice() {
        [] => {}
        [only] => return (*only).to_owned(),
        [first, rest @ ..] => return format!("{first}, and {} more", rest.len()),
    }
    let said = plain_text(body);
    match kind {
        "image" if said.is_empty() => field(data, "alt").to_owned(),
        "chart" if said.is_empty() => field(data, "title").to_owned(),
        _ => said,
    }
}

/// The words of the first `SHORT_CHARS` characters of a Markdown body on one line: no markers, rules, tables or code blocks.
fn plain_text(body: &str) -> String {
    let said = plain_blocks(body, SHORT_CHARS).join(" ").replace('\n', " ");
    cut_at_word(&said, SHORT_CHARS)
}

/// A Markdown text as plain words, for a place that draws no Markdown: no markers, rules, tables or code blocks. Its lines stay lines.
/// Text that only looks like Markdown keeps its characters: `2 * 3`, `snake_case`, a path.
pub fn plain_lines(markdown: &str) -> String {
    plain_blocks(markdown, usize::MAX).join("\n")
}

/// The first line of `plain_lines`, cut at a word near `max` characters. None for a body with no words, such as a table alone.
pub fn first_plain_line(markdown: &str, max: usize) -> Option<String> {
    plain_blocks(markdown, max).first().and_then(|block| block.lines().next()).map(|line| cut_at_word(line, max))
}

/// The headings, list items and paragraphs in plain words, until they hold more than `enough` characters. The lines of a paragraph are
/// read together, since bold can go on over a line's end.
fn plain_blocks(body: &str, enough: usize) -> Vec<String> {
    let mut said = Vec::new();
    let mut chars = 0;
    let mut paragraph: Vec<&str> = Vec::new();
    let mut fenced = false;
    let mut say = |lines: &mut Vec<&str>| {
        let plain = without_marks(&std::mem::take(lines).join("\n"), enough);
        if !plain.trim().is_empty() {
            chars += plain.chars().count();
            said.push(plain.trim().to_owned());
        }
        chars > enough
    };
    let body = without_comments(body);
    for line in body.lines() {
        let line = line.trim();
        let fence = is_fence(without_markers(line));
        fenced ^= fence;
        let no_words = fence || fenced || line.starts_with('|') || line.chars().all(|c| matches!(c, '-' | '*' | '_' | ' ' | '='));
        let words = if no_words { "" } else { without_markers(line) };
        if (no_words || words.len() < line.len()) && say(&mut paragraph) {
            return said;
        }
        if !words.is_empty() {
            paragraph.push(words);
        }
        if line.starts_with('#') && words.len() < line.len() && say(&mut paragraph) {
            return said;
        }
    }
    say(&mut paragraph);
    said
}

/// A line without what makes it a heading, a list item, a task or a quote.
fn without_markers(line: &str) -> &str {
    let mut words = line;
    while let Some((first, rest)) = words.split_once(' ') {
        let rest = rest.trim_start();
        if (1..=6).contains(&first.len()) && first.chars().all(|c| c == '#') {
            let open = rest.trim_end_matches('#');
            return if open.ends_with(' ') { open.trim_end() } else { rest };
        }
        let ordinal = first.strip_suffix(['.', ')']).is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()));
        if matches!(first, "-" | "*" | "+") || ordinal {
            let task = ["[ ] ", "[x] ", "[X] "].iter().find_map(|mark| rest.strip_prefix(mark));
            words = task.unwrap_or(rest);
        } else if first == ">" {
            words = rest;
        } else {
            break;
        }
    }
    let alert = words.len() < line.len() && words.strip_prefix("[!").and_then(|kind| kind.strip_suffix(']')).is_some_and(|kind| kind.chars().all(|c| c.is_ascii_uppercase()));
    if alert || words == ">" { "" } else { words }
}

/// How deep marks inside marks are read. Deeper ones stay as they are, so no body can use up the stack.
const MARK_DEPTH: usize = 8;
/// How far the end of a link's words, of an address or of a code span is looked for.
const SPAN_CHARS: usize = 2000;

/// Words without their emphasis and code marks, and with a link as its words. It stops once it has more than `enough` characters,
/// since a list draws short cards on each frame.
fn without_marks(text: &str, enough: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut plain = String::new();
    push_plain(&chars, 0, enough.saturating_mul(char::MAX.len_utf8()), &mut plain);
    plain
}

fn push_plain(chars: &[char], depth: usize, enough_bytes: usize, plain: &mut String) {
    if depth > MARK_DEPTH {
        plain.extend(chars);
        return;
    }
    // The marks with no end after here: each is looked for once, so a body full of lone marks stays quick to read.
    let mut unclosed: Vec<(char, usize)> = Vec::new();
    let mut path = PathScan::default();
    let mut at = 0;
    while at < chars.len() && plain.len() <= enough_bytes {
        let c = chars[at];
        let next = chars.get(at + 1);
        match c {
            '\\' if next.is_some_and(|c| "*_`[]~#".contains(*c)) && !path.holds(chars, at) => {
                plain.push(chars[at + 1]);
                at += 2;
            }
            '`' => {
                let run = run_at(chars, at);
                let (code, end) = code_at(chars, at).unwrap_or((at..at + run, at + run));
                plain.extend(&chars[code]);
                at = end;
            }
            '!' if next == Some(&'[') && link_at(chars, at + 1).is_some() => at += 1,
            '[' if let Some((words, end)) = link_at(chars, at).filter(|(words, end)| !is_call(chars, at, &chars[words.end + 2..end - 1])) => {
                push_plain(&chars[words], depth + 1, enough_bytes, plain);
                at = end;
            }
            '<' if let Some(end) = address_end(chars, at) => {
                plain.extend(&chars[at + 1..end]);
                at = end + 1;
            }
            '*' | '_' | '~' => {
                let run = run_at(chars, at);
                let close = if opens(chars, at, run) && !unclosed.contains(&(c, run)) { close_of(chars, at, run) } else { None };
                match close {
                    Some(close) => {
                        push_plain(&chars[at + run..close], depth + 1, enough_bytes, plain);
                        at = close + run;
                    }
                    None => {
                        if opens(chars, at, run) {
                            unclosed.push((c, run));
                        }
                        plain.extend(&chars[at..at + run]);
                        at += run;
                    }
                }
            }
            _ => {
                plain.push(c);
                at += 1;
            }
        }
    }
}

/// How many times the character at `at` stands there in a row.
fn run_at(chars: &[char], at: usize) -> usize {
    chars[at..].iter().take_while(|c| **c == chars[at]).count()
}

/// Whether a link's marks are code: `handlers[key](arg)`. A link written against a word has a web address.
fn is_call(chars: &[char], at: usize, address: &[char]) -> bool {
    at > 0 && (chars[at - 1].is_alphanumeric() || chars[at - 1] == '_') && !address.windows(3).any(|part| part == [':', '/', '/'])
}

/// Finds the backslashes of Windows paths. It keeps its place, so a long word full of backslashes is read once and not once for each.
#[derive(Default)]
struct PathScan {
    read: usize,
    in_path: bool,
}

impl PathScan {
    /// Whether the backslash at `at` separates the folders of a path (`C:\new`, `\\nas\new`), so it escapes nothing. `at` only goes forward.
    fn holds(&mut self, chars: &[char], at: usize) -> bool {
        for i in self.read..=at {
            let after_drive = i > 0 && chars[i - 1] == ':';
            let before_name = chars.get(i + 1).is_some_and(|c| c.is_alphanumeric());
            let separates = chars[i] == '\\' && (after_drive || before_name);
            self.in_path = !chars[i].is_whitespace() && (self.in_path || separates);
        }
        self.read = at + 1;
        self.in_path
    }
}

/// What the code marks at `at` hold, and where the text goes on after them.
fn code_at(chars: &[char], at: usize) -> Option<(std::ops::Range<usize>, usize)> {
    let run = run_at(chars, at);
    let mut end = at + run;
    while end < chars.len().min(at + run + SPAN_CHARS) {
        if chars[end] != '`' {
            end += 1;
            continue;
        }
        let closing = run_at(chars, end);
        if closing == run {
            let padded = end - at - run > 2 && chars[at + run] == ' ' && chars[end - 1] == ' ';
            let pad = usize::from(padded);
            return Some((at + run + pad..end - pad, end + run));
        }
        end += closing;
    }
    None
}

/// The words of a `[words](address)` at `at`, and where the text goes on after it.
fn link_at(chars: &[char], at: usize) -> Option<(std::ops::Range<usize>, usize)> {
    let words_end = matching(chars, at, '[', ']')?;
    let address = words_end + 1;
    (chars.get(address) == Some(&'(')).then_some(())?;
    Some((at + 1..words_end, matching(chars, address, '(', ')')? + 1))
}

fn matching(chars: &[char], at: usize, open: char, close: char) -> Option<usize> {
    let mut depth = 0;
    for (i, c) in chars.iter().enumerate().skip(at).take(SPAN_CHARS) {
        if *c == open {
            depth += 1;
        } else if *c == close {
            depth -= 1;
            if depth == 0 {
                return Some(i);
            }
        }
    }
    None
}

/// The end of an address written as `<https://...>`.
fn address_end(chars: &[char], at: usize) -> Option<usize> {
    let rest = &chars[at + 1..];
    let is_address = ["https://", "http://", "mailto:"].iter().any(|scheme| rest.iter().take(scheme.len()).copied().eq(scheme.chars()));
    let end = rest.iter().take(SPAN_CHARS).position(|c| *c == '>' || c.is_whitespace()).filter(|_| is_address)?;
    (rest[end] == '>').then_some(at + 1 + end)
}

/// Whether the marks at `at` can start emphasis. Inside a word or a path they are characters of it.
fn opens(chars: &[char], at: usize, run: usize) -> bool {
    let known = if chars[at] == '~' { run == 2 } else { run <= 3 };
    let next = chars.get(at + run);
    let after_bold = chars[at] == '*' && run == 2 && at > 1 && chars[at - 2..at] == ['*', '/'] && next != Some(&'/');
    let after_text = at > 0 && (chars[at - 1].is_alphanumeric() || (matches!(chars[at - 1], '/' | '\\') && !after_bold) || (chars[at] == '_' && chars[at - 1] == '.'));
    known && !after_text && next.is_some_and(|c| !c.is_whitespace()) && !is_glob(&chars[at..], run) && !is_identifier(&chars[at..])
}

/// Whether a word that starts with `run` stars is a pattern for paths: `**/dist/**`, `**/*.log`.
fn is_glob(word: &[char], run: usize) -> bool {
    let path = &word[run..];
    let end = path.iter().take(SPAN_CHARS).position(|c| c.is_whitespace()).unwrap_or(path.len().min(SPAN_CHARS));
    word[0] == '*' && path[0] == '/' && path[..end].windows(2).any(|pair| pair == ['/', '*'])
}

/// Whether a word that starts with underscores is a name in code or in a path: `__init__()`, `__init__.py`, `__tests__/a.ts`.
fn is_identifier(word: &[char]) -> bool {
    let end = word.iter().position(|c| !c.is_alphanumeric() && *c != '_').unwrap_or(word.len());
    let goes_on = match word.get(end) {
        Some('(' | '/' | '\\') => true,
        Some('.') => word.get(end + 1).is_some_and(|c| c.is_alphanumeric()),
        _ => false,
    };
    word[0] == '_' && word[end - 1] == '_' && goes_on
}

/// Where the marks that end the emphasis started at `at` stand.
fn close_of(chars: &[char], at: usize, run: usize) -> Option<usize> {
    let mark = chars[at];
    let mut i = at + run;
    while i < chars.len() {
        if chars[i] == '\\' && chars.get(i + 1) == Some(&mark) {
            i += 2;
            continue;
        }
        if chars[i] == '`' {
            i = code_at(chars, i).map_or(i + run_at(chars, i), |(_, end)| end);
            continue;
        }
        if chars[i] != mark {
            i += 1;
            continue;
        }
        let closing = run_at(chars, i);
        let after = i + closing;
        // Three marks can end two emphases at once: the inner one keeps its own.
        let fits = closing == run || (closing == 3 && run < 3);
        let bold = mark == '*' && run > 1;
        let before_slash = bold && chars.get(after) == Some(&'/') && chars[at + run] != '/' && chars[i - 1] != '/';
        if fits && i > at + run && !chars[i - 1].is_whitespace() && (before_slash || ends_word(chars, after, bold)) {
            return Some(after - run);
        }
        i = after;
    }
    None
}

/// Whether emphasis can end before `after`: not inside a path or a file name, nor inside a word unless `in_word`.
fn ends_word(chars: &[char], after: usize, in_word: bool) -> bool {
    match chars.get(after) {
        None => true,
        Some('/' | '\\') => false,
        Some('.') => !chars.get(after + 1).is_some_and(|c| c.is_alphanumeric()),
        Some(c) => in_word || !c.is_alphanumeric(),
    }
}

/// A body without the HTML comments PR templates leave. A comment in code is text. One that nothing closes goes on to the end.
pub fn without_comments(body: &str) -> String {
    let mut plain = String::new();
    // A list reads short cards on each frame, and few bodies have a comment to look for.
    let (mut kept, mut at) = (0, if body.contains("<!--") { 0 } else { body.len() });
    let (mut line_starts, mut fenced) = (true, false);
    while at < body.len() {
        let rest = &body[at..];
        if line_starts {
            let line = rest.split_inclusive('\n').next().unwrap_or_default();
            let fence = is_fence(without_markers(line.trim()));
            if fence || fenced {
                fenced ^= fence;
                at += line.len();
                continue;
            }
        }
        if rest.starts_with("<!--") {
            plain.push_str(&body[kept..at]);
            at = rest.find("-->").map_or(body.len(), |end| at + end + 3);
            kept = at;
            line_starts = false;
            continue;
        }
        line_starts = rest.starts_with('\n');
        at += if rest.starts_with('`') { code_len(rest.as_bytes()) } else { rest.chars().next().map_or(1, char::len_utf8) };
    }
    plain.push_str(&body[kept..]);
    let lines: Vec<&str> = plain.lines().map(str::trim_end).collect();
    let mut joined = lines.join("\n");
    while joined.contains("\n\n\n") {
        joined = joined.replace("\n\n\n", "\n\n");
    }
    joined.trim().to_owned()
}

/// The length of the code span `text` starts with, on one line. Of its marks alone when nothing closes them.
fn code_len(text: &[u8]) -> usize {
    let ticks = |from: usize| text[from..].iter().take_while(|b| **b == b'`').count();
    let run = ticks(0);
    let mut end = run;
    while end < text.len().min(run + SPAN_CHARS) && text[end] != b'\n' {
        match ticks(end) {
            0 => end += 1,
            closing if closing == run => return end + run,
            other => end += other,
        }
    }
    run
}

/// `text` cut at a word near `max` characters, with an ellipsis; as it is when it fits.
pub fn cut_at_word(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let cut: String = text.chars().take(max).collect();
    let at_word = cut.rfind(char::is_whitespace).filter(|&i| i > max / 2).map_or(cut.as_str(), |i| &cut[..i]);
    format!("{}\u{2026}", at_word.trim_end())
}

/// A body up to this many lines shows whole. A longer one is cut well before it, so what is left out is worth a press.
const WHOLE_LINES: usize = 30;
const CUT_LINES: usize = 20;
/// About what one line of the list holds, to count the lines a paragraph wraps to.
const LINE_CHARS: usize = 90;
/// More than two lines hold at any width a list has.
const SHORT_CHARS: usize = 280;

/// How many lines Markdown text takes in the list, near enough to choose where to cut.
fn drawn_lines(text: &str) -> usize {
    text.lines().filter(|line| !line.trim().is_empty()).map(|line| line.chars().count().div_ceil(LINE_CHARS)).sum()
}

fn is_fence(line: &str) -> bool {
    let line = line.trim_start();
    // Marks that close on the same line are code inside a line.
    line.starts_with("~~~") || (line.starts_with("```") && !line.trim_start_matches('`').contains('`'))
}

fn starts_item(line: &str) -> bool {
    let line = line.trim_start();
    let after_number = line.trim_start_matches(|c: char| c.is_ascii_digit());
    ["- ", "* ", "+ "].iter().any(|mark| line.starts_with(mark)) || (after_number.len() < line.len() && (after_number.starts_with(". ") || after_number.starts_with(") ")))
}

/// The first items of a list that fit in this many lines. None for a block that is no list, and for one that holds code.
fn first_items(block: &[&str], room: usize) -> Option<String> {
    if !starts_item(block[0]) || block.iter().any(|line| is_fence(line)) {
        return None;
    }
    let mut used = 0;
    let fit = block.iter().take_while(|line| {
        used += drawn_lines(line);
        used <= room
    });
    let fit = fit.count();
    let end = (0..=fit).rev().find(|&end| block.get(end).is_none_or(|line| starts_item(line)))?;
    (end > 0).then(|| block[..end].join("\n"))
}

/// A body as the list shows it, and how many lines that leaves out: whole up to `WHOLE_LINES`, else its first Markdown blocks. A list is
/// cut between two items. Any other block stays whole, so a table or a code block never ends halfway, unless the first block alone is too long.
pub fn excerpt(body: &str) -> (String, usize) {
    let body = without_comments(body);
    let all = drawn_lines(&body);
    if all <= WHOLE_LINES {
        return (body, 0);
    }
    let mut blocks: Vec<Vec<&str>> = vec![Vec::new()];
    let mut fenced = false;
    for line in body.lines() {
        fenced ^= is_fence(line);
        if line.trim().is_empty() && !fenced {
            blocks.push(Vec::new());
        } else if let Some(block) = blocks.last_mut() {
            block.push(line);
        }
    }
    blocks.retain(|block| !block.is_empty());
    let mut shown: Vec<String> = Vec::new();
    let mut lines = 0;
    for block in &blocks {
        let whole = block.join("\n");
        let taken = drawn_lines(&whole);
        if lines + taken > CUT_LINES {
            shown.extend(first_items(block, CUT_LINES - lines));
            break;
        }
        lines += taken;
        shown.push(whole);
    }
    // A heading with nothing under it says less than the cut does.
    if shown.len() > 1 && shown.last().is_some_and(|last| last.starts_with('#') && last.lines().count() == 1) {
        shown.pop();
    }
    let shown = if shown.is_empty() {
        let first = &blocks[0];
        let head = first.iter().take(CUT_LINES).copied().collect::<Vec<_>>().join("\n");
        if is_fence(first[0]) { format!("{head}\n{}", first[0].trim_start().chars().take(3).collect::<String>()) } else { cut_at_word(&head, CUT_LINES * LINE_CHARS) }
    } else {
        shown.join("\n\n")
    };
    let left_out = all.saturating_sub(drawn_lines(&shown)).max(1);
    (shown, left_out)
}

/// What opens the rest of a cut card in place.
pub fn show_all_label(lines: usize) -> String {
    format!("Show all, {lines} more {}", if lines == 1 { "line" } else { "lines" })
}

/// The tallest an image is drawn on its opened card.
pub const IMAGE_MAX: f32 = 340.0;
/// The tallest an image is drawn in the Mac's list, so the next card stays in sight.
pub const LIST_IMAGE_MAX: f32 = 150.0;
/// The same on the iPhone, whose cards are drawn larger.
pub const PHONE_LIST_IMAGE_MAX: f32 = 170.0;

/// The widest an image of this shape is drawn, and its shape, so its room is there before its bytes are. A small image is not blown
/// up, and a tall one gets narrow rather than higher than `tallest`.
pub fn picture_box(width: f64, height: f64, tallest: f32) -> (f32, f32) {
    if width <= 0.0 || height <= 0.0 {
        return (tallest, 1.0);
    }
    let shape = (width / height) as f32;
    ((width as f32).min(tallest * shape), shape)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bucket {
    Today,
    Yesterday,
    ThisWeek,
    Older,
}

impl Bucket {
    pub fn label(self) -> &'static str {
        match self {
            Bucket::Today => "Today",
            Bucket::Yesterday => "Yesterday",
            Bucket::ThisWeek => "This week",
            Bucket::Older => "Older",
        }
    }
}

/// The divider an item sits under. `offset_secs` is this computer's zone ahead of UTC, so "today" is the local day.
pub fn bucket(at_ms: i64, now_ms: i64, offset_secs: i64) -> Bucket {
    let day = |ms: i64| (ms.div_euclid(1000) + offset_secs).div_euclid(86_400);
    match day(now_ms) - day(at_ms) {
        ..=0 => Bucket::Today,
        1 => Bucket::Yesterday,
        2..=6 => Bucket::ThisWeek,
        _ => Bucket::Older,
    }
}

/// Item indexes by divider, in the order given (newest first); a divider with no items is left out.
pub fn group_by_day(times_ms: &[i64], now_ms: i64, offset_secs: i64) -> Vec<(Bucket, Vec<usize>)> {
    let mut groups: Vec<(Bucket, Vec<usize>)> = Vec::new();
    for (i, at) in times_ms.iter().enumerate() {
        let b = bucket(*at, now_ms, offset_secs);
        match groups.last_mut() {
            Some((last, items)) if *last == b => items.push(i),
            _ => groups.push((b, vec![i])),
        }
    }
    groups
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_lead_line_names_the_kind_and_what_matters_about_it() {
        assert_eq!(about("release", &json!({"version": "2.14.0"})), "Release \u{b7} 2.14.0");
        assert_eq!(about("pr", &json!({"author": "octo"})), "Pull request \u{b7} octo");
        assert_eq!(about("note", &json!({})), "Note");
        assert_eq!(about("question", &json!({"ask": "ask-1"})), "Question");
        assert_eq!(about("alert", &json!({"kind": "alert"})), "Note", "a kind an app does not know reads as a note");
    }

    #[test]
    fn the_lead_has_one_label_and_a_note_never_stands_beside_a_level() {
        let none = json!({});
        assert_eq!(lead_label("note", "success", &none), "Done");
        assert_eq!(lead_label("note", "error", &none), "Problem");
        assert_eq!(lead_label("note", "info", &none), "Note");
        assert_eq!(lead_label("note", "warning", &none), "Note", "a level that says nothing about an outcome leaves the kind");
        assert_eq!(lead_label("alert", "success", &none), "Done", "a kind an app does not know is a note");
        assert_eq!(lead_label("release", "success", &json!({"version": "v2.14.0"})), "Release \u{b7} v2.14.0", "another kind keeps its label");
        assert_eq!(lead_label("chart", "error", &none), "Chart");
        assert!(lead_says_level("note", "error") && !lead_says_level("release", "success") && !lead_says_level("note", "info"));
    }

    #[test]
    fn a_full_card_shows_its_body_whole_and_a_pull_request_keeps_to_its_facts() {
        assert_eq!(full_body("pr", "Long description"), (String::new(), 0));
        assert_eq!(full_body("release", "Full notes"), ("Full notes".to_owned(), 0), "a release has its notes beside its highlights");
        assert_eq!(full_body("note", "Short.<!-- hidden -->"), ("Short.".to_owned(), 0));
        let thirty = ["One line."; 30].join("\n\n");
        assert_eq!(full_body("note", &thirty), (thirty.clone(), 0));
    }

    #[test]
    fn a_very_long_body_ends_at_a_block_and_says_how_much_is_left() {
        let paragraph = "word ".repeat(90).trim_end().to_owned();
        let (shown, left) = excerpt(&vec![paragraph.as_str(); 8].join("\n\n"));
        assert_eq!((shown, left), (vec![paragraph.as_str(); 4].join("\n\n"), 20), "five lines a paragraph: the fifth would pass twenty lines");
        assert_eq!((show_all_label(20), show_all_label(1)), ("Show all, 20 more lines".to_owned(), "Show all, 1 more line".to_owned()));
        let table = format!("| a | b |\n| - | - |\n{}", ["| 1 | 2 |"; 12].join("\n"));
        let (shown, _) = excerpt(&format!("Intro.\n\n## Numbers\n\n{table}\n\n## More\n\n{table}"));
        assert_eq!(shown, format!("Intro.\n\n## Numbers\n\n{table}"), "no table is cut in two and no heading ends the card");
    }

    #[test]
    fn a_first_block_that_is_too_long_is_cut_and_a_code_block_stays_closed() {
        let items = (1..=40).map(|i| format!("- Item {i}\n  with a second line")).collect::<Vec<_>>().join("\n");
        let (list, more) = excerpt(&format!("Intro.\n\n{items}"));
        assert!(list.starts_with("Intro.\n\n- Item 1\n") && list.ends_with("- Item 9\n  with a second line"), "a list is cut between two items: {list}");
        assert_eq!(more, 62);

        let (code, more) = excerpt(&format!("```rust\n{}```", "let a = 1;\n\n".repeat(40)));
        assert!(more > 0 && code.starts_with("```rust\n") && code.ends_with("\n```"), "{code}");
        assert_eq!(code.lines().count(), CUT_LINES + 1);
        let (prose, _) = excerpt(&"word ".repeat(900));
        assert!(prose.ends_with("word\u{2026}"), "{prose}");
    }

    #[test]
    fn a_short_card_says_its_body_in_plain_words() {
        let none = json!({});
        assert_eq!(
            short_text("note", &none, "## Why\n\n- The **disk** is [full](https://x/1), see `df`.\n\n| a |\n| - |\n\n```sh\ndf -h\n```\n1. Free some."),
            "Why The disk is full, see df. Free some."
        );
        assert_eq!(short_text("release", &json!({"highlights": ["Faster", "Smaller", "Calmer"]}), "Notes"), "Faster, and 2 more");
        assert_eq!(short_text("release", &json!({"highlights": ["Faster"]}), ""), "Faster");
        assert_eq!(short_text("image", &json!({"alt": "A door"}), ""), "A door");
        assert_eq!(short_text("pr", &none, "Description"), "");
        assert_eq!(short_text("note", &none, "a [b"), "a [b", "a lone bracket is text");
        assert!(short_text("note", &none, &"word ".repeat(400)).chars().count() <= SHORT_CHARS + 1);
    }

    #[test]
    fn a_markdown_body_reads_as_plain_words() {
        for (markdown, said) in [
            ("**212 GB** free", "212 GB free"),
            ("__Full__, *soft*, _soft_, ***both*** and ~~gone~~.", "Full, soft, soft, both and gone."),
            ("**bold with *soft* in it** and *soft with **bold** in it*", "bold with soft in it and soft with bold in it"),
            ("**bold *at the end***", "bold at the end"),
            ("**212**GB", "212GB"),
            ("Run `df -h` or ``a `b` c``", "Run df -h or a `b` c"),
            ("`a*b*c` and `**kwargs**`", "a*b*c and **kwargs**"),
            ("See [the **log**](https://x/1), ![a chart](https://x/2.png) and <https://x/3>", "See the log, a chart and https://x/3"),
            ("a [b] then [c](https://x/a_(b))", "a [b] then c"),
            ("## Why ##\n\nThe disk", "Why The disk"),
            ("- one\n* two\n+ three\n1. four\n2) five", "one two three four five"),
            ("- [x] done\n- [ ] open", "done open"),
            ("> - **Quoted** item", "Quoted item"),
            ("The **disk\nis full** now", "The disk is full now"),
            ("Title\n===\n\n---\n\nText", "Title Text"),
            ("<!-- a template -->\nWords", "Words"),
            ("| a |\n| - |\n\n```sh\ndf -h\n```\nWords", "Words"),
            (r"\*not soft\*", "*not soft*"),
            (r"*5 \* 3*", "5 * 3"),
            ("**read**/**write** and **CPU**/RAM", "read/write and CPU/RAM"),
            ("*use `a*` now*", "use a* now"),
            ("a *b * c d*", "a b * c d"),
            ("# C#", "C#"),
            ("see[docs](https://x/1)", "seedocs"),
            ("__init__() and __Full__", "__init__() and Full"),
            ("**/dist/** is **Full**", "**/dist/** is Full"),
            ("> one\n>\n> two", "one two"),
            ("> [!WARNING]\n> Disk full", "Disk full"),
            ("Run:\n\n- ```sh\n  make\n  ```\n\nThen restart.", "Run: Then restart."),
            ("> ```\n> boom\n> ```\nRetry failed.", "Retry failed."),
            ("```df -h``` shows 1 GB.\nClean it.", "df -h shows 1 GB. Clean it."),
            ("The `<!--` mark `<!-- a -->` <!-- gone -->stays", "The <!-- mark <!-- a --> stays"),
            ("count <!-- is open\nrest", "count"),
            ("Words\n<!-- never closed\nrest", "Words"),
        ] {
            assert_eq!(short_text("note", &json!({}), markdown), said, "{markdown}");
        }
    }

    #[test]
    fn text_that_is_not_markdown_keeps_its_characters() {
        for text in [
            "snake_case_name and _private",
            "2 * 3 * 4 = 24, 2*3*4 and 2**3**4",
            "/var/my_app/_cache_/a_b.log",
            "__init__.py and src/__tests__/a.ts",
            "src/**/a/**/b.rs and *.rs, *.ts",
            "src/**/*.rs and lib/**",
            "/srv/_old_ is full",
            "Delete **/node_modules/** and */tmp/* first",
            "self.__dict__ and __init__() failed",
            "__tests__/__mocks__/a.ts",
            "call handlers[key](arg) now",
            r"C:\Program Files\App\_internal and \\nas\share\_old",
            "def f(*args, **kwargs)",
            r"C:\Users\me\_new_\a",
            "~/code and ~5 GB",
            "a [b and c](d",
            "array[0] and f(x)",
            "acme/api #42 #urgent",
            "a lone ` mark",
            "Vec<String> and a < b > c",
        ] {
            assert_eq!(plain_lines(text), text);
        }
    }

    #[test]
    fn a_first_line_skips_what_has_no_words() {
        assert_eq!(first_plain_line("\n**/srv** is full.\nMore.", 200).as_deref(), Some("/srv is full."));
        assert_eq!(first_plain_line("---\n\n| a |\n| - |\n\n- Free *some* space", 200).as_deref(), Some("Free some space"));
        assert_eq!(first_plain_line("The **disk\nis full** now", 200).as_deref(), Some("The disk"));
        assert_eq!(first_plain_line("| a |\n| - |", 200), None);
        assert_eq!(first_plain_line(" \n", 200), None);
    }

    #[test]
    fn a_body_full_of_marks_is_read_quickly_and_whole() {
        let started = std::time::Instant::now();
        let nested = "*a **b ".repeat(20_000) + &"x** y* ".repeat(20_000);
        for body in ["*a ".repeat(60_000), "[".repeat(60_000), "`a ".repeat(60_001), nested, r"\*".repeat(60_000)] {
            assert!(!plain_lines(&body).is_empty());
        }
        assert_eq!(plain_lines(&r"\*".repeat(60_000)), "*".repeat(60_000));
        assert!(started.elapsed() < std::time::Duration::from_secs(10), "took {:?}", started.elapsed());
    }

    #[test]
    fn a_short_card_reads_no_more_of_a_long_paragraph_than_it_shows() {
        let started = std::time::Instant::now();
        let said = short_text("note", &json!({}), &("**Full** disk ".to_owned() + &"[".repeat(3_000_000)));
        assert!(said.starts_with("Full disk [["), "{said}");
        assert_eq!(said.chars().count(), SHORT_CHARS + 1);
        assert!(started.elapsed() < std::time::Duration::from_secs(10), "took {:?}", started.elapsed());
    }

    #[test]
    fn a_short_card_reads_no_more_blocks_than_it_shows() {
        let started = std::time::Instant::now();
        let said = short_text("note", &json!({}), &format!("- {}\n", "[".repeat(1_000)).repeat(10_000));
        assert_eq!(said.chars().count(), SHORT_CHARS + 1);
        assert!(started.elapsed() < std::time::Duration::from_secs(10), "took {:?}", started.elapsed());
    }

    #[test]
    fn a_long_first_line_is_cut_at_a_word() {
        let line = first_plain_line(&"**one** two ".repeat(5_000), 200).unwrap();
        assert!(line.starts_with("one two one") && line.ends_with('\u{2026}'), "{line}");
        assert!((190..=201).contains(&line.chars().count()), "{line}");
    }

    #[test]
    fn plain_lines_keep_the_line_breaks() {
        assert_eq!(plain_lines("**acme/api** #4\nby `mona`\n\n- two"), "acme/api #4\nby mona\ntwo");
    }

    #[test]
    fn an_image_keeps_its_shape_under_the_height_limit() {
        assert_eq!(picture_box(1280.0, 640.0, IMAGE_MAX), (680.0, 2.0));
        assert_eq!(picture_box(100.0, 50.0, IMAGE_MAX), (100.0, 2.0), "a small image is not blown up");
        assert_eq!(picture_box(400.0, 4000.0, IMAGE_MAX), (34.0, 0.1));
        assert_eq!(picture_box(0.0, 0.0, IMAGE_MAX), (IMAGE_MAX, 1.0));
    }

    const DAY: i64 = 86_400_000;

    #[test]
    fn unread_counts_show_nothing_at_zero_and_cap_at_99() {
        assert_eq!(unread_label(0), "");
        assert_eq!(unread_label(7), "7");
        assert_eq!(unread_label(99), "99");
        assert_eq!(unread_label(100), "99+");
    }

    #[test]
    fn dividers_follow_the_local_day_not_a_24_hour_window() {
        // 01:00 local on day 20000 in a zone 2 hours ahead of UTC.
        let offset = 2 * 3600;
        let midnight_local = (20_000 * 86_400 - offset) * 1000;
        let now = midnight_local + 3_600_000;
        assert_eq!(bucket(now, now, offset), Bucket::Today);
        assert_eq!(bucket(midnight_local, now, offset), Bucket::Today, "just after local midnight is today");
        assert_eq!(bucket(midnight_local - 1, now, offset), Bucket::Yesterday, "a second before is yesterday, although it is 1 hour ago");
        assert_eq!(bucket(now - 3 * DAY, now, offset), Bucket::ThisWeek);
        assert_eq!(bucket(now - 6 * DAY, now, offset), Bucket::ThisWeek);
        assert_eq!(bucket(now - 7 * DAY, now, offset), Bucket::Older);
        assert_eq!(bucket(now + DAY, now, offset), Bucket::Today, "a clock that runs ahead does not make a future bucket");
    }

    #[test]
    fn items_group_under_one_divider_each_and_empty_dividers_are_left_out() {
        let now = 10 * DAY + 12 * 3_600_000;
        let times = [now - 1000, now - 2000, now - DAY, now - 9 * DAY, now - 10 * DAY];
        let groups = group_by_day(&times, now, 0);
        assert_eq!(groups, vec![(Bucket::Today, vec![0, 1]), (Bucket::Yesterday, vec![2]), (Bucket::Older, vec![3, 4])]);
        assert!(group_by_day(&[], now, 0).is_empty());
    }

    #[test]
    fn an_archived_card_wears_why_it_left() {
        assert_eq!([Some("merged"), Some("closed"), Some("manual"), None].map(archived_badge), ["Merged", "Closed", "Archived", "Archived"]);
        assert_eq!([Some("answered"), Some("replied"), Some("cancelled"), Some("withdrawn"), Some("expired")].map(archived_badge), ["Answered", "Replied", "Cancelled", "Withdrawn", "Expired"]);
    }

    #[test]
    fn the_place_reads_repo_and_number_as_hive_does() {
        assert_eq!(place(&json!({"repo": "acme/api", "num": 412})), "acme/api #412");
        assert_eq!(place(&json!({"repo": "acme/api"})), "acme/api");
        assert_eq!(place(&json!({})), "");
        assert!(can_open("https://x") && !can_open("javascript:alert(1)") && !can_open(""));
    }
}
