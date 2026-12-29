//! Nested and very large Markdown through the reader's parse and layout.

use std::io::Read as _;
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::mpsc;
use std::time::Duration;

use gpui::{AppContext as _, Context, Entity, IntoElement, Render, TestAppContext, Window, px};
use gpui_base::TextViewState;

use super::fences::{self, Density};
use super::mermaid::card::ColumnWidth;
use super::reader;

const MIB: usize = 1024 * 1024;
/// A macOS dispatch worker's stack, the smallest a document is parsed on.
const PARSE_STACK: usize = 512 * 1024;
/// The main thread's stack on Windows, the smallest a document is laid out on.
const LAYOUT_STACK: usize = 1024 * 1024;

fn repeated(unit: &str, bytes: usize) -> String {
    unit.repeat(bytes / unit.len())
}

fn nested(open: &str, close: &str, bytes: usize) -> String {
    let levels = bytes / (open.len() + close.len());
    format!("{}x{}", open.repeat(levels), close.repeat(levels))
}

fn sources(bytes: usize) -> Vec<(&'static str, String)> {
    let stairs = |unit: &str, line: &str| {
        let mut out = String::new();
        for depth in 0.. {
            if out.len() >= bytes {
                break;
            }
            out.push_str(&unit.repeat(depth));
            out.push_str(line);
        }
        out
    };
    vec![
        ("quotes", repeated(">", bytes) + "x"),
        ("quote stairs", stairs(">", "> x\n")),
        ("lists", repeated("- ", bytes) + "x"),
        ("numbered lists", repeated("1. ", bytes) + "x"),
        ("list stairs", stairs("  ", "- x\n")),
        ("lists in quotes", repeated("> - ", bytes) + "x"),
        ("open brackets", repeated("[", bytes)),
        ("brackets", nested("[", "]", bytes)),
        ("links", nested("[", "](a)", bytes)),
        ("images", nested("![", "](a)", bytes)),
        ("emphasis", nested("*a ", " a*", bytes)),
        ("strong", nested("**a ", " a**", bytes)),
        ("delimiter runs", nested("*", "*", bytes)),
        ("strikethrough", nested("~~a ", " a~~", bytes)),
        ("html blocks", nested("<div>", "</div>", bytes)),
        ("open html blocks", repeated("<div>", bytes)),
        ("inline html", format!("a {}", nested("<b>", "</b>", bytes))),
        ("open inline html", format!("a {}", repeated("<b>", bytes))),
        ("formatting in open paragraphs", format!("<div>{}{}", nested("<b>", "", 60), repeated("<p>x", bytes))),
        ("attributes", format!("<div {}>", (0..bytes / 9).map(|n| format!("a{n}=1 ")).collect::<String>())),
        ("emphasis in a label", format!("![{}](a)", nested("*a ", " a*", bytes.min(42 * 1024)))),
        ("emphasis its closers skip", repeated("*a a**a ", bytes / 2) + &repeated("b* ", bytes / 2)),
        ("html in ignored closers", repeated("<div><!--</div>-->", bytes)),
        ("html moved out of a table", format!("<table>{}", repeated("<a>x</a>", bytes))),
        ("details", repeated("<details>\n\n", bytes)),
        ("table cells", format!("|a|\n|-|\n{}", repeated("|", bytes))),
        ("one line", repeated("word ", bytes)),
    ]
}

struct Reader(Entity<TextViewState>);

impl Render for Reader {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let pane = Rc::new(std::cell::Cell::new(px(600.0)));
        reader::column(&self.0, pane, reader::Options::default(), cx)
    }
}

fn parse(source: &str) -> String {
    let extensions = fences::extensions(ColumnWidth::default(), None, Density::Full);
    gpui_base::text::editor_host::markdown_rendered_text(source, Arc::new(extensions)).unwrap().to_string()
}

fn lay_out(source: &str) {
    let mut app = TestAppContext::single();
    app.update(gpui_base::init);
    let (_, cx) = app.add_window_view(|_, cx| Reader(cx.new(|cx| TextViewState::markdown(source, cx))));
    for _ in 0..3 {
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }
}

fn on_stack(bytes: usize, work: impl FnOnce() + Send + 'static) {
    std::thread::Builder::new().stack_size(bytes).spawn(work).unwrap().join().unwrap();
}

/// Runs in a child process with a time limit for all of it, so whatever goes wrong fails this test alone. The test platform measures no
/// real text, so the layout here shows its depth and not its time.
#[test]
fn nested_markdown_of_a_mebibyte_parses_and_lays_out() {
    const CHILD: &str = "KTRLR_TEST_NESTED_MARKDOWN";
    if std::env::var_os(CHILD).is_some() {
        // 4 KiB and less is parsed on the main thread, with no wait for the frame.
        for bytes in [4 * 1024 - 16, 32 * 1024, MIB] {
            for (kind, source) in sources(bytes) {
                println!("{kind}, {bytes} bytes");
                let parsed = source.clone();
                on_stack(PARSE_STACK, move || drop(parse(&parsed)));
                on_stack(LAYOUT_STACK, move || lay_out(&source));
            }
        }
        println!("all done");
        return;
    }
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "markdown::depth_tests::nested_markdown_of_a_mebibyte_parses_and_lays_out", "--nocapture"])
        .env(CHILD, "1")
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdout = child.stdout.take().unwrap();
    let (done, output) = mpsc::channel();
    std::thread::spawn(move || {
        let mut text = Vec::new();
        let _ = stdout.read_to_end(&mut text);
        let _ = done.send(String::from_utf8_lossy(&text).into_owned());
    });
    let in_time = output.recv_timeout(Duration::from_secs(300));
    let _ = child.kill();
    let status = child.wait().unwrap();
    let text = in_time.unwrap_or_else(|_| format!("not done in time: {}", output.recv().unwrap_or_default()));
    assert!(status.success() && text.contains("all done"), "{status}: {text}");
}

#[test]
fn markdown_past_the_limits_shows_as_the_text_it_is() {
    let quotes = ">".repeat(200) + " deep";
    assert_eq!(parse(&quotes).trim_end(), quotes);
    let long = "line of a paragraph\n".repeat(20_000);
    assert_eq!(parse(&long).split_whitespace().count(), 80_000, "no word is lost between the pieces");
}

#[gpui::test]
fn a_document_shown_as_text_keeps_the_readers_own_blocks(cx: &mut TestAppContext) {
    cx.update(gpui_base::init);
    let header = reader::Header { title: Some("Plan".into()), rows: vec![("status".into(), "draft".into())], ..Default::default() };
    let source = reader::document(&header, &(">".repeat(200) + " deep"));
    let shown = parse(&source);
    assert!(shown.contains("> deep") && !shown.contains(reader::HEADER_LANG) && !shown.contains(reader::END_LANG), "{shown}");
    let (_, cx) = cx.add_window_view(|_, cx| Reader(cx.new(|cx| TextViewState::markdown(&source, cx))));
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
    for block in ["drive-property-key-status", "drive-doc-end"] {
        assert!(cx.debug_bounds(block).is_some(), "{block}");
    }
}

#[test]
fn ordinary_markdown_stays_formatted() {
    let list: String = (0..12).map(|depth| format!("{}- **item {depth}**\n", "  ".repeat(depth))).collect();
    let table = format!("|a|b|\n|-|-|\n{}", "| [a](b) | **c** `d` |\n".repeat(4_000));
    let rule = format!("**a**\n\n{}\n", "- ".repeat(100));
    let code = format!("**a**\n\n```\n{}\n```\n", ">".repeat(500));
    let html = format!("**a**\n\n{}\n", nested("<div>", "</div>", 20 * 11));
    let details = format!("{}**a**", "<details>\n<summary>s</summary>\n\n".repeat(8));
    let marks = format!("{}**a**{}", "<b><i>".repeat(5), "</i></b>".repeat(5));
    for (kind, source) in [("list", list), ("table", table), ("rule", rule), ("code", code), ("html", html), ("details", details), ("marks", marks)] {
        let shown = parse(&source);
        assert!(!shown.contains("**") && !shown.contains("<div>") && !shown.contains("<details>") && !shown.contains("<b>"), "{kind}: {}", &shown[..shown.len().min(300)]);
    }
}

#[test]
fn glossary_marks_leave_a_deep_text_alone() {
    let source = format!("```glossary\n- term: gate\n  def: d\n```\n\ngate\n\n{} x", ">".repeat(2_000));
    on_stack(PARSE_STACK, move || assert!(super::glossary::mark(&source).is_none()));
}

#[test]
fn a_fence_the_estimate_misreads_does_not_hide_the_rest() {
    let body = "**a** ".repeat(30_000);
    for head in [" ```\n```\n\n", "```\n```\r\r", "```\n```\u{a0}\n```\n\n", "```\n```\u{b}\n```\n\n", "x\r<div>\n```\n\n"] {
        assert!(parse(&format!("{head}{body}")).contains("**a**"), "{head:?}");
    }
}

#[test]
fn a_long_log_after_a_rule_stays_formatted() {
    let log = "2026-01-01 INFO ok\n".repeat(8_000);
    let shown = parse(&format!("**a**\n\n---\n\n```\n{log}```\n"));
    assert!(!shown.contains("**"));
}

#[test]
fn a_closing_tag_the_html_parser_ignores_does_not_hide_an_open_one() {
    let many = "<p>x".repeat(10_000);
    let ignored = [("<!--", "-->"), ("<i title='", "'>"), ("<table><tr><td>", "</td></tr></table>"), ("<object>", "</object>"), ("<select>", "</select>")];
    for (before, after) in ignored {
        let open: String = (0..20).map(|n| format!("<b id={n}>{before}</b>{after}")).collect();
        assert!(parse(&format!("<p>{open}</p>{many}")).contains("<p>x"), "{before}");
    }
}

#[test]
fn a_source_past_the_budget_shows_as_text() {
    let source = format!("**a**{}", "\n".repeat(200_000));
    assert!(parse(&source).contains("**a**"));
}

#[test]
fn deep_html_shows_that_block_as_text() {
    let shown = parse(&format!("**a**\n\n{}\n", nested("<div>", "</div>", 100 * 11)));
    assert!(shown.contains("<div>") && !shown.contains("**"), "{shown}");
}

#[gpui::test]
fn an_append_to_a_text_shown_plain_stays_plain(cx: &mut TestAppContext) {
    cx.update(gpui_base::init);
    let source = "line of a paragraph\n".repeat(20_000);
    let (view, cx) = cx.add_window_view(|_, cx| Reader(cx.new(|cx| TextViewState::markdown(&source, cx))));
    let state = view.read_with(cx, |reader, _| reader.0.clone());
    for append in [false, true] {
        if append {
            state.update(cx, |state, cx| state.push_str("\n\n**bold**", cx));
        }
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }
    state.read_with(cx, |state, _| assert!(state.rendered_text().as_str().contains("**bold**")));
}

#[test]
fn a_line_the_parser_keeps_in_the_paragraph_does_not_end_it_for_the_estimate() {
    let words = "word ".repeat(200);
    for line in ["    >", ">     >", "\t>", "    ***", "\t***", "**", "*", "\u{a0}"] {
        let quote = if line.starts_with(">  ") { "> " } else { "" };
        let shown = parse(&format!("**a**\n\n{}", format!("{quote}{words}\n{line}\n").repeat(200)));
        assert!(shown.contains("**a**"), "{line:?}");
    }
}

#[test]
fn a_long_pre_block_stays_formatted() {
    let shown = parse(&format!("<pre>\n{}</pre>\n", "x\n".repeat(30_000)));
    assert!(!shown.contains("<pre>"));
}
