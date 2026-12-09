//! What the shared Markdown renderer makes of GitHub-flavored Markdown. Inbox items are PR
//! bodies, so each feature they use is held here, read two ways: the mdast nodes the parser
//! hands to the extensions (`Seen`), and the text the view draws (`Drawn`), which has no marker
//! or tag syntax in it when the renderer understood it.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use gpui::{AppContext as _, Context, Entity, IntoElement, ParentElement as _, Render, Styled as _, TestAppContext, Window, div, px};
use gpui_base::markdown_ast::Node;
use gpui_base::{TextView, TextViewState};

use super::alerts::Alert;
use super::fences::{self, Density};
use super::mermaid::card::ColumnWidth;

/// Keyed by source offset: the view parses more than once, and each pass hands the same nodes over again.
#[derive(Default)]
struct Seen {
    kinds: BTreeSet<String>,
    links: BTreeMap<usize, String>,
    html: BTreeMap<usize, String>,
    task_items: BTreeMap<usize, bool>,
}

fn record(node: &Node, seen: &mut Seen) {
    let debug = format!("{node:?}");
    seen.kinds.insert(debug.split([' ', '(', '{']).next().unwrap_or_default().to_owned());
    let at = node.position().map_or(0, |p| p.start.offset);
    match node {
        Node::Link(link) => {
            seen.links.insert(at, link.url.clone());
        }
        Node::Html(html) => {
            seen.html.insert(at, html.value.clone());
        }
        Node::ListItem(item) => {
            if let Some(checked) = item.checked {
                seen.task_items.insert(at, checked);
            }
        }
        _ => {}
    }
    for child in node.children().into_iter().flatten() {
        record(child, seen);
    }
}

struct Root {
    view: Entity<TextViewState>,
    seen: Arc<Mutex<Seen>>,
}

impl Render for Root {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let seen = self.seen.clone();
        let extensions = fences::extensions(ColumnWidth::default(), None, Density::Full).block_parser(move |node, _| {
            record(node, &mut seen.lock().unwrap());
            None
        });
        div().w(px(600.)).h(px(800.)).text_size(px(14.)).child(TextView::new(&self.view).markdown_extensions(extensions))
    }
}

struct Rendered {
    seen: Seen,
    drawn: String,
}

fn render(source: &str, cx: &mut TestAppContext) -> Rendered {
    cx.update(gpui_base::init);
    let seen = Arc::new(Mutex::new(Seen::default()));
    let (root, cx) = cx.add_window_view(|_, cx| Root { view: cx.new(|cx| TextViewState::markdown(source, cx)), seen: seen.clone() });
    for _ in 0..3 {
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }
    let drawn = root.read_with(cx, |root, cx| root.view.read(cx).rendered_text().as_str().to_string());
    let seen = std::mem::take(&mut *seen.lock().unwrap());
    Rendered { seen, drawn }
}

#[gpui::test]
fn every_alert_kind_draws_its_body_without_the_marker(cx: &mut TestAppContext) {
    for alert in Alert::ALL {
        let name = alert.title().to_uppercase();
        let shown = render(&format!("> [!{name}]\n> body of {name}"), cx).drawn;
        assert_eq!(shown, format!("body of {name}\n"), "{alert:?}");
    }
}

#[gpui::test]
fn an_alert_marker_matches_without_regard_to_case(cx: &mut TestAppContext) {
    assert_eq!(render("> [!tip]\n> lower", cx).drawn, "lower\n");
    assert_eq!(render("> [!WaRnInG]\n> mixed", cx).drawn, "mixed\n");
}

#[gpui::test]
fn text_after_the_marker_is_the_alert_body(cx: &mut TestAppContext) {
    let shown = render("> [!NOTE] This PR body was truncated due to platform limits.", cx).drawn;
    assert_eq!(shown, "This PR body was truncated due to platform limits.\n");
    let shown = render("> [!WARNING] first line\n> second **line**", cx).drawn;
    assert_eq!(shown, "first line second line\n");
}

#[gpui::test]
fn a_quote_that_is_not_an_alert_stays_a_blockquote(cx: &mut TestAppContext) {
    for (source, marker) in [
        ("> [!FOO]\n> body", "[!FOO]"),
        ("> [!FOO] body", "[!FOO]"),
        ("> intro\n> [!NOTE]\n> body", "[!NOTE]"),
        ("> intro\n>\n> [!NOTE]\n> body", "[!NOTE]"),
        ("> [!NOTEWORTHY]\n> body", "[!NOTEWORTHY]"),
        ("> [!NOTE]body", "[!NOTE]body"),
        ("- > [!NOTE]\n  > nested in a list", "[!NOTE]"),
    ] {
        let shown = render(source, cx).drawn;
        assert!(shown.contains(marker), "{source:?} drew {shown:?}");
    }
}

#[gpui::test]
fn tables_draw_their_cells_and_not_their_pipes(cx: &mut TestAppContext) {
    let seen = render("| Package | Change |\n|---|---|\n| `a` | 1 -> 2 |", cx);
    assert!(seen.seen.kinds.contains("Table") && seen.seen.kinds.contains("TableCell"));
    assert_eq!(seen.drawn, "Package Change\na 1 -> 2\n\n");
}

#[gpui::test]
fn task_list_items_keep_their_checked_state(cx: &mut TestAppContext) {
    let seen = render("- [ ] todo\n- [x] done\n- plain", cx);
    assert_eq!(seen.seen.task_items.into_values().collect::<Vec<_>>(), [false, true]);
    assert!(!seen.drawn.contains("[ ]") && !seen.drawn.contains("[x]"), "{:?}", seen.drawn);
}

#[gpui::test]
fn strikethrough_is_a_delete_node(cx: &mut TestAppContext) {
    let seen = render("~~gone~~ kept", cx);
    assert!(seen.seen.kinds.contains("Delete"));
    assert_eq!(seen.drawn, "gone kept\n");
}

#[gpui::test]
fn bare_urls_and_www_hosts_are_links(cx: &mut TestAppContext) {
    let seen = render("see www.example.com and https://example.org/x and <https://example.net>.", cx);
    assert_eq!(seen.seen.links.into_values().collect::<Vec<_>>(), ["http://www.example.com", "https://example.org/x", "https://example.net"]);
}

#[gpui::test]
fn footnotes_are_references_and_definitions(cx: &mut TestAppContext) {
    let seen = render("text[^1]\n\n[^1]: the note", cx);
    assert!(seen.seen.kinds.contains("FootnoteReference") && seen.seen.kinds.contains("FootnoteDefinition"));
    assert!(seen.drawn.contains("the note") && !seen.drawn.contains("[^1]"), "{:?}", seen.drawn);
}

#[gpui::test]
fn details_and_summary_draw_their_text_and_not_their_tags(cx: &mut TestAppContext) {
    let seen = render("<details>\n<summary>Release notes</summary>\n\nhidden *body*\n\n</details>", cx);
    assert!(seen.seen.html.values().any(|h| h.contains("<summary>")));
    assert_eq!(seen.drawn, "Release notes\nhidden body\n");
}

#[gpui::test]
fn the_inline_html_github_allows_draws_as_text(cx: &mut TestAppContext) {
    let source = "a<br>b <sub>s</sub> <sup>p</sup> <kbd>K</kbd> <b>b</b> <i>i</i> <a href=\"https://x.y\">l</a> <code>c</code>";
    let seen = render(source, cx);
    assert_eq!(seen.drawn, "a\nb s p K b i l c\n");
}

#[gpui::test]
fn an_image_in_a_picture_still_draws(cx: &mut TestAppContext) {
    let source = "<picture>\n<source media=\"(prefers-color-scheme: dark)\" srcset=\"https://x/d.png\">\n<img alt=\"logo\" src=\"https://x/l.png\" width=\"20\">\n</picture>";
    let seen = render(source, cx);
    assert!(seen.seen.html.values().any(|h| h.starts_with("<picture>")));
    assert!(!seen.drawn.contains('<'), "{:?}", seen.drawn);
}

#[gpui::test]
fn a_renovate_body_parses_into_alert_table_details_and_links(cx: &mut TestAppContext) {
    let body = "\
> [!NOTE]
> This PR body was truncated due to platform limits.

This PR contains the following updates:

| Package | Change |
|---|---|
| [serde](https://github.com/serde-rs/serde) | `1.0.200` -> `1.0.210` |

---

### Release Notes

<details>
<summary>serde-rs/serde (serde)</summary>

### [`v1.0.210`](https://github.com/serde-rs/serde/releases/tag/v1.0.210)

- Fix a bug ([#1](https://github.com/serde-rs/serde/pull/1))

</details>

---

- [ ] <!-- rebase-check -->If you want to rebase/retry this PR, check this box

---

This PR was generated by [Mend Renovate](https://mend.io/renovate/). View the [repository job log](https://developer.mend.io/github/x/y).

<!--renovate-debug:abc-->";
    let seen = render(body, cx);
    for kind in ["Table", "ThematicBreak", "List", "Heading", "Link", "InlineCode"] {
        assert!(seen.seen.kinds.contains(kind), "{kind} in {:?}", seen.seen.kinds);
    }
    assert!(seen.seen.html.values().any(|h| h.contains("<details>")));
    assert_eq!(seen.seen.task_items.values().copied().collect::<Vec<_>>(), [false]);
    assert_eq!(seen.seen.links.values().filter(|l| l.contains("github.com/serde-rs/serde")).count(), 3);
    assert!(seen.drawn.starts_with("This PR body was truncated due to platform limits.\n"), "{:?}", seen.drawn);
    assert!(!seen.drawn.contains("[!NOTE]") && !seen.drawn.contains("<details>") && !seen.drawn.contains("renovate-debug"), "{:?}", seen.drawn);
}

fn details_view<'a>(source: &str, cx: &'a mut TestAppContext) -> &'a mut gpui::VisualTestContext {
    cx.update(gpui_base::init);
    let seen = Arc::new(Mutex::new(Seen::default()));
    let (_root, cx) = cx.add_window_view(|_, cx| Root { view: cx.new(|cx| TextViewState::markdown(source, cx)), seen });
    redraw(cx);
    cx
}

fn redraw(cx: &mut gpui::VisualTestContext) {
    for _ in 0..3 {
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }
}

fn click(cx: &mut gpui::VisualTestContext, selector: &'static str) {
    let bounds = cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is not drawn"));
    cx.simulate_click(bounds.origin + gpui::point(px(30.), px(4.)), gpui::Modifiers::none());
    redraw(cx);
}

const BODY: &str = "markdown-details-body";
const SUMMARY: &str = "markdown-details-summary";

#[gpui::test]
fn details_draw_closed_and_toggle_on_a_click(cx: &mut TestAppContext) {
    let cx = details_view("<details>\n<summary>Release notes</summary>\n\nhidden body\n\n</details>", cx);
    assert!(cx.debug_bounds(SUMMARY).is_some());
    assert!(cx.debug_bounds(BODY).is_none());
    click(cx, SUMMARY);
    assert!(cx.debug_bounds(BODY).is_some());
    click(cx, SUMMARY);
    assert!(cx.debug_bounds(BODY).is_none());
}

#[gpui::test]
fn details_with_the_open_attribute_start_open(cx: &mut TestAppContext) {
    let cx = details_view("<details open>\n<summary>S</summary>\n\nshown body\n\n</details>", cx);
    assert!(cx.debug_bounds(BODY).is_some());
    click(cx, SUMMARY);
    assert!(cx.debug_bounds(BODY).is_none());
}

#[gpui::test]
fn nested_details_open_one_level_at_a_time(cx: &mut TestAppContext) {
    let source = "<details>\n<summary>outer</summary>\n\n<details>\n<summary>inner</summary>\n\ndeep\n\n</details>\n\n</details>";
    let cx = details_view(source, cx);
    assert!(cx.debug_bounds(BODY).is_none());
    click(cx, SUMMARY);
    assert!(cx.debug_bounds(BODY).is_some());
    // The selector names the last body drawn: the outer one now, the inner one once it opens.
    let outer_body = cx.debug_bounds(BODY).unwrap();
    click(cx, SUMMARY);
    let inner_body = cx.debug_bounds(BODY).unwrap();
    assert!(inner_body.origin.x > outer_body.origin.x && inner_body.origin.y > outer_body.origin.y, "{inner_body:?} {outer_body:?}");
}

#[gpui::test]
fn an_unclosed_details_draws_without_panicking(cx: &mut TestAppContext) {
    let seen = render("<details>\n<summary>streaming</summary>\n\nso far", cx);
    assert_eq!(seen.drawn, "streaming\nso far\n");
    let seen = render("<details>", cx);
    assert!(seen.drawn.contains("Details"));
}

/// Glossary phase 0: a marked term draws as its own words, carried by a `ktrlr-term:` link the
/// body's link hook styles.
#[gpui::test]
fn a_glossary_term_draws_as_its_words_with_a_term_link(cx: &mut TestAppContext) {
    let source = "The gate session runs.\n\n```glossary\n- term: gate session\n  def: The session that runs the full build.\n```\n";
    let marked = super::glossary::mark(source).expect("the body defines a term");
    let seen = render(&marked.source, cx);
    assert!(seen.seen.links.values().any(|url| url == "ktrlr-term:0"), "{:?}", seen.seen.links);
    assert!(seen.drawn.starts_with("The gate session runs.\n"), "{:?}", seen.drawn);
}
