//! Every theme token in one table: where it shows, and what it takes when a theme leaves it out. The derivation of the
//! tokens that copy another one, `theme.colors`, the messages about names that do nothing and the table in the theme
//! guide all read it, so a token is added here once.

use super::{CHART_SERIES, SWATCHES, Theme};

#[derive(Clone, Copy)]
pub enum Source {
    /// Copies another token.
    Follows(&'static str),
    /// Worked out in `resolve` or `add_component_tokens`; the words say from what, for people.
    Derived(&'static str),
}
use Source::{Derived, Follows};

pub struct Token {
    pub name: &'static str,
    pub shows: &'static str,
    pub source: Source,
}

const fn token(name: &'static str, shows: &'static str, source: Source) -> Token {
    Token { name, shows, source }
}

pub const TOKENS: &[Token] = &[
    token("background", "The terminals' page, and cards", Derived("the theme's `background`")),
    token("terminal_foreground", "Text in a terminal", Derived("the theme's `foreground`")),
    token("selection", "Selected text", Derived("the theme's `selection`, else Graphite's or Paper's")),
    token("cursor", "The cursor of a terminal", Derived("the theme's `cursor`, else its `foreground`")),
    token("foreground", "Text in the panels", Derived("near-white on a dark `background`, near-black on a light one")),
    token("muted", "Quieter text", Derived("`background` moved toward the panels' text")),
    token("dim", "The quietest text: hints and times", Derived("`background` moved toward the panels' text, less than `muted`")),
    token("surface", "Pages and documents", Derived("the theme's `background`")),
    token("canvas", "Behind cards, and the inside of fields", Derived("a step from `background`")),
    token("chrome", "Sidebars and bars", Derived("a longer step from `background` than `canvas`")),
    token("popover", "Menus, dialogs and setting cards", Derived("`background`, a step lighter in a dark theme")),
    // `hover` is translucent in the dark themes, so as a floating control's only fill it shows the text beneath it.
    token("popover_hover", "A floating control under the pointer", Derived("`hover` laid on `popover`")),
    token("raised", "Raised fills: quiet buttons, chips, code", Derived("a small step from `background`")),
    token("hover", "A button or menu row under the pointer", Derived("a thin white or black")),
    token("selected", "The picked row of a menu or list", Derived("a thin white or black, stronger than `hover`")),
    token("row_step", "Rows under the pointer in the sidebar and in lists", Derived("a thin white or black")),
    token("row_selected", "The selected row of the sidebar, a tree or a list", Derived("a tint of `focus`, stronger in a light theme")),
    token("row_cursor", "The row the keyboard is at in a tree or list", Derived("a fainter tint of `focus` than `row_selected`")),
    // The row fills are translucent, so the buttons over a row's title need them opaque to hide it.
    token("row_step_solid", "Behind the buttons of a sidebar row under the pointer", Derived("`row_step` laid on `section_body`")),
    token("row_selected_solid", "Behind the buttons of a selected sidebar row", Derived("`row_selected` laid on `section_body`")),
    token("row_cursor_solid", "Behind the buttons of the sidebar row the keyboard is at", Derived("`row_cursor` laid on `section_body`")),
    token("border", "Dividers and the edges of cards", Derived("a thin white or black")),
    // Over the scrim the rim must show where `border`, a divider inside a surface, is too faint.
    token("panel_border", "The rim of a dialog, a popup and Settings", Follows("border")),
    token("input", "Behind the find field, small marks at rest, and fields in plugins", Derived("a thin white or black, stronger than `border`")),
    token("field_border", "The edge of a field or an outlined button without the keyboard", Derived("`ring` if you set it, else the quietest gray with 3:1")),
    token("ring", "The track of a switch that is off", Derived("a strong gray between `background` and the panels' text")),
    token("focus", "The ring of what has the keyboard", Derived("`accent`, stronger where that has less than 3.5:1")),
    token("pane_focus", "The border of the focused pane", Derived("`accent` at 55% on `surface`")),
    // The terminal's own page, so the bars and the terminal are one sheet. A theme with a dark terminal and dark panel text
    // (win98) needs its own.
    token("pane_bar", "The bars around a terminal: tabs, a pane's header, the status line", Follows("background")),
    // One tab style for both bars (ui::shell).
    token("tab_selected", "The shown page tab or pane tab", Follows("raised")),
    token("tab_hover", "A tab under the pointer", Follows("hover")),
    token("section_header", "The band over a sidebar section", Derived("the lighter one of `chrome` and the page")),
    token("section_body", "A sidebar section under its band", Derived("the darker one of `chrome` and the page")),
    token("guide", "The lines that indent a tree", Derived("`dim` at half strength on `surface`")),
    token("scrim", "What dims the page under a dialog", Derived("a thin black")),
    token("shadow", "The shadow of a menu or popup", Derived("a thin black")),
    token("accent", "Switches, ticks, dots and what is picked", Derived("`ansi4`, the palette's blue")),
    token("accent_text", "Words in the accent: links, keys, accent chips", Derived("`accent`, stronger where that has less than 4.5:1")),
    token("accent_foreground", "Text on `accent`", Derived("the theme's `background`")),
    // One color for every edge, divider, grip and tab (Hayden: the Agents panel's blue).
    token("drag", "What you drag, its grips, and where it drops", Follows("accent")),
    token("primary", "The one filled button of a row, a form or a dialog", Follows("accent")),
    token("primary_foreground", "The label on `primary`", Derived("`accent_foreground` where it reads on `primary`, else near-black or white")),
    token("secondary", "The other buttons in plugins", Follows("raised")),
    token("secondary_foreground", "The label on `secondary`", Follows("foreground")),
    token("solid", "Only in plugins that read it: ink on paper", Derived("the panels' text")),
    token("solid_foreground", "Only in plugins that read it: text on `solid`", Derived("white or a dark step from `background`")),
    token("label", "The heading of a section", Follows("dim")),
    token("chip", "A quiet label beside text, such as Recommended", Follows("raised")),
    token("chip_foreground", "Text on `chip`", Follows("muted")),
    token("badge", "A filled count: something waits for you", Follows("blocked")),
    token("badge_foreground", "The number on `badge`", Derived("near-black or white, whichever reads on `badge`")),
    token("working", "An agent that works", Derived("Graphite, Ink, Moss and Paper set it, and a theme without `ansi` starts from Graphite's or Paper's; else `ansi3`")),
    token("blocked", "An agent that needs you", Derived("Graphite, Ink, Moss and Paper set it, and a theme without `ansi` starts from Graphite's or Paper's; else `ansi1`")),
    // A finished turn stands out until the person sees it.
    token("done", "An agent that finished", Follows("accent")),
    token("idle", "An idle agent in the folded sidebar and over a terminal you peek at", Derived("`background` moved toward the panels' text")),
    token("unknown", "A session with no agent status in the folded sidebar", Derived("`background` moved toward the panels' text")),
    // Not `accent`: in the hive themes that is amber, a warm color close to `blocked`.
    token("info", "A plain notice", Follows("ansi4")),
    token("warning", "Cautions", Follows("ansi3")),
    token("danger", "Errors, and what deletes", Follows("ansi1")),
    token("git_added", "Added lines", Follows("working")),
    token("git_removed", "Removed lines", Follows("danger")),
    token("git_modified", "A changed file", Follows("warning")),
    token("git_renamed", "A renamed file", Follows("info")),
    token("ci_pass", "Checks that passed", Follows("working")),
    token("ci_fail", "Checks that failed", Follows("danger")),
    // They wait for nobody, so never `blocked`.
    token("ci_pending", "Checks that still run", Follows("warning")),
    token("diff_added_bg", "Behind an added line in a diff", Derived("`git_added` at 16% on `surface`")),
    token("diff_removed_bg", "Behind a removed line in a diff", Derived("`git_removed` at 16% on `surface`")),
    token("diff_hunk", "The line between two parts of a diff", Derived("`info` at 10% on `surface`")),
    token("search_match", "A search match", Derived("`accent` at 35% on `surface`")),
    token("search_match_current", "The search match you are at", Derived("`accent` at 60% on `surface`")),
    token("comment_mark", "Text with a comment in Drive", Derived("`info` at 30% on `surface`")),
    token("comment_mark_active", "The text of the open comment in Drive", Derived("`info` at 55% on `surface`")),
    token("prose", "The body text of a document", Derived("`foreground` at 86% on `surface`")),
    token("inline_code", "Behind code in a line of text", Derived("`foreground` at 12% on `surface`")),
    token("inline_code_foreground", "Code in a line of text", Derived("`foreground`, a third of the way to `accent`")),
    token("code", "Behind a code block", Follows("raised")),
    token("code_foreground", "Text in a code block", Follows("foreground")),
    token("syntax_keyword", "Code: keywords", Follows("ansi5")),
    token("syntax_storage", "Code: words such as let and pub", Follows("syntax_keyword")),
    token("syntax_string", "Code: strings", Follows("ansi2")),
    token("syntax_escape", "Code: escapes in a string", Follows("ansi6")),
    token("syntax_comment", "Code: comments", Follows("dim")),
    token("syntax_function", "Code: functions", Follows("ansi4")),
    token("syntax_type", "Code: types", Follows("ansi3")),
    token("syntax_constant", "Code: constants", Follows("ansi6")),
    token("syntax_number", "Code: numbers", Follows("ansi1")),
    token("syntax_operator", "Code: operators", Follows("ansi6")),
    // A step quieter than the code.
    token("syntax_punctuation", "Code: punctuation", Follows("muted")),
    token("syntax_tag", "Code: tags", Follows("ansi1")),
    token("syntax_attribute", "Code: attributes", Follows("ansi3")),
    token("syntax_variable", "Code: variables", Follows("code_foreground")),
    // A GitHub alert in Markdown, in GitHub's hues.
    token("alert_note", "A Note block in Markdown", Follows("info")),
    token("alert_tip", "A Tip block in Markdown", Follows("git_added")),
    token("alert_important", "An Important block in Markdown", Follows("ansi5")),
    token("alert_warning", "A Warning block in Markdown", Follows("warning")),
    token("alert_caution", "A Caution block in Markdown", Follows("danger")),
    token("chart_grid", "The grid of a chart", Derived("`dim` at 22% on `surface`")),
    token("chart_crosshair", "The line under the pointer in a chart", Derived("`dim` at 70% on `surface`")),
    token("chart_selection", "The range you drag in a chart", Derived("`foreground` at 14% on `surface`")),
    token("chart_threshold", "A limit line in a chart", Derived("`foreground` at 55% on `surface`")),
    token("group_tile", NOWHERE, Derived("a step from `section_body`")),
    token("group_tile_foreground", NOWHERE, Derived("the panels' text")),
];

const NOWHERE: &str = "Nowhere now";

/// Tokens Ktrlr itself does not draw, with what to say to a person who sets one. They stay valid names.
const UNUSED: &[(&str, &str)] = &[
    ("solid", "only plugins can show it. Filled buttons take primary"),
    ("solid_foreground", "only plugins can show it. Filled buttons take primary_foreground"),
    ("group_tile", "nothing shows it"),
    ("group_tile_foreground", "nothing shows it"),
];

const ANSI: [&str; 16] = ["ansi0", "ansi1", "ansi2", "ansi3", "ansi4", "ansi5", "ansi6", "ansi7", "ansi8", "ansi9", "ansi10", "ansi11", "ansi12", "ansi13", "ansi14", "ansi15"];

/// The tokens that are one of a numbered or named row, which the guide shows as one line each.
struct Family {
    shows: &'static str,
    source: &'static str,
}

const FAMILIES: [Family; 3] = [
    Family { shows: "The 16 terminal colors, in the order of `ansi`", source: "the theme's `ansi`, else Graphite's or Paper's" },
    Family { shows: "The marks you give a session, a repo or a workspace", source: "one set for dark themes, one for light ones" },
    Family { shows: "The series of a chart, in order", source: "one set for dark themes, one for light ones" },
];

/// Every token, the families' members too.
pub fn all() -> impl Iterator<Item = Token> {
    let family = |family: &'static Family, names: Vec<&'static str>| names.into_iter().map(|name| token(name, family.shows, Derived(family.source)));
    let [ansi, swatches, series] = &FAMILIES;
    let table = TOKENS.iter().map(|t| token(t.name, t.shows, t.source));
    table.chain(family(ansi, ANSI.to_vec())).chain(family(swatches, SWATCHES.iter().map(|(name, ..)| *name).collect())).chain(family(series, CHART_SERIES.iter().map(|(name, ..)| *name).collect()))
}

/// Gives each token that copies another one its color, unless the theme sets it.
pub fn fill_followers(t: &mut Theme) {
    for Token { name, source, .. } in TOKENS {
        if let Follows(from) = source {
            follow(t, name, from);
        }
    }
}

/// A token can follow one that follows another, so the color it copies comes first, wherever that is in the table.
pub fn follow(t: &mut Theme, name: &str, from: &str) {
    if t.contains_key(name) {
        return;
    }
    if let Some(Follows(before)) = TOKENS.iter().find(|t| t.name == from).map(|t| t.source) {
        follow(t, from, before);
    }
    if let Some(value) = t.get(from).cloned() {
        t.insert(name.to_owned(), value);
    }
}

/// What is wrong with a name a person set a color for, or None when it shows somewhere.
pub fn problem(name: &str) -> Option<String> {
    if let Some((_, why)) = UNUSED.iter().find(|(unused, _)| *unused == name) {
        return Some((*why).to_owned());
    }
    if all().any(|t| t.name == name) {
        return None;
    }
    Some(match suggest(name) {
        Some(near) => format!("no such color. Did you mean {near}?"),
        None => "no such color".to_owned(),
    })
}

pub fn is_unused(name: &str) -> bool {
    UNUSED.iter().any(|(unused, _)| *unused == name)
}

/// The token a person most likely meant. A wrong suggestion is worse than none, so the budget is tight.
fn suggest(name: &str) -> Option<&'static str> {
    let mut wanted = String::new();
    for c in name.trim().chars() {
        if c.is_uppercase() && !wanted.is_empty() && !wanted.ends_with('_') {
            wanted.push('_');
        }
        wanted.extend(if matches!(c, '-' | ' ' | '.') { '_' } else { c }.to_lowercase());
    }
    let budget = (wanted.chars().count() / 3).min(3);
    all().map(|t| (ktrlr_shell::edit_distance(&wanted, t.name), t.name)).filter(|(distance, _)| *distance <= budget).min_by_key(|(distance, _)| *distance).map(|(_, name)| name)
}

#[cfg(test)]
#[path = "../../tests/source/mod.rs"]
mod source;

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;
    use std::path::Path;

    #[test]
    fn the_table_has_exactly_the_tokens_a_theme_gets() {
        let listed: Vec<&str> = all().map(|t| t.name).collect();
        let unique: BTreeSet<&str> = listed.iter().copied().collect();
        assert_eq!(listed.len(), unique.len(), "a token is listed twice");
        for name in super::super::PRESETS {
            let (palette, colors) = super::super::palette(name).unwrap();
            let theme = super::super::resolve(&palette, &colors);
            assert_eq!(theme.keys().map(String::as_str).collect::<BTreeSet<_>>(), unique, "{name}");
        }
    }

    #[test]
    fn a_token_copies_one_that_copies_another_in_any_order() {
        let mut t = Theme::from([("ansi5".into(), "#123456".into())]);
        follow(&mut t, "syntax_storage", "syntax_keyword");
        assert_eq!(t["syntax_storage"], "#123456");
        assert!(TOKENS.iter().all(|t| !matches!(t.source, Follows(from) if !all().any(|other| other.name == from))), "a token follows a name that is none");
    }

    /// Code that draws a token names it in a call or as the value of a match or an if, or as a field in a mod. A plain string is
    /// not enough: "code" and "label" are also words. `status.rs` says its tokens itself, beside the same words as statuses.
    #[test]
    fn every_token_has_a_reader_and_the_unused_ones_have_none() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let rust = regex::Regex::new(r#"(?:\b(?:c|g|color|token|rgb|hex|get|try_color|color_or_literal|tint|paint)\((?:\s*if [^"]*)?|=> |else \{ |\{ )"([a-z][a-z0-9_]+)""#).unwrap();
        let script = regex::Regex::new(r"(?:\bt|\btheme\(\)|\bcolors)\.([a-z][a-z0-9_]+)").unwrap();
        let mut read: BTreeSet<String> = crate::markdown::highlight::SYNTAX_TOKENS.iter().map(|(_, token)| token.to_string()).collect();
        read.insert(super::super::DRAG.to_owned());
        // `t[status]` in the sidebar's spaces and in peek.
        read.insert("idle".to_owned());
        read.extend(crate::status::tokens().into_iter().map(str::to_owned));
        let mut sources = Vec::new();
        source::files(&root.join("src"), "rs", &mut sources);
        for path in
            sources.iter().filter(|p| !p.starts_with(root.join("src/settings")) && !p.ends_with("src/settings.rs") && !p.ends_with("src/status.rs") && !p.to_string_lossy().ends_with("_tests.rs"))
        {
            let text = std::fs::read_to_string(path).unwrap();
            let tests = source::test_lines(&text);
            let code: Vec<&str> = text.lines().enumerate().filter(|(n, line)| !tests[*n] && !line.trim_start().starts_with("//")).map(|(_, line)| line).collect();
            read.extend(rust.captures_iter(&code.join("\n")).map(|m| m[1].to_owned()));
        }
        let mut scripts = Vec::new();
        source::files(&root.join("defaults"), "js", &mut scripts);
        for path in &scripts {
            read.extend(script.captures_iter(&std::fs::read_to_string(path).unwrap()).map(|m| m[1].to_owned()));
        }
        assert!(sources.len() > 50 && scripts.len() > 20, "the scan found the sources");
        let families = |name: &str| ANSI.contains(&name) || name.starts_with("swatch_") || CHART_SERIES.iter().any(|(series, ..)| *series == name);
        for t in all().filter(|t| !families(t.name)) {
            assert_eq!(read.contains(t.name), !is_unused(t.name), "{}: a token needs a reader, or a line in UNUSED while it has none", t.name);
        }
    }

    #[test]
    fn a_wrong_name_gets_the_likely_one_and_a_right_one_nothing() {
        assert_eq!(problem("accent"), None);
        assert_eq!(problem("swatch_red"), None);
        for (wrong, right) in [("acent", "accent"), ("fieldBorder", "field_border"), ("syntax-keyword", "syntax_keyword"), ("Muted", "muted")] {
            assert_eq!(problem(wrong), Some(format!("no such color. Did you mean {right}?")));
        }
        assert_eq!(problem("my_own_thing"), Some("no such color".to_owned()));
        assert!(problem("group_tile").unwrap().contains("nothing shows it"));
        assert!(problem("solid").unwrap().contains("primary"));
    }

    fn plain(source: Source) -> String {
        match source {
            Follows(from) => format!("`{from}`"),
            Derived(words) => words.to_owned(),
        }
    }

    /// The full table of the theme guide is this one. `KTRLR_UPDATE_GUIDE=1` writes it.
    #[test]
    fn the_theme_guide_lists_every_token() {
        const GUIDE: &str = "site/docs/guides/themes.md";
        const START: &str = "<!-- Written from src/settings/tokens.rs: KTRLR_UPDATE_GUIDE=1 mise run cargo test -p ktrlr the_theme_guide -->\n";
        const END: &str = "\n<!-- End of the written table -->";
        let mut table = String::from("\n| Token | Where it shows | Without it |\n| --- | --- | --- |\n");
        for t in TOKENS {
            table.push_str(&format!("| `{}` | {} | {} |\n", t.name, t.shows, plain(t.source)));
        }
        const NAMES: [&str; 3] = [
            "`ansi0` to `ansi15`",
            "`swatch_red`, `swatch_orange`, `swatch_yellow`, `swatch_lime`, `swatch_green`, `swatch_teal`, `swatch_cyan`, `swatch_sky`, `swatch_blue`, `swatch_indigo`, `swatch_violet`, `swatch_magenta`, `swatch_pink`, `swatch_slate`",
            "`chart_1` to `chart_8`",
        ];
        for (names, f) in NAMES.iter().zip(&FAMILIES) {
            table.push_str(&format!("| {names} | {} | {} |\n", f.shows, f.source));
        }
        // The site is in British spelling.
        let table = table.replace("color", "colour");
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(GUIDE);
        let guide = std::fs::read_to_string(&path).unwrap().replace("\r\n", "\n");
        let (before, rest) = guide.split_once(START).expect("the guide marks where the table starts");
        let (written, after) = rest.split_once(END).expect("the guide marks where the table ends");
        if std::env::var_os("KTRLR_UPDATE_GUIDE").is_some() {
            std::fs::write(&path, format!("{before}{START}{table}{END}{after}")).unwrap();
            return;
        }
        assert!(written == table, "{GUIDE} is stale: run the command in its comment and commit the result");
        let known: BTreeSet<&str> = all().map(|t| t.name).chain(["ansi"]).collect();
        let name = regex::Regex::new("`([a-z][a-z0-9_]+)`").unwrap();
        let picked = before.split("| Token | Where it shows |").nth(1).unwrap().split("\n\n").next().unwrap();
        for line in picked.lines() {
            for m in name.captures_iter(line.split('|').nth(1).unwrap_or_default()) {
                assert!(known.contains(&m[1]), "the guide names {}, which is no token", &m[1]);
            }
        }
    }
}
