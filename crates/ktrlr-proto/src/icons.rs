//! The names of the app's shipped `icons/ui` set, which config files may name in an `icon` key. The daemon checks a file
//! against this list, so a name the app cannot draw is a config error, not a silent fallback; the app's
//! `the_ui_icon_names_match_the_shipped_files` test keeps it equal to `defaults/ui-icons`.

pub const UI_ICONS: &[&str] = &[
    "archive",
    "arrow-down",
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

/// The largest SVG file an `icon` may name. An icon is a few hundred bytes; the cap keeps a mistake out of every action list.
pub const MAX_ICON_FILE_BYTES: usize = 64 * 1024;
