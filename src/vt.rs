//! Ktrlr's view of a core terminal: the `ktrlr-vt` crate, plus the colors the app reads from its settings.

pub use ktrlr_vt::*;

/// The terminal colors from settings.json's theme.
pub fn theme() -> Theme {
    use crate::settings::rgb;
    let t = crate::settings::theme();
    let get = |k: &str| rgb(t.get(k).map(String::as_str).unwrap_or("#ff00ff"));
    let mut palette16 = [Rgb::default(); 16];
    for (i, c) in palette16.iter_mut().enumerate() {
        *c = get(&format!("ansi{i}"));
    }
    Theme { fg: get("terminal_foreground"), bg: get("background"), cursor: get("cursor"), selection_bg: get("selection"), palette16, minimum_contrast: crate::settings::get().minimum_contrast }
}

#[cfg(target_os = "macos")]
pub fn use_window_option_as_alt() {
    set_option_as_alt_source(|| match gpui_macos::option_as_alt() {
        gpui_macos::OptionAsAlt::None => OptionAsAlt::None,
        gpui_macos::OptionAsAlt::Both => OptionAsAlt::Both,
        gpui_macos::OptionAsAlt::Left => OptionAsAlt::Left,
        gpui_macos::OptionAsAlt::Right => OptionAsAlt::Right,
    });
}
