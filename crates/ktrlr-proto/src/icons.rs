//! The names of the app's shipped `icons/ui` set, which config files may name in an `icon` key. The daemon checks a file
//! against this list, so a name the app cannot draw is a config error, not a silent fallback; the app's
//! `the_ui_icon_names_match_the_shipped_files` test keeps it equal to `defaults/ui-icons`.

pub const UI_ICONS: &[&str] = &[
    "archive",
    "arrow-down",
    "arrow-left-right",
    "arrow-up",
    "ban",
    "bell",
    "branch",
    "bug",
    "check",
    "chevron-down",
    "chevron-left",
    "chevron-right",
    "circle-check",
    "clock",
    "close",
    "eye",
    "file-text",
    "files",
    "folder",
    "folder-plus",
    "git-branch",
    "git-compare",
    "git-merge",
    "github",
    "globe",
    "inbox",
    "layers",
    "message-square",
    "minus",
    "monitor",
    "panel-bottom",
    "panel-left",
    "panel-right",
    "pin",
    "pin-off",
    "play",
    "plus",
    "rotate-ccw",
    "search",
    "server",
    "settings",
    "sidebar",
    "spinner",
    "split-down",
    "split-right",
    "square",
    "square-pen",
    "tag",
    "terminal",
    "unfold-vertical",
    "unzoom",
    "win-close",
    "win-max",
    "win-min",
    "win-restore",
    "workflow",
    "x",
    "zoom",
];

pub fn is_ui_icon(name: &str) -> bool {
    UI_ICONS.contains(&name)
}

/// An `icon` that names an SVG file instead of a shipped icon: absolute, `~/...`, or relative to the config file that names it.
pub fn is_icon_file(icon: &str) -> bool {
    icon.to_ascii_lowercase().ends_with(".svg")
}

/// Why an icon file's SVG may not draw, or None. An icon draws on every frame of the bar, so the parts that are slow to render or
/// reach outside the file are refused: embedded or linked images, foreign HTML, scripts, filters, and any link that does not point
/// inside the file (`#id`). The check is textual and errs toward refusing: an icon needs none of these.
pub fn svg_refusal(svg: &str) -> Option<String> {
    let text = svg.to_ascii_lowercase();
    if !text.contains("<svg") {
        return Some("is not an SVG file: it has no <svg> element".into());
    }
    for (needle, what) in [
        ("<image", "an <image>"),
        ("<foreignobject", "a <foreignObject>"),
        ("<script", "a <script>"),
        ("<filter", "a <filter>"),
        ("filter=", "a filter attribute"),
        ("filter:", "a filter style"),
        ("@import", "an @import"),
    ] {
        if text.contains(needle) {
            return Some(format!("has {what}, which an icon may not use"));
        }
    }
    let links = text.match_indices("href").filter_map(|(at, _)| text[at + 4..].trim_start().strip_prefix('=')).map(|rest| rest.trim_start().trim_start_matches(['"', '\'']));
    let external = links.chain(text.match_indices("url(").map(|(at, _)| text[at + 4..].trim_start().trim_start_matches(['"', '\'']))).find(|target| !target.starts_with('#'));
    external
        .map(|target| format!("links to {:?} outside the file: an icon may link only to its own #ids", target.chars().take_while(|c| !matches!(c, '"' | '\'' | ')' | ' ' | '>')).collect::<String>()))
}

/// The largest SVG file an `icon` may name. An icon is a few hundred bytes; the cap keeps a mistake out of every action list.
pub const MAX_ICON_FILE_BYTES: usize = 64 * 1024;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_icon_svg_may_not_carry_images_filters_scripts_or_links_out_of_the_file() {
        let plain = r##"<svg viewBox="0 0 24 24"><defs><linearGradient id="g"/></defs><path d="M1 1h22" stroke="url(#g)"/><use href="#g"/></svg>"##;
        assert_eq!(svg_refusal(plain), None, "links inside the file are fine");
        for (svg, why) in [
            ("plain text", "no <svg> element"),
            (r#"<svg><image href="data:image/png;base64,AAAA"/></svg>"#, "an <image>"),
            (r#"<svg><foreignObject><div/></foreignObject></svg>"#, "a <foreignObject>"),
            (r#"<svg><script>alert(1)</script></svg>"#, "a <script>"),
            (r#"<svg><filter id="b"><feGaussianBlur stdDeviation="9"/></filter></svg>"#, "a <filter>"),
            (r#"<svg><path filter="url(#b)"/></svg>"#, "a filter attribute"),
            (r#"<svg><path style="filter: blur(4px)"/></svg>"#, "a filter style"),
            (r#"<svg><use xlink:href="https://example.com/x.svg#a"/></svg>"#, "links to \"https://example.com/x.svg#a\""),
            (r#"<svg><path fill="url(file:///etc/x)"/></svg>"#, "outside the file"),
        ] {
            let refused = svg_refusal(svg).unwrap_or_default();
            assert!(refused.contains(why), "{svg}: {refused}");
        }
    }
}
