//! A card, in the feed's list and opened. In a full list a card is read where it stands: its body, picture and chart start at the
//! card's left edge, under a title line that has its icon and time. A short list gives it two lines of plain text. A narrow list puts
//! the icon with its label, and the time, on a small line over the title, so the title has the whole width. Pull requests and issues
//! keep to their facts in a list: their descriptions are written for a reviewer.

use std::hash::{Hash as _, Hasher as _};

use gpui::prelude::FluentBuilder as _;
use gpui::*;

use super::question::headline;
use super::{InboxView, Item, state_chip};
use crate::conversation_image::Loaded;
use crate::markdown::{chart, fences::Density, reader};
use crate::settings::{color as c, z};
use crate::status::{CiState, Level, PrState, Review};
use crate::ui::{self, Icon, Tone, sidebar_icons, tokens};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Size {
    Full,
    Short,
    Panel,
}

fn kind_icon(kind: &str) -> Icon {
    match kind {
        "pr" => Icon::PullRequest,
        "issue" => Icon::Issue,
        "release" => Icon::Tag,
        "chart" => Icon::Chart,
        "image" => Icon::Image,
        "question" => Icon::Chat,
        _ => Icon::Document,
    }
}

/// The size of the unread dot.
pub const DOT: f32 = 7.0;
const ICON_GAP: f32 = 8.0;
/// The widest a card's text and pictures get in the list, so a line reads well and a chart does not fill a wide pane.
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

/// What the icon on a card's title line says, as its tooltip: the label of the opened card, with a pull request's or issue's state first.
fn mark_words(item: &Item) -> String {
    let label = ktrlr_card::lead_label(&item.kind, &item.level, &item.data);
    match github_state(item) {
        Some(state) => format!("{} \u{b7} {label}", state.label()),
        None => label,
    }
}

/// The mark of an unread card, at the end of its first line. A read card keeps its place, so the times line up.
pub fn dot(unread: bool) -> Div {
    // Not `accent`: Hive Light's amber dot fades into the yellow of a selected card.
    div().flex_none().size(z(DOT)).rounded_full().when(unread, |d| d.debug_selector(|| "inbox-unread".into()).bg(c("accent_text")))
}

/// A card's title in the list, with a release's version when the title does not name it. `lines` is the most it takes. It stays bold for
/// the whole visit of a card that was unread, so reading it moves no text.
fn list_title(item: &Item, was_unread: bool, lines: usize) -> Div {
    let version = ktrlr_card::field(&item.data, "version");
    let version =
        (item.kind == "release" && !version.is_empty() && !item.title.contains(version)).then(|| div().flex_none().text_color(c("dim")).font_weight(FontWeight::NORMAL).child(version.to_owned()));
    let words = div().min_w_0().map(|d| if lines == 1 { d.truncate() } else { d.line_clamp(lines).text_ellipsis() }).child(headline(item));
    div()
        .debug_selector(|| "inbox-card-title".into())
        .flex()
        .flex_1()
        .min_w_0()
        .items_baseline()
        .gap(z(6.0))
        .text_size(z(tokens::text::TITLE))
        .text_color(c("foreground"))
        .font_weight(if was_unread { FontWeight::SEMIBOLD } else { FontWeight::MEDIUM })
        .child(words)
        .children(version)
}

/// The top of a card in a wide list, on one line: its icon, whose words are its tooltip, the title, then `trailing`.
pub fn line(item: &Item, was_unread: bool, title_lines: usize, trailing: impl IntoElement) -> Div {
    let (icon, token) = mark(item);
    let words = SharedString::from(mark_words(item));
    let icon = div()
        .id(SharedString::from(format!("inbox-card-icon-{}", item.id)))
        .debug_selector(|| "inbox-card-icon".into())
        .flex()
        .flex_none()
        .items_center()
        .h(z(sidebar_icons::ROW_BUTTON))
        .child(ui::icon(icon, sidebar_icons::ROW_ICON, c(token)))
        .tooltip(move |_, cx| cx.new(|_| ui::Tip(words.clone())).into());
    div().flex().items_start().gap(z(ICON_GAP)).min_h(z(sidebar_icons::ROW_BUTTON)).child(icon).child(list_title(item, was_unread, title_lines)).child(trailing)
}

/// The top of a card in a narrow list: a small line with its icon and label and `trailing`, and the title under it over the whole width.
pub fn stacked(item: &Item, was_unread: bool, title_lines: usize, trailing: impl IntoElement) -> Div {
    div().flex().flex_col().gap(z(2.0)).child(label_line(item, trailing)).child(div().flex().child(list_title(item, was_unread, title_lines)))
}

/// What a card says on the right before its time: Urgent, and why it was archived. They share the time's place, so the card's
/// actions take it over whole while they show.
pub fn flags(item: &Item) -> Div {
    let archived = item.archived().then(|| ui::chip(ktrlr_card::archived_badge(item.archived_reason.as_deref()), None, Tone::Outline));
    div().flex().items_center().gap(z(7.0)).when(item.urgent, |d| d.child(ui::chip("Urgent", None, Tone::Danger).debug_selector(|| "inbox-card-urgent".into()))).children(archived)
}

/// The first line of the opened card: its icon and label on the left; Urgent, why it was archived and the time on the right.
pub fn lead(item: &Item, age: impl IntoElement) -> Div {
    label_line(item, flags(item).flex_none().child(age))
}

fn label_line(item: &Item, trailing: impl IntoElement) -> Div {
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
    div().flex().items_center().gap(z(7.0)).h(z(sidebar_icons::ROW_BUTTON)).text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child(mark).child(trailing)
}

pub fn title(item: &Item) -> Div {
    div().text_size(z(tokens::text::HEADING)).line_height(rems(1.4)).text_color(c("foreground")).font_weight(FontWeight::SEMIBOLD).child(headline(item))
}

/// A pull request's or issue's quiet line, which wraps: its place, checks, review and size. A list adds the author, since
/// a card's icon there shows the state; the opened card leads with the state's chip.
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
        .when(size != Size::Panel && !item.field("author").is_empty(), |d| d.child(div().flex_none().child(item.field("author").to_owned())))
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
    fn picture(&mut self, item: &Item, tallest: f32, cx: &mut Context<Self>) -> Stateful<Div> {
        let (widest, shape) = ktrlr_card::picture_box(item.data["width"].as_f64().unwrap_or(0.0), item.data["height"].as_f64().unwrap_or(0.0), tallest);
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
        let block = div().flex().flex_col().gap(z(8.0)).when(size != Size::Panel, |d| d.max_w(z(COLUMN_TEXT))).when(from_github, |d| d.child(facts(item, size)));
        if item.kind == "question" {
            return block.child(self.question(item, size == Size::Panel, cx));
        }
        if size == Size::Short {
            let said = ktrlr_card::short_text(&item.kind, &item.data, &item.body);
            let text = reader::settings_for(reader::Surface::Inbox).text_size;
            return block.when(!said.is_empty(), |d| d.child(div().debug_selector(|| "inbox-short".into()).text_size(z(text)).text_color(c("prose")).line_clamp(2).text_ellipsis().child(said)));
        }
        let (body, left_out) = match size {
            Size::Panel => (item.body.trim().to_owned(), 0),
            _ => ktrlr_card::full_body(&item.kind, &item.body),
        };
        let whole = self.whole.contains(&item.id);
        let body = if whole && left_out > 0 { item.body.trim().to_owned() } else { body };
        let body = (!body.is_empty()).then(|| {
            let id = SharedString::from(format!("inbox-body-{}-{}-{}", if size == Size::Panel { "panel" } else { "card" }, item.id, body.len()));
            div()
                .debug_selector(|| "inbox-body".into())
                .text_color(c("prose"))
                .child(crate::markdown::Body::new(id, body).from_machine(item.machine()).long_form(reader::settings_for(reader::Surface::Inbox)))
        });
        let more = (left_out > 0).then(|| {
            let id = item.id.clone();
            let label = if whole { "Show less".to_owned() } else { ktrlr_card::show_all_label(left_out) };
            let button = ui::Button::new(SharedString::from(format!("inbox-more-{}", item.id)), label, ui::ButtonKind::Secondary).in_row().on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.toggle_whole(&id, cx);
            }));
            div().debug_selector(|| "inbox-more".into()).flex().child(button)
        });
        let density = if size == Size::Panel { Density::Full } else { Density::List };
        let drawn = item.chart.as_ref().map(|parsed| {
            let machine = item.machine();
            div().debug_selector(|| "inbox-chart".into()).pt(z(4.0)).child(chart::render(parsed, chart_key(&item.id, size), density, machine.as_deref(), window, cx))
        });
        let tallest = if size == Size::Panel { ktrlr_card::IMAGE_MAX } else { ktrlr_card::LIST_IMAGE_MAX };
        let picture = (item.kind == "image").then(|| div().pt(z(4.0)).child(self.picture(item, tallest, cx)));
        let caption = (size == Size::Panel && item.kind == "image").then(|| item.field("alt").to_owned()).filter(|alt| !alt.is_empty());
        block
            .children((size == Size::Panel).then(|| branch_and_labels(item)).flatten())
            .children(highlights(item))
            .children(body)
            .children(more)
            .children(drawn)
            .children(picture)
            .children(caption.map(|alt| div().text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child(alt)))
    }
}
