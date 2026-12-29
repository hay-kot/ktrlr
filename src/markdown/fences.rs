//! Drive's fenced components, drawn natively in the reader: `ktrlr-tree` (changed files),
//! `ktrlr-calls` (a call tree), `ktrlr-forge` (PR and issue cards) and `ktrlr-chart` (a chart of
//! data the document carries). The `hive-` names render
//! the same, so Hive's vault reads unchanged. The format is Hive's (`hive-drive` skill,
//! `references/fences.md`): a YAML body, unknown keys ignored. `mermaid` is the exception: its
//! body is Mermaid text, drawn as a diagram card. Only a top-level fence is a
//! component; one inside a list or a quote stays a code block. A body that does not parse shows
//! its error above the raw YAML, so the document still reads.

use crate::ui::tokens;
use std::collections::{BTreeMap, HashSet};

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_base::markdown_ast::Node as Md;
use gpui_base::{MarkdownExtensions, MarkdownNode};
use serde::Deserialize;

use super::mermaid::card::{self, ColumnWidth, FullScreen, OpenFullScreen, Sizing};
use crate::settings::{color as c, z};
use crate::status::FileChange;
pub(super) use crate::ui::mono;
use crate::ui::{self, Icon};

const NODE: &str = "ktrlr-fence";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Tree,
    Calls,
    Forge,
    Chart,
    Mermaid,
    Glossary,
}

impl Kind {
    /// Each fence's name to write in a new document. `of` also takes the older `hive-` names and `ktrlr-glossary`.
    pub const NAMES: [(&str, Kind); 6] =
        [("ktrlr-tree", Kind::Tree), ("ktrlr-calls", Kind::Calls), ("ktrlr-forge", Kind::Forge), ("ktrlr-chart", Kind::Chart), ("mermaid", Kind::Mermaid), ("glossary", Kind::Glossary)];
    const ALIASES: [(&str, Kind); 4] = [("hive-tree", Kind::Tree), ("hive-calls", Kind::Calls), ("hive-forge", Kind::Forge), ("ktrlr-glossary", Kind::Glossary)];

    pub fn of(lang: &str) -> Option<Kind> {
        Self::NAMES.iter().chain(&Self::ALIASES).find(|(name, _)| *name == lang).map(|(_, kind)| *kind)
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Tree {
    #[serde(default)]
    pub root: Option<String>,
    pub files: Vec<File>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct File {
    pub path: String,
    #[serde(default)]
    pub status: Option<Status>,
    #[serde(default)]
    pub from: Option<String>,
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Added,
    Modified,
    Deleted,
    Renamed,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Call {
    pub name: String,
    #[serde(default)]
    pub at: Option<String>,
    #[serde(default)]
    pub kind: Option<CallKind>,
    #[serde(default)]
    pub note: Option<String>,
    #[serde(default)]
    pub explain: Option<String>,
    #[serde(default)]
    pub focus: bool,
    #[serde(default)]
    pub more: Option<u32>,
    #[serde(default)]
    pub calls: Vec<Call>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CallKind {
    Function,
    Method,
    Component,
    Computed,
    External,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Forge {
    #[serde(default)]
    pub snapshot: Option<String>,
    #[serde(default)]
    pub host: Option<String>,
    pub items: Vec<ForgeItem>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct ForgeItem {
    pub kind: ForgeKind,
    #[serde(rename = "ref")]
    pub reference: String,
    pub title: String,
    pub state: ForgeState,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub author: Option<String>,
    #[serde(default)]
    pub checks: Option<String>,
    #[serde(default)]
    pub diff: Option<String>,
    #[serde(default)]
    pub comments: Option<u32>,
    #[serde(default)]
    pub labels: Vec<String>,
    #[serde(default)]
    pub updated: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ForgeKind {
    Pr,
    Issue,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ForgeState {
    Open,
    Draft,
    Merged,
    Closed,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Fence {
    Tree(Tree),
    Calls(Call),
    Forge(Forge),
    Chart(super::chart::Chart),
    /// Terms the body defines for itself (`super::glossary`).
    Glossary(super::glossary::Glossary),
    /// A `use:` glossary fence: the "Terms in this document" block.
    GlossaryUse(ktrlr_proto::glossary::Use),
    /// Mermaid text. `index` is the fence's order among the document's Mermaid fences.
    Mermaid {
        source: String,
        index: usize,
    },
    /// The body did not fit the fence: the reason and the raw YAML.
    Invalid {
        lang: String,
        error: String,
        source: String,
    },
    /// The reader's own header, which it puts first in the document (`reader::with_header`).
    Header(super::reader::Header),
    /// The reader's own end block, which it puts last (`reader::document`).
    End,
}

pub fn parse(lang: &str, body: &str) -> Option<Fence> {
    let kind = Kind::of(lang)?;
    if kind != Kind::Mermaid
        && let Err(error) = ktrlr_proto::yaml::check_size(body)
    {
        return Some(Fence::Invalid { lang: lang.to_owned(), error, source: body.to_owned() });
    }
    let parsed = match kind {
        Kind::Tree => serde_yaml::from_str::<Tree>(body).map(Fence::Tree),
        Kind::Calls => serde_yaml::from_str::<Call>(body).map(Fence::Calls),
        Kind::Forge => serde_yaml::from_str::<Forge>(body).map(Fence::Forge),
        Kind::Glossary => {
            match ktrlr_proto::glossary::parse_use(body) {
                Some(Ok(wanted)) => return Some(Fence::GlossaryUse(wanted)),
                Some(Err(error)) => return Some(Fence::Invalid { lang: lang.to_owned(), error, source: body.to_owned() }),
                None => {}
            }
            return Some(ktrlr_proto::glossary::parse(body).map(Fence::Glossary).unwrap_or_else(|error| Fence::Invalid { lang: lang.to_owned(), error, source: body.to_owned() }));
        }
        Kind::Chart => {
            return Some(super::chart::parse(body).map(Fence::Chart).unwrap_or_else(|error| Fence::Invalid { lang: lang.to_owned(), error, source: body.to_owned() }));
        }
        // Mermaid's own parse runs in the renderer, so no body is invalid here.
        Kind::Mermaid => {
            return Some(Fence::Mermaid { source: mermaid_source(body), index: 0 });
        }
    };
    Some(parsed.unwrap_or_else(|e| Fence::Invalid { lang: lang.to_owned(), error: e.to_string(), source: body.to_owned() }))
}

/// A Mermaid fence's text as the cache keys it: trailing blank space does not change a diagram.
pub fn mermaid_source(body: &str) -> String {
    body.trim_end().to_owned()
}

/// One Mermaid fence of a document.
#[derive(Clone, Debug, PartialEq)]
pub struct MermaidFence {
    /// The fence's order among the document's Mermaid fences, from 0.
    pub index: usize,
    /// The 1-based line of its opening fence.
    pub line: usize,
    pub source: String,
}

/// The document's top-level Mermaid fences in order: what the reader draws as cards, found
/// without a Markdown parse so the Drive view can ask for their diagrams as the document loads.
pub fn mermaid_fences(markdown: &str) -> Vec<MermaidFence> {
    top_level_fences(markdown).into_iter().filter(|f| f.lang == "mermaid").enumerate().map(|(index, f)| MermaidFence { index, line: f.line, source: mermaid_source(&f.body) }).collect()
}

/// The opening lines of a document's top-level Mermaid fences, in order. The block parser reads them once per parse
/// (`MarkdownParseContext::memo`): a document of thousands of diagrams took seconds when each fence scanned it again.
struct MermaidLines(Vec<usize>);

impl MermaidLines {
    fn of(markdown: &str) -> Self {
        Self(top_level_fences(markdown).into_iter().filter(|f| f.lang == "mermaid").map(|f| f.line).collect())
    }

    /// The `MermaidFence::index` of the fence that opens on `line`.
    fn index(&self, line: usize) -> usize {
        self.0.partition_point(|&opens| opens < line)
    }
}

/// One top-level fenced code block: its language word, the 1-based line it opens on, and its body.
#[derive(Clone, Debug, PartialEq)]
pub struct TopFence {
    pub lang: String,
    pub line: usize,
    pub body: String,
}

/// The document's top-level fences in order. A fence is top-level when it opens in column 1, outside
/// any other fence, as in the block parser: the ones the reader may draw as components.
pub fn top_level_fences(markdown: &str) -> Vec<TopFence> {
    struct Open {
        mark: char,
        length: usize,
        line: usize,
        lang: String,
        body: Vec<String>,
    }
    #[cfg(test)]
    tests::SCANS.with(|scans| scans.set(scans.get() + 1));
    let mut fences = Vec::new();
    let mut open: Option<Open> = None;
    let finish = |open: Open| TopFence { lang: open.lang, line: open.line, body: open.body.join("\n") };
    for (n, line) in markdown.lines().enumerate() {
        let Some(mark) = line.chars().next().filter(|c| matches!(c, '`' | '~')) else {
            if let Some(open) = &mut open {
                open.body.push(line.to_owned());
            }
            continue;
        };
        let length = line.chars().take_while(|c| *c == mark).count();
        let rest = &line[length..];
        match &mut open {
            Some(current) if mark == current.mark && length >= current.length && rest.trim().is_empty() => {
                fences.push(finish(open.take().expect("matched Some")));
            }
            Some(current) => current.body.push(line.to_owned()),
            None if length >= 3 && !(mark == '`' && rest.contains('`')) => {
                let lang = rest.split_whitespace().next().unwrap_or("").to_owned();
                open = Some(Open { mark, length, line: n + 1, lang, body: Vec::new() });
            }
            None => {}
        }
    }
    fences.extend(open.map(finish));
    fences
}

/// How much room a fence takes. The reader draws every fence in `Full`; Markdown inside a view
/// (`markdown::Body`) uses `Compact` (Hayden, t-b90rbfo3): a long tree starts with its folders
/// folded and PR and issue cards are one row each.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Density {
    Full,
    Compact,
    /// A chart card in a feed's list, where the next card stays in sight.
    List,
}

/// A compact tree starts folded once it would show more rows than this.
const COMPACT_TREE_ROWS: usize = 8;

/// The Markdown extensions: the fence parser and its renderer. `column` is the text's width, which
/// sizes a diagram card. `full_screen` shows a diagram full screen; without it the cards'
/// full-screen control is disabled.
pub fn extensions(column: ColumnWidth, full_screen: Option<OpenFullScreen>, density: Density) -> MarkdownExtensions {
    extensions_with(column, full_screen, density, super::glossary::Known::default(), None)
}

/// `extensions`, with the terms a `use:` glossary fence lists and the machine whose text it is, for the links on cards
/// (`links::open_url_from`).
pub fn extensions_with(column: ColumnWidth, full_screen: Option<OpenFullScreen>, density: Density, terms: super::glossary::Known, machine: Option<String>) -> MarkdownExtensions {
    super::alerts::extensions(MarkdownExtensions::default().wikilinks(true))
        .block_parser(|node, cx| {
            let Md::Code(code) = node else { return None };
            // Only the reader's own header block, which it puts on line 1; the same fence further down is code.
            if code.lang.as_deref() == Some(super::reader::HEADER_LANG) {
                let first = code.position.as_ref().is_some_and(|p| p.start.line == 1);
                let header = serde_json::from_str::<super::reader::Header>(&code.value).ok().filter(|_| first)?;
                return Some(MarkdownNode::new(NODE, Fence::Header(header)).text(String::new()).markdown(String::new()));
            }
            // Only the reader's own end block, which it puts on the last lines; the same fence further up is code.
            if code.lang.as_deref() == Some(super::reader::END_LANG) {
                let last = code.position.as_ref().is_some_and(|p| cx.source().get(p.end.offset..).is_some_and(|rest| rest.trim().is_empty()));
                return (last && code.value.is_empty()).then(|| MarkdownNode::new(NODE, Fence::End).text(String::new()).markdown(String::new()));
            }
            // Column 1: a fence at the top of the document, not inside a list item or a quote.
            if code.position.as_ref().is_some_and(|p| p.start.column != 1) {
                return None;
            }
            let mut fence = parse(code.lang.as_deref()?, &code.value)?;
            if let Fence::Mermaid { index, .. } = &mut fence {
                let line = code.position.as_ref().map_or(usize::MAX, |p| p.start.line);
                *index = cx.memo(MermaidLines::of).index(line);
            }
            Some(MarkdownNode::new(NODE, fence).text(code.value.clone()).markdown(cx.node_source(node).unwrap_or_default()))
        })
        .block_renderer(NODE, move |node, window, cx| {
            let key = node.source_range().map_or(0, |r| r.start);
            match node.data::<Fence>() {
                Some(Fence::Tree(tree)) => render_tree(tree, key, density, window, cx),
                Some(Fence::Calls(call)) => render_calls(call, key, window, cx),
                Some(Fence::Forge(forge)) if density == Density::Compact => render_forge_rows(forge, key, machine.as_deref()),
                Some(Fence::Forge(forge)) => render_forge(forge, key, machine.as_deref()),
                Some(Fence::Chart(chart)) => super::chart::render(chart, key, density, machine.as_deref(), window, cx),
                Some(Fence::Glossary(glossary)) => render_glossary(glossary),
                Some(Fence::GlossaryUse(wanted)) => render_glossary_use(&terms.listed(wanted)),
                Some(Fence::Mermaid { source, index }) => {
                    let full_screen = match &full_screen {
                        Some(open) => {
                            let (open, source, index) = (open.clone(), source.clone(), *index);
                            FullScreen::Enter(std::rc::Rc::new(move |_, cx| open(index, source.clone(), cx)))
                        }
                        None => {
                            let (source, index) = (source.clone(), *index);
                            FullScreen::Enter(std::rc::Rc::new(move |window, cx| window.dispatch_action(Box::new(card::ShowDiagram { index, source: source.clone() }), cx)))
                        }
                    };
                    card::render(source, key, Sizing::Column(column.get()), full_screen, window, cx)
                }
                Some(Fence::Invalid { lang, error, source }) => render_invalid(lang, error, source),
                Some(Fence::Header(header)) => super::reader::render_header(header, column.get(), window, cx),
                Some(Fence::End) => super::reader::render_end(),
                None => div().into_any_element(),
            }
        })
}

pub(super) fn frame() -> Div {
    div().my(z(6.0)).py(z(6.0)).rounded(z(tokens::radius::LG)).border_1().border_color(c("border")).bg(c("chrome")).text_size(z(tokens::text::BODY)).line_height(relative(1.4))
}

// ---- tree ----

/// One row of the file tree: a folder or a file, at its depth.
#[derive(Clone, Debug, PartialEq)]
pub struct TreeRow {
    /// The folder path or file path, which keys folding.
    pub key: String,
    pub name: String,
    pub depth: usize,
    /// None: a folder.
    pub file: Option<File>,
}

/// The files as a tree: folders first, then files, by name, each folder before what is in it.
/// Rows under a folded folder are left out.
pub fn tree_rows(tree: &Tree, folded: &HashSet<String>) -> Vec<TreeRow> {
    #[derive(Default)]
    struct Dir {
        dirs: BTreeMap<String, Dir>,
        files: Vec<File>,
    }
    let mut top = Dir::default();
    for file in &tree.files {
        let parts: Vec<&str> = file.path.split('/').filter(|p| !p.is_empty()).collect();
        let Some((_, folders)) = parts.split_last() else { continue };
        let mut dir = &mut top;
        for part in folders {
            dir = dir.dirs.entry((*part).to_owned()).or_default();
        }
        dir.files.push(file.clone());
    }
    fn walk(dir: &Dir, prefix: &str, depth: usize, folded: &HashSet<String>, out: &mut Vec<TreeRow>) {
        for (name, sub) in &dir.dirs {
            let key = format!("{prefix}{name}/");
            out.push(TreeRow { key: key.clone(), name: name.clone(), depth, file: None });
            if !folded.contains(&key) {
                walk(sub, &key, depth + 1, folded, out);
            }
        }
        let mut files: Vec<&File> = dir.files.iter().collect();
        files.sort_by_key(|f| f.path.to_lowercase());
        for file in files {
            let name = file.path.rsplit('/').next().unwrap_or(&file.path).to_owned();
            out.push(TreeRow { key: file.path.clone(), name, depth, file: Some(file.clone()) });
        }
    }
    let mut out = Vec::new();
    let depth = match &tree.root {
        Some(root) => {
            let name = root.trim_end_matches('/');
            let key = format!("{name}/");
            out.push(TreeRow { key: key.clone(), name: name.to_owned(), depth: 0, file: None });
            if folded.contains(&key) {
                return out;
            }
            1
        }
        None => 0,
    };
    walk(&top, "", depth, folded, &mut out);
    out
}

fn status_mark(status: Status) -> (&'static str, Hsla) {
    let change = match status {
        Status::Added => FileChange::Added,
        Status::Modified => FileChange::Modified,
        Status::Deleted => FileChange::Deleted,
        Status::Renamed => FileChange::Renamed,
    };
    (change.letter(), c(change.token()))
}

/// The folders a tree starts with folded: none in the reader; in a compact body, every folder
/// under the root once the open tree would run past `COMPACT_TREE_ROWS`. The root stays open, so
/// the tree's first level still shows.
pub fn first_folds(tree: &Tree, density: Density) -> HashSet<String> {
    if density == Density::Full || tree_rows(tree, &HashSet::new()).len() <= COMPACT_TREE_ROWS {
        return HashSet::new();
    }
    let top = usize::from(tree.root.is_some());
    tree_rows(tree, &HashSet::new()).into_iter().filter(|row| row.file.is_none() && row.depth >= top).map(|row| row.key).collect()
}

fn render_tree(tree: &Tree, key: usize, density: Density, window: &mut Window, cx: &mut App) -> AnyElement {
    let folded = window.use_keyed_state(SharedString::from(format!("fence-tree-{key}")), cx, |_, _| first_folds(tree, density));
    let rows = tree_rows(tree, folded.read(cx));
    frame()
        .flex()
        .flex_col()
        .children(rows.into_iter().map(|row| {
            let state = folded.clone();
            let is_dir = row.file.is_none();
            let open = !folded.read(cx).contains(&row.key);
            let leading = if is_dir { ui::icon(if open { Icon::ChevronDown } else { Icon::ChevronRight }, 11.0, c("dim")) } else { ui::icon(Icon::Document, 12.0, c("dim")) };
            let toggle = row.key.clone();
            let mut line = div()
                .id(SharedString::from(format!("fence-tree-{key}-{}", row.key)))
                .flex()
                .items_center()
                .gap(z(6.0))
                .min_h(z(24.0))
                .pl(z(10.0 + 14.0 * row.depth as f32))
                .pr(z(10.0))
                .child(div().flex_none().child(leading))
                .child(
                    div()
                        .flex_none()
                        .font_family(mono())
                        .text_size(z(tokens::text::BODY))
                        .when(row.file.as_ref().is_some_and(|f| f.status == Some(Status::Deleted)), |d| d.line_through().text_color(c("dim")))
                        .child(row.name.clone()),
                );
            if is_dir {
                line = line.cursor_pointer().hover(|s| s.bg(c("hover"))).on_click(move |_, _, cx| {
                    state.update(cx, |set, cx| {
                        if !set.remove(&toggle) {
                            set.insert(toggle.clone());
                        }
                        cx.notify();
                    })
                });
            }
            if let Some(file) = &row.file {
                if let Some(from) = &file.from {
                    line = line.child(div().flex_none().text_size(z(tokens::text::CAPTION)).text_color(c("dim")).child(format!("from {from}")));
                }
                line = line.child(div().flex_1().min_w_0().truncate().text_size(z(tokens::text::DETAIL)).text_color(c("muted")).child(file.note.clone().unwrap_or_default()));
                if let Some(status) = file.status {
                    let (letter, color) = status_mark(status);
                    line = line.child(div().flex_none().w(z(14.0)).text_size(z(tokens::text::CAPTION)).font_weight(FontWeight::SEMIBOLD).text_color(color).child(letter));
                }
            }
            line.into_any_element()
        }))
        .into_any_element()
}

// ---- calls ----

/// The call tree in order, each with its depth and a path of child indexes as its key.
pub fn call_rows(root: &Call) -> Vec<(Vec<usize>, usize, &Call)> {
    fn walk<'a>(call: &'a Call, path: Vec<usize>, out: &mut Vec<(Vec<usize>, usize, &'a Call)>) {
        let depth = path.len();
        out.push((path.clone(), depth, call));
        for (i, child) in call.calls.iter().enumerate() {
            let mut p = path.clone();
            p.push(i);
            walk(child, p, out);
        }
    }
    let mut out = Vec::new();
    walk(root, Vec::new(), &mut out);
    out
}

/// A call's kind: as written, else from `at` as Hive picks it.
pub fn call_kind(call: &Call) -> CallKind {
    if let Some(kind) = call.kind {
        return kind;
    }
    match call.at.as_deref() {
        Some(at) if at.contains(".vue") && call.name.starts_with(char::is_uppercase) => CallKind::Component,
        Some(at) if !at.contains('/') && !at.contains('.') => CallKind::External,
        _ => CallKind::Function,
    }
}

fn render_calls(root: &Call, key: usize, window: &mut Window, cx: &mut App) -> AnyElement {
    let rows = call_rows(root);
    let first = rows.iter().find(|(_, _, c)| c.focus).map(|(p, _, _)| p.clone()).unwrap_or_default();
    let selected = window.use_keyed_state(SharedString::from(format!("fence-calls-{key}")), cx, move |_, _| first);
    let chosen = selected.read(cx).clone();
    let explain = rows.iter().find(|(p, _, _)| *p == chosen).and_then(|(_, _, c)| c.explain.clone().or_else(|| c.note.clone()));
    let mut list = frame().flex().flex_col();
    // A call's "… N more" closes its list of calls, so it shows once the rows under it are done.
    let mut open_mores: Vec<(Vec<usize>, usize, u32)> = Vec::new();
    for (path, depth, call) in &rows {
        while open_mores.last().is_some_and(|(p, _, _)| !path.starts_with(p) || path == p) {
            let (_, d, more) = open_mores.pop().expect("checked");
            list = list.child(more_row(d, more));
        }
        let is_selected = *path == chosen;
        let state = selected.clone();
        let pick = path.clone();
        let kind = call_kind(call);
        let row = div()
            .id(SharedString::from(format!("fence-calls-{key}-{path:?}")))
            .flex()
            .items_center()
            .gap(z(8.0))
            .min_h(z(24.0))
            .pl(z(10.0 + 16.0 * *depth as f32))
            .pr(z(10.0))
            .cursor_pointer()
            .when(!is_selected, |d| d.hover(|s| s.bg(c("hover"))))
            .on_click(move |_, _, cx| {
                state.update(cx, |s, cx| {
                    *s = pick.clone();
                    cx.notify();
                })
            })
            .child(div().flex_none().font_family(mono()).text_size(z(tokens::text::BODY)).text_color(if kind == CallKind::External { c("muted") } else { c("foreground") }).child(call.name.clone()))
            .when_some(call.at.clone(), |d, at| d.child(div().flex_none().text_size(z(tokens::text::CAPTION)).text_color(c("dim")).child(at)))
            .child(div().flex_1().min_w_0().truncate().text_size(z(tokens::text::DETAIL)).text_color(c("muted")).child(call.note.clone().unwrap_or_default()));
        list = list.child(if is_selected { ui::quiet_selection(row) } else { row });
        if let Some(more) = call.more.filter(|m| *m > 0) {
            open_mores.push((path.clone(), *depth + 1, more));
        }
    }
    while let Some((_, d, more)) = open_mores.pop() {
        list = list.child(more_row(d, more));
    }
    list.when_some(explain, |d, text| {
        d.child(
            div()
                .mt(z(6.0))
                .mx(z(8.0))
                .px(z(10.0))
                .py(z(8.0))
                .rounded(z(tokens::radius::MD))
                .border_t_1()
                .border_color(c("border"))
                .text_size(z(tokens::text::BODY))
                .text_color(c("foreground"))
                .child(text),
        )
    })
    .into_any_element()
}

fn more_row(depth: usize, more: u32) -> Div {
    div().pl(z(10.0 + 16.0 * depth as f32)).min_h(z(22.0)).text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child(format!("… {more} more"))
}

// ---- forge ----

/// Where a card links: its `url` when that is a page, else the GitHub-style address on its host.
pub fn forge_url(item: &ForgeItem, host: Option<&str>) -> Option<String> {
    if let Some(url) = item.url.as_ref().filter(|url| crate::links::is_page(url)) {
        return Some(url.clone());
    }
    let (repo, number) = item.reference.split_once('#')?;
    let host = host.unwrap_or("github.com");
    let path = if item.kind == ForgeKind::Pr { "pull" } else { "issues" };
    Some(format!("https://{host}/{repo}/{path}/{number}"))
}

fn state_label(state: ForgeState) -> (&'static str, Hsla) {
    match state {
        ForgeState::Open => ("Open", c(crate::status::PrState::Open.token())),
        ForgeState::Draft => ("Draft", c("dim")),
        ForgeState::Merged => ("Merged", c("accent_text")),
        ForgeState::Closed => ("Closed", ui::danger()),
    }
}

fn render_forge(forge: &Forge, key: usize, machine: Option<&str>) -> AnyElement {
    let cards = forge.items.iter().enumerate().map(|(i, item)| {
        let (state, color) = state_label(item.state);
        let url = forge_url(item, forge.host.as_deref()).map(|url| (url, machine.map(str::to_owned)));
        let mut meta: Vec<String> = Vec::new();
        meta.extend(item.author.clone());
        meta.extend(item.checks.as_ref().map(|c| format!("checks {c}")));
        meta.extend(item.diff.clone());
        meta.extend(item.comments.map(|n| format!("{n} {}", if n == 1 { "comment" } else { "comments" })));
        meta.extend(item.updated.as_ref().map(|u| format!("updated {u}")));
        div()
            .id(SharedString::from(format!("fence-forge-{key}-{i}")))
            .debug_selector(move || format!("forge-card-{i}"))
            .flex()
            .flex_col()
            .gap(z(4.0))
            .px(z(12.0))
            .py(z(8.0))
            .rounded(z(tokens::radius::LG))
            .border_1()
            .border_color(c("border"))
            .bg(c("background"))
            .when_some(url, |d, (url, machine)| d.cursor_pointer().hover(|s| s.bg(c("hover"))).on_click(move |_, _, cx| crate::links::open_url_from(&url, machine.as_deref(), cx)))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(z(8.0))
                    .child(div().flex_none().text_size(z(tokens::text::CAPTION)).font_weight(FontWeight::SEMIBOLD).text_color(color).child(state))
                    .child(div().flex_none().text_size(z(tokens::text::CAPTION)).text_color(c("dim")).child(format!("{} {}", if item.kind == ForgeKind::Pr { "PR" } else { "Issue" }, item.reference)))
                    .children(
                        item.labels
                            .iter()
                            .map(|l| div().flex_none().px(z(6.0)).rounded(z(tokens::radius::SM)).bg(c("chip")).text_color(c("chip_foreground")).text_size(z(tokens::text::CAPTION)).child(l.clone())),
                    ),
            )
            .child(div().text_size(z(tokens::text::FIELD)).font_weight(FontWeight::MEDIUM).text_color(c("foreground")).child(item.title.clone()))
            .when(!meta.is_empty(), |d| d.child(div().text_size(z(tokens::text::CAPTION)).text_color(c("dim")).child(meta.join(" · "))))
    });
    div()
        .my(z(6.0))
        .flex()
        .flex_col()
        .gap(z(6.0))
        .children(cards)
        .when_some(forge.snapshot.clone(), |d, s| d.child(div().text_size(z(tokens::text::CAPTION)).text_color(c("dim")).child(format!("As of {s}"))))
        .into_any_element()
}

/// The compact cards: one row an item (state, reference, title), the rest on hover.
fn render_forge_rows(forge: &Forge, key: usize, machine: Option<&str>) -> AnyElement {
    let rows = forge.items.iter().enumerate().map(|(i, item)| {
        let (state, color) = state_label(item.state);
        let url = forge_url(item, forge.host.as_deref()).map(|url| (url, machine.map(str::to_owned)));
        let kind = if item.kind == ForgeKind::Pr { "PR" } else { "Issue" };
        let mut detail = vec![format!("{kind} {}", item.reference)];
        detail.extend(item.author.clone());
        detail.extend(item.checks.as_ref().map(|c| format!("checks {c}")));
        detail.extend(item.diff.clone());
        detail.extend((!item.labels.is_empty()).then(|| item.labels.join(", ")));
        detail.extend(forge.snapshot.as_ref().map(|s| format!("as of {s}")));
        let detail = detail.join(" · ");
        div()
            .id(SharedString::from(format!("fence-forge-{key}-{i}")))
            .flex()
            .items_center()
            .gap(z(8.0))
            .h(z(26.0))
            .px(z(8.0))
            .rounded(z(tokens::radius::MD))
            .when_some(url, |d, (url, machine)| d.cursor_pointer().hover(|s| s.bg(c("hover"))).on_click(move |_, _, cx| crate::links::open_url_from(&url, machine.as_deref(), cx)))
            .tooltip(ui::tip(detail))
            .child(div().flex_none().text_size(z(tokens::text::CAPTION)).font_weight(FontWeight::SEMIBOLD).text_color(color).child(state))
            .child(div().flex_none().font_family(mono()).text_size(z(tokens::text::CAPTION)).text_color(c("dim")).child(item.reference.clone()))
            .child(div().flex_1().min_w_0().truncate().text_size(z(tokens::text::BODY)).text_color(c("foreground")).child(item.title.clone()))
    });
    frame().flex().flex_col().py(z(2.0)).children(rows).into_any_element()
}

// ---- invalid ----

/// A glossary fence as a definition list: each term with its aliases, its definition, and the
/// words to avoid and code names under it. Entries the fence left out show their errors first.
fn render_glossary(glossary: &super::glossary::Glossary) -> AnyElement {
    let quiet = |label: &str, words: &[String]| (!words.is_empty()).then(|| div().text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child(format!("{label}: {}", words.join(", "))));
    frame()
        .debug_selector(|| "fence-glossary".into())
        .px(z(12.0))
        .flex()
        .flex_col()
        .gap(z(10.0))
        .children(glossary.errors.iter().map(|error| div().text_size(z(tokens::text::DETAIL)).text_color(ui::danger()).child(format!("glossary: {error}"))))
        .children(glossary.entries.iter().map(|entry| {
            div()
                .flex()
                .flex_col()
                .gap(z(2.0))
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_baseline()
                        .gap_x(z(8.0))
                        .child(div().font_weight(FontWeight::SEMIBOLD).text_color(c("foreground")).child(entry.term.clone()))
                        .when(!entry.aliases.is_empty(), |d| d.child(div().text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child(format!("also {}", entry.aliases.join(", "))))),
                )
                .child(div().text_color(c("foreground")).child(entry.def.clone()))
                .children(quiet("Avoid", &entry.avoid))
                .children((!entry.code.is_empty()).then(|| div().text_size(z(tokens::text::DETAIL)).text_color(c("dim")).font_family(mono()).child(format!("Code: {}", entry.code.join(", ")))))
                .children(quiet("See", &entry.see))
        }))
        .into_any_element()
}

/// "Terms in this document": each listed term with its short definition, so a shared document
/// carries the words it uses. A name nothing defines says so.
fn render_glossary_use(listed: &[(String, Option<super::glossary::Listed>)]) -> AnyElement {
    let rows = listed.iter().enumerate().map(|(n, (name, found))| {
        let (term, short, color) = match found {
            Some(t) => (t.term.clone(), t.short.clone(), c("foreground")),
            None => (name.clone(), "No glossary defines it.".to_owned(), c("dim")),
        };
        let defined = found.is_some();
        div()
            .debug_selector(move || format!("fence-glossary-use-{n}-{}", if defined { "defined" } else { "missing" }))
            .flex()
            .flex_wrap()
            .items_baseline()
            .gap_x(z(8.0))
            .child(div().font_weight(FontWeight::SEMIBOLD).text_color(c("foreground")).child(term))
            .child(div().text_color(color).child(short))
    });
    frame()
        .debug_selector(|| "fence-glossary-use".into())
        .px(z(12.0))
        .flex()
        .flex_col()
        .gap(z(6.0))
        .child(ui::section_label("Terms in this document"))
        .children(listed.is_empty().then(|| div().text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child("No glossary terms in this document.")))
        .children(rows)
        .into_any_element()
}

fn render_invalid(lang: &str, error: &str, source: &str) -> AnyElement {
    card::code_block(&format!("{lang}: {error}"), source, None).debug_selector(|| "fence-invalid".into()).into_any_element()
}

#[cfg(test)]
pub(crate) mod tests {

    #[test]
    fn the_render_skill_examples_all_draw() {
        let skill = include_str!("../../crates/ktrlr-daemon/src/render_skill.md");
        let fences = top_level_fences(skill);
        let langs: Vec<&str> = fences.iter().map(|f| f.lang.as_str()).collect();
        assert_eq!(langs, ["ktrlr-chart", "mermaid", "ktrlr-tree", "ktrlr-calls", "ktrlr-forge", "glossary"], "the skill shows each fence once");
        for fence in &fences {
            match parse(&fence.lang, &fence.body) {
                Some(Fence::Invalid { error, .. }) => panic!("the {} example does not draw: {error}", fence.lang),
                Some(Fence::Glossary(glossary)) => assert!(glossary.errors.is_empty(), "{:?}", glossary.errors),
                Some(_) => {}
                None => panic!("{} is not a fence ktrlr draws", fence.lang),
            }
        }
    }
    use std::collections::HashSet;

    use super::{CallKind, Density, Fence, ForgeKind, ForgeState, Kind, MermaidLines, Status, call_kind, call_rows, first_folds, forge_url, mermaid_fences, parse, top_level_fences, tree_rows};

    thread_local! {
        /// How often `top_level_fences` read a document on this thread. A parse runs its block parsers on the calling thread.
        pub(super) static SCANS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    #[test]
    fn a_document_of_many_diagrams_reads_its_fences_once_per_parse() {
        let doc: String = (0..2000).map(|n| format!("Step {n}.\n\n```mermaid\nflowchart LR\n  A{n} --> B{n}\n```\n\n")).collect();
        let extensions = std::sync::Arc::new(super::extensions(super::ColumnWidth::default(), None, Density::Full));
        for parse in 1..=2 {
            let before = SCANS.get();
            gpui_base::text::editor_host::markdown_rendered_text(&doc, extensions.clone()).unwrap();
            assert_eq!(SCANS.get() - before, 1, "parse {parse}");
        }
        let lines = MermaidLines::of(&doc);
        let fences = mermaid_fences(&doc);
        assert_eq!(fences.len(), 2000);
        for fence in fences {
            assert_eq!(lines.index(fence.line), fence.index);
        }
    }

    #[test]
    fn a_body_whose_aliases_repeat_too_much_shows_its_error() {
        let levels: String = (1..40).map(|n| format!("  - &l{n} {{name: b, calls: [*l{0}, *l{0}]}}\n", n - 1)).collect();
        let body = format!("name: a\ncalls:\n  - &l0 {{name: b}}\n{levels}");
        assert!(matches!(parse("ktrlr-calls", &body), Some(Fence::Invalid { error, .. }) if error.contains("aliases")));
        assert!(matches!(parse("ktrlr-calls", "name: a\ncalls:\n  - name: b\n    note: returns &mut T\n  - name: c\n    note: takes *mut T\n"), Some(Fence::Calls(_))));
    }

    #[test]
    fn a_compact_tree_folds_its_folders_only_when_it_runs_long() {
        let Some(Fence::Tree(short)) = parse("hive-tree", TREE) else { panic!("the example parses") };
        assert!(first_folds(&short, Density::Compact).is_empty(), "a short tree opens whole");
        let files = (0..12).map(|i| format!("  - path: pkg{}/f{i}.go\n", i % 3)).collect::<String>();
        let Some(Fence::Tree(long)) = parse("hive-tree", &format!("files:\n{files}")) else { panic!("the long tree parses") };
        assert_eq!(first_folds(&long, Density::Compact), ["pkg0/", "pkg1/", "pkg2/"].map(String::from).into_iter().collect());
        assert!(first_folds(&long, Density::Full).is_empty(), "the reader opens every folder");
        let Some(Fence::Tree(rooted)) = parse("hive-tree", &format!("root: src\nfiles:\n{files}")) else { panic!("the rooted tree parses") };
        assert!(!first_folds(&rooted, Density::Compact).contains("src/"), "the root stays open");
    }

    const TREE: &str = "root: internal/auth\nfiles:\n  - path: service.go\n    status: modified\n    note: \"NewService takes a clock; Login checks expiry\"\n  - path: service_test.go\n    status: modified\n  - path: store/sql.go\n    status: added\n  - path: legacy/cookie.go\n    status: deleted\n  - path: tokens.go\n    status: renamed\n    from: token.go\n";

    const CALLS: &str = "name: Handler.Login\nat: internal/http/auth.go:41\nkind: method\ncalls:\n  - name: Service.Login\n    at: internal/auth/service.go:88\n    kind: method\n    calls:\n      - name: Store.Get\n        at: internal/auth/store/sql.go:23\n      - name: issueToken\n        at: internal/auth/tokens.go:15\n        focus: true\n        explain: \"The expiry uses time.Now directly.\"\n    more: 2\n  - name: bcrypt.CompareHashAndPassword\n    at: golang.org/x/crypto/bcrypt\n    kind: external\n";

    const FORGE: &str = "snapshot: 2026-11-23T14:05\nitems:\n  - kind: issue\n    ref: acme/api#412\n    title: \"Login: tokens never expire in tests\"\n    state: open\n    labels: [bug, auth]\n  - kind: pr\n    ref: infra/deploy#212\n    url: https://gitea.example.com/infra/deploy/pulls/212\n    title: Pin the runner image\n    state: merged\n    checks: 6/6\n";

    /// The gallery of every fence (`docs/fences-demo.md`), which ships with the repo and reads in Drive and Cloud.
    pub(crate) const GALLERY: &str = include_str!("../../docs/fences-demo.md");

    #[test]
    fn the_fence_gallery_shows_every_fence_and_chart_kind() {
        let fences = top_level_fences(GALLERY);
        let reference = include_str!("../../defaults/AGENTS.md");
        let named = reference.split('`').filter(|word| Kind::of(word).is_some() && !word.starts_with("hive-"));
        for name in Kind::NAMES.iter().map(|(name, _)| *name).chain(named) {
            assert!(fences.iter().any(|f| Kind::of(&f.lang) == Kind::of(name)), "docs/fences-demo.md has no `{name}` fence: add a section for it");
        }
        let charts: Vec<_> = fences.iter().filter(|f| f.lang == "ktrlr-chart").filter_map(|f| crate::markdown::chart::parse(&f.body).ok()).collect();
        for kind in crate::markdown::chart::KINDS {
            assert!(charts.iter().any(|c| format!("{:?}", c.kind).to_lowercase().starts_with(kind)), "docs/fences-demo.md has no `kind: {kind}` chart");
        }
        for alert in super::super::alerts::Alert::ALL {
            let marker = format!("> [!{}]", alert.marker().to_uppercase());
            assert!(GALLERY.contains(&marker), "docs/fences-demo.md has no {marker} alert");
        }
        for fence in &fences {
            if let Some(Fence::Invalid { error, .. }) = parse(&fence.lang, &fence.body) {
                panic!("the `{}` fence on line {} of docs/fences-demo.md does not parse: {error}", fence.lang, fence.line);
            }
        }
    }

    #[test]
    fn top_level_fences_skip_nested_and_indented_ones() {
        let doc = "```ktrlr-tree\nfiles: []\n```\n\n````markdown\n```ktrlr-chart\ntitle: T\n```\n````\n\n- item\n\n  ```mermaid\n  graph TD\n  ```\n";
        let found: Vec<(String, usize)> = top_level_fences(doc).into_iter().map(|f| (f.lang, f.line)).collect();
        assert_eq!(found, [("ktrlr-tree".to_owned(), 1), ("markdown".to_owned(), 5)]);
    }

    #[test]
    fn both_names_of_each_fence_parse_and_others_do_not() {
        for (lang, kind) in [
            ("ktrlr-tree", Kind::Tree),
            ("hive-tree", Kind::Tree),
            ("hive-calls", Kind::Calls),
            ("ktrlr-forge", Kind::Forge),
            ("ktrlr-chart", Kind::Chart),
            ("glossary", Kind::Glossary),
            ("ktrlr-glossary", Kind::Glossary),
        ] {
            assert_eq!(Kind::of(lang), Some(kind));
        }
        assert_eq!(Kind::of("hive-glossary"), None, "no hive- name: Hive is a clean break");
        assert!(matches!(parse("glossary", "- term: trim\n  def: Drops stale build output."), Some(Fence::Glossary(g)) if g.entries.len() == 1));
        assert!(matches!(parse("glossary", "term: not a list"), Some(Fence::Invalid { .. })), "a body that is not a list shows its error");
        assert_eq!(Kind::of("hive-graph"), None, "an unknown name stays a code block");
        assert_eq!(parse("yaml", "a: 1"), None);
    }

    #[test]
    fn the_tree_example_nests_folders_first_and_folds() {
        let Some(Fence::Tree(tree)) = parse("hive-tree", TREE) else { panic!("the example parses") };
        let rows = tree_rows(&tree, &HashSet::new());
        let shown: Vec<(usize, &str)> = rows.iter().map(|r| (r.depth, r.name.as_str())).collect();
        assert_eq!(shown, [(0, "internal/auth"), (1, "legacy"), (2, "cookie.go"), (1, "store"), (2, "sql.go"), (1, "service.go"), (1, "service_test.go"), (1, "tokens.go")]);
        assert_eq!(rows[7].file.as_ref().map(|f| (f.status, f.from.as_deref())), Some((Some(Status::Renamed), Some("token.go"))));
        let folded: HashSet<String> = ["legacy/".to_owned()].into();
        assert!(!tree_rows(&tree, &folded).iter().any(|r| r.name == "cookie.go"));
        let all: HashSet<String> = ["internal/auth/".to_owned()].into();
        assert_eq!(tree_rows(&tree, &all).len(), 1, "a folded root shows only itself");
    }

    #[test]
    fn the_calls_example_keeps_order_focus_and_kinds() {
        let Some(Fence::Calls(root)) = parse("hive-calls", CALLS) else { panic!("the example parses") };
        let rows = call_rows(&root);
        let names: Vec<(usize, &str)> = rows.iter().map(|(_, d, c)| (*d, c.name.as_str())).collect();
        assert_eq!(names, [(0, "Handler.Login"), (1, "Service.Login"), (2, "Store.Get"), (2, "issueToken"), (1, "bcrypt.CompareHashAndPassword")]);
        assert_eq!(rows.iter().find(|(_, _, c)| c.focus).map(|(p, _, _)| p.clone()), Some(vec![0, 1]));
        assert_eq!(rows[1].2.more, Some(2));
        assert_eq!(call_kind(rows[4].2), CallKind::External);
        assert_eq!(call_kind(rows[2].2), CallKind::Function, "a path with / is a function when kind is not given");
    }

    #[test]
    fn the_forge_example_builds_links_for_github_and_keeps_a_given_url() {
        let Some(Fence::Forge(forge)) = parse("hive-forge", FORGE) else { panic!("the example parses") };
        assert_eq!((forge.items[0].kind, forge.items[0].state, forge.items[0].title.as_str()), (ForgeKind::Issue, ForgeState::Open, "Login: tokens never expire in tests"));
        assert_eq!(forge_url(&forge.items[0], None).as_deref(), Some("https://github.com/acme/api/issues/412"));
        assert_eq!(forge_url(&forge.items[1], None).as_deref(), Some("https://gitea.example.com/infra/deploy/pulls/212"));
        assert_eq!(forge.items[1].checks.as_deref(), Some("6/6"));
        let mut item = forge.items[1].clone();
        item.url = Some("file:///Applications/Calculator.app".into());
        assert_eq!(forge_url(&item, None).as_deref(), Some("https://github.com/infra/deploy/pull/212"), "a card never links to a file or an app");
    }

    #[test]
    fn a_body_that_does_not_fit_keeps_its_source_and_says_why() {
        let Some(Fence::Invalid { error, source, .. }) = parse("hive-forge", "items:\n  - kind: pr\n    ref: a/b#1\n") else { panic!("invalid") };
        assert!(error.contains("title"), "{error}");
        assert!(source.contains("a/b#1"));
        assert!(matches!(parse("hive-tree", "files: [{ path: a.go, status: moved }]"), Some(Fence::Invalid { .. })), "an unknown status is refused");
        assert!(matches!(parse("hive-tree", "files:\n  - path: a.go\n    extra: ignored\n"), Some(Fence::Tree(_))), "unknown keys are ignored");
    }

    #[test]
    fn a_mermaid_fence_keeps_its_text_and_is_not_yaml() {
        assert_eq!(Kind::of("mermaid"), Some(Kind::Mermaid));
        assert_eq!(parse("mermaid", "flowchart LR\n  A --> B: [not yaml\n\n"), Some(Fence::Mermaid { source: "flowchart LR\n  A --> B: [not yaml".into(), index: 0 }));
    }

    #[test]
    fn mermaid_fences_come_in_order_and_only_from_column_one() {
        let doc = "# T\n\n```mermaid\nflowchart LR\n  A-->B\n```\n\n- item\n\n  ```mermaid\n  graph TD\n  ```\n\n````md\n```mermaid\nnested\n```\n````\n\n~~~mermaid\nsequenceDiagram\n  A->>B: hi\n~~~\n\n> ```mermaid\n> graph LR\n> ```\n";
        let found: Vec<(usize, usize, String)> = mermaid_fences(doc).into_iter().map(|f| (f.index, f.line, f.source)).collect();
        assert_eq!(found, [(0, 3, "flowchart LR\n  A-->B".to_owned()), (1, 20, "sequenceDiagram\n  A->>B: hi".to_owned())], "one in a list, one inside a longer fence and one in a quote are code");
    }

    #[test]
    fn the_header_block_does_not_count_and_an_unclosed_fence_runs_to_the_end() {
        let header = super::super::reader::Header { title: Some("T".into()), ..Default::default() };
        let doc = super::super::reader::with_header(&header, "text\n\n```mermaid\ngraph TD\n  A-->B\n");
        let found = mermaid_fences(&doc);
        assert_eq!(found.len(), 1);
        assert_eq!((found[0].index, found[0].line, found[0].source.as_str()), (0, 7, "graph TD\n  A-->B"));
    }
}
