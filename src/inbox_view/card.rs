//! A card, in the feed's column and opened in the side panel: a lead line (level, urgent, what it is and when), the title, then what
//! its kind shows. The column shows a card whole except for a long body, and keeps pull requests and issues to their facts: their
//! descriptions are written for a reviewer.

use std::hash::{Hash as _, Hasher as _};

use gpui::prelude::FluentBuilder as _;
use gpui::*;

use super::handoff::{cut_at_word, without_comments};
use super::header::container_line;
use super::{InboxView, Item, archived_badge, state_chip};
use crate::conversation_image::Loaded;
use crate::markdown::{chart, fences::Density, reader};
use crate::settings::{color as c, z};
use crate::status::{CiState, Level, Review};
use crate::ui::{self, Icon, Tone, sidebar_icons, tokens};

/// The tallest an image is drawn.
const IMAGE_MAX: f32 = 340.0;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Size {
    Column,
    Panel,
}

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

fn kind_icon(kind: &str) -> Icon {
    match kind {
        "pr" => Icon::PullRequest,
        "issue" => Icon::Issue,
        "release" => Icon::Tag,
        "chart" => Icon::Chart,
        "image" => Icon::Image,
        _ => Icon::Document,
    }
}

/// What the lead line says after the level: the kind, with a release's version and who opened a pull request or issue.
fn about(item: &Item) -> String {
    let more = match item.kind.as_str() {
        "release" => item.field("version"),
        _ => item.field("author"),
    };
    [kind_label(&item.kind), more].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" \u{b7} ")
}

/// The first line of a card. `trailing` is what sits at its end: the age, or the age under a card's actions.
pub fn lead(item: &Item, trailing: impl IntoElement) -> Div {
    let level = Level::parse(&item.level).and_then(|level| Some((level, level.outcome()?)));
    let mark = match level {
        Some((level, word)) => {
            let icon = if level == Level::Error { Icon::Alert } else { Icon::Check };
            div()
                .debug_selector(|| "inbox-card-level".into())
                .flex()
                .flex_none()
                .items_center()
                .gap(z(5.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(c(level.token()))
                .child(ui::icon(icon, sidebar_icons::ROW_ICON, c(level.token())))
                .child(word)
        }
        None => div().flex_none().child(ui::icon(kind_icon(&item.kind), sidebar_icons::ROW_ICON, c("dim"))),
    };
    let archived = item.archived().then(|| ui::chip(archived_badge(item.archived_reason.as_deref()), None, Tone::Outline));
    div()
        .flex()
        .items_center()
        .gap(z(7.0))
        .h(z(sidebar_icons::ROW_BUTTON))
        .text_size(z(tokens::text::DETAIL))
        .text_color(c("dim"))
        .child(mark)
        .when(item.urgent, |d| d.child(ui::chip("Urgent", None, Tone::Danger).debug_selector(|| "inbox-card-urgent".into())))
        .children(archived)
        .child(div().flex_1().min_w_0().truncate().child(about(item)))
        .child(trailing)
}

pub fn title(item: &Item, unread: bool, size: Size) -> Div {
    let text_size = if size == Size::Panel { tokens::text::HEADING } else { tokens::text::TITLE };
    div()
        .text_size(z(text_size))
        .line_height(rems(1.4))
        .text_color(c("foreground"))
        .font_weight(if unread || size == Size::Panel { FontWeight::SEMIBOLD } else { FontWeight::MEDIUM })
        .child(item.title.clone())
}

/// The state, place, checks, review and size of a pull request or issue, on one line that wraps.
fn facts(item: &Item) -> Div {
    let fact = |id: &'static str, icon: Icon, token: &str, label: &'static str| {
        div().debug_selector(move || id.into()).flex().flex_none().items_center().gap(z(4.0)).text_color(c("muted")).child(ui::icon(icon, sidebar_icons::ROW_ICON, c(token))).child(label)
    };
    let ci = CiState::parse(item.field("ci")).map(|s| fact("inbox-ci", s.icon(), s.token(), s.label()));
    let review = Review::parse(item.field("review")).map(|r| fact("inbox-review", r.icon(), r.token(), r.label()));
    let lines = match (item.data["additions"].as_u64(), item.data["deletions"].as_u64()) {
        (Some(added), Some(removed)) if item.kind == "pr" => Some(
            div()
                .flex()
                .flex_none()
                .gap(z(4.0))
                .font_family(ui::mono())
                .child(div().text_color(c("git_added")).child(format!("+{added}")))
                .child(div().text_color(c("git_removed")).child(format!("\u{2212}{removed}"))),
        ),
        _ => None,
    };
    let place = container_line(item);
    div()
        .debug_selector(|| "inbox-status-line".into())
        .flex()
        .flex_wrap()
        .items_center()
        .gap_x(z(12.0))
        .gap_y(z(6.0))
        .text_size(z(tokens::text::DETAIL))
        .text_color(c("dim"))
        .child(state_chip(&item.state))
        .when(!place.is_empty(), |d| d.child(div().min_w_0().truncate().font_family(ui::mono()).child(place)))
        .children(ci)
        .children(review)
        .children(lines)
}

fn branch_and_labels(item: &Item) -> Option<Div> {
    let branch = item.field("branch");
    let labels: Vec<&str> = item.data["labels"].as_array().into_iter().flatten().filter_map(|label| label.as_str()).collect();
    if branch.is_empty() && labels.is_empty() {
        return None;
    }
    let branch = (!branch.is_empty()).then(|| {
        div()
            .flex()
            .min_w_0()
            .items_center()
            .gap(z(4.0))
            .text_size(z(tokens::text::DETAIL))
            .text_color(c("dim"))
            .child(ui::icon(Icon::GitBranch, sidebar_icons::ROW_ICON, c("dim")))
            .child(div().min_w_0().truncate().font_family(ui::mono()).child(branch.to_owned()))
    });
    Some(div().flex().flex_wrap().items_center().gap(z(6.0)).children(branch).children(labels.into_iter().map(|label| ui::chip(label.to_owned(), None, Tone::Outline))))
}

fn highlights(item: &Item) -> Option<Div> {
    let points: Vec<&str> = item.data["highlights"].as_array()?.iter().filter_map(|point| point.as_str()).collect();
    let row = |point: &str| div().flex().items_start().gap(z(8.0)).child(div().flex_none().text_color(c("dim")).child("\u{2022}")).child(div().flex_1().min_w_0().child(point.to_owned()));
    let size = reader::settings_for(reader::Surface::Inbox).text_size;
    (!points.is_empty()).then(|| div().debug_selector(|| "inbox-highlights".into()).flex().flex_col().gap(z(2.0)).text_size(z(size)).text_color(c("prose")).children(points.into_iter().map(row)))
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
fn excerpt(body: &str) -> (String, bool) {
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

/// A chart keeps its hover, zoom and hidden series under a number: one per card and place.
fn chart_key(item: &str, size: Size) -> usize {
    let mut hasher = std::hash::DefaultHasher::new();
    (item, size == Size::Panel).hash(&mut hasher);
    hasher.finish() as usize
}

/// The widest an image of this shape is drawn, and its shape, so its room is there before its bytes are. A small image is not blown
/// up, and a tall one gets narrow rather than higher than `IMAGE_MAX`.
fn picture_box(width: f64, height: f64) -> (f32, f32) {
    if width <= 0.0 || height <= 0.0 {
        return (IMAGE_MAX, 1.0);
    }
    let shape = (width / height) as f32;
    ((width as f32).min(IMAGE_MAX * shape), shape)
}

impl InboxView {
    fn picture(&mut self, item: &Item, cx: &mut Context<Self>) -> Stateful<Div> {
        let (widest, shape) = picture_box(item.data["width"].as_f64().unwrap_or(0.0), item.data["height"].as_f64().unwrap_or(0.0));
        let loaded = self.picture_of(item, cx);
        let alt = item.field("alt").to_owned();
        div()
            .id(SharedString::from(format!("inbox-image-{}", item.id)))
            .debug_selector(|| "inbox-image".into())
            .w_full()
            .max_w(z(widest))
            .aspect_ratio(shape)
            .rounded(z(tokens::radius::LG))
            .overflow_hidden()
            .border_1()
            .border_color(c("border"))
            .bg(c("raised"))
            .when(!alt.is_empty(), |d| d.tooltip(move |_, cx| cx.new(|_| ui::Tip(alt.clone().into())).into()))
            .child(match &loaded {
                Loaded::Failed => {
                    div().size_full().flex().items_center().justify_center().text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child("The image is not available").into_any_element()
                }
                // Rounded itself: the frame's `overflow_hidden` clips to a square.
                Loaded::Ready(image) => img(ImageSource::Render(image.clone())).size_full().object_fit(ObjectFit::Contain).rounded(z(tokens::radius::LG)).into_any_element(),
                Loaded::Loading => div().into_any_element(),
            })
    }

    /// What a card shows under its title.
    pub(super) fn content(&mut self, item: &Item, size: Size, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let from_github = matches!(item.kind.as_str(), "pr" | "issue");
        let points = highlights(item);
        let (body, more) = match size {
            Size::Panel => (item.body.trim().to_owned(), false),
            Size::Column if from_github => (String::new(), false),
            // The highlights are the release in short; its notes are for whoever opens it.
            Size::Column if points.is_some() => (String::new(), !item.body.trim().is_empty()),
            Size::Column => excerpt(&item.body),
        };
        let body = (!body.is_empty()).then(|| {
            let id = SharedString::from(format!("inbox-body-{}-{}-{}", if size == Size::Panel { "panel" } else { "card" }, item.id, body.len()));
            div()
                .debug_selector(|| "inbox-body".into())
                .text_color(c("prose"))
                .child(crate::markdown::Body::new(id, body).from_machine(item.machine()).long_form(reader::settings_for(reader::Surface::Inbox)))
        });
        let density = if size == Size::Panel { Density::Full } else { Density::Compact };
        let drawn = item.chart.as_ref().map(|parsed| {
            let machine = item.machine();
            div().debug_selector(|| "inbox-chart".into()).pt(z(4.0)).child(chart::render(parsed, chart_key(&item.id, size), density, machine.as_deref(), window, cx))
        });
        let picture = (item.kind == "image").then(|| div().pt(z(4.0)).child(self.picture(item, cx)));
        let caption = (size == Size::Panel && item.kind == "image").then(|| item.field("alt").to_owned()).filter(|alt| !alt.is_empty());
        div()
            .flex()
            .flex_col()
            .gap(z(8.0))
            .when(from_github, |d| d.child(facts(item)))
            .children((size == Size::Panel).then(|| branch_and_labels(item)).flatten())
            .children(points)
            .children(body)
            .children(more.then(|| div().debug_selector(|| "inbox-more".into()).text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child("More")))
            .children(drawn)
            .children(picture)
            .children(caption.map(|alt| div().text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child(alt)))
    }
}

#[cfg(test)]
mod tests {
    use super::{EXCERPT_LINES, IMAGE_MAX, about, excerpt, picture_box};
    use crate::inbox_view::Item;
    use serde_json::json;

    #[test]
    fn the_lead_line_names_the_kind_and_what_matters_about_it() {
        let of = |kind: &str, data: serde_json::Value| about(&Item::from_row(&json!({"id": "i-1", "kind": kind, "data": data})).unwrap());
        assert_eq!(of("release", json!({"version": "2.14.0"})), "Release \u{b7} 2.14.0");
        assert_eq!(of("pr", json!({"author": "octo"})), "Pull request \u{b7} octo");
        assert_eq!(of("note", json!({})), "Note");
        assert_eq!(of("alert", json!({"kind": "alert"})), "Note", "a kind this app does not know reads as a note");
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
    fn an_image_keeps_its_shape_until_it_would_be_too_tall() {
        assert_eq!(picture_box(1280.0, 640.0), (680.0, 2.0));
        assert_eq!(picture_box(100.0, 50.0), (100.0, 2.0), "a small image is not blown up");
        assert_eq!(picture_box(400.0, 4000.0), (34.0, 0.1));
        assert_eq!(picture_box(0.0, 0.0), (IMAGE_MAX, 1.0));
    }
}
