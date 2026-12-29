//! The reader's type: every size, gap and ink the Drive reader gives a Markdown document, in one
//! place. The values follow Hive's Drive reader (`DocumentReader.vue` and `markdown.css` in Hive),
//! checked against Tailwind's prose and GitHub's Markdown
//! (`.hive/research/2026-12-06-drive-reader-typography.md`). Sizes are relative to the body text
//! (`drive.reader.text_size`), as Hive's are `em`, so a larger reader keeps the same rhythm.
//!
//! Prose is in the UI font, Inter by default, as in Hive. GPUI has no letter spacing, so Hive's
//! tracking is not here.
//!
//! Bold and headings follow t-qf1g2929 (`.hive/design-docs/2026-12-09-markdown-emphasis-headings.html`,
//! options B4 and H1): the body sits a step under `foreground` (`prose`, `settings::PROSE_INK`)
//! so bold in full `foreground` stands apart by ink as well as weight, and the heading sizes step
//! wider, with h4 and below stepping back in ink instead of size.

use crate::ui::tokens;
use gpui::{FontWeight, HighlightStyle, Pixels, Rems, StyleRefinement, Styled as _, px, relative, rems, transparent_black};
use gpui_base::TextViewStyle;

use crate::settings::{Reader, color as c, z};

/// Heading sizes, h1 to h6, relative to the body text. h5 and h6 sit under the body: their ink
/// (`dim`) and weight set them apart, not their size.
pub const HEADING_SCALE: [f32; 6] = [1.6, 1.3, 1.12, 1.0, 0.93, 0.93];
/// Line height of a heading, as a multiple of its size.
pub const HEADING_LINE_HEIGHT: f32 = 1.3;
/// Code (fenced and inline) relative to the body text.
pub const CODE_SCALE: f32 = 0.86;
/// Line height of a fenced code block.
pub const CODE_LINE_HEIGHT: f32 = 1.5;

/// The room between a fenced code block's edge and its code, the same in a document and in a compact body
/// (`mods::text_view_style`).
pub fn code_block_padding(block: StyleRefinement) -> StyleRefinement {
    block.px(z(14.0)).py(z(12.0))
}

/// The size of a heading at `level` (1..=6) for a body of `body` points.
pub fn heading_size(level: u8, body: f32) -> Pixels {
    z(body * HEADING_SCALE[usize::from(level.clamp(1, 6)) - 1])
}

/// Inter's static faces: h1 Bold, h2 to h4 SemiBold, h5 and h6 Medium.
pub fn heading_weight(level: u8) -> FontWeight {
    match level {
        ..=1 => FontWeight::BOLD,
        2..=4 => FontWeight::SEMIBOLD,
        _ => FontWeight::MEDIUM,
    }
}

/// h1 to h3 in `foreground`; h4 steps back to `muted` and h5, h6 to `dim`, so the deep levels
/// stop competing with h3.
pub fn heading_ink(level: u8) -> &'static str {
    match level {
        ..=3 => "foreground",
        4 => "muted",
        _ => "dim",
    }
}

/// The space between h1's text and the rule under it, relative to h1's size.
const H1_RULE_GAP: f32 = 0.3;

/// The space under a paragraph, a list or a code block: `drive.reader.paragraph_spacing` of the
/// body text. In rems, as the text view takes it: the window's rem is the UI font at the current
/// zoom, not the reader's body, and zoom is in both, so it cancels.
pub fn paragraph_gap(reader: &Reader) -> Rems {
    rems(reader.paragraph_spacing * reader.text_size / crate::settings::get().ui_font_size)
}

/// The reader's text style for `reader`'s settings, built on the app's text view style (`base`,
/// themed in `mods::apply_theme`) so links, selection and code colors stay shared.
///
/// Body text is `prose`, a step under `foreground`; bold is SemiBold in `foreground`. Quotes and
/// list markers are `dim`. Headings follow `heading_size`, `heading_weight` and `heading_ink`, and
/// h1 has a `border` rule under it. Inline code is a chip with its own tint and ink
/// (`inline_code`, `inline_code_foreground`), so a code word stands out of the prose.
pub fn style(base: TextViewStyle, reader: &Reader) -> TextViewStyle {
    let body = reader.text_size;
    let border = c("border");
    base.with_foreground(c("prose"))
        .with_muted_foreground(c("dim"))
        .with_paragraph_gap(paragraph_gap(reader))
        .with_strong(HighlightStyle { font_weight: Some(FontWeight::SEMIBOLD), color: Some(c("foreground")), ..HighlightStyle::default() })
        .with_heading(move |level| {
            let size = heading_size(level, body);
            let style = StyleRefinement::default().text_size(size).line_height(relative(HEADING_LINE_HEIGHT)).font_weight(heading_weight(level)).text_color(c(heading_ink(level)));
            // The rule sits under the text, and the heading's usual gap below moves under the rule.
            if level <= 1 { style.pb(size * H1_RULE_GAP).border_b_1().border_color(border).mb(size * 0.35) } else { style }
        })
        .with_code_block(
            code_block_padding(StyleRefinement::default())
                .text_color(c("code_foreground"))
                .text_size(z(body * CODE_SCALE))
                .line_height(relative(CODE_LINE_HEIGHT))
                .border_1()
                .border_color(c("border"))
                .rounded(px(7.0)),
        )
        .with_inline_code_style(
            StyleRefinement::default().text_color(c("inline_code_foreground")).bg(c("inline_code")).text_size(z(body * CODE_SCALE)).px(z(5.0)).py(z(1.0)).rounded(px(tokens::radius::SM)),
        )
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
    fn headings_step_down_from_h1_and_the_deep_levels_step_back_by_ink() {
        let sizes: Vec<f32> = (1..=6).map(|level| f32::from(heading_size(level, 14.0))).collect();
        assert!(sizes.windows(2).all(|pair| pair[0] >= pair[1]), "{sizes:?}");
        assert!(sizes[..4].iter().all(|&size| size >= f32::from(z(14.0))), "h1 to h4 are never smaller than the body: {sizes:?}");
        assert!(sizes[0] / sizes[1] > 1.2 && sizes[1] / sizes[2] > 1.15, "h1, h2 and h3 read as three levels: {sizes:?}");
        assert_eq!(heading_weight(1), FontWeight::BOLD);
        assert_eq!(heading_weight(5), FontWeight::MEDIUM);
        assert_eq!([3, 4, 5].map(heading_ink), ["foreground", "muted", "dim"]);
    }

    #[test]
    fn bold_is_semibold_in_full_ink_over_a_body_a_step_under_it() {
        let style = style(TextViewStyle::default(), &Reader::default());
        assert_eq!(style.foreground(), c("prose"));
        assert_eq!(style.strong().font_weight, Some(FontWeight::SEMIBOLD));
        assert_eq!(style.strong().color, Some(c("foreground")));
        assert!(style.heading(1).border_widths.bottom.is_some(), "a rule under h1");
        assert!(style.heading(2).border_widths.bottom.is_none());
    }

    #[test]
    fn a_compact_bodys_code_block_has_the_readers_padding() {
        let compact = crate::mods::text_view_style(&gpui_base::Theme::default());
        let reader = style(TextViewStyle::default(), &Reader::default());
        assert_eq!(compact.code_block().padding, reader.code_block().padding);
        assert_eq!(compact.code_block().padding.left, Some(z(14.0).into()));
        assert_eq!(compact.code_block().padding.top, Some(z(12.0).into()));
    }

    #[test]
    fn the_reader_style_follows_the_reader_settings() {
        let reader = Reader { text_size: 18.0, paragraph_spacing: 1.0, ..Reader::default() };
        let style = style(TextViewStyle::default(), &reader);
        let rem = crate::settings::get().ui_font_size;
        assert!((style.paragraph_gap().0 * rem - 18.0).abs() < 1e-3, "one body size under a paragraph: {:?}", style.paragraph_gap());
        assert_eq!(style.heading(1).text.font_size, Some(heading_size(1, 18.0).into()));
        assert_eq!(style.inline_code_style().text.font_size, Some(z(18.0 * CODE_SCALE).into()));
        assert_eq!(style.inline_code_style().background, Some(c("inline_code").into()), "inline code is a tinted chip");
    }

    #[test]
    fn a_level_outside_one_to_six_takes_the_nearest_heading() {
        assert_eq!(heading_size(0, 14.0), heading_size(1, 14.0));
        assert_eq!(heading_size(9, 14.0), heading_size(6, 14.0));
    }
}
