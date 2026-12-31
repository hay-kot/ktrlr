//! How tall a sidebar section is with everything it draws. The window sizes a section from this (`window/section_size.rs`), so a
//! view reports the height each part has on its own, never the box it sits in.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use gpui::*;

/// The parts of a native section, top to bottom. A section reports its heading, its rows and the few it keeps; the other two count
/// as nothing until it does.
#[derive(Clone, Copy, Debug)]
pub enum SectionPart {
    Head,
    /// The line of an empty section.
    Note,
    Rows,
    /// The rows it keeps at its smallest (`section::few_rows`): the part of `Rows` down to the third one.
    FewRows,
    /// The connection strip.
    Foot,
}

impl SectionPart {
    pub fn key(self, block: &str) -> String {
        let part = match self {
            SectionPart::Head => "head",
            SectionPart::Note => "note",
            SectionPart::Rows => "rows",
            SectionPart::FewRows => "few-rows",
            SectionPart::Foot => "foot",
        };
        format!("{block}#{part}")
    }
}

/// Heights in window px: a native section's by `SectionPart::key`, a mod's whole height by its block id and its smallest by
/// `smallest_key`.
pub type Heights = Rc<RefCell<HashMap<String, f32>>>;

pub fn smallest_key(block: &str) -> String {
    format!("{block}#smallest")
}

/// Reports the parts of one section. The default one reports to nobody, for a view outside a sidebar.
#[derive(Clone, Default)]
pub struct SectionMeter {
    block: String,
    heights: Heights,
    changed: Option<Rc<dyn Fn(&mut App)>>,
}

impl SectionMeter {
    /// `changed` runs after a frame in which a part's height changed.
    pub fn new(block: &str, heights: Heights, changed: impl Fn(&mut App) + 'static) -> Self {
        SectionMeter { block: block.to_owned(), heights, changed: Some(Rc::new(changed)) }
    }

    fn record(&self, part: SectionPart, height: Pixels, cx: &mut App) {
        let height = f32::from(height);
        let changed = self.heights.borrow_mut().insert(part.key(&self.block), height).is_none_or(|old| (old - height).abs() > 0.5);
        if let Some(notify) = self.changed.clone().filter(|_| changed) {
            cx.defer(move |cx| notify(cx));
        }
    }

    /// Reports how much of the rows the section keeps at its smallest, from their kinds (`section::few_rows`): a long list only
    /// builds the rows near its viewport, so the third one may not be there to measure.
    pub fn few_rows(&self, rows: impl IntoIterator<Item = (bool, f32)>, cx: &mut App) {
        self.record(SectionPart::FewRows, crate::settings::z(super::section::few_rows(rows)), cx);
    }

    /// Wraps `el` at its own height and reports it as `part`.
    pub fn measure(&self, part: SectionPart, el: impl IntoElement) -> Div {
        let meter = self.clone();
        div().relative().flex_none().flex().flex_col().child(el).child(canvas(move |b, _, cx| meter.record(part, b.size.height, cx), |_, _, _, _| {}).absolute().size_full())
    }

    /// Reports the rows of a scroll area that has them as direct children, which `ScrollHandle::scroll_to_item` needs: a wrapper
    /// would be its one item. Add both after the last row.
    pub fn rows_marks(&self) -> [AnyElement; 2] {
        let top = Rc::new(Cell::new(px(0.0)));
        let (start, meter) = (top.clone(), self.clone());
        [
            canvas(move |b, _, _| start.set(b.top()), |_, _, _, _| {}).absolute().top_0().left_0().size_0().into_any_element(),
            canvas(move |b, _, cx| meter.record(SectionPart::Rows, b.top() - top.get(), cx), |_, _, _, _| {}).flex_none().w_full().h_0().into_any_element(),
        ]
    }
}
