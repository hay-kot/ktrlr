//! Heights of the sidebar sections (the titled children of the `sidebar-lists` column).
//!
//! An auto section is as tall as its rows, up to a share of the column, and scrolls inside past
//! that. A manual one keeps the height it was dragged to. The last open section takes what is
//! left, whatever its mode, so the column never ends in a gap. A folded one is its header row.
//! No open section gets smaller than its `floor`, which comes from its rows, until the column is
//! too short for every floor.
//! Row heights come from the views themselves (`AppWindow::section_content`): a view reports how
//! tall its rows are on their own, so the answer never depends on the box it sits in.
use super::*;
use crate::ui::section::FEW_ROWS;
use crate::ui::section_meter::{SectionMeter, SectionPart, smallest_key};

/// The most an auto section grows to, as a share of the sections column.
pub(super) const AUTO_CAP: f32 = 0.4;

/// The scroll area's bottom padding: a list's end, or the room under an empty section's help line.
pub(super) fn rows_end(has_rows: bool) -> f32 {
    if has_rows { tokens::size::SECTION_ROWS_END } else { tokens::size::SECTION_HINT_END }
}

fn few_rows() -> f32 {
    FEW_ROWS as f32 * crate::ui::tree::SESSIONS.box_step() + rows_end(true)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Height {
    /// A height in window px.
    Fixed(f32),
    /// A weight in what the fixed ones leave, and the least it gets in window px.
    Flex { weight: f32, min: f32 },
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Section {
    pub collapsed: bool,
    pub auto: bool,
    pub size: Option<Span>,
    /// The smallest it gets while the column has room for every section's floor (`AppWindow::section_floor`).
    pub floor: f32,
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
    let cap = column * AUTO_CAP;
    let mut out: Vec<Height> = sections
        .iter()
        .enumerate()
        .map(|(i, s)| match s.size {
            _ if s.collapsed => Height::Fixed(header),
            _ if Some(i) == filler => Height::Flex { weight: weight(s.size), min: s.floor },
            _ if s.auto => Height::Fixed(s.content.map_or(s.floor, |c| c.min(cap)).max(s.floor)),
            Some(Span::Px { px }) => Height::Fixed(px.max(s.floor)),
            size => Height::Flex { weight: weight(size), min: s.floor },
        })
        .collect();
    squeeze(&mut out, sections, column, |s| s.floor);
    squeeze(&mut out, sections, column, |_| header);
    out
}

/// Too little room: the open sections give back down to `least`, in proportion to what each has to give, so none goes below it.
fn squeeze(heights: &mut [Height], sections: &[Section], column: f32, least: impl Fn(&Section) -> f32) {
    fn needs(height: &mut Height) -> &mut f32 {
        match height {
            Height::Fixed(v) | Height::Flex { min: v, .. } => v,
        }
    }
    let excess = heights.iter_mut().map(|h| *needs(h)).sum::<f32>() - column;
    let gives = |h: &mut Height, s: &Section| if s.collapsed { 0.0 } else { (*needs(h) - least(s)).max(0.0) };
    let spare: f32 = heights.iter_mut().zip(sections).map(|(h, s)| gives(h, s)).sum();
    if excess <= 0.0 || spare <= 0.0 {
        return;
    }
    let share = (excess / spare).min(1.0);
    for (h, s) in heights.iter_mut().zip(sections) {
        let given = gives(h, s) * share;
        *needs(h) -= given;
    }
}

/// What a section's view reported, in window px.
#[derive(Clone, Copy, Debug)]
pub(super) struct Content {
    /// Everything it draws, every row included.
    pub whole: f32,
    /// The same with only the first few rows, down to where the third one ends.
    few: f32,
}

impl Content {
    /// The smallest the section gets: a short list whole, a longer one with a few rows in view.
    fn floor(&self) -> f32 {
        self.whole.min(self.few)
    }
}

impl AppWindow {
    /// What a section's view reports: a mod gives the total and maybe its smallest (`setSectionHeight`), a Rust view its parts
    /// (`SectionMeter`). A mod that gives only the total counts as a header over plain rows.
    pub(super) fn section_content_height(&self, block: &str) -> Option<Content> {
        let reported = self.section_content.borrow();
        let zoomed = |v: f32| f32::from(settings::z(v));
        if let Some(whole) = reported.get(block).copied() {
            let few = reported.get(&smallest_key(block)).copied().unwrap_or_else(|| zoomed(COLLAPSED + few_rows()));
            return Some(Content { whole, few });
        }
        let part = |part: SectionPart| reported.get(&part.key(block)).copied();
        let (head, rows, few_rows) = (part(SectionPart::Head)?, part(SectionPart::Rows)?, part(SectionPart::FewRows)?);
        let around = head + part(SectionPart::Note).unwrap_or(0.0) + zoomed(rows_end(rows > 0.0)) + part(SectionPart::Foot).unwrap_or(0.0);
        Some(Content { whole: around + rows, few: around + few_rows })
    }

    /// The smallest an open section gets, in window px. The drag on its edge, a saved height, auto height and a short column all
    /// take it from here. A section that reports no height has only the layout's `min` to go by.
    pub(super) fn section_floor(&self, n: &Node) -> f32 {
        let zoomed = |v: f32| f32::from(settings::z(v));
        let unknown = if n.auto { COLLAPSED + few_rows() } else { COLLAPSED };
        self.section_content_height(&n.id).map_or_else(|| zoomed(n.min.unwrap_or(unknown)), |c| c.floor()).max(zoomed(COLLAPSED))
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
                floor: self.section_floor(n),
                content: self.section_content_height(&n.id).map(|c| c.whole),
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
        Section { collapsed: false, auto: true, size: None, floor: content.clamp(38., 140.), content: Some(content) }
    }
    fn manual(px: f32) -> Section {
        Section { collapsed: false, auto: false, size: Some(Span::Px { px }), floor: 60., content: Some(60.) }
    }
    fn fill() -> Section {
        Section { collapsed: false, auto: false, size: Some(Span::Weight { weight: 2. }), floor: 120., content: Some(900.) }
    }
    fn folded() -> Section {
        Section { collapsed: true, ..fill() }
    }
    fn flex(weight: f32, min: f32) -> Height {
        Height::Flex { weight, min }
    }

    #[test]
    fn an_auto_section_is_as_tall_as_its_rows_and_the_last_open_one_fills() {
        let h = heights(1000., 38., &[auto(120.), auto(200.), fill(), folded()]);
        assert_eq!(h, vec![Height::Fixed(120.), Height::Fixed(200.), flex(2., 120.), Height::Fixed(38.)]);
    }

    #[test]
    fn an_auto_section_stops_at_forty_percent_and_scrolls_inside() {
        let h = heights(1000., 38., &[auto(700.), fill()]);
        assert_eq!(h[0], Height::Fixed(400.));
    }

    #[test]
    fn an_auto_section_with_no_rows_shrinks_to_its_header() {
        assert_eq!(heights(1000., 38., &[auto(10.), fill()])[0], Height::Fixed(38.));
    }

    #[test]
    fn a_manual_section_keeps_its_px_and_grows_only_to_its_floor() {
        assert_eq!(heights(1000., 38., &[manual(250.), fill()])[0], Height::Fixed(250.), "taller than its rows is the person's choice");
        assert_eq!(heights(1000., 38., &[manual(40.), fill()])[0], Height::Fixed(60.), "a saved height never cuts a short list");
    }

    #[test]
    fn the_last_open_section_fills_in_any_mode() {
        assert_eq!(heights(1000., 38., &[fill(), manual(250.)])[1], flex(1., 60.));
        assert_eq!(heights(1000., 38., &[fill(), auto(80.)])[1], flex(1., 80.));
        assert_eq!(heights(1000., 38., &[auto(80.), folded(), folded()])[0], flex(1., 80.), "folded ones are just headers");
    }

    #[test]
    fn an_auto_section_without_a_measurement_yet_waits_at_its_floor() {
        let unmeasured = Section { content: None, floor: 90., ..auto(0.) };
        assert_eq!(heights(1000., 38., &[unmeasured, fill()])[0], Height::Fixed(90.), "a share of the column would jump back once it reports");
    }

    fn least(heights: &[Height]) -> Vec<f32> {
        heights
            .iter()
            .map(|h| match h {
                Height::Fixed(v) | Height::Flex { min: v, .. } => *v,
            })
            .collect()
    }

    #[test]
    fn a_short_column_takes_first_what_is_over_the_floors_and_then_goes_down_to_the_headers() {
        let sections = [auto(200.), manual(200.), fill()];
        let h = least(&heights(400., 38., &sections));
        assert!((h.iter().sum::<f32>() - 400.).abs() < 0.01, "{h:?}");
        assert!(h[0] >= 140. && h[1] >= 60. && h[2] == 120., "room for every floor: {h:?}");
        let h = least(&heights(200., 38., &sections));
        assert!((h.iter().sum::<f32>() - 200.).abs() < 0.01, "{h:?}");
        assert!(h.iter().all(|v| *v >= 38.), "{h:?}");
        assert_eq!(least(&heights(100., 38., &sections)), [38., 38., 38.]);
    }

    #[test]
    fn folded_sections_never_shrink() {
        let h = heights(150., 38., &[folded(), auto(200.), fill()]);
        assert_eq!(h[0], Height::Fixed(38.));
    }
}
