//! Live settings and the resolved layout look, including persisted app zoom.
//!
//! A theme is a palette plus optional color overrides: a built-in preset
//! (hive, hive-light, graphite, ink, moss, paper) or `themes/<name>.json`. Chrome colors are
//! derived from the palette (dark or light by its background), so every
//! theme is consistent and overrides only need what they change.

use crate::vt::Rgb;
use gpui::{Hsla, Pixels, Rgba, px};
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

mod tokens;

/// A terminal palette, as ktrlr shipped them.
#[derive(Clone)]
struct Palette {
    background: u32,
    foreground: u32,
    selection: u32,
    cursor: Option<u32>,
    ansi: [u32; 16],
    /// working, blocked: the presets pick their own; theme files take
    /// them from ansi (yellow, red). Idle is grey: it needs nobody.
    status: Option<[u32; 2]>,
    /// Colors set outright instead of derived, as a theme file's `colors`.
    colors: &'static [(&'static str, &'static str)],
    /// The 16 terminal colors come from a preset, so nobody picked them for this background.
    borrowed_ansi: bool,
}

const DARK_STATUS: Option<[u32; 2]> = Some([0xe5c07b, 0xee8f4a]);

const GRAPHITE: Palette = Palette {
    borrowed_ansi: false,
    background: 0x17191d,
    foreground: 0xd2d4d9,
    selection: 0x394454,
    cursor: None,
    status: DARK_STATUS,
    colors: &[("dim", "#6f7073")],
    ansi: [0x45484f, 0xdc8c95, 0xa6bd91, 0xd8be87, 0x96b2d7, 0xb5a2ce, 0x8cbdc3, 0xd2d4d9, 0x818793, 0xf0a5ad, 0xbad5a2, 0xead2a1, 0xb0cbef, 0xcbb7e6, 0xa4d5db, 0xf0f0f2],
};
const INK: Palette = Palette {
    borrowed_ansi: false,
    background: 0x111720,
    foreground: 0xcdd6e4,
    selection: 0x344861,
    cursor: None,
    status: DARK_STATUS,
    colors: &[("dim", "#6a6e74")],
    ansi: [0x414b5a, 0xe58c9a, 0x89c5aa, 0xd9be82, 0x91b6ee, 0xb9a0e2, 0x85c4d0, 0xcdd6e4, 0x7f91a7, 0xf5a5b2, 0xa5dec3, 0xedd39c, 0xaccbfa, 0xd0b7f4, 0xa0dce5, 0xf0f5fc],
};
const MOSS: Palette = Palette {
    borrowed_ansi: false,
    background: 0x151c19,
    foreground: 0xcdd7ce,
    selection: 0x354a40,
    cursor: None,
    // A yellower orange than the other two: Moss's own red leans orange, and theirs is too close to it.
    status: Some([0xe5c07b, 0xec9640]),
    colors: &[("dim", "#6e7371")],
    ansi: [0x435248, 0xdf978d, 0xa0c4a2, 0xd4bc8b, 0x99b9cd, 0xbba4c8, 0x8bbdb5, 0xcdd7ce, 0x82968a, 0xf1afa3, 0xb8dab9, 0xe9d2a5, 0xb1d0e2, 0xd1bddc, 0xa4d6ca, 0xeff5ee],
};

/// Light: white paper, dark ink. Every ANSI color stays readable on white
/// (bright white is ink, not white: programs write it as "strong" text).
const PAPER: Palette = Palette {
    borrowed_ansi: false,
    background: 0xffffff,
    foreground: 0x25272c,
    selection: 0xcfdcf5,
    cursor: Some(0x25272c),
    status: Some([0x9a6700, 0xbf5900]),
    colors: &[],
    ansi: [0x25272c, 0xc62a2a, 0x1a7f37, 0x8f5d00, 0x1f62d0, 0x7a45c8, 0x0f6f74, 0x5f6068, 0x7b7e87, 0xd1242f, 0x1f883d, 0x9a6700, 0x0969da, 0x8250df, 0x1b7c83, 0x111214],
};

/// Hive's dark palette, made quieter: near-black neutral surfaces and Hive's
/// amber for the accent, selection and focus, as in hive-light. The sidebar
/// and bars sit a step lighter than the panes, as in Hive, so the panel colors
/// are set outright.
/// `.hive/research/hive-theme-map.md` maps each slot to its Hive token.
const HIVE: Palette = Palette {
    borrowed_ansi: false,
    background: 0x111318,
    foreground: 0xc9ccd1,
    // The accent at about 35% over the background.
    selection: 0x614b26,
    cursor: Some(0xe5a33a),
    status: None,
    ansi: [0x1f2329, 0xef6b6b, 0x4ec27a, 0xe5a33a, 0x5b8def, 0xb48ef0, 0x5fc0d6, 0xc9ccd1, 0x4a4e55, 0xff8585, 0x6fd896, 0xf2bb5c, 0x7aa5f5, 0xc9a6ff, 0x7fd4e6, 0xf2f3f5],
    colors: &[
        ("surface", "#111318"),
        ("canvas", "#111318"),
        // Hive's amber, which the tint of a selected row also comes from.
        ("focus", "#deaf49"),
        ("chrome", "#161922"),
        ("popover", "#1a1d28"),
        ("raised", "#212533"),
        ("hover", "#ffffff0d"),
        // A cool grey a step above `raised`, never the accent: amber over the dark background read as brown on menu
        // and palette rows (Hayden, t-jkvjh7ls). Stronger than `hover`, so the keyboard row stands out from the pointer's.
        ("selected", "#2b303e"),
        ("border", "#252935"),
        ("input", "#212533"),
        ("foreground", "#e6e7ea"),
        ("muted", "#8b9098"),
        ("dim", "#6b7078"),
        // Hive's amber, as in hive-light (Hayden, t-j50c9dqd). The one place the accent is set: every surface takes it from here.
        ("accent", "#f5b23f"),
        ("accent_foreground", "#14100a"),
        ("ring", "#3a3e45"),
        ("working", "#4ec27a"),
        // Orange, so it reads apart from the amber accent and from the red of `danger`.
        ("blocked", "#f2853a"),
        ("idle", "#4a4e55"),
        ("unknown", "#4a4e55"),
    ],
};

/// Hive's light half. Its ANSI white and bright white stay pale, as in Hive;
/// the status colors are Hive's dark ones because Hive keeps them the same
/// in every theme, except `working`: it is also text (run checks, diff counts,
/// spinners), and Hive's #4ade80 reads at about 1.6:1 on white.
const HIVE_LIGHT: Palette = Palette {
    borrowed_ansi: false,
    background: 0xffffff,
    foreground: 0x121722,
    selection: 0xfce0b2,
    cursor: Some(0xf5a524),
    status: None,
    ansi: [0x121722, 0xb02436, 0x2f6b2a, 0x8a5c08, 0x1657b8, 0x7b2aa8, 0x0e6a80, 0xcbd2dc, 0x4b5568, 0xcf3348, 0x3f8a36, 0xa8740f, 0x2168d8, 0x9438c9, 0x12829c, 0xeceff4],
    colors: &[
        ("surface", "#ffffff"),
        ("canvas", "#ffffff"),
        // Selected text in a tree: the accent darkened to its ansi11, because #f5a524 on a near-white row reads at about 2:1.
        ("focus", "#a8740f"),
        ("chrome", "#f6f8fa"),
        ("popover", "#eceff4"),
        ("raised", "#e4e8ef"),
        ("hover", "#d6dce6"),
        // A grey a step darker than `hover`, for the same reason as hive's (t-jkvjh7ls): an amber tint read as peach.
        ("selected", "#cfd6e1"),
        ("border", "#e3e8ef"),
        // On the light scrim, #e3e8ef left the Settings panel with no visible rim.
        ("panel_border", "#c9d1dc"),
        ("input", "#e4e8ef"),
        ("foreground", "#121722"),
        ("muted", "#4b5568"),
        ("dim", "#6a7688"),
        ("accent", "#f5a524"),
        ("accent_foreground", "#14100a"),
        ("ring", "#b0b9c6"),
        // The palette's ansi10, about 4:1 on white.
        ("working", "#3f8a36"),
        // Hive's orange, dark enough to read as text on white.
        ("blocked", "#c2570c"),
        // The accent, dark enough for the word Done on white (the accent itself has 2:1).
        ("done", "#a07800"),
        ("idle", "#99a3b2"),
        ("unknown", "#99a3b2"),
    ],
};

pub const PRESETS: &[&str] = &["hive", "hive-light", "graphite", "ink", "moss", "paper"];

/// The theme a layout without one shows, by appearance.
pub const DEFAULT_DARK: &str = "hive";
pub const DEFAULT_LIGHT: &str = "hive-light";

fn preset(name: &str) -> Option<&'static Palette> {
    match name {
        "hive" => Some(&HIVE),
        "hive-light" => Some(&HIVE_LIGHT),
        "graphite" => Some(&GRAPHITE),
        "ink" => Some(&INK),
        "moss" => Some(&MOSS),
        "paper" => Some(&PAPER),
        _ => None,
    }
}

/// The shipped theme files (defaults/themes), written to `themes/` when missing.
const THEMES: &[(&str, &str)] = &[
    ("atom-one-dark", include_str!("../defaults/themes/atom-one-dark.json")),
    ("win98", include_str!("../defaults/themes/win98.json")),
    ("gruvbox-dark", include_str!("../defaults/themes/gruvbox-dark.json")),
    ("gruvbox-light", include_str!("../defaults/themes/gruvbox-light.json")),
    ("catppuccin-mocha", include_str!("../defaults/themes/catppuccin-mocha.json")),
    ("catppuccin-latte", include_str!("../defaults/themes/catppuccin-latte.json")),
    ("tokyo-night", include_str!("../defaults/themes/tokyo-night.json")),
    ("tokyo-night-day", include_str!("../defaults/themes/tokyo-night-day.json")),
    ("dracula", include_str!("../defaults/themes/dracula.json")),
    ("nord", include_str!("../defaults/themes/nord.json")),
    ("rose-pine", include_str!("../defaults/themes/rose-pine.json")),
    ("rose-pine-dawn", include_str!("../defaults/themes/rose-pine-dawn.json")),
    ("kanagawa", include_str!("../defaults/themes/kanagawa.json")),
    ("solarized-dark", include_str!("../defaults/themes/solarized-dark.json")),
    ("solarized-light", include_str!("../defaults/themes/solarized-light.json")),
    ("t3-dark", include_str!("../defaults/themes/t3-dark.json")),
];

/// `themes/<name>.json`: a palette, plus `colors` overrides like settings.json's. `ansi` and `selection` left out come from
/// Graphite or Paper, by the background's lightness, so three colors make a theme: background, foreground and `colors.accent`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ThemeFile {
    background: String,
    foreground: String,
    selection: Option<String>,
    cursor: Option<String>,
    ansi: Option<[String; 16]>,
    #[serde(default)]
    colors: BTreeMap<String, String>,
}

fn theme_path(name: &str) -> std::path::PathBuf {
    crate::mods::app_dir().join("themes").join(format!("{name}.json"))
}

// Only these exact shipped versions may be replaced; personal themes stay intact. A name can have several.
const PREVIOUS_THEMES: &[(&str, &str)] = &[
    ("win98", include_str!("themes/shipped/win98-1.json")),
    ("win98", include_str!("themes/shipped/win98-2.json")),
    ("win98", include_str!("themes/shipped/win98-3.json")),
    ("win98", include_str!("themes/shipped/win98-4.json")),
    ("atom-one-dark", include_str!("themes/shipped/atom-one-dark-1.json")),
    ("gruvbox-dark", include_str!("themes/shipped/gruvbox-dark-1.json")),
    ("rose-pine-dawn", include_str!("themes/shipped/rose-pine-dawn-1.json")),
    ("atom-one-dark", include_str!("themes/shipped/atom-one-dark-2.json")),
    ("catppuccin-latte", include_str!("themes/shipped/catppuccin-latte-1.json")),
    ("gruvbox-dark", include_str!("themes/shipped/gruvbox-dark-2.json")),
    ("kanagawa", include_str!("themes/shipped/kanagawa-1.json")),
    ("nord", include_str!("themes/shipped/nord-1.json")),
    ("rose-pine-dawn", include_str!("themes/shipped/rose-pine-dawn-2.json")),
    ("solarized-dark", include_str!("themes/shipped/solarized-dark-1.json")),
    ("solarized-light", include_str!("themes/shipped/solarized-light-1.json")),
    ("tokyo-night-day", include_str!("themes/shipped/tokyo-night-day-1.json")),
    ("win98", include_str!("themes/shipped/win98-5.json")),
    ("win98", include_str!("themes/shipped/win98-6.json")),
    ("t3-dark", include_str!("themes/shipped/t3-dark-1.json")),
    ("t3-dark", include_str!("themes/shipped/t3-dark-2.json")),
    ("t3-dark", include_str!("themes/shipped/t3-dark-3.json")),
    (
        "atom-one-dark",
        r##"{
  "background": "#21252b",
  "foreground": "#abb2bf",
  "selection": "#323844",
  "cursor": "#abb2bf",
  "ansi": [
    "#454c59", "#e06c75", "#98c379", "#e5c07b", "#61afef", "#c678dd", "#56b6c2", "#abb2bf",
    "#767676", "#e06c75", "#98c379", "#e5c07b", "#61afef", "#c678dd", "#56b6c2", "#abb2bf"
  ]
}
"##,
    ),
    (
        "atom-one-dark",
        r##"{
  "background": "#21252b",
  "foreground": "#abb2bf",
  "selection": "#323844",
  "cursor": "#abb2bf",
  "ansi": [
    "#21252b", "#e06c75", "#98c379", "#e5c07b", "#61afef", "#c678dd", "#56b6c2", "#abb2bf",
    "#767676", "#e06c75", "#98c379", "#e5c07b", "#61afef", "#c678dd", "#56b6c2", "#abb2bf"
  ]
}
"##,
    ),
    (
        "win98",
        r##"{
  "background": "#ffffff",
  "foreground": "#c0c0c0",
  "selection": "#000080",
  "cursor": "#c0c0c0",
  "ansi": [
    "#000000", "#aa0000", "#00aa00", "#aa5500", "#0000aa", "#aa00aa", "#00aaaa", "#aaaaaa",
    "#555555", "#ff5555", "#55ff55", "#ffff55", "#5555ff", "#ff55ff", "#55ffff", "#ffffff"
  ],
  "colors": {
    "foreground": "#000000",
    "surface": "#c0c0c0",
    "popover": "#c0c0c0",
    "raised": "#dfdfdf",
    "hover": "#dfdfdf",
    "border": "#808080",
    "input": "#ffffff",
    "muted": "#404040",
    "dim": "#808080",
    "accent": "#000080",
    "accent_foreground": "#ffffff",
    "ring": "#000000",
    "working": "#808000",
    "blocked": "#ff0000",
    "done": "#0000ff",
    "idle": "#808080",
    "unknown": "#808080"
  }
}
"##,
    ),
];

pub fn install_themes() {
    let _ = std::fs::create_dir_all(crate::mods::app_dir().join("themes"));
    for (name, text) in THEMES {
        install_theme(&theme_path(name), name, text);
    }
    publish_theme_files(read_theme_files(THEMES_START_LIMIT));
}

/// Each file in `themes/` by theme name.
pub type ThemeFiles = BTreeMap<String, String>;

/// What drawing and input use, so neither opens a file there. The window reads the folder again when it changes.
static THEME_FILES: std::sync::RwLock<Option<std::sync::Arc<ThemeFiles>>> = std::sync::RwLock::new(None);

/// How long a process waits for its first look at the themes: a start without the person's theme is worse than a late one.
const THEMES_START_LIMIT: Duration = Duration::from_secs(if cfg!(test) { 60 } else { 10 });

/// The theme files that are being read, and whether a reader gave up on each.
static THEME_READS: Mutex<BTreeMap<String, bool>> = Mutex::new(BTreeMap::new());

static LATE_THEMES: std::sync::LazyLock<(async_channel::Sender<()>, async_channel::Receiver<()>)> = std::sync::LazyLock::new(|| async_channel::bounded(1));

/// Says when a theme file has answered that `read_theme_files` gave up on: read them again then.
pub fn late_themes() -> async_channel::Receiver<()> {
    LATE_THEMES.1.clone()
}

/// Reads the folder of themes; blocking, for at most `limit`. Each file has a thread of its own, since one can be a link
/// to a place that never answers. Such a file keeps its last known text, and is not read again until that read ends.
pub fn read_theme_files(limit: Duration) -> ThemeFiles {
    let entries = std::fs::read_dir(crate::mods::app_dir().join("themes")).into_iter().flatten().flatten();
    let names: Vec<String> = entries.filter_map(|e| Some(e.file_name().to_str()?.strip_suffix(".json")?.to_owned())).collect();
    let reads = || THEME_READS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let (answer, answers) = std::sync::mpsc::channel();
    for name in &names {
        if let Some(late) = reads().get_mut(name) {
            *late = true;
            continue;
        }
        reads().insert(name.clone(), false);
        let (name, answer) = (name.clone(), answer.clone());
        std::thread::spawn(move || {
            let text = std::fs::read_to_string(theme_path(&name)).ok();
            let mut reads = THEME_READS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if reads.remove(&name) == Some(true) {
                let _ = LATE_THEMES.0.try_send(());
            } else {
                let _ = answer.send((name, text));
            }
        });
    }
    drop(answer);
    let deadline = Instant::now() + limit;
    let mut read = BTreeMap::new();
    while let Ok((name, text)) = answers.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
        read.insert(name, text);
    }
    for (name, late) in reads().iter_mut() {
        if !std::mem::replace(late, true) {
            tracing::warn!(theme = name, limit_ms = limit.as_millis() as u64, "a theme file does not answer; its last known colors stay");
        }
    }
    // What answered between the last wait and the marks above.
    read.extend(answers.try_iter());
    let known = THEME_FILES.read().unwrap_or_else(std::sync::PoisonError::into_inner).clone().unwrap_or_default();
    names.into_iter().filter_map(|name| read.remove(&name).unwrap_or_else(|| known.get(&name).cloned()).map(|text| (name, text))).collect()
}

/// Makes `files` the themes there are; true when that changed.
pub fn publish_theme_files(files: ThemeFiles) -> bool {
    let mut published = THEME_FILES.write().unwrap_or_else(std::sync::PoisonError::into_inner);
    if published.as_deref() == Some(&files) {
        return false;
    }
    *published = Some(std::sync::Arc::new(files));
    true
}

/// The published theme files. A process without a window (`ktrlr check`) reads them on its first call.
pub fn theme_files() -> std::sync::Arc<ThemeFiles> {
    if let Some(files) = THEME_FILES.read().unwrap_or_else(std::sync::PoisonError::into_inner).clone() {
        return files;
    }
    let files = read_theme_files(THEMES_START_LIMIT);
    THEME_FILES.write().unwrap_or_else(std::sync::PoisonError::into_inner).get_or_insert_with(|| files.into()).clone()
}

/// Reads `name`'s file when it is not known yet: an agent may use a theme it has just written, before the file event.
pub fn learn_theme(name: &str) {
    if name.contains(['/', '\\']) || preset(name).is_some() || theme_files().contains_key(name) {
        return;
    }
    if let Ok(text) = std::fs::read_to_string(theme_path(name)) {
        let mut published = THEME_FILES.write().unwrap_or_else(std::sync::PoisonError::into_inner);
        std::sync::Arc::make_mut(published.get_or_insert_default()).insert(name.to_owned(), text);
    }
}

fn install_theme(path: &std::path::Path, name: &str, text: &str) {
    let shipped_before = |text: &str| PREVIOUS_THEMES.iter().any(|(n, s)| *n == name && *s == text);
    if !path.exists() || std::fs::read_to_string(path).ok().as_deref().is_some_and(shipped_before) {
        let _ = crate::persist::write_atomic(path, text.as_bytes());
    }
}

/// A theme by name: a preset, or `themes/<name>.json`.
fn palette(name: &str) -> Result<(Palette, BTreeMap<String, String>), String> {
    if let Some(p) = preset(name) {
        let overrides = p.colors.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        return Ok((p.clone(), overrides));
    }
    let files = theme_files();
    let text = files.get(name).ok_or_else(|| format!("theme {name:?} is not one of {} and there is no themes/{name}.json", PRESETS.join(", ")))?;
    parse_theme_file(name, text)
}

fn parse_theme_file(name: &str, text: &str) -> Result<(Palette, BTreeMap<String, String>), String> {
    let f: ThemeFile = serde_json::from_str(text).map_err(|e| format!("themes/{name}.json: {e}"))?;
    let c = |k: &str, v: &str| {
        let h = v.trim().trim_start_matches('#');
        (h.len() == 6).then(|| u32::from_str_radix(h, 16).ok()).flatten().ok_or(format!("themes/{name}.json: {k} {v:?} is not #rrggbb"))
    };
    let background = c("background", &f.background)?;
    let base = if is_light(background) { &PAPER } else { &GRAPHITE };
    let mut ansi = base.ansi;
    for (i, v) in f.ansi.iter().flatten().enumerate() {
        ansi[i] = c(&format!("ansi[{i}]"), v)?;
    }
    let selection = f.selection.as_deref().map(|v| c("selection", v)).transpose()?.unwrap_or(base.selection);
    let borrowed_ansi = f.ansi.is_none();
    for (k, v) in &f.colors {
        if parse_hex(v).is_none() {
            return Err(format!("themes/{name}.json: colors.{k}: {v:?} is not #rrggbb or #rrggbbaa"));
        }
    }
    let cursor = f.cursor.as_deref().map(|v| c("cursor", v)).transpose()?;
    let status = if borrowed_ansi { base.status } else { None };
    let p = Palette { background, foreground: c("foreground", &f.foreground)?, selection, cursor, ansi, status, colors: &[], borrowed_ansi };
    Ok((p, f.colors))
}

#[test]
fn three_colors_make_a_theme_that_holds_the_contrast_floors() {
    for (background, foreground, accent) in
        [("#282a36", "#f8f8f2", "#ff79c6"), ("#000000", "#ffffff", "#00aaff"), ("#3b4252", "#eceff4", "#88c0d0"), ("#fdf6e3", "#586e75", "#268bd2"), ("#e8e8f0", "#222233", "#7a45c8")]
    {
        let text = serde_json::json!({"background": background, "foreground": foreground, "colors": {"accent": accent}}).to_string();
        let (p, o) = parse_theme_file("mine", &text).unwrap();
        let t = resolve(&p, &o);
        assert_eq!((t["background"].as_str(), t["terminal_foreground"].as_str(), t["accent"].as_str()), (background, foreground, accent));
        for (token, least) in [("foreground", 4.5), ("muted", 4.5), ("danger", 4.5), ("dim", 3.0), ("blocked", 3.0), ("working", 3.0), ("warning", 3.0), ("info", 3.0), ("focus", 3.0)] {
            let got = least_contrast(&t, parse_hex(&t[token]).unwrap()).unwrap();
            assert!(got >= least, "{background}: {token} {} has {got:.2}:1", t[token]);
        }
        assert!(contrast(parse_hex(&t["primary_foreground"]).unwrap(), parse_hex(accent).unwrap()) >= TEXT_CONTRAST, "{background}: the label of a button");
        assert_eq!(row_tint_problems(background, &t), Vec::<String>::new());
        assert!(apart(&t["blocked"], &t["danger"]) >= 8.0, "{background}: needs you {} and Delete {}", t["blocked"], t["danger"]);
    }
}

#[test]
fn a_theme_with_its_own_terminal_colors_keeps_them_and_a_set_color_is_never_lifted() {
    let own = r##"{"background": "#282a36", "foreground": "#f8f8f2", "colors": {"accent": "#ff79c6", "dim": "#30323e"}}"##;
    let (p, o) = parse_theme_file("mine", own).unwrap();
    assert_eq!(resolve(&p, &o)["dim"], "#30323e");
    let faint = serde_json::json!({"background": "#282a36", "foreground": "#f8f8f2", "ansi": vec!["#303240"; 16]}).to_string();
    let (p, o) = parse_theme_file("mine", &faint).unwrap();
    let t = resolve(&p, &o);
    assert_eq!((t["blocked"].as_str(), t["danger"].as_str()), ("#303240", "#303240"));
    assert_eq!(t["selection"], hex(GRAPHITE.selection), "selection is optional by itself");
    assert!(parse_theme_file("mine", r##"{"background": "#282a36", "foreground": "#f8f8f2", "ansi": ["#000000"]}"##).is_err(), "a short ansi list is a mistake, not a choice");
}

#[test]
fn shipped_theme_upgrades_preserve_personal_edits() {
    let root = crate::test_scratch("theme-upgrades");
    for (name, previous) in PREVIOUS_THEMES {
        let path = root.join(format!("{name}.json"));
        let current = THEMES.iter().find(|(n, _)| n == name).unwrap().1;
        install_theme(&path, name, current);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), current);
        std::fs::write(&path, previous).unwrap();
        install_theme(&path, name, current);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), current);
        let edited = previous.replacen("\"selection\": \"#", "\"selection\": \"#abcdef\", \"was\": \"#", 1);
        assert_ne!(edited, *previous);
        std::fs::write(&path, &edited).unwrap();
        install_theme(&path, name, current);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), edited);
        std::fs::remove_file(&path).unwrap();
    }
}

#[test]
fn shipped_theme_files() {
    let folder = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("defaults/themes");
    let mut found = std::collections::BTreeSet::new();
    for entry in std::fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().and_then(|s| s.to_str()) != Some("json") {
            continue;
        }
        let name = path.file_stem().unwrap().to_str().unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        parse_theme_file(name, &text).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(THEMES.iter().find(|(n, _)| *n == name).unwrap().1, text);
        found.insert(name.to_owned());
    }
    assert_eq!(found, THEMES.iter().map(|(n, _)| n.to_string()).collect());
}

/// Whether `name` is a theme that can be shown.
pub fn theme_exists(name: &str) -> bool {
    palette(name).is_ok()
}

/// Whether a theme is light (by its background), for picking its half of a pair.
pub fn theme_is_light(name: &str) -> bool {
    palette(name).map(|(p, _)| is_light(p.background)).unwrap_or(false)
}

fn luma(c: u32) -> f32 {
    let ch = |s: u32| ((c >> s) & 255) as f32 / 255.0;
    0.2126 * ch(16) + 0.7152 * ch(8) + 0.0722 * ch(0)
}

fn is_light(c: u32) -> bool {
    luma(c) > 0.5
}

/// Every theme that can be shown, presets first, each with its colors
/// (the settings screen draws them as swatches).
pub fn themes() -> Vec<(String, Theme)> {
    let files = theme_files();
    let files = files.keys().filter(|n| !PRESETS.contains(&n.as_str())).cloned();
    PRESETS.iter().map(|n| n.to_string()).chain(files).filter_map(|n| palette(&n).ok().map(|(p, o)| (n, resolve(&p, &o)))).collect()
}

fn hex(c: u32) -> String {
    format!("#{c:06x}")
}

/// `#rrggbb` or `#rrggbbaa` as the colour and its alpha from 0 to 1.
fn rgba(value: &str) -> Option<(u32, f32)> {
    let digits = value.trim_start_matches('#');
    let rgb = u32::from_str_radix(digits.get(..6)?, 16).ok()?;
    let alpha = match digits.get(6..8) {
        Some(a) => u8::from_str_radix(a, 16).ok()? as f32 / 255.0,
        None => 1.0,
    };
    Some((rgb, alpha))
}

/// How far a group's neutral tile steps from the sidebar's well to the ink, on a dark well and on a light one: a light
/// well needs the longer step for the same contrast, and on a dark one the longer step would dim the letter.
const GROUP_TILE_STEP: (f32, f32) = (0.18, 0.28);

/// Body text in a rendered document (`prose`): how far from `surface` toward `foreground`, so
/// bold in full `foreground` reads apart from it (t-qf1g2929, option B4). Hayden was unsure a
/// darker body reads well: tune it here. 1.0 makes the body `foreground` again, and with it bold
/// stands apart by weight alone (option B1, the fallback). `muted`, which he found too dim for a
/// body (t-vf5y9tm0), is 0.6.
pub const PROSE_INK: f32 = 0.86;

fn mix(a: u32, b: u32, t: f32) -> u32 {
    [16, 8, 0].iter().fold(0, |acc, s| {
        let (x, y) = (((a >> s) & 255) as f32, ((b >> s) & 255) as f32);
        acc | (((x * (1.0 - t) + y * t).round() as u32) << s)
    })
}

/// Every color the app and mods use, resolved. Values are `#rrggbb` or `#rrggbbaa`.
pub type Theme = BTreeMap<String, String>;

/// The panel colors around a palette. `chrome` (sidebars, bars) and
/// `canvas` (behind cards) step away from the terminal's background:
/// darker on a dark theme, toward warm grey on a light one.
fn resolve(p: &Palette, overrides: &BTreeMap<String, String>) -> Theme {
    let bg = p.background;
    let light = is_light(bg);
    let fg = if light { 0x1b1b1e } else { 0xeeeeef };
    let [working, blocked] = p.status.unwrap_or([p.ansi[3], p.ansi[1]]);
    let (popover, raised, hover, selected, border, input, canvas, chrome) = if light {
        let warm = 0xe8e8e2;
        (hex(bg), hex(mix(bg, 0, 0.035)), "#0000000c".into(), "#00000012".into(), "#00000017".into(), "#00000026".into(), mix(bg, warm, 0.2), mix(bg, warm, 0.6))
    } else {
        (hex(mix(bg, 0xffffff, 0.06)), hex(mix(bg, 0xffffff, 0.09)), "#ffffff0e".into(), "#ffffff17".into(), "#ffffff18".into(), "#ffffff24".into(), mix(bg, 0, 0.16), mix(bg, 0, 0.32))
    };
    let mut t: Theme = [
        ("background", hex(bg)),
        ("terminal_foreground", hex(p.foreground)),
        ("foreground", hex(fg)),
        ("surface", hex(bg)),
        ("canvas", hex(canvas)),
        ("chrome", hex(chrome)),
        ("popover", popover.clone()),
        // Hovered rows: a surface step barely off the well, whichever way the theme leans.
        ("row_step", if light { "#00000012".into() } else { "#ffffff12".into() }),
        ("raised", raised),
        ("hover", hover),
        ("selected", selected),
        ("border", border),
        ("input", input),
        ("muted", hex(mix(bg, fg, if light { 0.66 } else { 0.6 }))),
        ("dim", hex(mix(bg, fg, if light { 0.56 } else { 0.38 }))),
        ("accent", hex(p.ansi[4])),
        ("accent_foreground", hex(bg)),
        ("solid", hex(fg)),
        ("solid_foreground", hex(if light { 0xffffff } else { mix(bg, 0, 0.28) })),
        ("ring", hex(mix(bg, fg, 0.7))),
        ("selection", hex(p.selection)),
        ("cursor", hex(p.cursor.unwrap_or(p.foreground))),
        ("working", hex(working)),
        ("blocked", hex(blocked)),
        ("idle", hex(mix(bg, fg, 0.38))),
        ("unknown", hex(mix(bg, fg, 0.38))),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_owned(), v))
    .collect();
    for (i, c) in p.ansi.iter().enumerate() {
        t.insert(format!("ansi{i}"), hex(*c));
    }
    for (k, v) in overrides {
        t.insert(k.clone(), v.clone());
    }
    if p.borrowed_ansi {
        lift_borrowed_colors(&mut t, overrides);
    }
    // `ring` was the only name of the border at rest, so a theme that sets it keeps its look.
    if !t.contains_key("field_border")
        && let Some(ring) = overrides.get("ring")
    {
        t.insert("field_border".into(), ring.clone());
    }
    add_component_tokens(&mut t);
    t
}

/// Brings the text and status colors that a theme did not pick up to the contrast floors on its own page. Only for a theme
/// without `ansi`: in one that has it, the colors are the author's, and a change would alter themes people already use.
fn lift_borrowed_colors(t: &mut Theme, set: &BTreeMap<String, String>) {
    for (token, from, least) in [
        ("muted", "muted", TEXT_CONTRAST),
        ("dim", "dim", EDGE_CONTRAST),
        ("working", "working", EDGE_CONTRAST),
        ("blocked", "blocked", EDGE_CONTRAST),
        ("danger", "ansi1", TEXT_CONTRAST),
        ("warning", "ansi3", EDGE_CONTRAST),
        ("info", "ansi4", EDGE_CONTRAST),
    ] {
        if !set.contains_key(token)
            && let Some(color) = toward_ink(t, from, least)
        {
            t.insert(token.to_owned(), color);
        }
    }
}

/// A theme's colors with the person's over them. Their `ring` is the border at rest also over a theme that sets `field_border`,
/// and `done` follows their `accent` also over a theme that sets `done`.
fn with_own_colors(mut theme: BTreeMap<String, String>, own: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    if own.contains_key("ring") {
        theme.remove("field_border");
    }
    if own.contains_key("accent") {
        theme.remove("done");
    }
    theme.extend(own.clone());
    theme
}

/// The least contrast of text on what it sits on (WCAG AA).
const TEXT_CONTRAST: f32 = 4.5;
/// The least contrast of a control's edge (WCAG 1.4.11).
const EDGE_CONTRAST: f32 = 3.0;
/// The least contrast of the focus ring: a step over `EDGE_CONTRAST`, so focus is the strongest edge of a form.
const FOCUS_CONTRAST: f32 = 3.5;

/// The WCAG contrast of two opaque colors, 1 to 21.
fn contrast(a: gpui::Hsla, b: gpui::Hsla) -> f32 {
    let rgb = |color: gpui::Hsla| {
        let c = color.to_rgb();
        let byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
        crate::vt::Rgb(byte(c.r), byte(c.g), byte(c.b))
    };
    crate::vt::contrast(rgb(a), rgb(b))
}

/// How `color` reads on the theme's page or on its popover, whichever is worse.
fn least_contrast(t: &Theme, color: gpui::Hsla) -> Option<f32> {
    let on = |page: &str| t.get(page).and_then(|v| parse_hex(v)).map(|page| contrast(page.blend(color), page));
    Some(on("surface")?.min(on("popover")?))
}

/// The first color on the way from `from` to the theme's `foreground` with `least` contrast on its page and its popover.
fn toward_ink(t: &Theme, from: &str, least: f32) -> Option<String> {
    let rgb = |key: &str| t.get(key).and_then(|v| rgba(v)).map(|(rgb, _)| rgb);
    toward(t, rgb(from)?, rgb("foreground")?, least)
}

/// The first color on the way from `from` to `end` with `least` contrast on the theme's page and its popover.
fn toward(t: &Theme, from: u32, end: u32, least: f32) -> Option<String> {
    (0..=100).map(|step| hex(mix(from, end, step as f32 / 100.0))).find(|v| parse_hex(v).and_then(|c| least_contrast(t, c)).is_some_and(|c| c >= least))
}

/// A selected row's tint of `focus` and the keyboard cursor's, on a dark theme and on a light one (Hayden, t-whim4h90). A light page
/// needs more of the colour for the same step.
const ROW_SELECTED: (f32, f32) = (0.17, 0.27);
/// The least contrast of a status mark on a selected row. Where the full tint takes a mark under it, the tint gets weaker, down to
/// `ROW_SELECTED_LEAST` of its strength, and the theme keeps its own colour.
const ROW_MARK_CONTRAST: f32 = 2.5;
/// A weaker tint is hard to tell from the hover fill.
const ROW_SELECTED_LEAST: f32 = 0.8;
const ROW_MARKS: [&str; 14] = ["accent_text", "done", "blocked", "working", "danger", "warning", "info", "ci_pass", "ci_fail", "ci_pending", "git_added", "git_modified", "git_removed", "git_renamed"];
const ROW_PAGES: [&str; 4] = ["section_body", "surface", "chrome", "popover"];
/// On a dark theme a stronger cursor is as light as the hover fill, and with a pale `focus` the two look the same.
const ROW_CURSOR: (f32, f32) = (0.06, 0.12);
/// A light theme's row tint starts from `focus` made lighter, until it has at most this contrast with white. `focus` is dark there to
/// show as a thin ring: a tint of dark amber reads brown, not yellow, and takes contrast from the row's text.
const ROW_TINT_CONTRAST: f32 = 2.1;

/// The strongest alpha, from `full` down, at which `tint` leaves every status mark readable. A theme whose marks are too faint for
/// any of them keeps `full`.
fn row_tint_alpha(t: &Theme, tint: gpui::Hsla, full: f32) -> u8 {
    let byte = |alpha: f32| (alpha * 255.0).round() as u8;
    let colors = |names: &[&str]| names.iter().filter_map(|name| parse_hex(t.get(*name)?)).collect::<Vec<_>>();
    let (marks, pages) = (colors(&ROW_MARKS), colors(&ROW_PAGES));
    let Some(surface) = t.get("surface").and_then(|v| parse_hex(v)) else { return byte(full) };
    let reads = |alpha: u8| {
        let tint = tint.alpha(f32::from(alpha) / 255.0);
        pages.iter().all(|page| {
            let row = surface.blend(*page).blend(tint);
            marks.iter().all(|mark| contrast(row.blend(*mark), row) >= ROW_MARK_CONTRAST)
        })
    };
    (byte(full * ROW_SELECTED_LEAST)..=byte(full)).rev().find(|alpha| reads(*alpha)).unwrap_or(byte(full))
}

/// The shared components' colors, each from a final base color unless the
/// theme sets it, so every theme (and every user theme) gets them, and a view
/// or a mod names the role instead of picking a base color of its own.
fn add_component_tokens(t: &mut Theme) {
    // The label on a primary is `accent_foreground` where that reads on the fill, else near-black or white: a theme or a
    // person who sets only `accent` or `primary` still gets a label they can read.
    if !t.contains_key("primary_foreground")
        && let Some(fill) = t.get("primary").or_else(|| t.get("accent")).and_then(|v| parse_hex(v))
        && let Some(ink) = t.get("accent_foreground").and_then(|v| parse_hex(v))
        && let Some(page) = t.get("surface").and_then(|v| parse_hex(v))
        // A theme may give `#rrggbbaa`, and then the label sits on the mix with the page.
        && let fill = page.blend(fill)
        && contrast(ink, fill) < TEXT_CONTRAST
    {
        t.insert("primary_foreground".into(), crate::ui::button::hex_of(crate::ui::button::ink_on(fill)));
    }
    if !t.contains_key("field_border")
        // A page whose text is fainter than that has no stronger ink to give.
        && let Some(edge) = toward_ink(t, "surface", EDGE_CONTRAST).or_else(|| t.get("foreground").cloned())
    {
        t.insert("field_border".into(), edge);
    }
    if !t.contains_key("focus")
        && let Some(accent) = t.get("accent").cloned()
    {
        let reads = parse_hex(&accent).and_then(|a| least_contrast(t, a)).is_some_and(|c| c >= FOCUS_CONTRAST);
        let ring = if reads { None } else { toward_ink(t, "accent", FOCUS_CONTRAST) };
        t.insert("focus".into(), ring.unwrap_or(accent));
    }
    // Hive Light's amber is a fill and a dot; as a word it has 2:1.
    if !t.contains_key("accent_text")
        && let Some((accent, _)) = t.get("accent").and_then(|v| rgba(v))
        && let Some((page, _)) = t.get("surface").and_then(|v| rgba(v))
        // Toward white or black, not the theme's ink: Solarized's ink is gray, and its blue went gray with it.
        && let Some(words) = toward(t, accent, if is_light(page) { 0 } else { 0xffffff }, TEXT_CONTRAST).or_else(|| t.get("foreground").cloned())
    {
        t.insert("accent_text".into(), words);
    }
    tokens::follow(t, "primary_foreground", "accent_foreground");
    tokens::fill_followers(t);
    // A sidebar section's header band is lighter than its well, as in Hive (Hayden). The candidates are the bars'
    // own surface and the page (the popover surface in a light theme), from the final colors so a theme's own
    // chrome and surface carry through; the lighter one is the band. Hive's presets already order them, but a
    // derived theme's chrome steps darker than its page, so taking chrome as the band would invert the well.
    let rgb = |key: &str| t.get(key).and_then(|v| u32::from_str_radix(v.trim_start_matches('#').get(..6)?, 16).ok());
    let light = rgb("background").is_some_and(is_light);
    let page = if light { "popover" } else { "surface" };
    if let (Some(chrome), Some(well)) = (rgb("chrome"), rgb(page)) {
        let (band, well) = if luma(chrome) >= luma(well) { ("chrome", page) } else { (page, "chrome") };
        for (token, from) in [("section_header", band), ("section_body", well)] {
            if !t.contains_key(token)
                && let Some(value) = t.get(from).cloned()
            {
                t.insert(token.to_owned(), value);
            }
        }
    }
    // A group's neutral letter tile in the Sessions and Chats trees (t-5wkczafk): the sidebar's well a step toward the ink
    // (`GROUP_TILE_STEP`), so it stands off the well in every theme (`chip` vanished on light ones) and still reads as no
    // colour. Its letter is the ink.
    let shade = |key: &str, t: &Theme| t.get(key).and_then(|v| u32::from_str_radix(v.trim_start_matches('#').get(..6)?, 16).ok());
    if let (Some(well), Some(ink)) = (shade("section_body", t), shade("foreground", t)) {
        let tile = mix(well, ink, if is_light(well) { GROUP_TILE_STEP.1 } else { GROUP_TILE_STEP.0 });
        for (token, value) in [("group_tile", tile), ("group_tile_foreground", ink)] {
            if !t.contains_key(token) {
                t.insert(token.to_owned(), hex(value));
            }
        }
    }
    // A diff's added and removed rows, its hunk lines, search matches and the marks of a Drive document's comments: a tint of the change colors on the page, so code on them
    // keeps its syntax colors in every theme. Inline code's chip is the ink at 12% on the page, as GitHub's is: `code`
    // (`raised`) sat one step off the page and vanished on dark themes. A tree's indent guides (`guide`) are half of `dim`: `border` vanishes on the sidebar's
    // well, and full `dim` competes with the labels. A focused pane's border (`pane_focus`) is the accent at 55%: full accent
    // read too loud around a split (Hayden, t-ysgrrmqp).
    let rgb = |key: &str| t.get(key).and_then(|v| u32::from_str_radix(v.trim_start_matches('#').get(..6)?, 16).ok());
    let tints: Vec<(&str, u32)> = [
        ("diff_added_bg", "git_added", 0.16),
        ("diff_removed_bg", "git_removed", 0.16),
        ("diff_hunk", "info", 0.10),
        ("search_match", "accent", 0.35),
        ("search_match_current", "accent", 0.60),
        ("comment_mark", "info", 0.30),
        ("comment_mark_active", "info", 0.55),
        ("guide", "dim", 0.5),
        ("inline_code", "foreground", 0.12),
        ("prose", "foreground", PROSE_INK),
        ("pane_focus", "accent", 0.55),
        ("chart_grid", "dim", 0.22),
        ("chart_crosshair", "dim", 0.7),
        ("chart_selection", "foreground", 0.14),
        ("chart_threshold", "foreground", 0.55),
    ]
    .into_iter()
    .filter(|(token, ..)| !t.contains_key(*token))
    .filter_map(|(token, from, amount)| Some((token, mix(rgb("surface")?, rgb(from)?, amount))))
    .collect();
    // Inline code in a document: ink of its own, a third of the way to the accent, so a code word
    // reads apart from the `muted` prose around it even where its chip is faint.
    let inline_ink = rgb("foreground").zip(rgb("accent")).map(|(ink, accent)| hex(mix(ink, accent, 0.35)));
    for (token, value) in tints {
        t.insert(token.to_owned(), hex(value));
    }
    if let Some(ink) = inline_ink.filter(|_| !t.contains_key("inline_code_foreground")) {
        t.insert("inline_code_foreground".into(), ink);
    }
    // Translucent, so a tree's guides and connectors show through and one token serves every surface a list sits on.
    if let (Some(mut tint), Some(page)) = (t.get("focus").and_then(|v| parse_hex(v)), shade("surface", t)) {
        // Not the terminal's `background`: win98 has a dark terminal in light panels.
        let light = is_light(page);
        if light {
            while contrast(tint, gpui::white()) > ROW_TINT_CONTRAST {
                tint.l += 0.01;
            }
        }
        let strength = |(on_dark, on_light): (f32, f32)| if light { on_light } else { on_dark };
        let selected = row_tint_alpha(t, tint, strength(ROW_SELECTED));
        let cursor = (strength(ROW_CURSOR) * 255.0).round() as u8;
        for (token, alpha) in [("row_selected", selected), ("row_cursor", cursor)] {
            if !t.contains_key(token) {
                t.insert(token.to_owned(), format!("{}{alpha:02x}", crate::ui::button::hex_of(tint)));
            }
        }
    }
    if let (Some(surface), Some(well)) = (t.get("surface").and_then(|v| parse_hex(v)), t.get("section_body").and_then(|v| parse_hex(v))) {
        for (token, fill) in [("row_step_solid", "row_step"), ("row_selected_solid", "row_selected"), ("row_cursor_solid", "row_cursor")] {
            if !t.contains_key(token)
                && let Some(fill) = t.get(fill).and_then(|v| parse_hex(v))
            {
                t.insert(token.to_owned(), crate::ui::button::hex_of(surface.blend(well).blend(fill)));
            }
        }
    }
    let popover_hover = t.get("popover").and_then(|p| rgba(p)).zip(t.get("hover").and_then(|h| rgba(h))).map(|((popover, _), (hover, alpha))| hex(mix(popover, hover, alpha)));
    if let Some(value) = popover_hover.filter(|_| !t.contains_key("popover_hover")) {
        t.insert("popover_hover".into(), value);
    }
    if !t.contains_key("badge_foreground")
        && let Some(badge) = t.get("badge").and_then(|b| u32::from_str_radix(b.trim_start_matches('#').get(..6)?, 16).ok())
    {
        t.insert("badge_foreground".into(), hex(if is_light(badge) { 0x121212 } else { 0xffffff }));
    }
    // The colours a session, repo or workspace can wear (a session's Color row, the group marks). They are not the
    // theme's ansiN: a theme has six of those and picks them for a terminal. Each is at least 3:1 against its
    // theme's well, so a 10 px square still reads (t-f8twf973, `.hive/design-docs/sessions-hierarchy-d-2026-12-07.html`).
    for (token, on_dark, on_light) in SWATCHES {
        if !t.contains_key(*token) {
            t.insert((*token).to_owned(), (if light { on_light } else { on_dark }).to_string());
        }
    }
    // A chart's series colours, by position in its fence (`markdown::chart`). Fixed per scheme like the swatches, so a
    // series keeps its colour in every theme. The order is the dataviz reference palette's, validated for colour-vision
    // differences between neighbours; reorder it only after running that validator again.
    for (token, on_dark, on_light) in CHART_SERIES {
        if !t.contains_key(*token) {
            t.insert((*token).to_owned(), (if light { on_light } else { on_dark }).to_string());
        }
    }
    // What dims the page under a dialog or a slide-over, and a popover's drop shadow: black at a strength the
    // background needs. A light page shows a shadow at a fraction of the strength a dark one needs.
    for (token, on_light, on_dark) in [("scrim", "#00000026", "#00000073"), ("shadow", "#0000002e", "#00000080")] {
        if !t.contains_key(token) {
            t.insert(token.to_owned(), (if light { on_light } else { on_dark }).to_owned());
        }
    }
}

/// `(token, on a dark theme, on a light theme)`, in the order a Color row shows them.
pub const SWATCHES: &[(&str, &str, &str)] = &[
    ("swatch_red", "#f87171", "#dc2626"),
    ("swatch_orange", "#fb923c", "#ea580c"),
    ("swatch_yellow", "#facc15", "#a16207"),
    ("swatch_lime", "#a3e635", "#4d7c0f"),
    ("swatch_green", "#4ade80", "#16a34a"),
    ("swatch_teal", "#2dd4bf", "#0d9488"),
    ("swatch_cyan", "#22d3ee", "#0891b2"),
    ("swatch_sky", "#38bdf8", "#0284c7"),
    ("swatch_blue", "#60a5fa", "#2563eb"),
    ("swatch_indigo", "#818cf8", "#4f46e5"),
    ("swatch_violet", "#a78bfa", "#7c3aed"),
    ("swatch_magenta", "#e879f9", "#c026d3"),
    ("swatch_pink", "#f472b6", "#db2777"),
    ("swatch_slate", "#94a3b8", "#64748b"),
];

/// `(token, on a dark theme, on a light theme)`, in the order a chart's series wear them.
pub const CHART_SERIES: &[(&str, &str, &str)] = &[
    ("chart_1", "#338ced", "#257de0"),
    ("chart_2", "#e76624", "#f47230"),
    ("chart_3", "#00a888", "#00b894"),
    ("chart_4", "#d28e05", "#f2a600"),
    ("chart_5", "#e24d8b", "#ee7fac"),
    ("chart_6", "#0aac23", "#008a17"),
    ("chart_7", "#9887ef", "#6a4ce2"),
    ("chart_8", "#eb6263", "#ec4647"),
];

/// The theme token every drag affordance uses: a resizable edge under the
/// pointer or being dragged, a pane's grip, a dragged tab, a drop target.
pub const DRAG: &str = "drag";

/// A week before a session's row shows its age (hc-x77sq70s; Hive's default was 5).
pub const SESSION_AGE_DAYS: u32 = 7;

/// settings.json: preferences used where a layout leaves its look unset.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Person {
    /// How big the whole app is drawn (1 = as designed). The zoom keys change it.
    pub zoom: f32,
    pub sounds: Sounds,
    pub notifications: crate::sessions::notify::Notifications,
    /// Whole days since a session was created before its Code row shows an age badge; 0 shows none.
    pub session_age_days: u32,
    /// The herdr-core to use, when it isn't where Ktrlr looks (core_bin.rs).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub core: Option<String>,
    /// Windows only: the WSL distribution that runs "This computer" (wsl.rs).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wsl: Option<String>,
    /// Fonts for layouts that don't set their own.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub font: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub font_size: Option<f32>,
    /// The terminals' text weight, 100 to 900.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub font_weight: Option<u16>,
    /// The terminals' bold text weight, 100 to 900.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub font_weight_bold: Option<u16>,
    /// Enable programming ligatures in terminal fonts.
    pub font_ligatures: bool,
    /// Reorder right-to-left text in terminal panes.
    pub terminal_rtl: bool,
    /// Cell height multiplier, 0.8..2.
    pub terminal_line_height: f32,
    /// Cell width multiplier, 0.8..2.
    pub terminal_cell_width: f32,
    /// Wheel and trackpad scroll multiplier, 0.1..5.
    pub terminal_scroll_speed: f32,
    /// The panels' font (their sizes follow zoom).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ui_font: Option<String>,
    /// Allow terminal programs (including remote ones) to copy text locally.
    #[serde(skip_serializing_if = "is_true")]
    pub clipboard_write: bool,
    /// Copy a mouse selection to the clipboard when the button is released.
    #[serde(skip_serializing_if = "is_true")]
    pub copy_on_select: bool,
    /// Ask before a paste that would run lines or send keys in a program without bracketed paste.
    #[serde(skip_serializing_if = "is_true")]
    pub paste_protection: bool,
    /// Ask to update the machines `machine.list` marks outdated (the machine-update dialog).
    #[serde(skip_serializing_if = "is_true")]
    pub machine_update_prompt: bool,
    /// Which release channel the app updates from (`update.rs`).
    #[serde(skip_serializing_if = "AppUpdates::is_unset")]
    pub updates: AppUpdates,
    /// A draggable scroll position thumb at a terminal pane's right edge.
    #[serde(skip_serializing_if = "is_true")]
    pub pane_scrollbars: bool,
    /// Minimum terminal text contrast ratio; 1 leaves program colors unchanged.
    pub minimum_contrast: f32,
    /// macOS Option sends Alt shortcuts, or follows the keyboard layout.
    #[serde(skip_serializing_if = "OptionAsAlt::is_auto")]
    pub option_as_alt: OptionAsAlt,
    /// Light or dark: the system's, or one always.
    #[serde(skip_serializing_if = "Appearance::is_system")]
    pub appearance: Appearance,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub theme: Option<crate::layout::ThemeChoice>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub colors: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "serde_json::Value::is_null")]
    pub layouts: serde_json::Value,
    /// Where `file.edit` opens a file: a terminal editor in a pane, or a GUI editor.
    #[serde(skip_serializing_if = "crate::editor::Editor::is_terminal")]
    pub editor: crate::editor::Editor,
    /// How a terminal editor takes the line: by its name, `+line file` or `file:line`.
    #[serde(skip_serializing_if = "crate::editor::EditorLine::is_auto")]
    pub editor_line: crate::editor::EditorLine,
    /// Popup launchers by id: each is the command `launcher.<id>`.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub launchers: BTreeMap<String, crate::launchers::Launcher>,
    /// Saved views by page kind (views.rs).
    #[serde(skip_serializing_if = "crate::views::Views::is_empty")]
    pub views: crate::views::Views,
    /// The Drive reader's text size, line spacing and width.
    #[serde(skip_serializing_if = "Drive::is_default")]
    pub drive: Drive,
    /// The Markdown text size of each view other than the Drive reader.
    #[serde(skip_serializing_if = "MarkdownSizes::is_default")]
    pub markdown: MarkdownSizes,
    /// The conversation view's column width.
    #[serde(skip_serializing_if = "Conversation::is_default")]
    pub conversation: Conversation,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Drive {
    pub reader: Reader,
}

impl Drive {
    fn is_default(&self) -> bool {
        *self == Drive::default()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Reader {
    /// Body text in points, 10..24.
    pub text_size: f32,
    /// Line height as a multiple of the text size, 1..2.4.
    pub line_spacing: f32,
    /// The space under a paragraph, list or code block as a multiple of the text size, 0..2.
    pub paragraph_spacing: f32,
    /// The widest a line of text gets, in points, 400..1600.
    pub width: f32,
}

// From .hive/research/2026-12-06-drive-reader-typography.md: 15 is the smallest size every prose
// reference agrees on, 1.6 keeps a 24 px pitch, and 680 holds about 85-90 Geist characters a line.
impl Default for Reader {
    fn default() -> Self {
        Reader { text_size: 15.0, line_spacing: 1.6, paragraph_spacing: 0.75, width: 680.0 }
    }
}

impl Reader {
    fn problem(&self) -> Option<String> {
        let checks =
            [("text_size", self.text_size, 10.0, 24.0), ("line_spacing", self.line_spacing, 1.0, 2.4), ("paragraph_spacing", self.paragraph_spacing, 0.0, 2.0), ("width", self.width, 400.0, 1600.0)];
        checks.into_iter().find(|(_, v, lo, hi)| !(lo..=hi).contains(&v)).map(|(k, v, lo, hi)| format!("drive.reader.{k} {v} is outside {lo}..{hi}"))
    }
}

/// Body text in points for the Markdown each view renders, 10..24. The Drive reader's is
/// `drive.reader.text_size`; the other reader settings (spacing, width) are shared.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MarkdownSizes {
    pub inbox: f32,
    pub memories: f32,
    pub conversation: f32,
    pub tasks: f32,
}

// Hayden (t-hr7r9s4i): feeds and memories read smaller than a Drive document. Tasks keeps the
// field size its description and comments always had.
impl Default for MarkdownSizes {
    fn default() -> Self {
        MarkdownSizes { inbox: 13.0, memories: 13.0, conversation: 14.0, tasks: 13.0 }
    }
}

impl MarkdownSizes {
    fn is_default(&self) -> bool {
        *self == MarkdownSizes::default()
    }

    fn problem(&self) -> Option<String> {
        let sizes = [("inbox", self.inbox), ("memories", self.memories), ("conversation", self.conversation), ("tasks", self.tasks)];
        sizes.into_iter().find(|(_, v)| !(10.0..=24.0).contains(v)).map(|(k, v)| format!("markdown.{k} {v} is outside 10..24"))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Conversation {
    /// The widest the conversation's column gets, in points, 400..1600.
    pub width: f32,
}

// About T3 Code's 46rem lane at the app's zoom (v2 design, Target layout > Lane).
impl Default for Conversation {
    fn default() -> Self {
        Conversation { width: 760.0 }
    }
}

impl Conversation {
    fn is_default(&self) -> bool {
        *self == Conversation::default()
    }

    fn problem(&self) -> Option<String> {
        (!(400.0..=1600.0).contains(&self.width)).then(|| format!("conversation.width {} is outside 400..1600", self.width))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Appearance {
    #[default]
    System,
    Light,
    Dark,
}

impl Appearance {
    fn is_system(&self) -> bool {
        *self == Appearance::System
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OptionAsAlt {
    #[default]
    Auto,
    Off,
    On,
    Left,
    Right,
}

impl OptionAsAlt {
    fn is_auto(&self) -> bool {
        *self == Self::Auto
    }
}

/// settings.json `updates`: the release channel, and whether an installed release sends its daily
/// active count (`daily_count.rs`). An unset channel means the start has not chosen one yet:
/// `update::settle_channel` writes it on an installed release's first start.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AppUpdates {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub channel: Option<UpdateChannel>,
    /// Unset means on (t-c8v1udtj: opt-out).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub daily_count: Option<bool>,
}

impl AppUpdates {
    fn is_unset(&self) -> bool {
        self.channel.is_none() && self.daily_count.is_none()
    }

    pub fn daily_count(&self) -> bool {
        self.daily_count.unwrap_or(true)
    }
}

/// A release channel (t-nularfv5): `dev` gets every release, `stable` the ones Hayden promotes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UpdateChannel {
    #[default]
    Stable,
    Dev,
}

impl UpdateChannel {
    pub fn as_str(self) -> &'static str {
        match self {
            UpdateChannel::Stable => "stable",
            UpdateChannel::Dev => "dev",
        }
    }
}

/// Writes `updates.channel` into settings.json and leaves every other key as it is.
pub fn write_update_channel(channel: UpdateChannel) -> std::io::Result<()> {
    edit_person_file(&path(), |previous| {
        let mut raw: serde_json::Map<String, serde_json::Value> = serde_json::from_str(previous.unwrap_or("{}"))?;
        let updates = raw.entry("updates").or_insert_with(|| serde_json::json!({}));
        if !updates.is_object() {
            *updates = serde_json::json!({});
        }
        updates["channel"] = serde_json::Value::from(channel.as_str());
        Ok(Some(serde_json::to_string_pretty(&raw)? + "\n"))
    })
}

fn is_true(b: &bool) -> bool {
    *b
}

impl Default for Person {
    fn default() -> Self {
        Person {
            zoom: 1.0,
            sounds: Sounds::default(),
            notifications: Default::default(),
            session_age_days: SESSION_AGE_DAYS,
            core: None,
            wsl: None,
            font: None,
            font_size: None,
            font_weight: None,
            font_weight_bold: None,
            font_ligatures: false,
            terminal_rtl: false,
            terminal_line_height: 1.0,
            terminal_cell_width: 1.0,
            terminal_scroll_speed: 1.0,
            ui_font: None,
            clipboard_write: true,
            copy_on_select: true,
            paste_protection: true,
            machine_update_prompt: true,
            updates: AppUpdates::default(),
            pane_scrollbars: true,
            minimum_contrast: 1.0,
            option_as_alt: OptionAsAlt::Auto,
            editor: crate::editor::Editor::Terminal,
            editor_line: crate::editor::EditorLine::Auto,
            appearance: Appearance::System,
            theme: None,
            colors: BTreeMap::new(),
            layouts: serde_json::Value::Null,
            launchers: BTreeMap::new(),
            views: crate::views::Views::default(),
            drive: Drive::default(),
            markdown: MarkdownSizes::default(),
            conversation: Conversation::default(),
        }
    }
}

/// What the app runs with: the shown layout's look over the defaults, at
/// the person's zoom. Everything reads this one value.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub font_family: String,
    pub font_size: f32,
    /// The terminals' text weight.
    pub font_weight: u16,
    /// The terminals' bold text weight.
    pub font_weight_bold: u16,
    pub font_ligatures: bool,
    pub terminal_rtl: bool,
    /// Cell height multiplier, 0.8..2.
    pub terminal_line_height: f32,
    /// Cell width multiplier, 0.8..2.
    pub terminal_cell_width: f32,
    /// Wheel and trackpad scroll multiplier, 0.1..5.
    pub terminal_scroll_speed: f32,
    /// settings.json `session_age_days`.
    pub session_age_days: u32,
    pub ui_font_family: String,
    pub ui_font_size: f32,
    /// How big the whole app is drawn (1 = as designed). The zoom keys change it.
    pub zoom: f32,
    /// The theme showing: a preset or a file in themes/.
    pub theme: String,
    /// The layout's theme for each appearance (the same one twice when it names one).
    pub theme_light: String,
    pub theme_dark: String,
    /// Whether the window is dark now (the person's `appearance`, else the system's).
    pub dark: bool,
    /// Any theme color by name (see `theme()` in ktrlr.d.ts), `#rrggbb` or `#rrggbbaa`.
    pub colors: BTreeMap<String, String>,
    /// The ones of `colors` that the shown layout sets, to say where a color comes from.
    #[serde(skip)]
    pub layout_colors: BTreeMap<String, String>,
    /// A draggable scroll position thumb at a terminal pane's right edge.
    pub pane_scrollbars: bool,
    /// Space between a terminal's edge and its text, in px: [x, y].
    pub terminal_padding: [f32; 2],
    /// 0..1: below 1, what's behind a terminal shows through.
    pub terminal_opacity: f32,
    pub clipboard_write: bool,
    pub copy_on_select: bool,
    pub paste_protection: bool,
    pub machine_update_prompt: bool,
    pub minimum_contrast: f32,
    pub option_as_alt: OptionAsAlt,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wsl: Option<String>,
    pub sounds: Sounds,
    pub notifications: crate::sessions::notify::Notifications,
}

/// The notification sound. `enabled` false is None. `file` is the chosen sound, relative to
/// the app home (`sound.set` copies it into `sounds/`); without one, Ktrlr's bundled
/// sounds play.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Sounds {
    pub enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
}

impl Default for Sounds {
    fn default() -> Self {
        Sounds { enabled: true, file: None }
    }
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            font_family: DEFAULT_FONT.into(),
            font_size: 14.0,
            font_weight: 500,
            font_weight_bold: 700,
            font_ligatures: false,
            terminal_rtl: false,
            terminal_line_height: 1.0,
            terminal_cell_width: 1.0,
            terminal_scroll_speed: 1.0,
            session_age_days: SESSION_AGE_DAYS,
            ui_font_family: DEFAULT_UI_FONT.into(),
            ui_font_size: 13.0,
            zoom: 1.0,
            theme: DEFAULT_DARK.into(),
            theme_light: DEFAULT_LIGHT.into(),
            theme_dark: DEFAULT_DARK.into(),
            dark: true,
            colors: BTreeMap::new(),
            layout_colors: BTreeMap::new(),
            pane_scrollbars: true,
            terminal_padding: [10.0, 6.0],
            terminal_opacity: 1.0,
            clipboard_write: true,
            copy_on_select: true,
            paste_protection: true,
            machine_update_prompt: true,
            minimum_contrast: 1.0,
            option_as_alt: OptionAsAlt::Auto,
            wsl: crate::wsl::active().map(str::to_owned),
            sounds: Sounds::default(),
            notifications: Default::default(),
        }
    }
}

impl Settings {
    pub fn compose(person: &Person, look: &crate::layout::Look, system_dark: bool) -> Settings {
        let d = Settings::default();
        let mut colors = person.colors.clone();
        let layout_colors = look.colors.clone().unwrap_or_default();
        colors.extend(layout_colors.clone());
        let dark = match person.appearance {
            Appearance::System => system_dark,
            Appearance::Light => false,
            Appearance::Dark => true,
        };
        let (theme_light, theme_dark) = match look.theme.as_ref().or(person.theme.as_ref()) {
            Some(c) => (c.pick(false).to_owned(), c.pick(true).to_owned()),
            None => (DEFAULT_LIGHT.to_owned(), DEFAULT_DARK.to_owned()),
        };
        Settings {
            // The layout's own, else the person's, else Ktrlr's.
            font_family: look.font.clone().or(person.font.clone()).unwrap_or(d.font_family),
            font_size: look.font_size.or(person.font_size).unwrap_or(d.font_size),
            font_weight: look.font_weight.or(person.font_weight).unwrap_or(d.font_weight),
            font_weight_bold: look.font_weight_bold.or(person.font_weight_bold).unwrap_or(d.font_weight_bold),
            font_ligatures: person.font_ligatures,
            terminal_rtl: person.terminal_rtl,
            terminal_line_height: look.terminal_line_height.unwrap_or(person.terminal_line_height).clamp(0.8, 2.0),
            terminal_cell_width: look.terminal_cell_width.unwrap_or(person.terminal_cell_width).clamp(0.8, 2.0),
            terminal_scroll_speed: look.terminal_scroll_speed.unwrap_or(person.terminal_scroll_speed).clamp(0.1, 5.0),
            session_age_days: person.session_age_days,
            ui_font_family: look.ui_font.clone().or(person.ui_font.clone()).unwrap_or(d.ui_font_family),
            ui_font_size: d.ui_font_size,
            zoom: person.zoom,
            theme: if dark { theme_dark.clone() } else { theme_light.clone() },
            theme_light,
            theme_dark,
            dark,
            colors,
            layout_colors,
            pane_scrollbars: person.pane_scrollbars,
            terminal_padding: look.terminal_padding.unwrap_or(d.terminal_padding),
            terminal_opacity: look.terminal_opacity.unwrap_or(1.0).clamp(0.0, 1.0),
            sounds: person.sounds.clone(),
            notifications: person.notifications.clone(),
            clipboard_write: person.clipboard_write,
            copy_on_select: person.copy_on_select,
            paste_protection: person.paste_protection,
            machine_update_prompt: person.machine_update_prompt,
            minimum_contrast: person.minimum_contrast,
            option_as_alt: person.option_as_alt,
            wsl: d.wsl,
        }
    }
}

pub fn parse_hex(s: &str) -> Option<Hsla> {
    let h = s.trim().trim_start_matches('#');
    let v = u32::from_str_radix(h, 16).ok()?;
    let (rgb, a) = match h.len() {
        6 => (v, 255),
        8 => (v >> 8, v & 255),
        _ => return None,
    };
    Some(Rgba { r: ((rgb >> 16) & 255) as f32 / 255.0, g: ((rgb >> 8) & 255) as f32 / 255.0, b: (rgb & 255) as f32 / 255.0, a: a as f32 / 255.0 }.into())
}

pub fn rgb(s: &str) -> Rgb {
    let h = s.trim().trim_start_matches('#');
    let v = u32::from_str_radix(&h[..h.len().min(6)], 16).unwrap_or(0xff00ff);
    Rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

impl Settings {
    /// Problems an agent should hear about before the file is applied.
    pub fn problems(&self) -> Vec<String> {
        let mut out = Vec::new();
        for name in [&self.theme_light, &self.theme_dark] {
            if let Err(e) = palette(name) {
                out.push(e);
            }
        }
        out.dedup();
        for (k, v) in &self.colors {
            if parse_hex(v).is_none() {
                out.push(format!("colors.{k}: {v:?} is not #rrggbb or #rrggbbaa"));
            }
        }
        if !(1.0..=21.0).contains(&self.minimum_contrast) {
            out.push(format!("minimum_contrast {} is outside 1..21", self.minimum_contrast));
        }
        for (key, weight) in [("font_weight", self.font_weight), ("font_weight_bold", self.font_weight_bold)] {
            if !(100..=900).contains(&weight) {
                out.push(format!("{key} {weight} is outside 100..900"));
            }
        }
        if !(6.0..=72.0).contains(&self.font_size) {
            out.push(format!("font_size {} is outside 6..72", self.font_size));
        }
        out
    }
}

pub fn path() -> std::path::PathBuf {
    crate::mods::app_dir().join("settings.json")
}

fn default_theme() -> Theme {
    let (p, overrides) = palette(DEFAULT_DARK).expect("the default theme is a preset");
    resolve(&p, &overrides)
}

/// t-5wkczafk: a group's neutral tile stands clearly off the sidebar's well in every theme, light ones included, and
/// its letter stands off the tile.
#[test]
fn every_theme_draws_the_neutral_group_tile_clear_of_the_sidebar() {
    let rgb = |t: &Theme, k: &str| u32::from_str_radix(t[k].trim_start_matches('#').get(..6).unwrap(), 16).unwrap();
    let ratio = |a: u32, b: u32| {
        let (hi, lo) = if luma(a) > luma(b) { (luma(a), luma(b)) } else { (luma(b), luma(a)) };
        (hi + 0.05) / (lo + 0.05)
    };
    let shipped = THEMES.iter().map(|(name, text)| (name.to_string(), parse_theme_file(name, text).unwrap()));
    let presets = PRESETS.iter().map(|name| (name.to_string(), palette(name).unwrap()));
    for (name, (p, o)) in presets.chain(shipped) {
        let t = resolve(&p, &o);
        let (tile, well) = (rgb(&t, "group_tile"), rgb(&t, "section_body"));
        assert!(ratio(tile, well) >= 1.25, "{name}: tile {} on well {} is {:.2}:1", t["group_tile"], t["section_body"], ratio(tile, well));
        assert!(ratio(rgb(&t, "group_tile_foreground"), tile) >= 3.0, "{name}: the tile's letter is too faint");
    }
}

/// t-eg19j57e: every theme draws a sidebar section's header band lighter than its well, as Hive does; a
/// derived theme's chrome is darker than its page, so the band can't simply be chrome.
#[test]
fn every_theme_draws_the_section_band_lighter_than_its_well() {
    let rgb = |t: &Theme, k: &str| u32::from_str_radix(t[k].trim_start_matches('#').get(..6).unwrap(), 16).unwrap();
    let shipped = THEMES.iter().map(|(name, text)| (name.to_string(), parse_theme_file(name, text).unwrap()));
    let presets = PRESETS.iter().map(|name| (name.to_string(), palette(name).unwrap()));
    for (name, (p, o)) in presets.chain(shipped) {
        let t = resolve(&p, &o);
        assert!(luma(rgb(&t, "section_header")) > luma(rgb(&t, "section_body")), "{name}: band {} is not lighter than well {}", t["section_header"], t["section_body"]);
    }
    let hive = resolve(&HIVE, &palette("hive").unwrap().1);
    assert_eq!((hive["section_header"].as_str(), hive["section_body"].as_str()), ("#161922", "#111318"), "Hive keeps its own pair");
    let (p, o) = palette("hive-light").unwrap();
    let light = resolve(&p, &o);
    assert_eq!((light["section_header"].as_str(), light["section_body"].as_str()), ("#f6f8fa", "#eceff4"));
}

/// t-fycp7ivl: a switch's knob stands apart from its track, on and off, in every theme.
#[test]
fn every_theme_draws_a_switch_knob_apart_from_its_track() {
    use crate::ui::switch::{knob_token, track_token};
    let shipped = THEMES.iter().map(|(name, text)| (name.to_string(), parse_theme_file(name, text).unwrap()));
    let presets = PRESETS.iter().map(|name| (name.to_string(), palette(name).unwrap()));
    for (name, (p, o)) in presets.chain(shipped) {
        let t = resolve(&p, &o);
        for on in [true, false] {
            let (track, knob) = (&t[track_token(on)], &t[knob_token(on)]);
            assert_ne!(track, knob, "{name}: the knob vanishes into its track (on: {on})");
        }
    }
}

/// t-aoxmeqhk: the question card has the page's fill and only thin lines, on `surface` in a view and on `popover` over a terminal. The
/// lines between its answers (a `foreground` fill tint) and an answer's empty mark (`dim`) must show there in every theme.
#[test]
fn every_theme_shows_the_question_cards_lines_and_marks() {
    use crate::ui::tokens::Tint;
    let luminance = |c: Hsla| {
        let c = c.to_rgb();
        let ch = |v: f32| if v <= 0.03928 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) };
        0.2126 * ch(c.r) + 0.7152 * ch(c.g) + 0.0722 * ch(c.b)
    };
    let over = |base: Hsla, ink: Hsla, alpha: f32| {
        let (b, i) = (base.to_rgb(), ink.to_rgb());
        let mix = |x: f32, y: f32| x * (1.0 - alpha) + y * alpha;
        Hsla::from(Rgba { r: mix(b.r, i.r), g: mix(b.g, i.g), b: mix(b.b, i.b), a: 1.0 })
    };
    let contrast = |a: Hsla, b: Hsla| {
        let (a, b) = (luminance(a), luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    };
    let shipped = THEMES.iter().map(|(name, text)| (name.to_string(), parse_theme_file(name, text).unwrap()));
    let presets = PRESETS.iter().map(|name| (name.to_string(), palette(name).unwrap()));
    let mut faint = Vec::new();
    for (name, (p, o)) in presets.chain(shipped) {
        let t = resolve(&p, &o);
        let color = |token: &str| parse_hex(&t[token]).unwrap();
        for fill in ["surface", "popover"] {
            let base = color(fill);
            let line = over(base, color("foreground"), Tint::Fill.alpha());
            for (what, ink, least) in [("a line", line, 1.15), ("an empty mark", color("dim"), 2.0)] {
                let ratio = contrast(base, ink);
                if ratio < least {
                    faint.push(format!("{name}: {what} is {ratio:.2}:1 on {fill}"));
                }
            }
        }
    }
    assert!(faint.is_empty(), "{faint:#?}");
}

/// t-t349z6ep: the conversation's message marks at rest (`guide`, the current one partway to `dim`) can be found on the page in
/// every theme, and the current one can be told from the others but stays under `dim`.
#[test]
fn every_theme_shows_the_resting_message_marks_faintly() {
    use gpui::Interpolate as _;
    let shipped = THEMES.iter().map(|(name, text)| (name.to_string(), parse_theme_file(name, text).unwrap()));
    let presets = PRESETS.iter().map(|name| (name.to_string(), palette(name).unwrap()));
    let luminance = |c: Hsla| {
        let c = c.to_rgb();
        let ch = |v: f32| if v <= 0.03928 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) };
        0.2126 * ch(c.r) + 0.7152 * ch(c.g) + 0.0722 * ch(c.b)
    };
    for (name, (p, o)) in presets.chain(shipped) {
        let t = resolve(&p, &o);
        let token = |name: &str| parse_hex(&t[name]).unwrap();
        let on_page = |color: Hsla| {
            let (a, b) = (luminance(color), luminance(token("surface")));
            (a.max(b) + 0.05) / (a.min(b) + 0.05)
        };
        let current = Rgba::interpolate(token("guide").into(), token("dim").into(), crate::conversation_view::tracker::CURRENT_AT_REST);
        let (mark, current, dim) = (on_page(token("guide")), on_page(current.into()), on_page(token("dim")));
        assert!(mark >= 1.2, "{name}: a resting mark is {mark:.2}:1 on the page");
        assert!(current >= mark * 1.08, "{name}: the current mark is {current:.2}:1 and the others {mark:.2}:1");
        assert!(current <= dim * 0.92, "{name}: the current mark is {current:.2}:1 and dim {dim:.2}:1");
    }
}

/// t-jkvjh7ls: a menu's or the palette's keyboard row (`selected`) is a neutral step in every preset, never the amber
/// accent mixed over the background, which read as brown on dark and peach on light. It also stays apart from `hover`.
#[test]
fn every_preset_draws_its_selected_row_neutral_and_apart_from_hover() {
    for name in PRESETS {
        let (p, o) = palette(name).unwrap();
        let t = resolve(&p, &o);
        let selected = t["selected"].trim_start_matches('#');
        let [r, g, b] = [0, 2, 4].map(|i| u8::from_str_radix(&selected[i..i + 2], 16).unwrap() as i32);
        let chroma = r.max(g).max(b) - r.min(g).min(b);
        let warm = r >= g && g >= b;
        assert!(!(warm && chroma > 6), "{name}: selected {selected} is a warm tint");
        assert_ne!(t["selected"], t["hover"], "{name}: the keyboard row looks like the hovered one");
    }
}

/// t-xrwyv1on: code takes every scope's colour from the theme, so each syntax token resolves in every theme and
/// the words a reader scans for (keywords, strings, comments, names) do not share one colour.
#[test]
fn every_theme_colours_each_syntax_scope() {
    use crate::markdown::highlight::SYNTAX_TOKENS;
    let shipped = THEMES.iter().map(|(name, text)| (name.to_string(), parse_theme_file(name, text).unwrap()));
    let presets = PRESETS.iter().map(|name| (name.to_string(), palette(name).unwrap()));
    for (name, (p, o)) in presets.chain(shipped) {
        let t = resolve(&p, &o);
        for (_, token) in SYNTAX_TOKENS {
            assert!(t.contains_key(*token), "{name} has no {token}");
        }
        let apart = ["syntax_keyword", "syntax_string", "syntax_comment", "syntax_function"].map(|token| &t[token]);
        let distinct: std::collections::HashSet<_> = apart.iter().collect();
        assert_eq!(distinct.len(), apart.len(), "{name}: keyword, string, comment and function share a colour");
    }
}

/// t-236kfx4d, t-0yufe6ml: every shipped theme stays readable. Text and muted text read on the page, selected text on
/// the selection, and every syntax scope on each fill code is drawn on (the page, a code block, a diff's empty half).
/// win98 is left out: it is the win98 layout's own retro look, with no code colours of its own.
#[test]
fn every_shipped_theme_reads_on_its_own_surfaces() {
    use crate::markdown::highlight::SYNTAX_TOKENS;
    let rgb = |v: &str| u32::from_str_radix(v.trim_start_matches('#').get(..6).unwrap(), 16).unwrap();
    let lum = |c: u32| {
        let ch = |s: u32| {
            let v = ((c >> s) & 255) as f32 / 255.0;
            if v <= 0.03928 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * ch(16) + 0.7152 * ch(8) + 0.0722 * ch(0)
    };
    let contrast = |a: u32, b: u32| {
        let (a, b) = (lum(a), lum(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    };
    let shipped = THEMES.iter().filter(|(name, _)| *name != "win98").map(|(name, text)| (name.to_string(), parse_theme_file(name, text).unwrap()));
    let presets = ["hive", "hive-light"].map(|name| (name.to_string(), palette(name).unwrap()));
    for (name, (p, o)) in presets.into_iter().chain(shipped) {
        let t = resolve(&p, &o);
        let mut pairs = vec![
            ("foreground", "surface", 4.5),
            ("terminal_foreground", "background", 4.5),
            ("code_foreground", "code", 4.5),
            ("muted", "surface", 3.0),
            ("foreground", "selection", 3.0),
            ("terminal_foreground", "selection", 3.0),
        ];
        for page in ["surface", "code", "raised"] {
            for (scope, token) in SYNTAX_TOKENS {
                // Comments are meant to recede, so they get the lower bar of large or incidental text.
                pairs.push((token, page, if *scope == "comment" { 2.5 } else { 3.0 }));
            }
        }
        for (ink, page, least) in pairs {
            let ratio = contrast(rgb(&t[ink]), rgb(&t[page]));
            assert!(ratio >= least, "{name}: {ink} {} on {page} {} reads at {ratio:.2}:1, under {least}:1", t[ink], t[page]);
        }
    }
}

/// t-f8twf973: every theme offers the 14 swatches, each its own colour, darker on a light page.
#[test]
fn every_theme_has_fourteen_distinct_swatches() {
    let shipped = THEMES.iter().map(|(name, text)| (name.to_string(), parse_theme_file(name, text).unwrap()));
    let presets = PRESETS.iter().map(|name| (name.to_string(), palette(name).unwrap()));
    for (name, (p, o)) in presets.chain(shipped) {
        let t = resolve(&p, &o);
        let light = t.get("background").and_then(|v| u32::from_str_radix(v.trim_start_matches('#').get(..6)?, 16).ok()).is_some_and(is_light);
        let mut seen = std::collections::HashSet::new();
        for (token, on_dark, on_light) in SWATCHES {
            let value = t.get(*token).unwrap_or_else(|| panic!("{name} has no {token}"));
            assert_eq!(value, if light { on_light } else { on_dark }, "{name}: {token}");
            assert!(seen.insert(value.clone()), "{name}: {token} repeats a colour");
        }
    }
}

/// A chart's eight series colours, its grid, crosshair and selection exist in every theme, and no two series share a colour.
#[test]
fn every_theme_has_the_chart_tokens() {
    let shipped = THEMES.iter().map(|(name, text)| (name.to_string(), parse_theme_file(name, text).unwrap()));
    let presets = PRESETS.iter().map(|name| (name.to_string(), palette(name).unwrap()));
    for (name, (p, o)) in presets.chain(shipped) {
        let t = resolve(&p, &o);
        let mut seen = std::collections::HashSet::new();
        for (token, ..) in CHART_SERIES {
            let value = t.get(*token).unwrap_or_else(|| panic!("{name} has no {token}"));
            assert!(seen.insert(value.clone()), "{name}: {token} repeats a colour");
        }
        for token in ["chart_grid", "chart_crosshair", "chart_selection", "chart_threshold"] {
            assert!(t.get(token).and_then(|v| parse_hex(v)).is_some(), "{name} has no {token}");
        }
    }
}

/// The sidebar mod's Color row (PALETTE in spaces.js) offers the swatches in SWATCHES's order.
#[test]
fn the_color_row_offers_the_swatches_in_order() {
    let js = include_str!("../defaults/mods/sidebar/spaces.js");
    let palette = &js[js.find("export const PALETTE = [").expect("spaces.js has PALETTE")..];
    let palette = &palette[..palette.find("];").unwrap()];
    let tokens: Vec<&str> = palette.split('"').filter(|part| part.starts_with("swatch_")).collect();
    assert_eq!(tokens, SWATCHES.iter().map(|(token, ..)| *token).collect::<Vec<_>>());
}

/// t-ysgrrmqp: a focused pane's border is a softer accent, apart from the plain border, in every theme.
#[test]
fn every_theme_draws_a_softer_pane_focus_than_its_accent() {
    let shipped = THEMES.iter().map(|(name, text)| (name.to_string(), parse_theme_file(name, text).unwrap()));
    let presets = PRESETS.iter().map(|name| (name.to_string(), palette(name).unwrap()));
    for (name, (p, o)) in presets.chain(shipped) {
        let t = resolve(&p, &o);
        let focus = t.get("pane_focus").and_then(|v| parse_hex(v)).unwrap_or_else(|| panic!("{name} has no pane_focus"));
        assert_ne!(Some(focus), t.get("accent").and_then(|v| parse_hex(v)), "{name}: pane_focus is the full accent");
        assert_ne!(Some(focus), t.get("surface").and_then(|v| parse_hex(v)), "{name}: pane_focus vanishes into the page");
    }
}

/// t-y1358amf: an ordinary control never wears the color of a blocked agent, and its label reads.
#[test]
fn every_theme_draws_primaries_and_focus_apart_from_blocked_with_a_readable_label() {
    let shipped = THEMES.iter().map(|(name, text)| (name.to_string(), parse_theme_file(name, text).unwrap()));
    let presets = PRESETS.iter().map(|name| (name.to_string(), palette(name).unwrap()));
    for (name, (p, o)) in presets.chain(shipped) {
        let t = resolve(&p, &o);
        let mut other = o.clone();
        other.insert("blocked".into(), "#ff00ff".into());
        let other = resolve(&p, &other);
        for token in ["primary", "primary_foreground", "focus"] {
            assert_eq!(t[token], other[token], "{name}: {token} is taken from blocked");
        }
        let hex = |token: &str| parse_hex(&t[token]).unwrap();
        let label = contrast(hex("primary_foreground"), hex("primary"));
        assert!(label >= TEXT_CONTRAST, "{name}: the label {} on {} is {label:.2}:1", t["primary_foreground"], t["primary"]);
    }
}

/// How far apart two colors look: their distance in OKLab, times 100. Under about 8, two marks that are not side by side look the same.
#[cfg(test)]
fn apart(a: &str, b: &str) -> f32 {
    let lab = |value: &str| {
        let (rgb, _) = rgba(value).unwrap();
        let [r, g, b] = [16, 8, 0].map(|s| {
            let v = ((rgb >> s) & 255) as f32 / 255.0;
            if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
        });
        let l = (0.412_221_46 * r + 0.536_332_55 * g + 0.051_445_995 * b).cbrt();
        let m = (0.211_903_5 * r + 0.680_699_5 * g + 0.107_396_96 * b).cbrt();
        let s = (0.088_302_46 * r + 0.281_718_85 * g + 0.629_978_7 * b).cbrt();
        [0.210_454_26 * l + 0.793_617_8 * m - 0.004_072_047 * s, 1.977_998_5 * l - 2.428_592_2 * m + 0.450_593_7 * s, 0.025_904_037 * l + 0.782_771_77 * m - 0.808_675_77 * s]
    };
    let (a, b) = (lab(a), lab(b));
    100.0 * a.iter().zip(b).map(|(x, y)| (x - y).powi(2)).sum::<f32>().sqrt()
}

/// An agent that needs you, an ordinary control and Delete are three things, so they are three colors (t-ybmusves).
#[test]
fn every_theme_draws_needs_you_apart_from_the_accent_and_from_danger() {
    let shipped = THEMES.iter().map(|(name, text)| (name.to_string(), parse_theme_file(name, text).unwrap()));
    let presets = PRESETS.iter().map(|name| (name.to_string(), palette(name).unwrap()));
    for (name, (p, o)) in presets.chain(shipped) {
        let t = resolve(&p, &o);
        for other in ["accent", "danger"] {
            let distance = apart(&t["blocked"], &t[other]);
            assert!(distance >= 8.0, "{name}: blocked {} is {distance:.1} from {other} {}", t["blocked"], t[other]);
        }
    }
}

/// What the theme guide promises for every shipped theme (t-ybmusves): 4.5:1 for words on the page, and 3:1 for the quietest words
/// and for marks, also on a menu and in a sidebar section.
#[test]
fn every_theme_holds_the_contrast_floors() {
    let shipped = THEMES.iter().map(|(name, text)| (name.to_string(), parse_theme_file(name, text).unwrap()));
    let presets = PRESETS.iter().map(|name| (name.to_string(), palette(name).unwrap()));
    let mut short = Vec::new();
    for (name, (p, o)) in presets.chain(shipped) {
        let t = resolve(&p, &o);
        let mut hold = |token: &str, page: &str, least: f32| {
            let ground = parse_hex(&t["surface"]).unwrap().blend(parse_hex(&t[page]).unwrap());
            let ratio = contrast(ground.blend(parse_hex(&t[token]).unwrap()), ground);
            if ratio < least {
                short.push(format!("{name}: {token} {} on {page} has {ratio:.2}:1, under {least}:1", t[token]));
            }
        };
        for token in ["foreground", "muted", "danger", "accent_text"] {
            hold(token, "surface", TEXT_CONTRAST);
        }
        hold("accent_text", "popover", TEXT_CONTRAST);
        for token in ["foreground", "muted", "blocked", "done", "accent_text"] {
            hold(token, "pane_bar", EDGE_CONTRAST);
        }
        for token in ["foreground", "muted", "danger", "dim", "accent", "done", "blocked", "working", "warning", "info"] {
            // Hive Light's amber is part of its look: a fill or a dot, with `accent_text` for words and `focus` for rings.
            if name == "hive-light" && token == "accent" {
                continue;
            }
            for page in ["surface", "popover", "section_body"] {
                hold(token, page, EDGE_CONTRAST);
            }
        }
        // An accent chip: the word on a tint of the accent.
        let page = parse_hex(&t["surface"]).unwrap();
        let chip = page.blend(parse_hex(&t["accent"]).unwrap().opacity(crate::ui::tokens::Tint::Fill.alpha()));
        let ratio = contrast(parse_hex(&t["accent_text"]).unwrap(), chip);
        if ratio < EDGE_CONTRAST {
            short.push(format!("{name}: accent_text on an accent chip has {ratio:.2}:1"));
        }
    }
    assert!(short.is_empty(), "{}", short.join("\n"));
}

/// What is wrong with a theme's row tints (t-whim4h90): on a selected row words, status marks and a tree's lines stay readable, and
/// nobody can take the selection, the keyboard's row, the hover and a plain row for each other.
#[cfg(test)]
fn row_tint_problems(name: &str, t: &Theme) -> Vec<String> {
    let distance = |a: Hsla, b: Hsla| {
        let (a, b) = (a.to_rgb(), b.to_rgb());
        ((a.r - b.r).powi(2) + (a.g - b.g).powi(2) + (a.b - b.b).powi(2)).sqrt() * 255.0
    };
    let color = |token: &str| parse_hex(&t[token]).unwrap();
    let mut wrong = Vec::new();
    for page in ROW_PAGES {
        let ground = color("surface").blend(color(page));
        let on = |token: &str| ground.blend(color(token));
        let (selected, cursor, hover) = (on("row_selected"), on("row_cursor"), on("row_step"));
        for (what, a, b, least) in [
            ("selected and plain", selected, ground, 17.0),
            ("selected and hover", selected, hover, 8.0),
            ("selected and cursor", selected, cursor, 9.0),
            ("cursor and hover", cursor, hover, 9.0),
            ("cursor and plain", cursor, ground, 7.0),
        ] {
            let d = distance(a, b);
            if d < least {
                wrong.push(format!("{name} on {page}: {what} are {d:.1} apart, under {least}"));
            }
        }
        // Solarized and Tokyo Night Day have about 4.5:1 for their text at rest, so there the tint may take only a little of it.
        let at_rest = contrast(ground.blend(color("foreground")), ground);
        let words = [("foreground", TEXT_CONTRAST.min(at_rest * 0.75)), ("muted", 3.2), ("dim", 2.1), ("guide", 1.07)];
        for (token, least) in words.into_iter().chain(ROW_MARKS.map(|mark| (mark, 2.5))) {
            let ratio = contrast(selected.blend(color(token)), selected);
            if ratio < least {
                wrong.push(format!("{name} on {page}: {token} has {ratio:.2}:1 on a selected row, under {least}:1"));
            }
        }
    }
    wrong
}

#[test]
fn every_theme_draws_a_selected_row_apart_from_the_cursor_and_hover() {
    let shipped = THEMES.iter().map(|(name, text)| (name.to_string(), parse_theme_file(name, text).unwrap()));
    let presets = PRESETS.iter().map(|name| (name.to_string(), palette(name).unwrap()));
    let wrong: Vec<String> = presets.chain(shipped).flat_map(|(name, (p, o))| row_tint_problems(&name, &resolve(&p, &o))).collect();
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// t-whim4h90: a selected line of a diff stays readable, its plain text and every syntax colour, on an unchanged, an added and a
/// removed line. A colour that is fainter than its floor before the tint keeps most of what it has.
#[test]
fn every_theme_keeps_code_readable_on_a_selected_diff_line() {
    use crate::markdown::highlight::SYNTAX_TOKENS;
    let shipped = THEMES.iter().map(|(name, text)| (name.to_string(), parse_theme_file(name, text).unwrap()));
    let presets = PRESETS.iter().map(|name| (name.to_string(), palette(name).unwrap()));
    let mut wrong = Vec::new();
    for (name, (p, o)) in presets.chain(shipped) {
        let t = resolve(&p, &o);
        let color = |token: &str| parse_hex(&t[token]).unwrap();
        for line in ["surface", "diff_added_bg", "diff_removed_bg"] {
            let ground = color("surface").blend(color(line));
            let selected = ground.blend(color("row_selected"));
            for (scope, token) in SYNTAX_TOKENS.iter().copied().chain([("text", "foreground")]) {
                let floor = match scope {
                    "text" => TEXT_CONTRAST,
                    "comment" => 2.5,
                    _ => 3.0,
                };
                let at_rest = contrast(ground.blend(color(token)), ground);
                let ratio = contrast(selected.blend(color(token)), selected);
                if ratio < floor.min(at_rest * 0.65) {
                    wrong.push(format!("{name}: {token} on a selected {line} line has {ratio:.2}:1, {at_rest:.2}:1 at rest"));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// t-whim4h90: the row tints come from the theme's `focus`, whatever its hue, and a theme or a person who sets them wins.
#[test]
fn row_tints_follow_the_focus_unless_a_theme_sets_them() {
    let colors = |pairs: &[(&str, &str)]| pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect::<BTreeMap<_, _>>();
    for base in [&GRAPHITE, &PAPER] {
        for focus in ["#2f6fed", "#2f6fed80", "#c0392b", "#1f9d55"] {
            let t = resolve(base, &colors(&[("focus", focus)]));
            for token in ["row_selected", "row_cursor"] {
                let (tint, from) = (parse_hex(&t[token]).unwrap(), parse_hex(focus).unwrap());
                assert!((tint.h - from.h).abs() < 0.02 && tint.s > 0.3, "{focus}: {token} {} has another hue", t[token]);
            }
        }
        let own = resolve(base, &colors(&[("row_selected", "#11223344"), ("row_cursor", "#55667788")]));
        assert_eq!((own["row_selected"].as_str(), own["row_cursor"].as_str()), ("#11223344", "#55667788"));
        let one = resolve(base, &colors(&[("row_selected", "#11223344")]));
        assert_eq!(one["row_cursor"], resolve(base, &colors(&[]))["row_cursor"], "the other one is still worked out");
    }
}

/// In a form the field with the keyboard has the strongest edge (t-ybmusves). Hive's own quiet edge at rest is part of its look.
#[test]
fn every_theme_draws_the_focus_ring_stronger_than_a_field_at_rest() {
    let shipped = THEMES.iter().map(|(name, text)| (name.to_string(), parse_theme_file(name, text).unwrap()));
    let presets = PRESETS.iter().map(|name| (name.to_string(), palette(name).unwrap()));
    for (name, (p, o)) in presets.chain(shipped) {
        let t = resolve(&p, &o);
        let on_page = |token: &str| ["surface", "popover"].map(|page| contrast(parse_hex(&t[token]).unwrap(), parse_hex(&t[page]).unwrap())).into_iter().fold(f32::MAX, f32::min);
        let (rest, focus) = (on_page("field_border"), on_page("focus"));
        assert!(focus >= FOCUS_CONTRAST, "{name}: the focus ring {} has {focus:.2}:1", t["focus"]);
        assert!(focus > rest * 1.1, "{name}: focus has {focus:.2}:1 and a field at rest {rest:.2}:1");
        assert!(rest >= EDGE_CONTRAST || name.starts_with("hive"), "{name}: a field at rest has {rest:.2}:1");
    }
}

#[test]
fn a_theme_keeps_its_own_ring_and_focus_and_an_accent_that_reads() {
    let colors = |pairs: &[(&str, &str)]| pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect::<BTreeMap<_, _>>();
    assert_eq!(resolve(&GRAPHITE, &colors(&[("ring", "#ffffff")]))["field_border"], "#ffffff");
    assert_eq!(resolve(&GRAPHITE, &colors(&[("ring", "#ffffff"), ("field_border", "#777777")]))["field_border"], "#777777");
    assert_eq!(resolve(&GRAPHITE, &colors(&[("accent", "#22aa55")]))["focus"], "#22aa55");
    assert_eq!(resolve(&GRAPHITE, &colors(&[("accent", "#ffffffcc")]))["focus"], "#ffffffcc");
    assert_eq!(resolve(&GRAPHITE, &colors(&[("focus", "#222222")]))["focus"], "#222222");
    assert_ne!(resolve(&GRAPHITE, &colors(&[("accent", "#222222")]))["focus"], "#222222", "a ring nobody can see");
    let (p, win98) = parse_theme_file("win98", THEMES.iter().find(|(n, _)| *n == "win98").unwrap().1).unwrap();
    let own = |pairs| resolve(&p, &with_own_colors(win98.clone(), &colors(pairs)))["field_border"].clone();
    assert_eq!(own(&[]), win98["field_border"]);
    assert_eq!(own(&[("ring", "#ff00ff")]), "#ff00ff");
    assert!(resolve(&GRAPHITE, &colors(&[("foreground", "#2a2a2a")])).contains_key("field_border"), "faint text still leaves an edge");
}

#[test]
fn done_follows_the_accent_and_pending_is_not_needs_you() {
    let colors = |pairs: &[(&str, &str)]| pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect::<BTreeMap<_, _>>();
    let over = |name: &str, own: &[(&str, &str)]| {
        let (p, theme) = palette(name).unwrap();
        resolve(&p, &with_own_colors(theme, &colors(own)))
    };
    assert_eq!(over("hive", &[])["done"], over("hive", &[])["accent"]);
    assert_eq!(over("hive-light", &[("accent", "#1d4ed8")])["done"], "#1d4ed8", "an own accent colors the mark of a finished agent");
    assert_eq!(over("hive-light", &[("accent", "#1d4ed8"), ("done", "#123456")])["done"], "#123456");
    let t = over("graphite", &[("blocked", "#ff00ff"), ("warning", "#d79921")]);
    assert_eq!((t["ci_pending"].as_str(), t["git_modified"].as_str(), t["badge"].as_str()), ("#d79921", "#d79921", "#ff00ff"));
}

#[test]
fn a_primary_label_reads_on_an_accent_set_alone_and_an_own_one_stays() {
    let colors = |pairs: &[(&str, &str)]| pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect::<BTreeMap<_, _>>();
    let t = resolve(&GRAPHITE, &colors(&[("accent", "#1d4ed8")]));
    assert!(contrast(parse_hex(&t["primary_foreground"]).unwrap(), parse_hex("#1d4ed8").unwrap()) >= TEXT_CONTRAST);
    let t = resolve(&GRAPHITE, &colors(&[("accent", "#1d4ed8"), ("primary_foreground", "#224466")]));
    assert_eq!(t["primary_foreground"], "#224466");
    // A thin white over a dark page draws dark, so its white label stays.
    let t = resolve(&GRAPHITE, &colors(&[("accent", "#ffffff30"), ("accent_foreground", "#ffffff")]));
    assert_eq!(t["primary_foreground"], "#ffffff");
}

/// Every status (crate::status) is drawn in a token every theme has.
#[test]
fn every_theme_has_every_status_token() {
    let shipped = THEMES.iter().map(|(name, text)| (name.to_string(), parse_theme_file(name, text).unwrap()));
    let presets = PRESETS.iter().map(|name| (name.to_string(), palette(name).unwrap()));
    for (name, (p, o)) in presets.chain(shipped) {
        let t = resolve(&p, &o);
        for token in crate::status::tokens() {
            assert!(t.get(token).and_then(|v| parse_hex(v)).is_some(), "{name} has no {token}");
        }
    }
}

/// A diff's row tints sit between the page and the change color in every theme, so they read as a tint and not a fill.
#[test]
fn every_theme_tints_diff_rows_between_the_page_and_the_change_color() {
    let rgb = |t: &Theme, k: &str| u32::from_str_radix(t[k].trim_start_matches('#').get(..6).unwrap(), 16).unwrap();
    let shipped = THEMES.iter().map(|(name, text)| (name.to_string(), parse_theme_file(name, text).unwrap()));
    let presets = PRESETS.iter().map(|name| (name.to_string(), palette(name).unwrap()));
    for (name, (p, o)) in presets.chain(shipped) {
        let t = resolve(&p, &o);
        for (tint, from) in [
            ("diff_added_bg", "git_added"),
            ("diff_removed_bg", "git_removed"),
            ("diff_hunk", "info"),
            ("search_match", "accent"),
            ("search_match_current", "accent"),
            ("comment_mark", "info"),
            ("comment_mark_active", "info"),
        ] {
            let (page, color, row) = (rgb(&t, "surface"), rgb(&t, from), rgb(&t, tint));
            assert!(row != color, "{name}: {tint} is {from} itself");
            let between = [16, 8, 0].iter().all(|s| {
                let (a, b, x) = ((page >> s) & 255, (color >> s) & 255, (row >> s) & 255);
                a.min(b) <= x && x <= a.max(b)
            });
            assert!(between, "{name}: {tint} {} is not between surface {} and {from} {}", t[tint], t["surface"], t[from]);
        }
    }
}

#[test]
fn hive_presets_are_the_default_pair() {
    assert!(!theme_is_light(DEFAULT_DARK));
    assert!(theme_is_light(DEFAULT_LIGHT));
    let dark = default_theme();
    assert_eq!(dark["background"], "#111318");
    assert_eq!(dark["chrome"], "#161922");
    assert_eq!(dark["accent"], "#f5b23f");
    assert_eq!(dark["cursor"], "#e5a33a");
    let (p, o) = palette(DEFAULT_LIGHT).unwrap();
    let light = resolve(&p, &o);
    assert_eq!(light["background"], "#ffffff");
    assert_eq!(light["foreground"], "#121722");
    for name in PRESETS {
        let (p, o) = palette(name).unwrap();
        for (k, v) in &o {
            assert!(parse_hex(v).is_some(), "{name}: {k} {v:?}");
            assert!(resolve(&p, &BTreeMap::new()).contains_key(k), "{name}: {k} is not a theme color");
        }
    }
}

thread_local! {
    static CURRENT: RefCell<(Rc<Settings>, Rc<Theme>)> =
        RefCell::new((Rc::new(Settings::default()), Rc::new(default_theme())));
}

const ZOOM_MIN: f32 = 0.5;
const ZOOM_MAX: f32 = 3.0;

pub fn get() -> Rc<Settings> {
    CURRENT.with(|c| c.borrow().0.clone())
}

/// The resolved theme: every color by name.
pub fn theme() -> Rc<Theme> {
    CURRENT.with(|c| c.borrow().1.clone())
}

thread_local! {
    static COLOR_PROBLEMS: RefCell<Rc<Vec<String>>> = RefCell::default();
}

/// Color names that do nothing, in the theme file in use, settings.json and the shown layout, one line each. They only inform:
/// every other color applies.
pub fn color_problems() -> Rc<Vec<String>> {
    COLOR_PROBLEMS.with(|p| p.borrow().clone())
}

fn note_color_problems(found: Vec<String>) {
    COLOR_PROBLEMS.with(|p| {
        if **p.borrow() == found {
            return;
        }
        for problem in &found {
            tracing::warn!("{problem}");
        }
        *p.borrow_mut() = Rc::new(found);
    });
}

fn find_color_problems(s: &Settings, theme: &BTreeMap<String, String>) -> Vec<String> {
    let of_theme = theme.iter().filter(|(name, value)| !shipped_unused(name, value)).map(|(name, _)| (format!("themes/{}.json", s.theme), name));
    let own = s.colors.keys().map(|name| (if s.layout_colors.contains_key(name) { "the layout" } else { "settings.json" }.to_owned(), name));
    of_theme.chain(own).filter_map(|(place, name)| tokens::problem(name).map(|why| format!("{place}, colors.{name}: {why}"))).collect()
}

/// Whether a shipped theme sets this color although nothing shows it: a person's edited copy must not be blamed for our line.
fn shipped_unused(name: &str, value: &str) -> bool {
    tokens::is_unused(name) && THEMES.iter().chain(PREVIOUS_THEMES).filter_map(|(theme, text)| parse_theme_file(theme, text).ok()).any(|(_, colors)| colors.get(name).is_some_and(|v| v == value))
}

/// `theme.colors`: each token of the shown theme, or the one named, with its color, where that comes from, what it takes when
/// nobody sets it, and where it shows. Reads only.
pub fn describe_colors(name: Option<&str>) -> Result<serde_json::Value, String> {
    let (s, shown) = (get(), theme());
    let read = palette(&s.theme);
    let broken = read.as_ref().err().cloned();
    let (p, colors) = read.unwrap_or_else(|_| (GRAPHITE.clone(), BTreeMap::new()));
    let picks_selection = preset(&s.theme).is_some() || theme_files().get(&s.theme).and_then(|text| serde_json::from_str::<ThemeFile>(text).ok()).is_some_and(|f| f.selection.is_some());
    let set = with_own_colors(colors, &s.colors);
    let source = |name: &str| {
        let by_theme = set.contains_key(name)
            || match name {
                "background" | "terminal_foreground" => true,
                "selection" => picks_selection,
                "cursor" => p.cursor.is_some(),
                "working" | "blocked" => p.status.is_some() && !p.borrowed_ansi,
                _ => name.starts_with("ansi") && !p.borrowed_ansi,
            };
        match name {
            _ if s.layout_colors.contains_key(name) => "layout",
            _ if s.colors.contains_key(name) => "settings.json",
            // Graphite stands in for a theme that cannot be read.
            _ if by_theme && broken.is_none() => "theme",
            _ => "derived",
        }
    };
    let describe = |t: tokens::Token| {
        let follows = match t.source {
            tokens::Source::Follows(from) => from.to_owned(),
            tokens::Source::Derived(words) => words.replace('`', ""),
        };
        serde_json::json!({ "name": t.name, "value": shown.get(t.name), "source": source(t.name), "follows": follows, "shows": t.shows.replace('`', "") })
    };
    if let Some(name) = name {
        let Some(token) = tokens::all().find(|t| t.name == name) else {
            return Err(format!("{name}: {}", tokens::problem(name).unwrap_or_default()));
        };
        let mut found = describe(token);
        found["theme"] = s.theme.clone().into();
        return Ok(found);
    }
    let colors: Vec<serde_json::Value> = tokens::all().map(describe).collect();
    let problems: Vec<String> = broken.iter().cloned().chain(color_problems().iter().cloned()).collect();
    Ok(serde_json::json!({ "theme": s.theme, "colors": colors, "problems": problems }))
}

const MISSING_COLOR: Hsla = gpui::hsla(0.83, 1.0, 0.5, 1.0);

/// A theme color as GPUI paint (magenta if missing, so mistakes show).
pub fn color(name: &str) -> Hsla {
    theme().get(name).and_then(|v| parse_hex(v)).unwrap_or(MISSING_COLOR)
}

/// A theme color name, or a literal `#rrggbb[aa]`.
pub fn color_or_literal(v: &str) -> Hsla {
    try_color(v).unwrap_or(MISSING_COLOR)
}

pub(crate) fn try_color(v: &str) -> Option<Hsla> {
    parse_hex(v).or_else(|| theme().get(v).and_then(|value| parse_hex(value)))
}

/// Reads settings.json (writing the defaults if it's missing), or says why it can't be used.
pub fn load_person() -> Result<Person, String> {
    let p = path();
    if !p.exists() {
        let _ = crate::persist::write_atomic(&p, serde_json::to_string_pretty(&Person::default()).unwrap() + "\n");
    }
    let text = std::fs::read_to_string(&p).map_err(|e| e.to_string())?;
    let person = parse_person(&text)?;
    *KNOWN_PERSON.lock().unwrap() = Some(person.clone().into());
    Ok(person)
}

#[derive(Default, Deserialize)]
pub struct ConnectionChoices {
    pub wsl: Option<String>,
    pub core: Option<String>,
}

pub fn load_connection_choices() -> Result<ConnectionChoices, String> {
    let text = std::fs::read_to_string(path()).map_err(|e| e.to_string())?;
    parse_connection_choices(&text)
}

fn parse_connection_choices(text: &str) -> Result<ConnectionChoices, String> {
    let mut choices: ConnectionChoices = serde_json::from_str(text).map_err(|e| e.to_string())?;
    choices.wsl = normalize_wsl(choices.wsl);
    Ok(choices)
}

fn normalize_wsl(wsl: Option<String>) -> Option<String> {
    wsl.map(|d| d.trim().to_owned()).filter(|d| !d.is_empty())
}

fn parse_person(text: &str) -> Result<Person, String> {
    let mut person: Person = serde_json::from_str(text).map_err(|e| e.to_string())?;
    person.wsl = normalize_wsl(person.wsl);
    migrate_notify_on(&mut person, text);
    migrate_sound_files(&mut person, text);
    if let Some(problem) = person.notifications.quiet_hours.as_ref().and_then(|q| q.problem()) {
        return Err(problem);
    }
    if !(ZOOM_MIN..=ZOOM_MAX).contains(&person.zoom) {
        return Err(format!("zoom {} is outside {ZOOM_MIN}..{ZOOM_MAX}", person.zoom));
    }
    if let Some(problem) = person.views.problems() {
        return Err(problem);
    }
    if let Some(problem) = person.drive.reader.problem() {
        return Err(problem);
    }
    if let Some(problem) = person.markdown.problem() {
        return Err(problem);
    }
    if let Some(problem) = person.conversation.problem() {
        return Err(problem);
    }
    Ok(person)
}

/// A settings.json written before `notifications` has `notify_on` ("blocked", "done") and no
/// `notifications.events`: carry its choice over, so the person's muted events stay muted.
fn migrate_notify_on(person: &mut Person, text: &str) {
    let Ok(raw) = serde_json::from_str::<serde_json::Value>(text) else { return };
    if raw.pointer("/notifications/events").is_some() {
        return;
    }
    if let Some(old) = raw.get("notify_on").and_then(|v| serde_json::from_value::<Vec<String>>(v.clone()).ok()) {
        person.notifications.events = crate::sessions::notify::events_from_notify_on(&old);
    }
}

/// A settings.json written with `sounds.done` / `sounds.blocked` (one file each): the single
/// `file` takes `blocked`, else `done`. The path stays where it pointed.
fn migrate_sound_files(person: &mut Person, text: &str) {
    if person.sounds.file.is_some() {
        return;
    }
    let Ok(raw) = serde_json::from_str::<serde_json::Value>(text) else { return };
    person.sounds.file = ["blocked", "done"].iter().filter_map(|key| raw.pointer(&format!("/sounds/{key}")).and_then(serde_json::Value::as_str)).find(|path| !path.is_empty()).map(str::to_owned);
}

struct PersonChange {
    change: Box<dyn Fn(&mut Person) + Send>,
    /// What settings.json held when a write of this change failed.
    failed_on: Option<Arc<Person>>,
}

static PERSON_CHANGES: Mutex<Vec<PersonChange>> = Mutex::new(Vec::new());

/// What settings.json held when it was last read or written.
static KNOWN_PERSON: Mutex<Option<Arc<Person>>> = Mutex::new(None);

/// The settings one by one. Each saved view is one of its own, so an edit of one leaves a change of another alone.
fn person_parts(person: &Person) -> BTreeMap<String, serde_json::Value> {
    let Ok(serde_json::Value::Object(mut parts)) = serde_json::to_value(person) else { return BTreeMap::new() };
    let views = parts.remove("views").unwrap_or_default();
    let views = views
        .as_object()
        .into_iter()
        .flatten()
        .flat_map(|(kind, views)| views.as_array().into_iter().flatten().map(move |view| (format!("views.{kind}.{}", view["id"].as_str().unwrap_or_default()), view.clone())));
    parts.into_iter().chain(views).collect()
}

/// Which of `changes` to make in a file that holds `file`. Not one whose write failed when the same setting in the file has
/// changed since: that edit is newer. A change goes as a whole, so queue unrelated settings one by one.
fn still_wanted(changes: &[PersonChange], file: &Person) -> Vec<bool> {
    let now = person_parts(file);
    let mut earlier: Option<(Arc<Person>, Person)> = None;
    let wanted = |queued: &PersonChange| {
        let Some(base) = &queued.failed_on else { return true };
        // On top of the changes that failed with it: one that only takes an earlier one back changes nothing by itself.
        let before = earlier.take().filter(|(on, _)| Arc::ptr_eq(on, base)).map_or_else(|| (**base).clone(), |(_, person)| person);
        let mut after = before.clone();
        (queued.change)(&mut after);
        let (held, before, changed) = (person_parts(base), person_parts(&before), person_parts(&after));
        earlier = Some((base.clone(), after));
        before.keys().chain(changed.keys()).all(|key| before.get(key) == changed.get(key) || now.get(key) == held.get(key))
    };
    changes.iter().map(wanted).collect()
}

/// What settings.json holds after a save: the parsed file and its text.
pub type SavedPerson = (Person, String);

/// Adds a change for the next `save_person_changes`.
pub fn queue_person_change(change: impl Fn(&mut Person) + Send + 'static) {
    PERSON_CHANGES.lock().unwrap().push(PersonChange { change: Box::new(change), failed_on: None });
}

/// Makes the queued changes in settings.json, in order, on what the file holds now: an edit by hand or by another writer stays.
/// Waits for a save that runs, so when it returns every change queued before is written. Answers with the last save. A file
/// that does not parse stays as it is, and its changes are dropped. After a failed write they wait for the next save, which
/// leaves out those that a newer edit of the file overrules.
pub fn save_person_changes() -> std::io::Result<Option<SavedPerson>> {
    static LAST: Mutex<Option<SavedPerson>> = Mutex::new(None);
    let mut last = LAST.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut changes = std::mem::take(&mut *PERSON_CHANGES.lock().unwrap());
    if changes.is_empty() {
        return Ok(last.clone());
    }
    *last = None;
    let mut saved = None;
    let mut broken = false;
    let mut held = None;
    let written = edit_person_file(&path(), |raw| {
        let raw = raw.unwrap_or("{}");
        let mut person = parse_person(raw).map_err(|e| {
            broken = true;
            std::io::Error::other(e)
        })?;
        held = Some(Arc::new(person.clone()));
        for (queued, wanted) in changes.iter().zip(still_wanted(&changes, &person)) {
            if wanted {
                (queued.change)(&mut person);
            }
        }
        let text = person_text(&person, raw)?;
        saved = Some((parse_person(&text).map_err(std::io::Error::other)?, text.clone()));
        Ok(Some(text))
    });
    if let Err(e) = written {
        if !broken {
            let held = held.or_else(|| KNOWN_PERSON.lock().unwrap().clone());
            for queued in &mut changes {
                queued.failed_on = queued.failed_on.take().or_else(|| held.clone());
            }
            PERSON_CHANGES.lock().unwrap().splice(0..0, changes);
        }
        return Err(e);
    }
    *KNOWN_PERSON.lock().unwrap() = saved.as_ref().map(|(person, _)| person.clone().into());
    *last = saved;
    Ok(last.clone())
}

/// Saves the queued changes before the app ends, and waits for at most `limit`: a disk that does not answer must not hold the quit.
pub fn finish_person_changes(limit: Duration) {
    let (done, saved) = std::sync::mpsc::channel();
    std::thread::spawn(move || done.send(save_person_changes().map(drop)));
    match saved.recv_timeout(limit) {
        Ok(Ok(())) => {}
        Ok(Err(e)) => tracing::warn!("cannot write settings.json: {e}"),
        Err(_) => tracing::warn!("settings.json does not answer; its last changes are not saved"),
    }
}

/// `person` as just read from the file, with the changes that still wait to be written to it. Forgets those that a newer edit
/// of the file overrules.
pub fn with_queued_changes(mut person: Person) -> Person {
    let mut changes = PERSON_CHANGES.lock().unwrap();
    let mut wanted = still_wanted(&changes, &person).into_iter();
    changes.retain(|_| wanted.next() == Some(true));
    for queued in changes.iter() {
        (queued.change)(&mut person);
    }
    person
}

pub fn write_person(person: &Person) -> std::io::Result<()> {
    edit_person_file(&path(), |raw| person_text(person, raw.unwrap_or("{}")).map(Some))
}

pub fn clear_wsl() -> std::io::Result<()> {
    edit_person_file(&path(), |previous| {
        let Some(previous) = previous else { return Ok(None) };
        let mut raw: serde_json::Map<String, serde_json::Value> = serde_json::from_str(previous)?;
        if raw.remove("wsl").is_none() {
            return Ok(None);
        }
        Ok(Some(serde_json::to_string_pretty(&raw)? + "\n"))
    })
}

pub fn remember_core(core: &str) -> std::io::Result<()> {
    edit_person_file(&path(), |previous| {
        let mut raw = validated_person_map(previous.unwrap_or("{}"))?;
        raw.insert("core".into(), core.into());
        Ok(Some(serde_json::to_string_pretty(&raw)? + "\n"))
    })
}

fn validated_person_map(text: &str) -> std::io::Result<serde_json::Map<String, serde_json::Value>> {
    parse_person(text).map_err(std::io::Error::other)?;
    Ok(serde_json::from_str(text)?)
}

pub fn saved_layout_names(home: &std::path::Path) -> Option<std::collections::BTreeSet<String>> {
    let text = crate::mod_files::read(&home.join("settings.json")).ok()??;
    let settings = validated_person_map(&text).ok()?;
    Some(settings.get("layouts").and_then(serde_json::Value::as_object).into_iter().flat_map(|layouts| layouts.keys().cloned()).collect())
}

pub fn layout_options_taken(name: &str) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::AlreadyExists, format!("{name:?} already has layout options in settings.json. Choose another name."))
}

#[derive(Debug)]
pub struct CopyLayoutOptionsError {
    pub error: std::io::Error,
    // None when settings could not be read or validated.
    pub has_choices: Option<bool>,
}

pub fn copy_layout_options(home: &std::path::Path, from: &str, to: &str) -> Result<(), CopyLayoutOptionsError> {
    let mut has_choices = None;
    edit_person_file(&home.join("settings.json"), |previous| {
        let Some(previous) = previous else { return Ok(None) };
        let mut raw = validated_person_map(previous)?;
        let Some(layouts) = raw.get_mut("layouts").and_then(serde_json::Value::as_object_mut) else { return Ok(None) };
        if layouts.contains_key(to) {
            return Err(layout_options_taken(to));
        }
        let Some(options) = layouts.get(from).and_then(serde_json::Value::as_object) else { return Ok(None) };
        has_choices = Some(!options.is_empty());
        layouts.insert(to.into(), serde_json::Value::Object(options.clone()));
        Ok(Some(serde_json::to_string_pretty(&raw)? + "\n"))
    })
    .map_err(|error| CopyLayoutOptionsError { error, has_choices })
}

fn edit_person_file(path: &std::path::Path, mut edit: impl FnMut(Option<&str>) -> std::io::Result<Option<String>>) -> std::io::Result<()> {
    let mut result = Ok(());
    for _ in 0..3 {
        let previous = crate::mod_files::read(path).map_err(std::io::Error::other)?;
        let Some(text) = edit(previous.as_deref())? else { return Ok(()) };
        result = crate::mod_files::write(path, &text, previous.as_deref()).map_err(std::io::Error::other);
        if result.is_ok() {
            break;
        }
    }
    result
}

// App look changes keep the latest layout options and mod preferences.
fn person_text(person: &Person, previous: &str) -> std::io::Result<String> {
    let old: Person = serde_json::from_str(previous)?;
    let mut raw: serde_json::Map<String, serde_json::Value> = serde_json::from_str(previous)?;
    if let serde_json::Value::Object(owned) = serde_json::to_value(old)? {
        for key in owned.keys() {
            if key != "layouts" {
                raw.remove(key);
            }
        }
    }
    if let serde_json::Value::Object(mut owned) = serde_json::to_value(person)? {
        owned.remove("layouts");
        raw.extend(owned);
    }
    Ok(serde_json::to_string_pretty(&raw)? + "\n")
}

/// Installs new settings; returns whether anything changed.
pub fn set(s: Settings) -> bool {
    #[cfg(target_os = "macos")]
    gpui_macos::set_option_as_alt(match s.option_as_alt {
        OptionAsAlt::Auto => None,
        OptionAsAlt::Off => Some(gpui_macos::OptionAsAlt::None),
        OptionAsAlt::On => Some(gpui_macos::OptionAsAlt::Both),
        OptionAsAlt::Left => Some(gpui_macos::OptionAsAlt::Left),
        OptionAsAlt::Right => Some(gpui_macos::OptionAsAlt::Right),
    });
    CURRENT.with(|c| {
        // Read the theme even when the settings are the same: its file may
        // have new colors under the same name.
        let (p, colors) = palette(&s.theme).unwrap_or_else(|_| (GRAPHITE.clone(), BTreeMap::new()));
        note_color_problems(find_color_problems(&s, &colors));
        let theme = resolve(&p, &with_own_colors(colors, &s.colors));
        if *c.borrow().0 == s && *c.borrow().1 == theme {
            return false;
        }
        ktrlr_shell::set_pixel_scale(s.zoom);
        *c.borrow_mut() = (Rc::new(s), Rc::new(theme));
        true
    })
}

/// The zoom a first start picks: the system's text size (GNOME's large text,
/// Windows' "make text bigger"), a little more on a big screen at 100%
/// (logical px: a scaled screen already draws bigger), in tenths.
pub fn first_zoom(display_width: Option<f32>) -> f32 {
    let text = system_text_scale().clamp(1.0, 2.0);
    let screen = if display_width.is_some_and(|w| w >= 2400.0) { 1.15 } else { 1.0 };
    ((text * screen * 10.0).round() / 10.0).clamp(ZOOM_MIN, ZOOM_MAX)
}

fn system_text_scale() -> f32 {
    let run = |cmd: &str, args: &[&str]| -> Option<String> {
        let out = crate::spawn::output(crate::spawn::command(cmd).args(args).stdin(std::process::Stdio::null()).stderr(std::process::Stdio::null())).ok()?;
        out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
    };
    if cfg!(windows) {
        // Percent, 100..225, as REG_DWORD hex.
        return run("reg", &["query", r"HKCU\Software\Microsoft\Accessibility", "/v", "TextScaleFactor"])
            .and_then(|o| o.split_whitespace().last().and_then(|h| u32::from_str_radix(h.trim_start_matches("0x"), 16).ok()))
            .map_or(1.0, |p| p as f32 / 100.0);
    }
    if cfg!(target_os = "linux") {
        return run("gsettings", &["get", "org.gnome.desktop.interface", "text-scaling-factor"]).and_then(|o| o.trim().parse().ok()).unwrap_or(1.0);
    }
    1.0
}

/// The next zoom level in `steps` tenths (0 resets).
pub fn next_zoom(steps: i32) -> f32 {
    if steps == 0 {
        return 1.0;
    }
    ((zoom() * 10.0).round() + steps as f32).clamp(ZOOM_MIN * 10.0, ZOOM_MAX * 10.0) / 10.0
}

pub fn zoom() -> f32 {
    get().zoom
}

/// A designed size in px, at the current zoom.
pub fn z(v: f32) -> Pixels {
    px(v * zoom())
}

pub fn font_size() -> f32 {
    get().font_size * zoom()
}

pub fn ui_font_size() -> f32 {
    get().ui_font_size * zoom()
}

/// Font families on this machine (the bundled ones and the home's included).
static FONTS: Mutex<Option<std::collections::HashSet<String>>> = Mutex::new(None);
/// The launch's font listing (`list_fonts_in_background`), until `await_fonts` takes it.
static FONT_LISTING: FontListing = FontListing::new();

/// The font families for `terminal_font` and for mods (`mods::note_fonts`).
pub fn note_fonts(names: Vec<String>) {
    crate::mods::note_fonts(&names);
    *FONTS.lock().unwrap() = Some(names.into_iter().map(|n| n.to_lowercase()).collect());
}

/// Lists the fonts on a thread of its own: the listing takes CoreText about 60 ms, which ran on the main thread
/// before the window could open. Start it once the bundled and home fonts are added; `await_fonts` takes the result.
pub fn list_fonts_in_background(text_system: std::sync::Arc<gpui::TextSystem>) {
    if let Err(names) = FONT_LISTING.start(move || text_system.all_font_names()) {
        note_fonts(names);
    }
}

/// Waits for the launch's font listing, if it has not been taken yet. Anything that reads the font lists before the
/// first frame calls this first, so no text is shaped with a font the machine lacks.
pub fn await_fonts() {
    if let Some(names) = FONT_LISTING.take() {
        note_fonts(names);
    }
}

/// One font listing on its own thread, taken once.
struct FontListing(Mutex<Option<std::thread::JoinHandle<Vec<String>>>>);

impl FontListing {
    const fn new() -> Self {
        FontListing(Mutex::new(None))
    }

    /// Starts `list`; when no thread can start, runs it here and returns its names.
    fn start(&self, list: impl FnOnce() -> Vec<String> + Send + 'static) -> Result<(), Vec<String>> {
        let list = std::sync::Arc::new(Mutex::new(Some(list)));
        let on_thread = list.clone();
        let spawned = std::thread::Builder::new().name("font-list".into()).spawn(move || on_thread.lock().unwrap().take().map(|list| list()).unwrap_or_default());
        match spawned {
            Ok(handle) => {
                *self.0.lock().unwrap() = Some(handle);
                Ok(())
            }
            Err(_) => Err(list.lock().unwrap().take().map(|list| list()).unwrap_or_default()),
        }
    }

    /// The listing's names, once: waits for the thread if it still runs.
    fn take(&self) -> Option<Vec<String>> {
        let handle = self.0.lock().unwrap().take()?;
        handle.join().ok()
    }
}

static HOME_FONTS: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

/// Font files the home brings: `fonts/` and each mod's `fonts/` (a layout's
/// look travels with its mod, as Ktrlr 98's does). Loads the ones not loaded
/// yet; true when any was, and then `home_fonts_added` must hear the new
/// font list. Blocking: a mod's folder can be a link to a slow disk.
pub fn load_home_fonts(text_system: &gpui::TextSystem) -> bool {
    let home = crate::mods::app_dir();
    let mut dirs = vec![home.join("fonts")];
    dirs.extend(std::fs::read_dir(home.join("mods")).into_iter().flatten().flatten().map(|e| e.path().join("fonts")));
    let loaded = HOME_FONTS.lock().unwrap().clone();
    let (mut new, mut paths) = (Vec::new(), Vec::new());
    for dir in dirs {
        for path in std::fs::read_dir(&dir).into_iter().flatten().flatten().map(|e| e.path()) {
            let font = path.extension().and_then(|e| e.to_str()).is_some_and(|e| matches!(e.to_lowercase().as_str(), "ttf" | "otf" | "ttc"));
            if font
                && !loaded.contains(&path)
                && let Ok(bytes) = std::fs::read(&path)
            {
                new.push(std::borrow::Cow::Owned(bytes));
                paths.push(path);
            }
        }
    }
    if new.is_empty() {
        return false;
    }
    HOME_FONTS.lock().unwrap().extend(paths);
    if let Err(e) = text_system.add_fonts(new) {
        tracing::warn!("fonts in {} not loaded: {e:#}", home.display());
    }
    true
}

/// Makes the fonts `load_home_fonts` added known to the window.
pub fn home_fonts_added(names: Vec<String>) {
    await_fonts();
    note_fonts(names);
    FONTS_ADDED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

static FONTS_ADDED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// How many times fonts were added while running: text shaped before may now
/// fall back to other glyphs.
pub fn fonts_added() -> u64 {
    FONTS_ADDED.load(std::sync::atomic::Ordering::Relaxed)
}

/// The terminal font, or the bundled default when this machine lacks it:
/// the platform's own fallback is proportional and breaks the grid.
pub fn terminal_font() -> String {
    await_fonts();
    let family = get().font_family.clone();
    match FONTS.lock().unwrap().as_ref() {
        Some(have) if !have.contains(&family.to_lowercase()) => DEFAULT_FONT.into(),
        _ => family,
    }
}

/// Fonts Ktrlr ships, so the defaults look the same everywhere.
pub const BUNDLED_FONTS: &[&[u8]] = &[
    include_bytes!("../assets/fonts/GeistMono-Variable.ttf"),
    include_bytes!("../assets/fonts/GeistMono-Italic-Variable.ttf"),
    include_bytes!("../assets/fonts/Inter-Regular.ttf"),
    include_bytes!("../assets/fonts/Inter-Medium.ttf"),
    include_bytes!("../assets/fonts/Inter-SemiBold.ttf"),
    include_bytes!("../assets/fonts/Inter-Bold.ttf"),
    include_bytes!("../assets/fonts/JetBrainsMono-Variable.ttf"),
    include_bytes!("../assets/fonts/JetBrainsMono-Italic-Variable.ttf"),
    SYMBOLS_FONT_FILE,
];

/// The symbols font itself: terminals read icons' glyphs from it directly.
pub const SYMBOLS_FONT_FILE: &[u8] = include_bytes!("../assets/fonts/SymbolsNerdFont-Regular.ttf");

/// Nerd Font icons for terminals, under any font (MIT, nerd-fonts).
pub const SYMBOLS_FONT: &str = "Symbols Nerd Font";

/// Terminals' font unless a layout or settings.json picks another.
pub const DEFAULT_FONT: &str = "JetBrains Mono";

/// The interface's and the Drive reader's font unless a layout or settings.json picks another.
/// Inter ships as static weights: GPUI loads an embedded variable font as one face, so every
/// weight would draw as Regular.
pub const DEFAULT_UI_FONT: &str = "Inter";

#[cfg(test)]
mod tests {
    /// The launch lists fonts beside the rest of the start; the first reader waits for that listing and takes it once.
    #[test]
    fn a_font_listing_is_waited_for_and_taken_once() {
        let listing = super::FontListing::new();
        let (release, wait) = std::sync::mpsc::channel::<()>();
        listing
            .start(move || {
                wait.recv().unwrap();
                vec!["JetBrains Mono".to_owned()]
            })
            .unwrap();
        let reader = std::thread::scope(|s| {
            let reader = s.spawn(|| listing.take());
            release.send(()).unwrap();
            reader.join().unwrap()
        });
        assert_eq!(reader, Some(vec!["JetBrains Mono".to_owned()]), "the reader waits for the listing");
        assert_eq!(listing.take(), None, "taken once");
    }

    #[test]
    fn switch_settings_default_flip_survive_a_save_and_take_only_true_or_false() {
        use super::*;
        let look = crate::layout::Look::default();
        type Field = fn(&Settings) -> bool;
        let switches: [(&str, bool, Field); 6] = [
            ("font_ligatures", false, |s| s.font_ligatures),
            ("terminal_rtl", false, |s| s.terminal_rtl),
            ("clipboard_write", true, |s| s.clipboard_write),
            ("copy_on_select", true, |s| s.copy_on_select),
            ("paste_protection", true, |s| s.paste_protection),
            ("machine_update_prompt", true, |s| s.machine_update_prompt),
        ];
        for (key, default, field) in switches {
            let unset: Person = serde_json::from_str("{}").unwrap();
            assert_eq!(field(&Settings::compose(&unset, &look, true)), default, "{key}");
            assert_eq!(field(&Settings::default()), default, "{key}");
            let flipped: Person = serde_json::from_str(&format!(r#"{{"{key}":{}}}"#, !default)).unwrap();
            assert_eq!(serde_json::to_value(&flipped).unwrap()[key], !default, "{key}");
            let restored: Person = serde_json::from_str(&serde_json::to_string(&flipped).unwrap()).unwrap();
            assert_eq!(field(&Settings::compose(&restored, &look, true)), !default, "{key} survives a save");
            assert!(serde_json::from_str::<Person>(&format!(r#"{{"{key}":"yes"}}"#)).is_err(), "{key}");
        }
        let unset: Person = serde_json::from_str("{}").unwrap();
        assert!(serde_json::to_value(&unset).unwrap().get("machine_update_prompt").is_none(), "an unset prompt switch is not written");
    }
    use super::*;

    #[test]
    fn sounds_default_round_trip_and_migrate_the_old_done_and_blocked() {
        let default = parse_person("{}").unwrap().sounds;
        assert_eq!(default, Sounds { enabled: true, file: None });

        let chosen = parse_person(r#"{"sounds":{"enabled":false,"file":"sounds/ping.m4a"}}"#).unwrap();
        assert_eq!(chosen.sounds, Sounds { enabled: false, file: Some("sounds/ping.m4a".into()) });
        let saved = serde_json::to_string(&chosen).unwrap();
        assert_eq!(parse_person(&saved).unwrap().sounds, chosen.sounds);
        assert!(!serde_json::to_string(&default).unwrap().contains("file"), "no file, no key");

        let both = parse_person(r#"{"sounds":{"done":"/m/done.wav","blocked":"/m/ask.wav"}}"#).unwrap();
        assert_eq!(both.sounds.file.as_deref(), Some("/m/ask.wav"), "blocked wins");
        let done = parse_person(r#"{"sounds":{"enabled":true,"done":"/m/done.wav"}}"#).unwrap();
        assert_eq!(done.sounds.file.as_deref(), Some("/m/done.wav"));
        let both_and_file = parse_person(r#"{"sounds":{"file":"sounds/x.wav","blocked":"/m/ask.wav"}}"#).unwrap();
        assert_eq!(both_and_file.sounds.file.as_deref(), Some("sounds/x.wav"), "an explicit file wins");

        let rewritten = person_text(&both, r#"{"sounds":{"done":"/m/done.wav","blocked":"/m/ask.wav"}}"#).unwrap();
        assert!(!rewritten.contains("blocked") && rewritten.contains("/m/ask.wav"), "{rewritten}");
    }

    #[test]
    fn every_theme_gets_the_component_roles_and_a_theme_may_set_its_own() {
        for name in PRESETS {
            let t = resolve(preset(name).unwrap(), &BTreeMap::new());
            for token in tokens::TOKENS {
                if let tokens::Source::Follows(from) = token.source {
                    assert_eq!(t[token.name], t[from], "{name}: {}", token.name);
                }
            }
            assert!(t.contains_key("badge_foreground"), "{name}");
            assert_ne!(t["info"], t["blocked"], "{name}: an info notice must not read as something blocked");
            for token in ["scrim", "shadow"] {
                assert!(parse_hex(&t[token]).is_some_and(|c| c.a > 0.0 && c.a < 1.0), "{name}: {token} is a see-through black");
            }
        }
        let hive = resolve(&HIVE, &BTreeMap::new());
        assert_eq!(hive["badge_foreground"], "#121212", "dark ink on Hive's orange, as in Hive's pill");
        let own = BTreeMap::from([("code".into(), "#123456".into()), ("badge".into(), "#202020".into())]);
        let t = resolve(&HIVE, &own);
        assert_eq!((t["code"].as_str(), t["badge_foreground"].as_str()), ("#123456", "#ffffff"));
    }

    #[test]
    fn a_color_name_that_does_nothing_is_named_with_its_place_and_the_rest_applies() {
        let colors = |pairs: &[(&str, &str)]| pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect::<BTreeMap<_, _>>();
        let person = Person { colors: colors(&[("acent", "#112233"), ("muted", "#445566")]), ..Person::default() };
        let look = crate::layout::Look { colors: Some(colors(&[("solid", "#ffffff"), ("dim", "#778899")])), ..Default::default() };
        let s = Settings { theme: "graphite".into(), ..Settings::compose(&person, &look, true) };
        let nord = THEMES.iter().find(|(name, _)| *name == "nord").unwrap().1;
        let (_, mut edited) = parse_theme_file("nord", nord).unwrap();
        assert_eq!(find_color_problems(&s, &edited).len(), 2, "a copy of a shipped theme has our own unused lines, and nobody hears about those");
        edited.insert("group_tile".into(), "#010203".into());
        assert_eq!(
            find_color_problems(&s, &edited),
            [
                "themes/graphite.json, colors.group_tile: nothing shows it",
                "settings.json, colors.acent: no such color. Did you mean accent?",
                "the layout, colors.solid: only plugins can show it. Filled buttons take primary",
            ]
        );

        let original = get();
        set(s);
        assert_eq!(color_problems().len(), 2);
        let one = |name: &str| describe_colors(Some(name)).unwrap();
        assert_eq!((one("muted")["value"].as_str(), one("muted")["source"].as_str()), (Some("#445566"), Some("settings.json")));
        assert_eq!((one("dim")["source"].as_str(), one("ansi4")["source"].as_str()), (Some("layout"), Some("theme")));
        assert_eq!((one("badge")["source"].as_str(), one("badge")["follows"].as_str()), (Some("derived"), Some("blocked")));
        assert!(describe_colors(Some("acent")).unwrap_err().contains("Did you mean accent?"));
        assert_eq!(describe_colors(None).unwrap()["colors"].as_array().unwrap().len(), theme().len() - 1, "every token, without the unknown name");
        set(Settings { theme: "no-such-theme".into(), ..Settings::default() });
        let fallen_back = describe_colors(None).unwrap();
        assert!(fallen_back["problems"][0].as_str().unwrap().contains("no-such-theme"), "{}", fallen_back["problems"]);
        assert_eq!(describe_colors(Some("background")).unwrap()["source"], "derived");
        set((*original).clone());
        assert!(color_problems().is_empty());
    }

    #[test]
    fn no_shipped_theme_or_layout_sets_a_color_that_does_nothing() {
        for (name, text) in THEMES {
            let (_, colors) = parse_theme_file(name, text).unwrap();
            assert_eq!(find_color_problems(&Settings::default(), &colors), [""; 0], "{name}");
        }
        for name in PRESETS {
            assert_eq!(find_color_problems(&Settings::default(), &palette(name).unwrap().1), [""; 0], "{name}");
        }
        for entry in std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/defaults/layouts")).unwrap().flatten().filter(|e| e.path().extension().is_some_and(|x| x == "json")) {
            let layout: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(entry.path()).unwrap()).unwrap();
            for name in layout["colors"].as_object().into_iter().flatten().map(|(name, _)| name) {
                assert_eq!(tokens::problem(name), None, "{}: {name}", entry.path().display());
            }
        }
    }

    #[test]
    fn drag_follows_the_final_accent_unless_a_theme_sets_it() {
        let accent = BTreeMap::from([("accent".into(), "#ff0000".into())]);
        assert_eq!(resolve(&GRAPHITE, &accent)[DRAG], "#ff0000");
        let own = BTreeMap::from([("accent".into(), "#ff0000".into()), (DRAG.into(), "#00ff00".into())]);
        assert_eq!(resolve(&GRAPHITE, &own)[DRAG], "#00ff00");
    }

    #[test]
    fn dim_text_uses_a_stronger_light_theme_color_and_respects_overrides() {
        let contrast = |palette| {
            let theme = resolve(palette, &BTreeMap::new());
            let rgb = |name: &str| {
                let color = u32::from_str_radix(&theme[name][1..], 16).unwrap();
                crate::vt::Rgb((color >> 16) as u8, (color >> 8) as u8, color as u8)
            };
            crate::vt::contrast(rgb("dim"), rgb("chrome"))
        };
        let light = contrast(&PAPER);
        let dark = contrast(&GRAPHITE);
        assert!(light >= dark, "light sidebar contrast {light:.2} is below dark {dark:.2}");

        let overrides = BTreeMap::from([("dim".into(), "#123456".into())]);
        assert_eq!(resolve(&PAPER, &overrides)["dim"], "#123456");
    }

    #[test]
    fn a_change_that_failed_gives_way_to_a_newer_edit_of_the_same_setting() {
        let person = |raw: &str| serde_json::from_str::<Person>(raw).unwrap();
        let base = Arc::new(person(r#"{"zoom":1,"views":{"tasks":[{"id":"a","name":"A"},{"id":"b","name":"B"}]}}"#));
        let failed = |change: fn(&mut Person)| PersonChange { change: Box::new(change), failed_on: Some(base.clone()) };
        let mut changes = vec![failed(|p| p.zoom = 1.5), failed(|p| p.zoom = 1.0), failed(|p| p.session_age_days = 9), failed(|p| p.views.delete("tasks", "a").unwrap_or_default())];
        assert_eq!(still_wanted(&changes, &base), [true; 4], "the file is as it was");
        let edited = person(r#"{"zoom":2,"views":{"tasks":[{"id":"a","name":"A"},{"id":"b","name":"Mine"}]}}"#);
        assert_eq!(still_wanted(&changes, &edited), [false, false, true, true], "zoom goes both ways, and view b is not view a");
        changes.push(PersonChange { change: Box::new(|p| p.zoom = 1.2), failed_on: None });
        assert_eq!(still_wanted(&changes, &edited).last(), Some(&true), "a change made after the edit counts");
    }

    #[test]
    fn retrying_a_settings_edit_preserves_an_intervening_change() {
        let root = crate::test_scratch("settings-cas");
        let path = root.join("settings.json");
        std::fs::write(&path, r#"{"zoom":1}"#).unwrap();
        let attempts = std::cell::Cell::new(0);
        edit_person_file(&path, |raw| {
            let mut settings: serde_json::Value = serde_json::from_str(raw.unwrap()).unwrap();
            if attempts.replace(attempts.get() + 1) == 0 {
                std::fs::write(&path, r#"{"zoom":1,"keep":"external edit"}"#).unwrap();
            }
            settings["zoom"] = serde_json::json!(1.5);
            Ok(Some(settings.to_string()))
        })
        .unwrap();
        assert_eq!(attempts.get(), 2);
        let saved: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(saved, serde_json::json!({"zoom":1.5,"keep":"external edit"}));
    }

    /// ktrlr dropped its usage report (t-udef0zre). A settings.json that still says `"telemetry": false` loads, and a write keeps
    /// the key as it keeps any key it does not own.
    #[test]
    fn a_settings_file_from_before_the_usage_report_went_still_loads() {
        let raw = r#"{"zoom":1.25,"telemetry":false}"#;
        let person: Person = serde_json::from_str(raw).unwrap();
        assert_eq!(person.zoom, 1.25);
        let saved: serde_json::Value = serde_json::from_str(&person_text(&person, raw).unwrap()).unwrap();
        assert_eq!(saved["telemetry"], false);
    }

    #[test]
    fn zoom_writes_preserve_mod_preferences_and_clear_unset_app_fields() {
        let raw = r#"{"zoom":1,"font":"custom","clipboard_write":false,"worktrees":{"directory":"~/Developer/worktrees","future":true},"another_mod":{"enabled":true}}"#;
        let mut person: Person = serde_json::from_str(raw).unwrap();
        person.zoom = 1.5;
        person.font = None;
        person.clipboard_write = true;
        let mut latest: serde_json::Value = serde_json::from_str(raw).unwrap();
        latest["layouts"] = serde_json::json!({"example":{"compact":false,"retired":["untouched"]}});
        let saved: serde_json::Value = serde_json::from_str(&person_text(&person, &latest.to_string()).unwrap()).unwrap();
        assert_eq!(saved["layouts"], latest["layouts"]);
        assert_eq!(saved["zoom"], 1.5);
        assert_eq!(saved["worktrees"], serde_json::json!({"directory":"~/Developer/worktrees","future":true}));
        assert_eq!(saved["another_mod"], serde_json::json!({"enabled":true}));
        assert!(saved.get("font").is_none());
        assert!(saved.get("clipboard_write").is_none());
        assert_eq!(serde_json::from_value::<Person>(saved).unwrap().zoom, 1.5);
        for broken in ["{", "null", "[]", r#"{"zoom":"big"}"#] {
            assert!(person_text(&person, broken).is_err());
        }
    }

    #[test]
    fn notifications_default_to_everything_in_the_back() {
        use crate::sessions::notify::{Desktop, Event, Kind};
        let n = super::parse_person("{}").unwrap().notifications;
        assert_eq!(n.desktop, Desktop::Background);
        assert!(n.dock_bounce && n.badge && !n.do_not_disturb && n.quiet_hours.is_none() && n.mute_tags.is_empty());
        assert!(!super::parse_person(r#"{"notifications":{"badge":false}}"#).unwrap().notifications.badge);
        assert_eq!(n.events, [Event::NeedsYou, Event::Finished, Event::Stopped]);
        assert_eq!(n.kinds, [Kind::Code, Kind::Chat, Kind::Terminal, Kind::Remote]);
        let set = super::parse_person(r#"{"notifications":{"desktop":"never","quiet_hours":{"from":"22:00","to":"08:00"},"mute_tags":["x"]}}"#).unwrap().notifications;
        assert_eq!((set.desktop, set.mute_tags.as_slice()), (Desktop::Never, ["x".to_owned()].as_slice()));
        assert!(super::parse_person(r#"{"notifications":{"desktop":"sometimes"}}"#).is_err());
        assert!(super::parse_person(r#"{"notifications":{"events":["raised"]}}"#).is_err());
        assert!(super::parse_person(r#"{"notifications":{"quiet_hours":{"from":"25:00","to":"08:00"}}}"#).unwrap_err().contains("quiet_hours.from"));
    }

    #[test]
    fn a_settings_change_with_always_show_needs_you_off_writes_no_such_key() {
        for raw in ["{}", r#"{"notifications":{"badge":false}}"#, r#"{"notifications":{"always_show_needs_you":false}}"#] {
            let mut person = super::parse_person(raw).unwrap();
            person.zoom = 1.5;
            let saved: serde_json::Value = serde_json::from_str(&person_text(&person, raw).unwrap()).unwrap();
            assert_eq!(saved["zoom"], 1.5);
            assert!(saved["notifications"].is_object() && saved["notifications"].get("always_show_needs_you").is_none(), "{raw}: {saved}");
        }
    }

    #[test]
    fn always_show_needs_you_turned_on_and_off_again_leaves_no_key() {
        let mut person = super::parse_person("{}").unwrap();
        person.notifications.always_show_needs_you = true;
        let on = person_text(&person, "{}").unwrap();
        let mut person = super::parse_person(&on).unwrap();
        assert!(person.notifications.always_show_needs_you, "{on}");
        person.notifications.always_show_needs_you = false;
        let off = person_text(&person, &on).unwrap();
        assert!(!off.contains("always_show_needs_you"), "{off}");
    }

    #[test]
    fn an_old_notify_on_carries_over_until_events_is_set() {
        use crate::sessions::notify::Event;
        let events = |text: &str| super::parse_person(text).unwrap().notifications.events;
        assert_eq!(events(r#"{"notify_on":["blocked"]}"#), [Event::NeedsYou]);
        assert_eq!(events(r#"{"notify_on":["done"]}"#), [Event::Finished, Event::Stopped]);
        assert_eq!(events(r#"{"notify_on":[]}"#), []);
        assert_eq!(events(r#"{"notify_on":["blocked","done"]}"#), [Event::NeedsYou, Event::Finished, Event::Stopped]);
        assert_eq!(events(r#"{"notify_on":["blocked"],"notifications":{"events":["finished"]}}"#), [Event::Finished], "events wins once it exists");
        assert_eq!(events(r#"{"notifications":{"desktop":"always"}}"#), [Event::NeedsYou, Event::Finished, Event::Stopped]);
    }

    #[test]
    fn terminal_multipliers_default_inherit_override_and_clamp() {
        let default: Person = serde_json::from_str("{}").unwrap();
        let look = crate::layout::Look::default();
        let s = Settings::compose(&default, &look, true);
        assert_eq!((s.terminal_line_height, s.terminal_scroll_speed), (1.0, 1.0));
        let person: Person = serde_json::from_str(r#"{"terminal_line_height":1.3,"terminal_scroll_speed":0.5}"#).unwrap();
        let roundtrip: Person = serde_json::from_value(serde_json::to_value(&person).unwrap()).unwrap();
        let s = Settings::compose(&roundtrip, &look, true);
        assert_eq!((s.terminal_line_height, s.terminal_scroll_speed), (1.3, 0.5));
        let look: crate::layout::Look = serde_json::from_str(r#"{"terminal_line_height":0.1,"terminal_scroll_speed":10}"#).unwrap();
        let s = Settings::compose(&person, &look, true);
        assert_eq!((s.terminal_line_height, s.terminal_scroll_speed), (0.8, 5.0));
        let person = Person { terminal_line_height: 5.0, terminal_scroll_speed: 0.0, ..default };
        let s = Settings::compose(&person, &crate::layout::Look::default(), true);
        assert_eq!((s.terminal_line_height, s.terminal_scroll_speed), (2.0, 0.1));
    }

    #[test]
    fn terminal_cell_width_defaults_inherits_overrides_and_clamps() {
        let default: Person = serde_json::from_str("{}").unwrap();
        let none = crate::layout::Look::default();
        assert_eq!(Settings::compose(&default, &none, true).terminal_cell_width, 1.0);
        let person: Person = serde_json::from_str(r#"{"terminal_cell_width":0.95}"#).unwrap();
        let roundtrip: Person = serde_json::from_value(serde_json::to_value(&person).unwrap()).unwrap();
        assert_eq!(Settings::compose(&roundtrip, &none, true).terminal_cell_width, 0.95);
        let look: crate::layout::Look = serde_json::from_str(r#"{"terminal_cell_width":1.1}"#).unwrap();
        assert_eq!(Settings::compose(&person, &look, true).terminal_cell_width, 1.1);
        let look: crate::layout::Look = serde_json::from_str(r#"{"terminal_cell_width":0.1}"#).unwrap();
        assert_eq!(Settings::compose(&person, &look, true).terminal_cell_width, 0.8);
        let person = Person { terminal_cell_width: 5.0, ..default };
        assert_eq!(Settings::compose(&person, &none, true).terminal_cell_width, 2.0);
    }

    #[test]
    fn layout_look_wins_and_settings_fill_what_it_leaves_unset() {
        let person = Person {
            font: Some("person".into()),
            font_size: Some(19.0),
            ui_font: Some("person-ui".into()),
            theme: Some(crate::layout::ThemeChoice::One("paper".into())),
            colors: [("accent".into(), "#123456".into())].into(),
            ..Person::default()
        };
        let look = crate::layout::Look {
            font: Some("layout".into()),
            font_size: Some(14.0),
            ui_font: Some("layout-ui".into()),
            theme: Some(crate::layout::ThemeChoice::One("ink".into())),
            colors: Some([("accent".into(), "#abcdef".into()), ("text".into(), "#ffffff".into())].into()),
            ..Default::default()
        };
        let inherited = Settings::compose(&person, &crate::layout::Look::default(), true);
        assert_eq!((inherited.font_family.as_str(), inherited.font_size, inherited.ui_font_family.as_str(), inherited.theme.as_str()), ("person", 19.0, "person-ui", "paper"));
        assert_eq!(inherited.colors["accent"], "#123456");
        let own = Settings::compose(&person, &look, true);
        assert_eq!((own.font_family.as_str(), own.font_size, own.ui_font_family.as_str(), own.theme.as_str()), ("layout", 14.0, "layout-ui", "ink"));
        assert_eq!(own.colors["accent"], "#abcdef");
        assert_eq!(own.colors["text"], "#ffffff");
    }

    #[test]
    fn option_as_alt_defaults_to_auto_and_round_trips() {
        let default: Person = serde_json::from_str("{}").unwrap();
        assert_eq!(default.option_as_alt, OptionAsAlt::Auto);
        for (value, expected) in [("auto", OptionAsAlt::Auto), ("off", OptionAsAlt::Off), ("on", OptionAsAlt::On), ("left", OptionAsAlt::Left), ("right", OptionAsAlt::Right)] {
            let person: Person = serde_json::from_value(serde_json::json!({"option_as_alt": value})).unwrap();
            let settings = Settings::compose(&person, &crate::layout::Look::default(), true);
            assert_eq!(settings.option_as_alt, expected);
            assert_eq!(serde_json::to_value(settings).unwrap()["option_as_alt"], value);
        }
        assert!(serde_json::from_value::<Person>(serde_json::json!({"option_as_alt": "invalid"})).is_err());
    }

    #[test]
    fn font_weight_defaults_to_medium_and_validates_the_range() {
        let default: Person = serde_json::from_str("{}").unwrap();
        assert_eq!(Settings::compose(&default, &crate::layout::Look::default(), true).font_weight, 500);
        assert!(serde_json::to_value(&default).unwrap().get("font_weight").is_none());
        for weight in [100, 300, 400, 900, 50, 950] {
            let person: Person = serde_json::from_value(serde_json::json!({"font_weight": weight})).unwrap();
            let settings = Settings::compose(&person, &crate::layout::Look::default(), true);
            assert_eq!(settings.font_weight, weight);
            assert_eq!(settings.problems().is_empty(), (100..=900).contains(&weight));
        }
        let look = crate::layout::Look { font_weight: Some(300), ..Default::default() };
        let person = Person { font_weight: Some(400), ..Person::default() };
        assert_eq!(Settings::compose(&person, &look, true).font_weight, 300);
    }

    #[test]
    fn bold_weight_defaults_to_bold_and_validates_the_range() {
        let default: Person = serde_json::from_str("{}").unwrap();
        assert_eq!(Settings::compose(&default, &crate::layout::Look::default(), true).font_weight_bold, 700);
        assert!(serde_json::to_value(&default).unwrap().get("font_weight_bold").is_none());
        for weight in [100, 600, 900, 50, 950] {
            let person: Person = serde_json::from_value(serde_json::json!({"font_weight_bold": weight})).unwrap();
            let settings = Settings::compose(&person, &crate::layout::Look::default(), true);
            assert_eq!(settings.font_weight_bold, weight);
            assert_eq!(settings.problems().is_empty(), (100..=900).contains(&weight));
        }
        let look = crate::layout::Look { font_weight_bold: Some(600), ..Default::default() };
        let person = Person { font_weight: Some(300), font_weight_bold: Some(500), ..Person::default() };
        let settings = Settings::compose(&person, &look, true);
        assert_eq!((settings.font_weight, settings.font_weight_bold), (300, 600));
    }

    #[test]
    fn minimum_contrast_defaults_off_and_validates_the_ratio() {
        let default: Person = serde_json::from_str("{}").unwrap();
        assert_eq!(default.minimum_contrast, 1.0);
        assert_eq!(Settings::default().minimum_contrast, 1.0);
        for ratio in [1.0, 1.6, 21.0, 0.0, 21.1] {
            let person: Person = serde_json::from_value(serde_json::json!({"minimum_contrast": ratio})).unwrap();
            let settings = Settings::compose(&person, &crate::layout::Look::default(), true);
            assert_eq!(settings.minimum_contrast, ratio);
            assert_eq!(serde_json::to_value(person).unwrap()["minimum_contrast"], serde_json::json!(ratio));
            assert_eq!(settings.problems().is_empty(), (1.0..=21.0).contains(&ratio));
        }
    }

    #[test]
    fn shipped_looks_and_theme_clicks_have_the_same_precedence() {
        use crate::layout::{Node, ThemeChoice};
        let person = Person { font_size: Some(19.0), theme: Some(ThemeChoice::One("moss".into())), ..Person::default() };
        let main: Node = serde_json::from_str(include_str!("../defaults/layouts/main.json")).unwrap();
        assert!(main.look.theme.is_none() && main.look.colors.is_none() && main.look.font.is_none() && main.look.font_size.is_none() && main.look.ui_font.is_none());
        assert_eq!(Settings::compose(&Person::default(), &main.look, true).font_size, 14.0);
        assert_eq!(main.look.terminal_padding, Some([6.0, 18.0]));
        let terminals: Node = serde_json::from_str(include_str!("../defaults/layouts/terminals.json")).unwrap();
        assert_eq!(Settings::compose(&person, &terminals.look, true).font_size, 15.0);
        let main_settings = Settings::compose(&person, &main.look, true);
        assert_eq!((main_settings.font_size, main_settings.theme.as_str()), (19.0, "moss"));
        let mut win98: Node = serde_json::from_str(include_str!("../defaults/layouts/win98.json")).unwrap();
        let win_settings = Settings::compose(&person, &win98.look, true);
        assert_eq!(win_settings.theme, "win98");
        assert_eq!(win_settings.font_family, "PxPlus IBM VGA 8x16");
        let clicks = crate::layout_sync::State { theme: Some(ThemeChoice::One("ink".into())), ..Default::default() };
        clicks.apply(&mut win98);
        assert_eq!(Settings::compose(&person, &win98.look, true).theme, "ink");
    }

    /// The guide agents read (written to the home folder) explains every
    /// settings.json key.
    #[test]
    fn the_guide_explains_every_setting() {
        let all = Person {
            core: Some(String::new()),
            wsl: Some(String::new()),
            font: Some(String::new()),
            font_size: Some(1.0),
            font_weight: Some(400),
            font_weight_bold: Some(700),
            ui_font: Some(String::new()),
            clipboard_write: false,
            copy_on_select: false,
            paste_protection: false,
            machine_update_prompt: false,
            updates: AppUpdates { channel: Some(UpdateChannel::Dev), daily_count: Some(false) },
            editor: crate::editor::Editor::Zed,
            editor_line: crate::editor::EditorLine::Colon,
            appearance: Appearance::Light,
            theme: Some(crate::layout::ThemeChoice::One(String::new())),
            colors: [("text".into(), String::new())].into(),
            layouts: serde_json::json!({"example":{"compact":true}}),
            launchers: [("lazygit".into(), crate::launchers::Launcher { command: "lazygit".into(), ..Default::default() })].into(),
            views: crate::views::Views { code: vec![crate::views::View { id: "w".into(), name: "W".into(), ..Default::default() }], tasks: vec![] },
            drive: Drive { reader: Reader { text_size: 15.0, ..Reader::default() } },
            ..Person::default()
        };
        let keys: Vec<String> = serde_json::to_value(&all).unwrap().as_object().unwrap().keys().cloned().collect();
        let guide = include_str!("../defaults/AGENTS.md");
        let section = guide.split("## The person").nth(1).and_then(|s| s.split("\n## ").next()).unwrap_or_default();
        let missing: Vec<&String> = keys.iter().filter(|k| !section.contains(&format!("`{k}`"))).collect();
        assert!(missing.is_empty(), "defaults/AGENTS.md (## The person) doesn't explain: {missing:?}");
    }

    #[test]
    fn the_update_channel_is_unset_until_written_and_takes_only_a_known_channel() {
        let unset = super::parse_person("{}").unwrap();
        assert_eq!(unset.updates.channel, None);
        assert!(serde_json::to_value(&unset).unwrap().get("updates").is_none(), "an unset channel is not written");
        let dev = super::parse_person(r#"{"updates":{"channel":"dev"}}"#).unwrap();
        assert_eq!(dev.updates.channel, Some(UpdateChannel::Dev));
        assert_eq!(serde_json::to_value(&dev).unwrap()["updates"], serde_json::json!({"channel": "dev"}));
        assert!(super::parse_person(r#"{"updates":{"channel":"beta"}}"#).is_err());
        assert!(super::parse_person(r#"{"updates":{"chanel":"dev"}}"#).is_err());
    }

    #[test]
    fn markdown_sizes_default_and_refuse_values_out_of_range() {
        let person = super::parse_person(r#"{"markdown":{"memories":12}}"#).unwrap();
        assert_eq!(person.markdown, MarkdownSizes { memories: 12.0, ..MarkdownSizes::default() }, "unset views keep their defaults");
        assert!(super::parse_person(r#"{"markdown":{"conversation":9}}"#).unwrap_err().contains("markdown.conversation"));
        assert!(super::parse_person(r#"{"markdown":{"drive":15}}"#).is_err(), "Drive's size is drive.reader.text_size");
    }

    #[test]
    fn conversation_width_defaults_and_refuses_values_out_of_range() {
        assert_eq!(super::parse_person("{}").unwrap().conversation.width, 760.0);
        assert_eq!(super::parse_person(r#"{"conversation":{"width":900}}"#).unwrap().conversation.width, 900.0);
        assert_eq!(super::parse_person(r#"{"conversation":{"width":90}}"#).unwrap_err(), "conversation.width 90 is outside 400..1600");
        assert!(serde_json::to_value(Person::default()).unwrap().get("conversation").is_none(), "the default is not written out");
    }

    #[test]
    fn drive_reader_settings_default_and_refuse_values_out_of_range() {
        let person = super::parse_person(r#"{"drive":{"reader":{"text_size":16}}}"#).unwrap();
        assert_eq!(person.drive.reader, Reader { text_size: 16.0, ..Reader::default() }, "unset keys keep their defaults");
        assert!(super::parse_person(r#"{"drive":{"reader":{"width":90}}}"#).unwrap_err().contains("drive.reader.width"));
        let person = super::parse_person(r#"{"drive":{"reader":{"paragraph_spacing":1.25,"line_spacing":1.8}}}"#).unwrap();
        assert_eq!(person.drive.reader, Reader { paragraph_spacing: 1.25, line_spacing: 1.8, ..Reader::default() });
        assert!(super::parse_person(r#"{"drive":{"reader":{"paragraph_spacing":3}}}"#).unwrap_err().contains("drive.reader.paragraph_spacing"));
        assert!(super::parse_person(r#"{"drive":{"reader":{"size":12}}}"#).is_err(), "an unknown key is refused");
        assert!(serde_json::to_value(Person::default()).unwrap().get("drive").is_none(), "the defaults are not written out");
    }

    #[test]
    fn invalid_appearance_keeps_connection_choices() {
        let settings = r#"{"wsl":" Ubuntu ","core":"/opt/ktrlr/hc","zoom":4}"#;
        assert!(super::parse_person(settings).unwrap_err().contains("zoom 4"));
        let choices = super::parse_connection_choices(settings).unwrap();
        assert_eq!(choices.wsl.as_deref(), Some("Ubuntu"));
        assert_eq!(choices.core.as_deref(), Some("/opt/ktrlr/hc"));
    }
}

/// t-iyvqguru: what lies behind a sidebar row's hover buttons hides the title and looks like the row, and a button under the pointer
/// stands off it.
#[test]
fn every_theme_backs_a_rows_buttons_in_the_rows_own_colour() {
    let shipped = THEMES.iter().map(|(name, text)| (name.to_string(), parse_theme_file(name, text).unwrap()));
    let presets = PRESETS.iter().map(|name| (name.to_string(), palette(name).unwrap()));
    for (name, (p, colors)) in presets.chain(shipped) {
        let t = resolve(&p, &colors);
        let color = |token: &str| parse_hex(&t[token]).unwrap();
        let well = color("surface").blend(color("section_body"));
        for fill in ["row_step", "row_selected", "row_cursor"] {
            let solid = color(&format!("{fill}_solid"));
            assert_eq!(solid.a, 1.0, "{name}: {fill}_solid lets the title through");
            let row = well.blend(color(fill));
            let distance = |a: Hsla, b: Hsla| {
                let (a, b) = (a.to_rgb(), b.to_rgb());
                ((a.r - b.r).powi(2) + (a.g - b.g).powi(2) + (a.b - b.b).powi(2)).sqrt() * 255.0
            };
            assert!(distance(solid, row) <= 1.0, "{name}: {fill}_solid is not the row's colour");
            let button = solid.blend(crate::ui::tokens::tint(color("foreground"), crate::ui::tokens::Tint::Fill));
            assert!(distance(button, solid) >= 20.0, "{name}: a button under the pointer is {:.1} from {fill}", distance(button, solid));
        }
    }
}

/// t-bycpqdbd: a floating control's hover fill is opaque in every theme, so the text under the control never shows
/// through it.
#[test]
fn every_theme_hovers_a_floating_control_with_an_opaque_fill() {
    let shipped = THEMES.iter().map(|(name, text)| (name.to_string(), parse_theme_file(name, text).unwrap()));
    let presets = PRESETS.iter().map(|name| (name.to_string(), palette(name).unwrap()));
    for (name, (p, o)) in presets.chain(shipped) {
        let t = resolve(&p, &o);
        let (_, alpha) = rgba(&t["popover_hover"]).unwrap();
        assert_eq!(alpha, 1.0, "{name}: popover_hover {} is translucent", t["popover_hover"]);
        assert_ne!(t["popover_hover"], t["popover"], "{name}: popover_hover shows no hover");
    }
}

/// Every theme the desktop ships (the presets and `defaults/themes`) as the iOS app reads them
/// (`ios/Ktrlr/Generated/ThemeTokens.swift`): its name, whether its ground is light, and every resolved token, `#rrggbb` or
/// `#rrggbbaa`. The phone lists these and never computes a token itself.
#[test]
fn swift_theme_table_is_current() {
    use crate::swift_gen::{header, quote};
    let mut shipped: Vec<&(&str, &str)> = THEMES.iter().filter(|(name, _)| !PRESETS.contains(name)).collect();
    shipped.sort_unstable();
    let presets = PRESETS.iter().map(|name| (name.to_string(), palette(name).unwrap()));
    // The shipped text, not themes/<name>.json: the test must not depend on what this machine installed.
    let files = shipped.into_iter().map(|(name, text)| (name.to_string(), parse_theme_file(name, text).unwrap()));
    let themes: Vec<(String, (Palette, BTreeMap<String, String>))> = presets.chain(files).collect();

    let mut out = header("src/settings.rs", "swift_theme_table_is_current");
    out.push_str("\nstruct ThemeDefinition: Sendable {\n    let name: String\n    let isLight: Bool\n    let tokens: [String: String]\n}\n\nenum ThemeTokens {\n");
    let property = |name: &str| {
        let mut words = name.split('-');
        let first = words.next().unwrap_or_default().to_string();
        words.fold(first, |acc, word| acc + &word[..1].to_uppercase() + &word[1..])
    };
    for (name, (palette, overrides)) in &themes {
        out.push_str(&format!(
            "    static let {}: ThemeDefinition = ThemeDefinition(\n        name: {},\n        isLight: {},\n        tokens: [\n",
            property(name),
            quote(name),
            is_light(palette.background)
        ));
        for (token, value) in resolve(&palette, &overrides) {
            out.push_str(&format!("            {}: {},\n", quote(&token), quote(&value)));
        }
        out.push_str("        ])\n\n");
    }
    let list: Vec<String> = themes.iter().map(|(name, _)| property(name)).collect();
    out.push_str(&format!("    static let all: [ThemeDefinition] = [{}]\n}}\n", list.join(", ")));
    crate::swift_gen::assert_current("ios/Ktrlr/Generated/ThemeTokens.swift", &out);
}
