//! A card, in the feed's column and opened in the side panel: a lead line (level, urgent, what it is and when), the title, then what
//! its kind shows. The column shows a card whole except for a long body, and keeps pull requests and issues to their facts: their
//! descriptions are written for a reviewer.

use std::hash::{Hash as _, Hasher as _};

use gpui::prelude::FluentBuilder as _;
use gpui::*;

use super::{InboxView, Item, state_chip};
use crate::conversation_image::Loaded;
use crate::markdown::{chart, fences::Density, reader};
use crate::settings::{color as c, z};
use crate::status::{CiState, Level, Review};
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
        .child(div().flex_1().min_w_0().truncate().child(ktrlr_card::about(&item.kind, &item.data)))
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
        .child(state_chip(&item.state))
        .when(!place.is_empty(), |d| d.child(div().min_w_0().truncate().font_family(ui::mono()).child(place)))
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
