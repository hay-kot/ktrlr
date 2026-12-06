//! The reader's type: every size, gap and ink the Drive reader gives a Markdown document, in one
//! place. The values follow Hive's Drive reader (`DocumentReader.vue` and `markdown.css` in Hive),
//! which Hayden finds easy to read. Sizes are relative to the body text (`drive.reader.text_size`),
//! as Hive's are `em`, so a larger reader keeps the same rhythm.
//!
//! Hive sets prose in Inter; ktrlr reads in Geist, and GPUI has no letter spacing, so tracking is
//! not here.

use crate::ui::tokens;
use gpui::{FontWeight, Pixels, StyleRefinement, Styled as _, px, relative, rems, transparent_black};
use gpui_base::TextViewStyle;

use crate::settings::{color as c, z};

/// Heading sizes, h1 to h6, relative to the body text.
pub const HEADING_SCALE: [f32; 6] = [1.407, 1.222, 1.111, 1.037, 1.037, 1.037];
/// Line height of a heading, as a multiple of its size.
pub const HEADING_LINE_HEIGHT: f32 = 1.3;
/// The space under a paragraph, a list or a code block, in rems (10 px at the default zoom).
pub const PARAGRAPH_GAP: f32 = 0.625;
/// Code (fenced and inline) relative to the body text.
pub const CODE_SCALE: f32 = 0.86;
/// Line height of a fenced code block.
pub const CODE_LINE_HEIGHT: f32 = 1.5;

/// The size of a heading at `level` (1..=6) for a body of `body` points.
pub fn heading_size(level: u8, body: f32) -> Pixels {
    z(body * HEADING_SCALE[usize::from(level.clamp(1, 6)) - 1])
}

/// The reader's text style for a body of `body` points, built on the app's text view style
/// (`base`, themed in `mods::apply_theme`) so links, selection and code colors stay shared.
///
/// Ink follows Hive's three steps: body text in `muted`, headings and inline code in `foreground`,
/// quotes and list markers in `dim`. Full-contrast body text was the main thing that made long
/// documents tiring to read.
pub fn style(base: TextViewStyle, body: f32) -> TextViewStyle {
    let heading_ink = c("foreground");
    base.with_foreground(c("muted"))
        .with_muted_foreground(c("dim"))
        .with_paragraph_gap(rems(PARAGRAPH_GAP))
        .with_heading(move |level| {
            StyleRefinement::default()
                .text_size(heading_size(level, body))
                .line_height(relative(HEADING_LINE_HEIGHT))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(heading_ink)
        })
        .with_code_block(
            StyleRefinement::default()
                .text_color(c("code_foreground"))
                .text_size(z(body * CODE_SCALE))
                .line_height(relative(CODE_LINE_HEIGHT))
                .px(z(14.0))
                .pt(z(12.0))
                .pb(z(12.0))
                .rounded(px(7.0)),
        )
        .with_inline_code_style(StyleRefinement::default().text_color(c("foreground")).text_size(z(body * CODE_SCALE)).px(px(5.0)).rounded(px(tokens::radius::SM)))
        .with_list_style(StyleRefinement::default().text_color(c("dim")))
        .with_blockquote_style(StyleRefinement::default().border_l(px(3.0)).text_color(c("dim")))
        // Hive's tables are rules between rows, not a boxed grid: no frame but the last rule, no
        // column lines, no header fill, and a quiet header.
        .with_table(StyleRefinement::default().bg(transparent_black()).border_0().border_b_1())
        .with_table_head(StyleRefinement::default().bg(transparent_black()).text_color(c("dim")).font_weight(FontWeight::MEDIUM))
        .with_table_cell(StyleRefinement::default().pl(px(0.0)).pr(z(14.0)).border_color(transparent_black()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headings_step_down_from_h1_and_never_drop_below_the_body() {
        let sizes: Vec<f32> = (1..=6).map(|level| f32::from(heading_size(level, 14.0))).collect();
        assert!(sizes.windows(2).all(|pair| pair[0] >= pair[1]), "{sizes:?}");
        assert!(sizes.iter().all(|&size| size >= f32::from(z(14.0))), "{sizes:?}");
        assert!(sizes[0] < f32::from(z(14.0 * 1.5)), "h1 stays close to the body, as in Hive: {sizes:?}");
    }

    #[test]
    fn a_level_outside_one_to_six_takes_the_nearest_heading() {
        assert_eq!(heading_size(0, 14.0), heading_size(1, 14.0));
        assert_eq!(heading_size(9, 14.0), heading_size(6, 14.0));
    }
}
