//! Links between Drive documents: `[[name]]` wikilinks and relative Markdown links. The reader
//! asks the daemon where each one points (`drive.resolve`), draws one that points nowhere as
//! broken, and opens a document in the Drive view instead of handing its URL to the system.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use gpui::{App, HighlightStyle, SharedString, UnderlineStyle, Window, px};
use gpui_base::text::Link;

use crate::settings::color as c;

/// The URL scheme gpui-base gives a wikilink (`MarkdownExtensions::wikilinks`).
const WIKI: &str = "wiki:";

/// A document a link points at.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub project: String,
    pub path: String,
}

/// Where each link of the shown document points, keyed by the URL as the reader draws it
/// (`wiki:<name>` or the relative path as written). A link with no entry is still being asked.
#[derive(Clone, Default)]
pub struct Links(Arc<Mutex<HashMap<String, Option<Target>>>>);

impl Links {
    pub fn clear(&self) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }

    pub fn set(&self, answers: impl IntoIterator<Item = (String, Option<Target>)>) {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .extend(answers);
    }

    fn get(&self, url: &str) -> Option<Option<Target>> {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(url)
            .cloned()
    }
}

/// The URL the reader draws for a wikilink to `name`.
pub fn wiki_url(name: &str) -> String {
    format!("{WIKI}{name}")
}

/// Whether the reader asks the daemon about `url`: a wikilink, or a link with no scheme that is
/// not a bare fragment or an absolute path.
fn is_document_link(url: &str) -> bool {
    url.starts_with(WIKI)
        || !(url.is_empty() || url.starts_with('#') || url.starts_with('/') || has_scheme(url))
}

fn has_scheme(url: &str) -> bool {
    url.split_once(':').is_some_and(|(scheme, _)| {
        !scheme.is_empty()
            && scheme
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || "+-.".contains(ch))
    })
}

/// The wikilink targets and relative link targets in a document, each once, for `drive.resolve`.
/// It reads the text loosely: a target it finds in code is asked about too, which costs nothing,
/// and the reader only looks up the links it actually draws.
pub fn scan(body: &str) -> (Vec<String>, Vec<String>) {
    let mut names = Vec::new();
    let mut rest = body;
    while let Some(open) = rest.find("[[") {
        let after = &rest[open + 2..];
        let Some(close) = after.find("]]") else { break };
        let inner = &after[..close];
        if !inner.contains(['[', ']', '\n', '\r']) {
            let name = inner.split('|').next().unwrap_or_default().trim();
            if !name.is_empty() && !names.iter().any(|n| n == name) {
                names.push(name.to_owned());
            }
            rest = &after[close + 2..];
        } else {
            rest = &rest[open + 1..];
        }
    }
    let mut paths = Vec::new();
    let mut rest = body;
    while let Some(at) = rest.find("](") {
        let after = &rest[at + 2..];
        let Some(close) = after.find(')') else { break };
        let raw = after[..close].trim();
        let target = match raw.strip_prefix('<') {
            Some(inner) => inner.split('>').next().unwrap_or_default(),
            None => raw.split_whitespace().next().unwrap_or_default(),
        };
        if is_document_link(target)
            && !target.starts_with(WIKI)
            && !paths.iter().any(|p| p == target)
        {
            paths.push(target.to_owned());
        }
        rest = &after[close..];
    }
    (names, paths)
}

/// How a link that points at no document draws: the quiet ink with a wavy underline, as a
/// spelling mistake does. GPUI underlines are solid or wavy, so there is no dashed one.
fn broken() -> HighlightStyle {
    HighlightStyle {
        color: Some(c("dim")),
        underline: Some(UnderlineStyle {
            thickness: px(1.0),
            color: Some(c("dim")),
            wavy: true,
        }),
        ..Default::default()
    }
}

/// The link hook: a document link that points nowhere draws as broken; every other link as it is.
pub fn hook(links: Links) -> impl Fn(&Link, &App) -> Option<Link> + Send + Sync + 'static {
    move |link, _| match links.get(&link.url) {
        Some(None) if is_document_link(&link.url) => Some(link.clone().highlight(broken())),
        _ => Some(link.clone()),
    }
}

/// What the tooltip over a link says: where a document link goes, why a broken one goes nowhere,
/// or the URL.
pub fn tooltip_text(links: &Links, url: &str) -> String {
    let name = url.strip_prefix(WIKI).unwrap_or(url);
    match links.get(url) {
        Some(Some(target)) => target.path,
        Some(None) if url.starts_with(WIKI) => format!("No doc named {name}"),
        Some(None) => format!("No file at {name}"),
        None if is_document_link(url) => name.to_owned(),
        None => url.to_owned(),
    }
}

/// What a click on a link does.
#[derive(Debug, PartialEq, Eq)]
pub enum Click {
    /// Show this document in the Drive view.
    Open(Target),
    /// A document link that points nowhere, or is still being asked about: nothing.
    Nothing,
    /// Anything else goes to the system, as before.
    System,
}

pub fn click(links: &Links, url: &str) -> Click {
    match links.get(url) {
        Some(Some(target)) => Click::Open(target),
        _ if is_document_link(url) => Click::Nothing,
        _ => Click::System,
    }
}

/// Opens a document in the Drive view that shows the link: project, path.
pub type Open = Arc<dyn Fn(String, String, &mut Window, &mut App) + Send + Sync>;

/// What the reader needs to draw and follow a document's links.
#[derive(Clone)]
pub struct Wiring {
    pub links: Links,
    pub open: Open,
}

impl Wiring {
    pub fn on_click(
        &self,
    ) -> impl Fn(&SharedString, &gpui::ClickEvent, &mut Window, &mut App) + Send + Sync + 'static
    {
        let (links, open) = (self.links.clone(), self.open.clone());
        move |url, _, window, cx| match click(&links, url) {
            Click::Open(target) => open(target.project, target.path, window, cx),
            Click::Nothing => {}
            Click::System => cx.open_url(url),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target(path: &str) -> Option<Target> {
        Some(Target {
            project: "local/drive/shared".into(),
            path: path.into(),
        })
    }

    #[test]
    fn scan_finds_each_wikilink_target_and_relative_link_once() {
        let body = "See [[ui-audit]] and [[design-docs/plan|the plan]] and [[ui-audit]] again.\n\
                    Read [the notes](../research/notes.md), [here](<my doc.md> \"title\") and [site](https://example.com).\n\
                    Not links: [[]], [[a\nb]], [jump](#top), [root](/etc/hosts), [[unclosed";
        let (names, paths) = scan(body);
        assert_eq!(names, ["ui-audit", "design-docs/plan"]);
        assert_eq!(paths, ["../research/notes.md", "my doc.md"]);
    }

    #[test]
    fn only_links_without_a_scheme_ask_the_daemon() {
        for url in ["wiki:x", "b.md", "../a.md#s", "notes/c.html"] {
            assert!(is_document_link(url), "{url}");
        }
        for url in [
            "https://example.com",
            "mailto:a@b.c",
            "file:///x",
            "#top",
            "/abs",
            "",
        ] {
            assert!(!is_document_link(url), "{url}");
        }
    }

    #[test]
    fn a_link_that_points_nowhere_draws_broken_and_clicks_do_nothing() {
        let links = Links::default();
        links.set([
            (wiki_url("gone"), None),
            (wiki_url("here"), target("plans/here.md")),
            ("../x.md".to_owned(), None),
        ]);
        assert_eq!(click(&links, "wiki:gone"), Click::Nothing);
        assert_eq!(
            click(&links, "wiki:here"),
            Click::Open(target("plans/here.md").unwrap())
        );
        assert_eq!(
            click(&links, "wiki:asking"),
            Click::Nothing,
            "not answered yet"
        );
        assert_eq!(click(&links, "https://example.com"), Click::System);
        assert_eq!(tooltip_text(&links, "wiki:gone"), "No doc named gone");
        assert_eq!(tooltip_text(&links, "../x.md"), "No file at ../x.md");
        assert_eq!(tooltip_text(&links, "wiki:here"), "plans/here.md");
        assert_eq!(
            tooltip_text(&links, "https://example.com"),
            "https://example.com"
        );
    }

    #[gpui::test]
    fn the_hook_marks_only_broken_document_links(cx: &mut gpui::TestAppContext) {
        let links = Links::default();
        links.set([(wiki_url("gone"), None), (wiki_url("here"), target("a.md"))]);
        let hook = hook(links);
        cx.update(|cx| {
            let broken = hook(&Link::new("wiki:gone"), cx).expect("still a link");
            assert!(
                broken
                    .highlight
                    .is_some_and(|h| h.underline.is_some_and(|u| u.wavy)),
                "drawn broken"
            );
            for url in ["wiki:here", "wiki:asking", "https://example.com"] {
                assert!(
                    hook(&Link::new(url), cx)
                        .expect("a link")
                        .highlight
                        .is_none(),
                    "{url} draws as a link"
                );
            }
        });
    }
}
