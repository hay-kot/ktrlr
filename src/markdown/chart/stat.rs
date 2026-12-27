//! The stat chart: one tile per series with its name, its last value in the unit and, when it has
//! two or more values, a sparkline of them. The dataviz form for a few headline numbers: a tile,
//! not a one-bar bar chart. The sparkline is de-emphasised with the current value marked.

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_base::plot::Curve;
use gpui_base::plot::scale::{Scale as _, ScaleLinear};
use gpui_base::plot::shape::Line;

use super::render::{caption, link_button};
use super::{Chart, Series};
use crate::markdown::fences::{Density, frame};
use crate::settings::{color as c, z};
use crate::ui::tokens;

const SPARK_HEIGHT: f32 = 26.0;
const COMPACT_SPARK_HEIGHT: f32 = 18.0;
const TILE_MIN_WIDTH: f32 = 140.0;
const DOT_RADIUS: f32 = 2.5;

/// The tile's figure: the last value that is not a gap.
pub fn current(series: &Series) -> Option<f64> {
    series.values.iter().rev().find_map(|v| *v)
}

pub fn render(chart: &Chart, key: usize, density: Density, machine: Option<&str>) -> AnyElement {
    let spark = if density == Density::Compact { COMPACT_SPARK_HEIGHT } else { SPARK_HEIGHT };
    let header = div()
        .flex()
        .items_center()
        .gap(z(8.0))
        .child(div().min_w_0().truncate().text_size(z(tokens::text::BODY)).font_weight(FontWeight::SEMIBOLD).text_color(c("foreground")).child(chart.title.clone()))
        .when_some(chart.as_of.as_deref().map(super::as_of_label), |d, as_of| d.child(caption(as_of)))
        .child(div().flex_1())
        .children(chart.links.iter().enumerate().map(|(i, link)| link_button(key, i, &link.label, &link.url, machine)));
    let tiles = chart.series.iter().enumerate().map(|(i, series)| tile(chart, series, i, spark));
    frame()
        .id(SharedString::from(format!("fence-chart-{key}")))
        .debug_selector(|| "chart-card".into())
        .flex()
        .flex_col()
        .gap(z(8.0))
        .px(z(12.0))
        .py(z(10.0))
        .child(header)
        .child(div().flex().flex_wrap().gap_y(z(10.0)).mx(z(-12.0)).children(tiles))
        .when(!chart.folded.is_empty(), |d| d.child(caption(format!("{} more series", chart.folded.len()))))
        .into_any_element()
}

fn tile(chart: &Chart, series: &Series, index: usize, spark: f32) -> Div {
    let unit = series.unit.as_ref().unwrap_or(&chart.unit);
    let value = current(series).map_or_else(|| "-".to_owned(), |v| unit.format_value(v));
    let points = series.values.iter().flatten().count();
    let line = (points >= 2).then(|| {
        let values = series.values.clone();
        canvas(|_, _, _| (), move |bounds, _, window, _| paint_spark(&values, bounds, window)).w_full().h(z(spark))
    });
    div()
        .debug_selector(move || format!("chart-stat-{index}"))
        .flex()
        .flex_col()
        .flex_1()
        .min_w(z(TILE_MIN_WIDTH))
        .gap(z(2.0))
        .px(z(12.0))
        .py(z(2.0))
        // One card per fence (Hayden): tiles draw no card of their own, a hairline divides them.
        .when(index > 0, |d| d.border_l_1().border_color(c("border")))
        .child(div().truncate().text_size(z(tokens::text::CAPTION)).text_color(c("dim")).child(series.name.clone()))
        .child(div().text_size(z(tokens::text::HEADING)).font_weight(FontWeight::SEMIBOLD).text_color(c("foreground")).child(value))
        .children(line)
}

fn paint_spark(values: &[Option<f64>], bounds: Bounds<Pixels>, window: &mut Window) {
    let shown: Vec<(usize, f64)> = values.iter().enumerate().filter_map(|(i, v)| v.map(|v| (i, v))).collect();
    let (lo, hi) = shown.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), (_, v)| (lo.min(*v), hi.max(*v)));
    let (lo, hi) = if hi > lo { (lo, hi) } else { (lo - 1.0, hi + 1.0) };
    let pad = DOT_RADIUS + 1.0;
    let (width, height) = (bounds.size.width.as_f32() - pad * 2.0, bounds.size.height.as_f32() - pad * 2.0);
    if width <= 0.0 || height <= 0.0 {
        return;
    }
    let x = ScaleLinear::new([0.0, (values.len() - 1).max(1) as f64], [pad, pad + width]);
    let y = ScaleLinear::new([lo, hi], [pad + height, pad]);
    let points: Vec<(f32, f32)> = shown.iter().filter_map(|(i, v)| Some((x.tick(&(*i as f64))?, y.tick(v)?))).collect();
    let Some(last) = points.last().copied() else { return };
    Line::new().data(points).x(|p: &(f32, f32)| Some(p.0)).y(|p: &(f32, f32)| Some(p.1)).stroke(c("dim")).stroke_width(px(1.25)).curve(Curve::Linear).paint(&bounds, window);
    let radius = z(DOT_RADIUS);
    let centre = point(bounds.origin.x + px(last.0), bounds.origin.y + px(last.1));
    window.paint_quad(quad(Bounds::new(point(centre.x - radius, centre.y - radius), size(radius * 2.0, radius * 2.0)), radius, c("accent"), px(0.0), transparent_black(), BorderStyle::Solid));
}

#[cfg(test)]
mod tests {
    use super::{Series, current};

    #[test]
    fn a_tile_shows_its_last_value_that_is_not_a_gap() {
        let series = |values: Vec<Option<f64>>| Series { name: "a".into(), values, unit: None };
        assert_eq!(current(&series(vec![Some(1.0), Some(2.0), None])), Some(2.0));
        assert_eq!(current(&series(vec![None, None])), None);
    }
}
