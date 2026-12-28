//! How a card of an inbox reads: the words of its lead line, what the column shows of its body, the day it sits under, and the words of a
//! feed's settings. The Mac app and the iPhone app both draw cards, and this is where they agree. What a card holds is checked by the
//! daemon (`inbox::card`).

use std::time::Duration;

use serde_json::Value;

/// How long a feed stays open before it counts as read: a glance does not clear it.
pub const SEEN_DWELL: Duration = Duration::from_secs(2);

/// One notify setting of a feed: the daemon's word, the label, and what it does.
pub struct NotifyChoice {
    pub word: &'static str,
    pub label: &'static str,
    pub about: &'static str,
}

pub const NOTIFY: [NotifyChoice; 3] = [
    NotifyChoice { word: "every", label: "Every card", about: "The bell and a desktop notification for each card" },
    NotifyChoice { word: "urgent", label: "Urgent cards only", about: "The other cards wait here, unread" },
    NotifyChoice { word: "muted", label: "Muted", about: "No card notifies, urgent or not" },
];

pub fn kind_label(kind: &str) -> &'static str {
    match kind {
        "pr" => "Pull request",
        "issue" => "Issue",
        "release" => "Release",
        "chart" => "Chart",
        "image" => "Image",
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

/// What the column shows of a card's body, and whether there is more. Pull requests and issues keep to their facts: their descriptions
/// are written for a reviewer. A release's highlights are the release in short, and its notes are for whoever opens it.
pub fn column_body(kind: &str, data: &Value, body: &str) -> (String, bool) {
    if matches!(kind, "pr" | "issue") {
        return (String::new(), false);
    }
    if !texts(data, "highlights").is_empty() {
        return (String::new(), !body.trim().is_empty());
    }
    excerpt(body)
}

/// A body without the HTML comments PR templates leave.
pub fn without_comments(body: &str) -> String {
    let mut plain = String::new();
    let mut rest = body;
    while let Some(start) = rest.find("<!--") {
        plain.push_str(&rest[..start]);
        rest = rest[start..].find("-->").map_or("", |end| &rest[start + end + 3..]);
    }
    plain.push_str(rest);
    let lines: Vec<&str> = plain.lines().map(str::trim_end).collect();
    let mut joined = lines.join("\n");
    while joined.contains("\n\n\n") {
        joined = joined.replace("\n\n\n", "\n\n");
    }
    joined.trim().to_owned()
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

/// The most of a body the column shows. The opened card has the rest.
const EXCERPT_CHARS: usize = 600;
const EXCERPT_LINES: usize = 8;

fn is_fence(line: &str) -> bool {
    let line = line.trim_start();
    line.starts_with("```") || line.starts_with("~~~")
}

/// The first Markdown blocks of a body, and whether there is more. A block is never cut in two, so a table or a code block stays
/// one, unless the first block alone is too long.
pub fn excerpt(body: &str) -> (String, bool) {
    let body = without_comments(body);
    let fits = |text: &str| text.chars().count() <= EXCERPT_CHARS && text.lines().count() <= EXCERPT_LINES;
    if fits(&body) {
        return (body, false);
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
    let mut shown = String::new();
    for block in blocks.iter().filter(|block| !block.is_empty()) {
        let next = if shown.is_empty() { block.join("\n") } else { format!("{shown}\n\n{}", block.join("\n")) };
        if !fits(&next) {
            break;
        }
        shown = next;
    }
    if shown.is_empty() {
        let first = blocks.into_iter().find(|block| !block.is_empty()).unwrap_or_default();
        let head = first.iter().take(EXCERPT_LINES).copied().collect::<Vec<_>>().join("\n");
        shown = if is_fence(first[0]) { format!("{head}\n{}", first[0].trim_start().chars().take(3).collect::<String>()) } else { cut_at_word(&head, EXCERPT_CHARS) };
    }
    (shown, true)
}

/// The tallest an image is drawn.
pub const IMAGE_MAX: f32 = 340.0;

/// The widest an image of this shape is drawn, and its shape, so its room is there before its bytes are. A small image is not blown
/// up, and a tall one gets narrow rather than higher than `IMAGE_MAX`.
pub fn picture_box(width: f64, height: f64) -> (f32, f32) {
    if width <= 0.0 || height <= 0.0 {
        return (IMAGE_MAX, 1.0);
    }
    let shape = (width / height) as f32;
    ((width as f32).min(IMAGE_MAX * shape), shape)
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
    fn the_column_keeps_a_pull_request_to_its_facts_and_a_release_to_its_highlights() {
        assert_eq!(column_body("pr", &json!({}), "Long description"), (String::new(), false));
        assert_eq!(column_body("release", &json!({"highlights": ["Faster"]}), "Full notes"), (String::new(), true));
        assert_eq!(column_body("release", &json!({"highlights": ["Faster"]}), " "), (String::new(), false));
        assert_eq!(column_body("release", &json!({"version": "2"}), "Full notes"), ("Full notes".to_owned(), false));
    }

    #[test]
    fn a_long_body_shows_its_first_whole_blocks() {
        assert_eq!(excerpt("Short.<!-- hidden -->"), ("Short.".to_owned(), false));
        let paragraph = "word ".repeat(62).trim_end().to_owned();
        let (shown, more) = excerpt(&format!("{paragraph}\n\n{paragraph}\n\n{paragraph}"));
        assert!(more);
        assert_eq!(shown, paragraph, "the second paragraph would pass the limit, so it is left out whole");
        let table = "| a | b |\n| - | - |\n| 1 | 2 |";
        assert_eq!(excerpt(&format!("Intro.\n\n{table}\n\n{paragraph}\n\n{paragraph}")).0, format!("Intro.\n\n{table}\n\n{paragraph}"));
    }

    #[test]
    fn a_first_block_that_is_too_long_is_cut_and_a_code_block_stays_closed() {
        let (code, more) = excerpt(&format!("```rust\n{}```", "let a = 1;\n\n".repeat(20)));
        assert!(more && code.starts_with("```rust\n") && code.ends_with("\n```"), "{code}");
        assert_eq!(code.lines().count(), EXCERPT_LINES + 1);
        let (prose, _) = excerpt(&"word ".repeat(400));
        assert!(prose.ends_with("word\u{2026}"), "{prose}");
    }

    #[test]
    fn an_image_keeps_its_shape_under_the_height_limit() {
        assert_eq!(picture_box(1280.0, 640.0), (680.0, 2.0));
        assert_eq!(picture_box(100.0, 50.0), (100.0, 2.0), "a small image is not blown up");
        assert_eq!(picture_box(400.0, 4000.0), (34.0, 0.1));
        assert_eq!(picture_box(0.0, 0.0), (IMAGE_MAX, 1.0));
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
    }

    #[test]
    fn the_place_reads_repo_and_number_as_hive_does() {
        assert_eq!(place(&json!({"repo": "acme/api", "num": 412})), "acme/api #412");
        assert_eq!(place(&json!({"repo": "acme/api"})), "acme/api");
        assert_eq!(place(&json!({})), "");
        assert!(can_open("https://x") && !can_open("javascript:alert(1)") && !can_open(""));
    }
}
