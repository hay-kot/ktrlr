//! Heights of the sidebar sections (the titled children of the `sidebar-lists` column).
//!
//! An auto section is as tall as its rows, up to a share of the column, and scrolls inside past
//! that. A manual one keeps the height it was dragged to. The last open section takes what is
//! left, whatever its mode, so the column never ends in a gap. A folded one is its header row.
//! Row heights come from the views themselves (`AppWindow::section_content`): a view reports how
//! tall its rows are on their own, so the answer never depends on the box it sits in.
use super::*;
use crate::ui::section_meter::{SectionMeter, SectionPart};

/// The most an auto section grows to, as a share of the sections column.
pub(super) const AUTO_CAP: f32 = 0.4;

/// The scroll area's bottom padding: a list's end, or the room under an empty section's help line.
pub(super) fn rows_end(has_rows: bool) -> f32 {
    if has_rows { tokens::size::SECTION_ROWS_END } else { tokens::size::SECTION_HINT_END }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Height {
    /// A height in window px.
    Fixed(f32),
    /// A weight in what the fixed ones leave.
    Flex(f32),
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Section {
    pub collapsed: bool,
    pub auto: bool,
    pub size: Option<Span>,
    /// The layout's `min`, in window px; auto sections only shrink to their header.
    pub min: f32,
    /// How tall the section is with every row shown, once its view has reported it.
    pub content: Option<f32>,
}

fn weight(size: Option<Span>) -> f32 {
    match size {
        Some(Span::Weight { weight }) if weight > 0.0 => weight,
        _ => 1.0,
    }
}

/// Where each shown section lands in a column `column` px tall (separators already taken out).
/// `header` is a folded section's height.
pub(super) use crate::ui::tokens::size::SECTION_HEADER;

pub(super) fn heights(column: f32, header: f32, sections: &[Section]) -> Vec<Height> {
    let filler = sections.iter().rposition(|s| !s.collapsed);
    let cap = (column * AUTO_CAP).max(header);
    let mut out: Vec<Height> = sections
        .iter()
        .enumerate()
        .map(|(i, s)| match s.size {
            _ if s.collapsed => Height::Fixed(header),
            _ if Some(i) == filler => Height::Flex(weight(s.size)),
            _ if s.auto => Height::Fixed(s.content.map_or(s.min.max(header), |c| c.clamp(header, cap))),
            Some(Span::Px { px }) => Height::Fixed(px.max(s.min)),
            size => Height::Flex(weight(size)),
        })
        .collect();

    // Too little room: fixed sections give back down to their floor (header for auto, `min`
    // otherwise), in proportion to what each has to give, so none goes negative.
    let floor = |s: &Section| if s.auto { header } else { s.min.max(header) };
    let taken: f32 = out
        .iter()
        .zip(sections)
        .map(|(h, s)| match h {
            Height::Fixed(v) => *v,
            Height::Flex(_) => floor(s),
        })
        .sum();
    let excess = taken - column;
    if excess > 0.0 {
        let spare: f32 = out.iter().zip(sections).filter(|(_, s)| !s.collapsed).map(|(h, s)| if let Height::Fixed(v) = h { (v - floor(s)).max(0.0) } else { 0.0 }).sum();
        if spare > 0.0 {
            let share = (excess / spare).min(1.0);
            for (h, s) in out.iter_mut().zip(sections).filter(|(_, s)| !s.collapsed) {
                if let Height::Fixed(v) = h {
                    *v -= (*v - floor(s)).max(0.0) * share;
                }
            }
        }
    }
    out
}

impl AppWindow {
    /// What a section's view reports: a mod gives the total (`setSectionHeight`), a Rust view its parts (`SectionMeter`).
    pub(super) fn section_content_height(&self, block: &str) -> Option<f32> {
        let reported = self.section_content.borrow();
        let part = |part: SectionPart| reported.get(&part.key(block)).copied();
        reported.get(block).copied().or_else(|| {
            let (head, rows) = (part(SectionPart::Head)?, part(SectionPart::Rows)?);
            let end = f32::from(settings::z(rows_end(rows > 0.0)));
            Some(head + part(SectionPart::Note).unwrap_or(0.0) + rows + end + part(SectionPart::Foot).unwrap_or(0.0))
        })
    }

    /// Heights for the shown sections of the sections column, from last frame's measurements.
    /// None until the column has been laid out once.
    pub(super) fn section_heights(&self, column: &Node, shown: &[&Node], separators: f32) -> Option<Vec<Height>> {
        let bounds = *self.bounds.borrow().get(&column.id)?;
        let height = f32::from(bounds.size.height) - separators;
        let zoomed = |v: f32| f32::from(settings::z(v));
        let sections: Vec<Section> = shown
            .iter()
            .map(|n| Section {
                collapsed: n.collapsed,
                auto: n.auto,
                size: n.size.map(|size| match size {
                    Span::Px { px } => Span::Px { px: zoomed(px) },
                    weight => weight,
                }),
                min: n.min.map_or(0.0, zoomed),
                content: self.section_content_height(&n.id),
            })
            .collect();
        Some(heights(height, zoomed(super::COLLAPSED), &sections))
    }

    /// Reports the parts of section `block`, and draws again when one changes its height.
    pub(super) fn section_meter(&self, block: &str, cx: &mut Context<Self>) -> SectionMeter {
        let this = cx.entity().downgrade();
        SectionMeter::new(block, self.section_content.clone(), move |cx| {
            let _ = this.update(cx, |_, cx| cx.notify());
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{Height, Section, heights, rows_end};
    use crate::layout::Size as Span;

    /// Hayden (t-cr34cek8): a list keeps only its rows' own 4 px from each rule; only a help line gets more room.
    #[test]
    fn a_list_ends_at_its_rows_gap_and_only_a_help_line_keeps_more_room() {
        assert_eq!(rows_end(true), 4.0, "the 4 px each `tree::SESSIONS` row has above it");
        assert!(rows_end(false) > rows_end(true));
    }

    fn auto(content: f32) -> Section {
        Section { collapsed: false, auto: true, size: None, min: 90., content: Some(content) }
    }
    fn manual(px: f32) -> Section {
        Section { collapsed: false, auto: false, size: Some(Span::Px { px }), min: 60., content: Some(500.) }
    }
    fn fill() -> Section {
        Section { collapsed: false, auto: false, size: Some(Span::Weight { weight: 2. }), min: 120., content: Some(900.) }
    }
    fn folded() -> Section {
        Section { collapsed: true, ..fill() }
    }

    #[test]
    fn an_auto_section_is_as_tall_as_its_rows_and_the_last_open_one_fills() {
        let h = heights(1000., 38., &[auto(120.), auto(200.), fill(), folded()]);
        assert_eq!(h, vec![Height::Fixed(120.), Height::Fixed(200.), Height::Flex(2.), Height::Fixed(38.)]);
    }

    #[test]
    fn an_auto_section_stops_at_forty_percent_and_scrolls_inside() {
        let h = heights(1000., 38., &[auto(700.), fill()]);
        assert_eq!(h[0], Height::Fixed(400.));
    }

    #[test]
    fn an_auto_section_with_no_rows_shrinks_to_its_header_not_its_layout_min() {
        assert_eq!(heights(1000., 38., &[auto(10.), fill()])[0], Height::Fixed(38.));
    }

    #[test]
    fn a_manual_section_keeps_its_px_whatever_its_rows_need() {
        assert_eq!(heights(1000., 38., &[manual(250.), fill()])[0], Height::Fixed(250.));
    }

    #[test]
    fn the_last_open_section_fills_in_any_mode() {
        assert_eq!(heights(1000., 38., &[fill(), manual(250.)])[1], Height::Flex(1.));
        assert_eq!(heights(1000., 38., &[fill(), auto(80.)])[1], Height::Flex(1.));
        assert_eq!(heights(1000., 38., &[auto(80.), folded(), folded()])[0], Height::Flex(1.), "folded ones are just headers");
    }

    #[test]
    fn an_auto_section_without_a_measurement_yet_waits_at_its_min() {
        let unmeasured = Section { content: None, ..auto(0.) };
        assert_eq!(heights(1000., 38., &[unmeasured, fill()])[0], Height::Fixed(90.), "a share of the column would jump back once it reports");
    }

    #[test]
    fn a_column_too_small_squeezes_fixed_sections_toward_their_floor_and_never_below() {
        let h = heights(300., 38., &[auto(110.), manual(200.), fill()]);
        let fixed: Vec<f32> = h.iter().filter_map(|h| if let Height::Fixed(v) = h { Some(*v) } else { None }).collect();
        // The fill section keeps its min (120): the other two share what is left.
        assert!((fixed.iter().sum::<f32>() - 180.).abs() < 0.01, "{fixed:?}");
        assert!(fixed[0] >= 38. && fixed[1] >= 60.);
        let tiny = heights(100., 38., &[auto(110.), manual(200.), fill()]);
        assert_eq!(tiny[0], Height::Fixed(38.));
        assert_eq!(tiny[1], Height::Fixed(60.));
    }

    #[test]
    fn folded_sections_never_shrink() {
        let h = heights(150., 38., &[folded(), auto(200.), fill()]);
        assert_eq!(h[0], Height::Fixed(38.));
    }
}
