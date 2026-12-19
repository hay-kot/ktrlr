// HERDR: built-in pure-Rust syntax highlighting for script editors, adapted from Base's showcase.
use std::{collections::HashMap, ops::Range, sync::LazyLock};

use gpui::{Context, HighlightStyle, SharedString, Window};
use gpui_base::input::{EditorState, FoldRange, HighlightStyleResolver, InputEdit, InputHighlighter, Rope};
use syntect::{
    parsing::{ParseState, Regex, Scope, ScopeStack, SyntaxReference, SyntaxSet, SyntaxSetBuilder, syntax_definition::Pattern},
    util::LinesWithEndings,
};

/// bat's syntax set through two-face: syntect's defaults plus TypeScript, TOML,
/// Dockerfile and more. Loading it deserializes a few megabytes, so share one set
/// across every highlighter instance.
static SYNTAX_SET: LazyLock<SyntaxSet> = LazyLock::new(|| {
    let started = std::time::Instant::now();
    let set = with_ascii_letter_classes(two_face::syntax::extra_newlines());
    let thread = std::thread::current().name().unwrap_or_default().to_owned();
    tracing::info!(ms = started.elapsed().as_millis() as u64, thread, "syntax set loaded");
    let _ = LOADED_ON.set(thread);
    set
});

/// The thread that loaded `SYNTAX_SET`, for the test of `warm_syntax_set`.
static LOADED_ON: std::sync::OnceLock<String> = std::sync::OnceLock::new();

/// Loads the syntax set on a thread of its own. The ASCII rewrite makes the first
/// load slow (about 200 ms in a debug build), so the app calls this at start: the
/// first highlight on the UI thread then finds the set ready, or waits on this load.
pub fn warm_syntax_set() -> std::io::Result<std::thread::JoinHandle<()>> {
    std::thread::Builder::new().name("syntax-warm".into()).spawn(|| {
        LazyLock::force(&SYNTAX_SET);
    })
}

/// HERDR: the grammars' Unicode classes `\p{L}` and `\p{N}` become `A-Za-z` and
/// `0-9`. fancy-regex compiles each of those classes into large automata, and
/// syntect keeps every compiled regex for the life of the process: TypeScript's
/// identifier patterns alone held 45 MB of the 95 MB its grammar kept
/// (.hive/research/2026-12-18-app-memory.md). The cost is that a letter or digit
/// outside ASCII no longer counts as part of an identifier.
fn with_ascii_letter_classes(set: SyntaxSet) -> SyntaxSet {
    let mut builder = SyntaxSetBuilder::new();
    for mut syntax in set.into_builder().syntaxes().iter().cloned() {
        for context in syntax.contexts.values_mut() {
            for pattern in &mut context.patterns {
                if let Pattern::Match(pattern) = pattern
                    && let Some(ascii) = ascii_letter_classes(pattern.regex.regex_str())
                {
                    pattern.regex = Regex::new(ascii);
                }
            }
        }
        builder.add(syntax);
    }
    builder.build()
}

/// `regex` with `\p{L}` and `\p{N}` swapped for ASCII classes, or `None` when it
/// has neither. The ASCII class is a bracket class of its own even inside another
/// one (`[_[A-Za-z]]`), which the regex syntax reads as a union, so the rewrite
/// need not track where classes start and end, or (?x) comments that hold brackets.
fn ascii_letter_classes(regex: &str) -> Option<String> {
    const CLASSES: [(&str, &str); 2] = [("\\p{L}", "[A-Za-z]"), ("\\p{N}", "[0-9]")];
    let mut out = String::with_capacity(regex.len());
    let mut changed = false;
    let mut rest = regex;
    while let Some(c) = rest.chars().next() {
        if let Some((class, ascii)) = CLASSES.iter().find(|(class, _)| rest.starts_with(class)) {
            out.push_str(ascii);
            rest = &rest[class.len()..];
            changed = true;
            continue;
        }
        let len = if c == '\\' { rest.chars().take(2).map(char::len_utf8).sum() } else { c.len_utf8() };
        out.push_str(&rest[..len]);
        rest = &rest[len..];
    }
    changed.then_some(out)
}

/// A small, WASM-compatible example adapter for Base's parser-independent
/// highlighting API. Syntect identifies scopes; the application-owned resolver
/// supplies all colors and font styles.
pub(crate) struct SyntectHighlighter {
    language: SharedString,
    syntax: &'static SyntaxReference,
    /// Non-overlapping highlights, ordered by start offset.
    highlights: Vec<(Range<usize>, &'static str)>,
    fold_ranges: Vec<FoldRange>,
    /// Scope ids are cheap to compare but expensive to stringify, so remember
    /// the semantic name each one maps to.
    semantic_names: HashMap<Scope, Option<&'static str>>,
}

impl SyntectHighlighter {
    pub(crate) fn new(language: &str) -> Option<Self> {
        let syntax = find_syntax(language)?;

        Some(Self { language: language.to_owned().into(), syntax, highlights: Vec::new(), fold_ranges: Vec::new(), semantic_names: HashMap::new() })
    }

    fn push_highlight(&mut self, range: Range<usize>, scopes: &ScopeStack) {
        if range.is_empty() {
            return;
        }

        let name = scopes.scopes.iter().rev().find_map(|scope| *self.semantic_names.entry(*scope).or_insert_with(|| semantic_name(*scope, self.syntax.name == "Markdown")));
        if let Some(name) = name {
            self.highlights.push((range, name));
        }
    }

    fn reparse(&mut self, text: &str) {
        let mut parser = ParseState::new(self.syntax);
        let mut scopes = ScopeStack::new();
        let mut offset = 0;
        self.highlights.clear();

        for line in LinesWithEndings::from(text) {
            if let Ok(operations) = parser.parse_line(line, &SYNTAX_SET) {
                let mut cursor = 0;
                for (index, operation) in operations {
                    self.push_highlight(offset + cursor..offset + index, &scopes);
                    let _ = scopes.apply(&operation);
                    cursor = index;
                }
                self.push_highlight(offset + cursor..offset + line.len(), &scopes);
            }
            offset += line.len();
        }
    }
}

fn find_syntax(language: &str) -> Option<&'static SyntaxReference> {
    SYNTAX_SET.find_syntax_by_token(language).or_else(|| SYNTAX_SET.find_syntax_by_extension(language))
}

impl InputHighlighter for SyntectHighlighter {
    fn language(&self) -> SharedString {
        self.language.clone()
    }

    fn update(&mut self, _edit: Option<InputEdit>, text: &Rope, folding: bool, _window: &mut Window, _cx: &mut Context<EditorState>) {
        // `syntect` has no incremental mode, so the whole document is reparsed.
        // Read the rope once and reuse that string for folding too.
        let text = text.to_string();
        self.reparse(&text);
        self.fold_ranges = if folding { brace_fold_ranges(&text) } else { Vec::new() };
    }

    fn styles(&self, range: &Range<usize>, resolver: &dyn HighlightStyleResolver) -> Vec<(Range<usize>, HighlightStyle)> {
        resolve_styles(&self.highlights, range, resolver)
    }

    fn fold_ranges(&self, _: &Rope) -> Vec<FoldRange> {
        self.fold_ranges.clone()
    }

    fn fold_ranges_for_edit(&self, _: Range<usize>, _: &Rope) -> Vec<FoldRange> {
        self.fold_ranges.clone()
    }
}

/// Turn the highlights overlapping `range` into gap-free style runs.
///
/// `highlights` is ordered and non-overlapping, so the first candidate is found
/// by binary search instead of scanning the whole document on every frame.
fn resolve_styles(highlights: &[(Range<usize>, &'static str)], range: &Range<usize>, resolver: &dyn HighlightStyleResolver) -> Vec<(Range<usize>, HighlightStyle)> {
    let first = highlights.partition_point(|(highlight, _)| highlight.end <= range.start);
    let mut runs = Vec::new();
    let mut cursor = range.start;

    for (highlight_range, name) in &highlights[first..] {
        if highlight_range.start >= range.end {
            break;
        }

        let start = highlight_range.start.max(range.start);
        let end = highlight_range.end.min(range.end);
        if start >= end || end <= cursor {
            continue;
        }
        if cursor < start {
            runs.push((cursor..start, HighlightStyle::default()));
        }
        runs.push((start..end, resolver.style(name).unwrap_or_default()));
        cursor = end;
    }

    if cursor < range.end {
        runs.push((cursor..range.end, HighlightStyle::default()));
    }
    runs
}

fn semantic_name(scope: Scope, markdown: bool) -> Option<&'static str> {
    let scope = scope.build_string();
    // Other grammars, including reStructuredText, use the same markup prefixes.
    if markdown && let Some(name) = markup_name(&scope) {
        return Some(name);
    }
    let name = if scope.starts_with("comment") {
        "comment"
    } else if scope.starts_with("constant.character.escape") {
        "string.escape"
    } else if scope.starts_with("string") {
        "string"
    } else if scope.starts_with("constant.numeric") {
        "number"
    } else if scope.starts_with("constant.language.boolean") {
        "boolean"
    } else if scope.starts_with("keyword.operator") {
        "operator"
    } else if scope.starts_with("keyword") {
        "keyword"
    } else if scope.starts_with("storage") {
        "storage"
    } else if scope.starts_with("entity.name.tag") {
        "tag"
    } else if scope.starts_with("entity.other.attribute-name") {
        "attribute"
    } else if scope.starts_with("entity.name.function") || scope.starts_with("support.function") {
        "function"
    } else if scope.starts_with("entity.name.type") || scope.starts_with("entity.name.class") || scope.starts_with("support.type") {
        "type"
    } else if scope.starts_with("variable") {
        "variable"
    } else if scope.starts_with("constant") {
        "constant"
    } else if scope.starts_with("punctuation") {
        "punctuation"
    } else {
        return None;
    };
    Some(name)
}

/// HERDR: Markdown's scopes, so a Markdown editor shows its structure. A marker
/// (`#`, `**`, a list bullet) takes its construct's name rather than
/// `punctuation`, the way VS Code colors it. Lists and links name only their
/// marker and URL: the list item's own text stays plain.
fn markup_name(scope: &str) -> Option<&'static str> {
    const NAMES: &[(&[&str], &str)] = &[
        (&["markup.heading", "punctuation.definition.heading"], "heading"),
        (&["markup.bold", "punctuation.definition.bold"], "strong"),
        (&["markup.italic", "punctuation.definition.italic"], "emphasis"),
        (&["markup.raw", "punctuation.definition.raw"], "code"),
        (&["markup.quote", "punctuation.definition.blockquote"], "quote"),
        (&["markup.list.numbered.bullet", "markup.list.unnumbered.bullet", "punctuation.definition.list_item"], "list"),
        (&["markup.underline.link"], "link"),
    ];
    NAMES.iter().find(|(prefixes, _)| prefixes.iter().any(|prefix| scope.starts_with(prefix))).map(|(_, name)| *name)
}

/// HERDR: a Markdown name a mod gave no color takes the color of a code name,
/// so a mod that themes `keyword`, `string` and `comment` themes Markdown too.
fn markup_fallback(root: &str) -> Option<&'static str> {
    Some(match root {
        "heading" | "strong" | "list" => "keyword",
        "code" => "string",
        "quote" => "comment",
        "link" => "function",
        _ => return None,
    })
}

fn brace_fold_ranges(text: &str) -> Vec<FoldRange> {
    let mut starts = Vec::new();
    let mut ranges = Vec::new();

    for (line_number, line) in text.lines().enumerate() {
        let mut chars = line.chars().peekable();
        let mut quoted = false;
        let mut escaped = false;
        while let Some(character) = chars.next() {
            if !quoted && character == '/' && chars.peek() == Some(&'/') {
                break;
            }
            if character == '"' && !escaped {
                quoted = !quoted;
            } else if !quoted && character == '{' {
                starts.push(line_number);
            } else if !quoted && character == '}' {
                if let Some(start_line) = starts.pop() {
                    if start_line < line_number {
                        ranges.push(FoldRange::new(start_line, line_number));
                    }
                }
            }
            escaped = quoted && character == '\\' && !escaped;
            if character != '\\' {
                escaped = false;
            }
        }
    }
    ranges
}

/// The highlighter every code editor uses, for an `EditorState` the app builds itself
/// (`set_highlighter_factory`). A language syntect doesn't know stays plain.
pub fn code_highlighter_factory() -> gpui_base::input::InputHighlighterFactory {
    std::rc::Rc::new(|language| SyntectHighlighter::new(language).map(|h| Box::new(h) as Box<dyn InputHighlighter>))
}

/// Styles for `code` in `language` (a name or file extension), as byte ranges of `code`:
/// what a Markdown view's `code_block_highlighter` returns. Empty for an unknown language.
pub fn highlight_code(language: &str, code: &str, resolver: &dyn HighlightStyleResolver) -> Vec<(Range<usize>, HighlightStyle)> {
    let Some(mut highlighter) = SyntectHighlighter::new(language) else {
        return Vec::new();
    };
    highlighter.reparse(code);
    resolve_styles(&highlighter.highlights, &(0..code.len()), resolver).into_iter().filter(|(_, style)| *style != HighlightStyle::default()).collect()
}

/// HERDR: semantic overrides fall back to readable, dark-editor defaults.
#[derive(Default)]
pub struct SyntaxStyles(pub std::collections::HashMap<String, gpui::Hsla>);

impl HighlightStyleResolver for SyntaxStyles {
    fn style(&self, name: &str) -> Option<HighlightStyle> {
        let root = name.split('.').next()?;
        // HERDR: `storage` was part of `keyword`, so a resolver that names only `keyword` colours both alike.
        let fallback = markup_fallback(root).or((root == "storage").then_some("keyword"));
        let color = self.0.get(name).or_else(|| self.0.get(root)).or_else(|| fallback.and_then(|fallback| self.0.get(fallback))).copied().or_else(|| {
            let rgb = match fallback.unwrap_or(root) {
                "comment" => 0x7f848e,
                "string" => 0x98c379,
                "number" => 0xd19a66,
                "keyword" => 0xc678dd,
                "boolean" | "constant" => 0xe5c07b,
                "function" => 0x61afef,
                "type" => 0xe5c07b,
                "operator" => 0x56b6c2,
                // Unclassified identifiers and punctuation follow the theme foreground.
                _ => return None,
            };
            Some(gpui::rgb(rgb).into())
        });
        let font_weight = matches!(root, "heading" | "strong").then_some(gpui::FontWeight::BOLD);
        let font_style = (root == "emphasis").then_some(gpui::FontStyle::Italic);
        (color.is_some() || font_weight.is_some() || font_style.is_some()).then(|| HighlightStyle { color, font_weight, font_style, ..Default::default() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    static UNICODE_SYNTAX_SET: LazyLock<SyntaxSet> = LazyLock::new(two_face::syntax::extra_newlines);

    /// Every scope stack change, as (byte range, scope stack), so two sets can be compared run for run.
    fn scope_runs(set: &SyntaxSet, language: &str, code: &str) -> Vec<(Range<usize>, String)> {
        let syntax = set.find_syntax_by_token(language).unwrap_or_else(|| panic!("{language}"));
        let mut parser = ParseState::new(syntax);
        let mut scopes = ScopeStack::new();
        let mut runs = Vec::new();
        let mut offset = 0;
        for line in LinesWithEndings::from(code) {
            let mut cursor = 0;
            for (index, operation) in parser.parse_line(line, set).unwrap() {
                runs.push((offset + cursor..offset + index, format!("{scopes:?}")));
                scopes.apply(&operation).unwrap();
                cursor = index;
            }
            runs.push((offset + cursor..offset + line.len(), format!("{scopes:?}")));
            offset += line.len();
        }
        runs.retain(|(range, _)| !range.is_empty());
        runs
    }

    const ASCII_SAMPLES: &[(&str, &str)] = &[
        (
            "ts",
            "import { readFile } from \"node:fs/promises\";\n\nexport interface Entry<T = string> { id: number; $name?: T; _tags: readonly string[] }\n\nexport async function load(path: string): Promise<Entry[]> {\n  const text = await readFile(path, \"utf8\");\n  const rows = text.split(/\\n+/).map((line, i) => ({ id: i + 1, $name: line.trim(), _tags: [] }));\n  return rows.filter((row) => row.$name?.length ?? 0 > 0) as Entry[];\n}\n\nclass Cache<K, V> extends Map<K, V> { private hits = 0x1f; get size2() { return this.size * 2e3; } }\n// a comment\nlet value2 = `template ${rows[0]?.id}` satisfies string;\n",
        ),
        (
            "tsx",
            "import React, { useState } from \"react\";\n\ntype Props = { title: string; count2?: number };\n\nexport function Panel({ title, count2 = 3 }: Props) {\n  const [open, setOpen] = useState<boolean>(false);\n  return (\n    <div className=\"panel\" data-x={count2} onClick={() => setOpen(!open)}>\n      <h2>{title}</h2>\n      {open && <List items={[1, 2, 3]} />}\n    </div>\n  );\n}\n",
        ),
        (
            "rust",
            "use std::collections::HashMap;\n\n/// Docs.\n#[derive(Debug, Clone)]\npub struct Item<'a> { name: &'a str, count_2: u32 }\n\nimpl<'a> Item<'a> {\n    pub fn new(name: &'a str) -> Self { Self { name, count_2: 0x10 } }\n}\n\nfn main() {\n    let mut map: HashMap<String, Vec<u8>> = HashMap::new();\n    map.insert(\"k\".to_owned(), vec![1, 2, 3]);\n    println!(\"{:?} {}\", map, 1_000u64);\n}\n",
        ),
        (
            "python",
            "import os\nfrom typing import Optional\n\n\nclass Runner2:\n    \"\"\"Doc.\"\"\"\n\n    def __init__(self, path: str, count: Optional[int] = None) -> None:\n        self._path = path\n        self.count = count or 0x2A\n\n    @property\n    def name(self) -> str:\n        return f\"{self._path}:{self.count}\"  # comment\n\n\nif __name__ == \"__main__\":\n    print(Runner2(os.getcwd()).name, [x ** 2 for x in range(3)])\n",
        ),
        (
            "bash",
            "#!/usr/bin/env bash\nset -euo pipefail\n\nroot=\"$(cd \"$(dirname \"$0\")/..\" && pwd)\"\nfor f in \"$root\"/scripts/*.sh; do\n  [ -x \"$f\" ] || continue\n  echo \"run $f\" >&2\n  VAR_2=${HOME:-/tmp} \"$f\" --flag=1 | grep -v '^#' || true\ndone\ncase \"$1\" in\n  up) start_it ;;\n  *) exit 2 ;;\nesac\n",
        ),
        (
            "html",
            "<!doctype html>\n<html lang=\"en\">\n<head>\n  <meta charset=\"utf-8\">\n  <title>Demo page</title>\n  <style>body { margin: 0; color: #333; }</style>\n  <script>const n2 = document.querySelectorAll(\"a\").length;</script>\n</head>\n<body class=\"main\" data-id=\"42\">\n  <!-- comment -->\n  <a href=\"https://example.com/x?y=1&amp;z=2\">Link</a>\n  <custom-el some-attr></custom-el>\n</body>\n</html>\n",
        ),
        (
            "markdown",
            "# Title 2\n\nSome *emphasis*, **bold**, `code` and a [link](https://example.com).\n\n- item one\n- item two\n  1. nested\n\n> quote\n\n```rust\nfn main() { let x_1 = 1; }\n```\n\n| a | b |\n|---|---|\n| 1 | 2 |\n",
        ),
        ("go", "package main\n\nimport \"fmt\"\n\ntype item2 struct{ Name string; n int }\n\nfunc main() {\n\tx := []item2{{Name: \"a\", n: 0x1}}\n\tfmt.Println(x, len(x))\n}\n"),
        ("css", ".panel-2 > a:hover, #main { color: #fff; margin: 0 2px; --var-x: calc(1em + 3%); }\n@media (max-width: 600px) { .x { display: none } }\n"),
        ("yaml", "name: ci\non:\n  push:\n    branches: [main]\njobs:\n  build_2:\n    runs-on: ubuntu-latest\n    steps:\n      - run: echo \"hi\" # comment\n"),
        ("json", "{\"a\": [1, 2.5e3, true, null], \"b_2\": {\"c\": \"d\"}}\n"),
        ("toml", "[package]\nname = \"x2\"\nversion = \"0.1.0\"\n[dependencies]\nserde = { version = \"1\", features = [\"derive\"] }\n"),
        ("swift", "import SwiftUI\n\nstruct ContentView2: View {\n    @State private var count = 0\n    var body: some View { Text(\"n \\(count)\").padding() }\n}\n"),
        ("diff", "diff --git a/x.rs b/x.rs\n--- a/x.rs\n+++ b/x.rs\n@@ -1,2 +1,2 @@\n-let a = 1;\n+let b = 2;\n context\n"),
    ];

    /// The ASCII classes must not change how ASCII code highlights: every
    /// sample parses into the same scope runs with and without the rewrite.
    #[test]
    fn ascii_letter_classes_keep_ascii_code_highlighting_unchanged() {
        for (language, code) in ASCII_SAMPLES {
            assert!(code.is_ascii(), "{language}");
            let before = scope_runs(&UNICODE_SYNTAX_SET, language, code);
            let after = scope_runs(&SYNTAX_SET, language, code);
            assert!(before.len() > 5, "{language}: {before:?}");
            assert_eq!(after, before, "{language}");
        }
    }

    /// `\p{L}` and `\p{N}` compile into automata that syntect never frees
    /// (tens of MB per grammar), so none may reach the shipped set.
    #[test]
    fn shipped_grammars_have_no_unicode_letter_or_number_classes() {
        let mut unicode = Vec::new();
        for syntax in SYNTAX_SET.clone().into_builder().syntaxes() {
            for context in syntax.contexts.values() {
                for pattern in &context.patterns {
                    if let Pattern::Match(pattern) = pattern
                        && ascii_letter_classes(pattern.regex.regex_str()).is_some()
                    {
                        unicode.push(format!("{}: {}", syntax.name, pattern.regex.regex_str()));
                    }
                }
            }
        }
        assert!(unicode.is_empty(), "{unicode:#?}");
        let before = UNICODE_SYNTAX_SET.clone().into_builder();
        let typescript = before.syntaxes().iter().find(|syntax| syntax.name == "TypeScript").unwrap();
        assert!(
            typescript.contexts.values().flat_map(|context| &context.patterns).any(|pattern| matches!(pattern, Pattern::Match(p) if p.regex.regex_str().contains("\\p{L}"))),
            "two-face's TypeScript no longer uses \\p{{L}}: this rewrite may be obsolete"
        );
    }

    /// The cost of the ASCII classes: a non-ASCII letter ends an identifier.
    #[test]
    fn a_non_ascii_letter_ends_an_identifier() {
        let names = highlight_names("ts", "const café = 1;\n");
        assert!(names.contains(&("caf", "variable")) && !names.iter().any(|(text, _)| text.contains('é')), "{names:?}");
        let names = highlight_names("python", "def café(x): pass\n");
        assert!(!names.iter().any(|(_, name)| *name == "function"), "{names:?}");
    }

    #[test]
    fn warming_loads_the_syntax_set_on_its_own_thread() {
        const CHILD: &str = "KTRLR_TEST_SYNTAX_WARM";
        if std::env::var_os(CHILD).is_none() {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "syntax::tests::warming_loads_the_syntax_set_on_its_own_thread", "--nocapture"])
                .env(CHILD, "1")
                .output()
                .unwrap();
            assert!(output.status.success(), "{}\n{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
            return;
        }
        warm_syntax_set().unwrap().join().unwrap();
        assert_eq!(LOADED_ON.get().map(String::as_str), Some("syntax-warm"));
        assert!(highlight_code("ts", "const x = 1;\n", &SyntaxStyles::default()).len() > 1);
    }

    #[test]
    fn letter_classes_become_ascii_classes_inside_and_outside_brackets() {
        assert_eq!(ascii_letter_classes(r"[_$\p{L}][_$\p{L}\p{N}]*").as_deref(), Some("[_$[A-Za-z]][_$[A-Za-z][0-9]]*"));
        assert_eq!(ascii_letter_classes(r"\p{L}+\p{N}").as_deref(), Some("[A-Za-z]+[0-9]"));
        assert_eq!(ascii_letter_classes(r"[^\p{L}\]]").as_deref(), Some(r"[^[A-Za-z]\]]"));
        assert_eq!(ascii_letter_classes(r"\\p{L}"), None, "an escaped backslash before p is literal");
        assert_eq!(ascii_letter_classes(r"[a-z]\w+\p{Lu}\P{L}"), None);
        for (regex, ascii_text, other_text) in [(r"^[_$\p{L}][_$\p{L}\p{N}]*$", "_a$Z9", "a-b"), (r"^[^\p{L}\p{N}]+$", "-_ ", "a1"), ("(?x: # [ comment\n \\p{L}+ )$", "abc", "123")] {
            let ascii = ascii_letter_classes(regex).unwrap();
            assert!(Regex::new(ascii.clone()).is_match(ascii_text), "{ascii} on {ascii_text}");
            assert!(!Regex::new(ascii.clone()).is_match(other_text), "{ascii} on {other_text}");
        }
    }

    /// syntect compiles a pattern on first use and panics if it does not compile,
    /// so every rewritten pattern must compile wherever its original did.
    #[test]
    fn every_rewritten_pattern_compiles() {
        let mut broken = Vec::new();
        for syntax in UNICODE_SYNTAX_SET.clone().into_builder().syntaxes() {
            for pattern in syntax.contexts.values().flat_map(|context| &context.patterns) {
                if let Pattern::Match(pattern) = pattern
                    && let Some(ascii) = ascii_letter_classes(pattern.regex.regex_str())
                    && let Some(error) = Regex::try_compile(&ascii)
                    && Regex::try_compile(pattern.regex.regex_str()).is_none()
                {
                    broken.push(format!("{}: {error}: {ascii}", syntax.name));
                }
            }
        }
        assert!(broken.is_empty(), "{broken:#?}");
    }

    #[test]
    fn code_highlights_as_byte_ranges_of_the_code_and_unknown_languages_stay_plain() {
        let keyword: gpui::Hsla = gpui::rgb(0x112233).into();
        let styles = SyntaxStyles(HashMap::from([("keyword".into(), keyword)]));
        let code = "fn main() {}\n";
        let runs = highlight_code("rust", code, &styles);
        assert!(runs.iter().any(|(r, s)| &code[r.clone()] == "fn" && s.color == Some(keyword)), "{runs:?}");
        assert!(runs.iter().all(|(r, _)| r.end <= code.len()));
        assert_eq!(highlight_code("rs", code, &styles), runs, "a file extension finds the same syntax");
        assert!(highlight_code("no-such-language", code, &styles).is_empty());
    }

    /// The release notices ship the licenses of two-face's bundled syntaxes from
    /// this file, so it must match the crate version in Cargo.lock.
    /// `KTRLR_BLESS_SYNTAX_LICENSES=1` rewrites it after a two-face bump.
    #[test]
    fn two_face_syntax_licenses_match_the_notices_copy() {
        let mut text = String::from(
            "Syntax definitions bundled by two-face (from bat), as ktrlr-shell embeds them.\n\
             Generated from two_face::acknowledgement::listing().\n",
        );
        for license in two_face::acknowledgement::listing().for_syntaxes() {
            text.push_str(&format!("\n==== {} ({:?}) ====\n\n{}\n", license.rel_path.display(), license.ty, license.text.trim_end()));
        }
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../licenses/two-face-syntaxes.txt");
        if std::env::var_os("KTRLR_BLESS_SYNTAX_LICENSES").is_some() {
            std::fs::write(&path, &text).unwrap();
        }
        let saved = std::fs::read_to_string(&path).unwrap_or_default();
        assert!(saved == text, "{} is stale: rerun with KTRLR_BLESS_SYNTAX_LICENSES=1, then `mise run notices`", path.display());
    }

    #[test]
    fn two_face_languages_highlight() {
        let keyword: gpui::Hsla = gpui::rgb(0x112233).into();
        let styles = SyntaxStyles(HashMap::from([("keyword".into(), keyword)]));
        for language in ["ts", "typescript", "tsx", "toml", "dockerfile"] {
            assert!(find_syntax(language).is_some(), "{language}");
        }
        let ts = "const x: number = 1;\n";
        let runs = highlight_code("ts", ts, &styles);
        assert!(runs.iter().any(|(r, _)| &ts[r.clone()] == "const"), "{runs:?}");
        let toml = "[package]\nname = \"ktrlr\"\n";
        assert!(!highlight_code("toml", toml, &styles).is_empty());
    }

    #[test]
    fn resolved_styles_cover_the_requested_range_without_gaps() {
        let runs = resolve_styles(&[(2..4, "keyword"), (6..8, "string")], &(0..10), &SyntaxStyles::default());
        let ranges: Vec<_> = runs.into_iter().map(|(range, _)| range).collect();
        assert_eq!(ranges, vec![0..2, 2..4, 4..6, 6..8, 8..10]);
    }

    #[test]
    fn semantic_overrides_and_nested_names_resolve() {
        let color = gpui::rgb(0xc678dd).into();
        let styles = SyntaxStyles(HashMap::from([("string".into(), color)]));
        assert_eq!(styles.style("string.escape").unwrap().color, Some(color));
        assert!(styles.style("keyword").is_some());
        assert!(find_syntax("rust").is_some());
        assert!(find_syntax("rs").is_some());
        assert!(find_syntax("unknown-language").is_none());
    }

    #[test]
    fn storage_tags_and_attributes_have_their_own_names() {
        let names = highlight_names("rust", "pub fn f() { let x = 1; }\n");
        assert!(names.contains(&("pub", "storage")) && names.contains(&("let", "storage")), "{names:?}");
        let names = highlight_names("html", "<a href=\"x\">y</a>\n");
        assert!(names.contains(&("a", "tag")) && names.contains(&("href", "attribute")), "{names:?}");
        let keyword = gpui::rgb(0xc678dd).into();
        let styles = SyntaxStyles(HashMap::from([("keyword".into(), keyword)]));
        assert_eq!(styles.style("storage").unwrap().color, Some(keyword), "storage falls back to keyword");
    }

    fn highlight_names<'a>(language: &str, text: &'a str) -> Vec<(&'a str, &'static str)> {
        let mut highlighter = SyntectHighlighter::new(language).unwrap();
        highlighter.reparse(text);
        highlighter.highlights.into_iter().map(|(range, name)| (text[range].trim(), name)).filter(|(text, _)| !text.is_empty()).collect()
    }

    #[test]
    fn markdown_shows_its_structure() {
        let text = "# Title\n\n- item with `code` and **bold** and *it*\n\n> quote\n\n[x](http://x)\n";
        let names = highlight_names("markdown", text);
        assert_eq!(highlight_names("md", text), names);
        for expected in
            [("#", "heading"), ("Title", "heading"), ("-", "list"), ("`", "code"), ("code", "code"), ("**", "strong"), ("bold", "strong"), ("it", "emphasis"), ("quote", "quote"), ("http://x", "link")]
        {
            assert!(names.contains(&expected), "{expected:?} not in {names:?}");
        }
        assert!(!names.iter().any(|(text, _)| text.contains("item with")));
    }

    #[test]
    fn restructuredtext_keeps_its_existing_syntax() {
        let names = highlight_names("rst", "**strong** and *emphasis* and ``literal``.\n");
        assert!(names.contains(&("**", "punctuation")), "{names:?}");
        assert!(!names.iter().any(|(text, _)| matches!(*text, "strong" | "emphasis" | "literal")), "{names:?}");
    }

    #[test]
    fn markdown_names_follow_code_colors_and_set_weight() {
        let keyword = gpui::rgb(0x112233).into();
        let heading = gpui::rgb(0x445566).into();
        let styles = SyntaxStyles(HashMap::from([("keyword".into(), keyword)]));
        let style = styles.style("heading").unwrap();
        assert_eq!(style.color, Some(keyword));
        assert_eq!(style.font_weight, Some(gpui::FontWeight::BOLD));
        assert_eq!(styles.style("emphasis").unwrap().font_style, Some(gpui::FontStyle::Italic));
        assert!(styles.style("code").unwrap().color.is_some());

        let styles = SyntaxStyles(HashMap::from([("keyword".into(), keyword), ("heading".into(), heading)]));
        assert_eq!(styles.style("heading").unwrap().color, Some(heading));
    }
}
