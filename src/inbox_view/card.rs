//! A card, in the feed's column and opened in the side panel. The column gives a card one line (its icon, title, urgent, when
//! and unread) and what its kind shows under the title; the panel has the room for a lead line with words over the title. The
//! column shows a card whole except for a long body, and keeps pull requests and issues to their facts: their descriptions are
//! written for a reviewer.

use std::hash::{Hash as _, Hasher as _};

use gpui::prelude::FluentBuilder as _;
use gpui::*;

use super::{InboxView, Item, state_chip};
use crate::conversation_image::Loaded;
use crate::markdown::{chart, fences::Density, reader};
use crate::settings::{color as c, z};
use crate::status::{CiState, Level, PrState, Review};
use crate::ui::{self, Icon, Tone, sidebar_icons, tokens};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Size {
    Column,
    Panel,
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

/// The size of the unread dot.
pub const DOT: f32 = 7.0;
/// The gap after a column card's icon: its title, and the lines under it, start this far past the icon.
const ICON_GAP: f32 = 8.0;
/// Where the text under a column card's title starts, on the title's own line.
pub const TEXT_INSET: f32 = sidebar_icons::ROW_ICON + ICON_GAP;
/// The widest the lines under a column card's title get, so the body keeps a line length that reads well and a chart
/// does not fill a wide pane.
const COLUMN_TEXT: f32 = 640.0;

fn github_state(item: &Item) -> Option<PrState> {
    matches!(item.kind.as_str(), "pr" | "issue").then(|| PrState::parse(&item.state, item.field("review"))).flatten()
}

/// A card's one icon: a pull request's or issue's state, or how it went, in its shape and colour, else what kind it is.
fn mark(item: &Item) -> (Icon, &'static str) {
    if let Some(state) = github_state(item) {
        return (state.icon(item.kind == "issue"), state.token());
    }
    match Level::parse(&item.level).filter(|level| level.outcome().is_some()) {
        Some(level) => (if level == Level::Error { Icon::Alert } else { Icon::Check }, level.token()),
        None => (kind_icon(&item.kind), "dim"),
    }
}

/// What a column card's icon says, as its tooltip: the label of the opened card, with a pull request's or issue's state first.
fn mark_words(item: &Item) -> String {
    let label = ktrlr_card::lead_label(&item.kind, &item.level, &item.data);
    match github_state(item) {
        Some(state) => format!("{} \u{b7} {label}", state.label()),
        None => label,
    }
}

/// A card in the feed's column, on one line: its icon, whose words are its tooltip, the title and a release's version when the
/// title does not name it; then `trailing` (`flags` and the age, or the card's actions over them) and the unread dot. The dot's
/// place stays on a read card, so the ages line up.
pub fn line(item: &Item, unread: bool, trailing: impl IntoElement) -> Div {
    let (icon, token) = mark(item);
    let words = SharedString::from(mark_words(item));
    let version = ktrlr_card::field(&item.data, "version");
    let version =
        (item.kind == "release" && !version.is_empty() && !item.title.contains(version)).then(|| div().flex_none().text_color(c("dim")).font_weight(FontWeight::NORMAL).child(version.to_owned()));
    let icon = div()
        .id(SharedString::from(format!("inbox-card-icon-{}", item.id)))
        .debug_selector(|| "inbox-card-icon".into())
        .flex_none()
        .child(ui::icon(icon, sidebar_icons::ROW_ICON, c(token)))
        .tooltip(move |_, cx| cx.new(|_| ui::Tip(words.clone())).into());
    let title = div()
        .debug_selector(|| "inbox-card-title".into())
        .flex()
        .flex_1()
        .min_w_0()
        .items_baseline()
        .gap(z(6.0))
        .text_size(z(tokens::text::TITLE))
        .text_color(c("foreground"))
        .font_weight(if unread { FontWeight::SEMIBOLD } else { FontWeight::MEDIUM })
        .child(div().min_w_0().truncate().child(item.title.clone()))
        .children(version);
    div().flex().items_center().gap(z(ICON_GAP)).min_h(z(sidebar_icons::ROW_BUTTON)).child(icon).child(title).child(
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(z(7.0))
            .text_size(z(tokens::text::DETAIL))
            .text_color(c("dim"))
            .child(trailing)
            .child(div().flex_none().size(z(DOT)).rounded_full().when(unread, |d| d.debug_selector(|| "inbox-unread".into()).bg(c("accent")))),
    )
}

/// What a column card says on the right before its age: Urgent, and why it was archived. They share the age's place, so the
/// card's actions take it over whole while they show.
pub fn flags(item: &Item) -> Div {
    let archived = item.archived().then(|| ui::chip(ktrlr_card::archived_badge(item.archived_reason.as_deref()), None, Tone::Outline));
    div().flex().items_center().gap(z(7.0)).when(item.urgent, |d| d.child(ui::chip("Urgent", None, Tone::Danger).debug_selector(|| "inbox-card-urgent".into()))).children(archived)
}

/// The first line of the opened card, which has the room for words: one icon and one label on the left; Urgent, why it was
/// archived and `trailing` (the age) on the right.
pub fn lead(item: &Item, trailing: impl IntoElement) -> Div {
    let (icon, token) = mark(item);
    let says_level = ktrlr_card::lead_says_level(&item.kind, &item.level);
    let label = div().debug_selector(|| "inbox-card-label".into()).min_w_0().truncate().when(says_level, |d| d.font_weight(FontWeight::SEMIBOLD).text_color(c(token))).child(ktrlr_card::lead_label(
        &item.kind,
        &item.level,
        &item.data,
    ));
    let mark = div()
        .debug_selector(|| "inbox-card-lead".into())
        .flex()
        .flex_1()
        .min_w_0()
        .items_center()
        .gap(z(5.0))
        .child(div().flex_none().child(ui::icon(icon, sidebar_icons::ROW_ICON, c(token))))
        .child(label);
    let archived = item.archived().then(|| ui::chip(ktrlr_card::archived_badge(item.archived_reason.as_deref()), None, Tone::Outline));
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
        .child(trailing)
}

pub fn title(item: &Item) -> Div {
    div().text_size(z(tokens::text::HEADING)).line_height(rems(1.4)).text_color(c("foreground")).font_weight(FontWeight::SEMIBOLD).child(item.title.clone())
}

/// A pull request's or issue's quiet line, which wraps: its place, checks, review and size. The column adds the author, since
/// its icon shows the state; the opened card leads with the state's chip.
fn facts(item: &Item, size: Size) -> Div {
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
    let place = ktrlr_card::place(&item.data);
    div()
        .debug_selector(|| "inbox-status-line".into())
        .flex()
        .flex_wrap()
        .items_center()
        .gap_x(z(12.0))
        .gap_y(z(6.0))
        .text_size(z(tokens::text::DETAIL))
        .text_color(c("dim"))
        .when(size == Size::Panel, |d| d.child(state_chip(&item.state)))
        .when(!place.is_empty(), |d| d.child(div().min_w_0().truncate().font_family(ui::mono()).child(place)))
        .when(size == Size::Column && !item.field("author").is_empty(), |d| d.child(div().flex_none().child(item.field("author").to_owned())))
        .children(ci)
        .children(review)
        .children(lines)
}

fn branch_and_labels(item: &Item) -> Option<Div> {
    let branch = item.field("branch");
    let labels = ktrlr_card::texts(&item.data, "labels");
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
    let points = ktrlr_card::texts(&item.data, "highlights");
    let row = |point: &str| div().flex().items_start().gap(z(8.0)).child(div().flex_none().text_color(c("dim")).child("\u{2022}")).child(div().flex_1().min_w_0().child(point.to_owned()));
    let size = reader::settings_for(reader::Surface::Inbox).text_size;
    (!points.is_empty()).then(|| div().debug_selector(|| "inbox-highlights".into()).flex().flex_col().gap(z(2.0)).text_size(z(size)).text_color(c("prose")).children(points.into_iter().map(row)))
}

/// A chart keeps its hover, zoom and hidden series under a number: one per card and place.
fn chart_key(item: &str, size: Size) -> usize {
    let mut hasher = std::hash::DefaultHasher::new();
    (item, size == Size::Panel).hash(&mut hasher);
    hasher.finish() as usize
}

impl InboxView {
    fn picture(&mut self, item: &Item, cx: &mut Context<Self>) -> Stateful<Div> {
        let (widest, shape) = ktrlr_card::picture_box(item.data["width"].as_f64().unwrap_or(0.0), item.data["height"].as_f64().unwrap_or(0.0));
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
            Size::Column => ktrlr_card::column_body(&item.kind, &item.data, &item.body),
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
            .when(size == Size::Column, |d| d.max_w(z(COLUMN_TEXT)))
            .when(from_github, |d| d.child(facts(item, size)))
            .children((size == Size::Panel).then(|| branch_and_labels(item)).flatten())
            .children(points)
            .children(body)
            .children(more.then(|| div().debug_selector(|| "inbox-more".into()).text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child("More")))
            .children(drawn)
            .children(picture)
            .children(caption.map(|alt| div().text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child(alt)))
    }
}
