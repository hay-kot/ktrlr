//! The chart card: a header, the plot drawn on gpui-base's plot primitives, and a legend.
//! Colours are theme tokens (`chart_1`..`chart_8`, `chart_grid`); series colours follow a series'
//! position in the fence.

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_base::plot::label::{Text, measure_text_width};
use gpui_base::plot::scale::{Scale as _, ScaleLinear};
use gpui_base::plot::shape::{Area, Line};
use gpui_base::plot::{Curve, Grid, PlotLabel};

use super::{Chart, Series, runs, scale};
use crate::markdown::fences::{Density, frame};
use crate::settings::{color as c, z};
use crate::ui::{self, Icon, tokens};

const PLOT_HEIGHT: f32 = 220.0;
const COMPACT_PLOT_HEIGHT: f32 = 130.0;
/// About one y tick per this many pixels.
const Y_TICK_SPACING: f32 = 44.0;
/// About one x tick per this many pixels: room for "HH:MM" and a gap.
const X_TICK_SPACING: f32 = 84.0;
const LINE_WIDTH: f32 = 1.5;
const AREA_OPACITY: f32 = 0.14;

pub fn render(chart: &Chart, key: usize, density: Density) -> AnyElement {
    let height = if density == Density::Compact { COMPACT_PLOT_HEIGHT } else { PLOT_HEIGHT };
    let colors: Vec<Hsla> = (1..=super::MAX_SERIES).map(|n| c(&format!("chart_{n}"))).collect();
    let plot = Plot { chart: chart.clone(), colors: colors.clone(), grid: c("chart_grid"), ink: c("dim") };
    frame()
        .debug_selector(|| "chart-card".into())
        .flex()
        .flex_col()
        .gap(z(8.0))
        .px(z(12.0))
        .py(z(10.0))
        .child(header(chart, key))
        .child(canvas(|_, _, _| (), move |bounds, _, window, cx| plot.paint(bounds, window, cx)).w_full().h(z(height)))
        .child(legend(chart, &colors))
        .into_any_element()
}

fn header(chart: &Chart, key: usize) -> Div {
    div()
        .flex()
        .items_center()
        .gap(z(8.0))
        .child(div().min_w_0().truncate().text_size(z(tokens::text::BODY)).font_weight(FontWeight::SEMIBOLD).text_color(c("foreground")).child(chart.title.clone()))
        .when_some(chart.unit.label().map(str::to_owned), |d, unit| d.child(caption(unit)))
        .when_some(chart.as_of.clone(), |d, as_of| d.child(caption(as_of)))
        .child(div().flex_1())
        .children(chart.links.iter().enumerate().map(|(i, link)| link_button(key, i, &link.label, &link.url)))
}

fn caption(text: String) -> Div {
    div().flex_none().text_size(z(tokens::text::CAPTION)).text_color(c("dim")).child(text)
}

/// Opens `url` in the system browser, as a forge card does. The parser keeps only http and https.
fn link_button(key: usize, index: usize, label: &str, url: &str) -> Stateful<Div> {
    let open = url.to_owned();
    div()
        .id(SharedString::from(format!("fence-chart-{key}-link-{index}")))
        .debug_selector(move || format!("chart-link-{index}"))
        .flex()
        .flex_none()
        .items_center()
        .gap(z(4.0))
        .h(z(22.0))
        .px(z(8.0))
        .rounded(z(tokens::radius::MD))
        .border_1()
        .border_color(c("border"))
        .text_size(z(tokens::text::CAPTION))
        .text_color(c("muted"))
        .cursor_pointer()
        .hover(|s| s.bg(c("hover")).text_color(c("foreground")))
        .tooltip(ui::tip(url.to_owned()))
        .on_click(move |_, _, cx| cx.open_url(&open))
        .child(label.to_owned())
        .child(ui::icon(Icon::ExternalLink, 11.0, c("dim")))
}

fn legend(chart: &Chart, colors: &[Hsla]) -> Div {
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap_x(z(14.0))
        .gap_y(z(4.0))
        .children(chart.series.iter().zip(colors).map(|(series, color)| {
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(z(6.0))
                .child(div().flex_none().size(z(8.0)).rounded(z(tokens::radius::SM / 2.0)).bg(*color))
                .child(div().text_size(z(tokens::text::CAPTION)).text_color(c("muted")).child(series.name.clone()))
        }))
        .when(chart.more_series > 0, |d| d.child(caption(format!("{} more series", chart.more_series))))
}

struct Plot {
    chart: Chart,
    colors: Vec<Hsla>,
    grid: Hsla,
    ink: Hsla,
}

type Point2 = (f32, f32);

impl Plot {
    fn paint(&self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
        let font = z(tokens::text::CAPTION);
        let Some((lo, hi)) = self.chart.value_range() else { return };
        let y_target = (bounds.size.height.as_f32() / z(Y_TICK_SPACING).as_f32()).round().max(2.0) as usize;
        let y_axis = scale::y_axis(lo, hi, self.chart.area, y_target);
        let y_labels: Vec<SharedString> = y_axis.ticks.iter().map(|t| SharedString::from(self.chart.unit.format(*t, y_axis.step))).collect();
        let widest = y_labels.iter().map(|label| measure_text_width(label, font, window)).fold(0.0, f32::max);
        let gap = z(6.0).as_f32();
        let left = widest + gap * 2.0;
        let top = font.as_f32() / 2.0 + 2.0;
        let right = z(10.0).as_f32();
        let bottom = font.as_f32() + z(10.0).as_f32();
        let plot_width = bounds.size.width.as_f32() - left - right;
        let plot_height = bounds.size.height.as_f32() - top - bottom;
        if plot_width < 20.0 || plot_height < 20.0 {
            return;
        }
        let plot = Bounds::new(point(bounds.origin.x + px(left), bounds.origin.y + px(top)), size(px(plot_width), px(plot_height)));

        let (first, last) = (self.chart.times[0], self.chart.times[self.chart.times.len() - 1]);
        // One value has no span: centre it in a minute.
        let (t0, t1) = if last > first { (first, last) } else { (first - 30.0, first + 30.0) };
        let x = ScaleLinear::new([t0, t1], [0.0, plot_width]);
        let y = ScaleLinear::new([y_axis.min(), y_axis.max()], [plot_height, 0.0]);

        let y_ticks: Vec<f32> = y_axis.ticks.iter().filter_map(|t| y.tick(t)).collect();
        Grid::new().y(y_ticks.iter().copied().map(px)).stroke(self.grid).paint(&plot, window);

        let mut labels: Vec<Text> = Vec::new();
        for (label, at) in y_labels.iter().zip(&y_ticks) {
            labels.push(Text::new(label.clone(), point(px(left - gap), px(top + at - font.as_f32() * 0.6)), self.ink).font_size(font).align(TextAlign::Right));
        }
        let x_target = (plot_width / z(X_TICK_SPACING).as_f32()).floor().max(1.0) as usize;
        let offset = crate::ui::time::local_offset_now() as f64;
        let (ticks, interval) = scale::time_ticks(t0, t1, x_target, offset);
        for tick in ticks {
            let Some(at) = x.tick(&tick) else { continue };
            let label = SharedString::from(scale::time_label(tick, interval, offset));
            let half = measure_text_width(&label, font, window) / 2.0;
            if at - half < -left + gap || at + half > plot_width + right {
                continue;
            }
            labels.push(Text::new(label, point(px(left + at), px(top + plot_height + z(6.0).as_f32())), self.ink).font_size(font).align(TextAlign::Center));
        }
        PlotLabel::new(labels).paint(&bounds, window, cx);

        if self.chart.area {
            for (series, color) in self.chart.series.iter().zip(&self.colors) {
                for run in runs(&series.values) {
                    let area =
                        Area::new().data(self.points(series, &run, &x, &y)).x(|p: &Point2| Some(p.0)).y0(plot_height).y1(|p: &Point2| Some(p.1)).fill(color.opacity(AREA_OPACITY)).curve(Curve::Linear);
                    area.paint(&plot, window);
                }
            }
        }
        for (series, color) in self.chart.series.iter().zip(&self.colors) {
            for run in runs(&series.values) {
                let line = Line::new().data(self.points(series, &run, &x, &y)).x(|p: &Point2| Some(p.0)).y(|p: &Point2| Some(p.1)).stroke(*color).stroke_width(px(LINE_WIDTH)).curve(Curve::Linear);
                // A lone value between gaps has no segment to draw, so it is a dot.
                let line = if run.len() == 1 { line.dot().dot_size(px(4.0)).dot_fill(*color) } else { line };
                line.paint(&plot, window);
            }
        }
    }

    fn points(&self, series: &Series, run: &[usize], x: &ScaleLinear<f64>, y: &ScaleLinear<f64>) -> Vec<Point2> {
        run.iter().filter_map(|i| Some((x.tick(&self.chart.times[*i])?, y.tick(&series.values[*i]?)?))).collect()
    }
}

#[cfg(test)]
mod tests {
    use gpui::{AppContext as _, Context, Entity, IntoElement, Modifiers, ParentElement as _, Render, Styled as _, TestAppContext, Window, div, px};
    use gpui_base::{TextView, TextViewState};

    use crate::markdown::fences::{self, Density};
    use crate::markdown::mermaid::card::ColumnWidth;

    struct Root {
        view: Entity<TextViewState>,
        density: Density,
    }

    impl Render for Root {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let extensions = fences::extensions(ColumnWidth::default(), None, self.density);
            div().w(px(640.)).h(px(900.)).text_size(px(14.)).child(TextView::new(&self.view).markdown_extensions(extensions))
        }
    }

    fn open<'a>(source: &str, density: Density, cx: &'a mut TestAppContext) -> &'a mut gpui::VisualTestContext {
        cx.update(gpui_base::init);
        let (_, cx) = cx.add_window_view(|_, cx| Root { view: cx.new(|cx| TextViewState::markdown(source, cx)), density });
        for _ in 0..3 {
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear(cx));
        }
        cx
    }

    const BODY: &str = "title: Rate\nstart: 1796744400\nstep: 60\nfill: area\nseries:\n  - name: a\n    values: [1, 2, null, 4]\n  - name: b\n    values: [3, 1, 2, 5]\nlinks:\n  - label: Grafana\n    url: https://example.grafana.net/d/abc\n";

    #[gpui::test]
    fn a_valid_chart_draws_a_card_and_its_link_opens_the_url(cx: &mut TestAppContext) {
        let cx = open(&format!("```ktrlr-chart\n{BODY}```\n"), Density::Full, cx);
        assert!(cx.debug_bounds("chart-card").is_some(), "the chart draws as a card");
        assert!(cx.debug_bounds("fence-invalid").is_none());
        let link = cx.debug_bounds("chart-link-0").expect("the link has a button");
        cx.simulate_click(link.center(), Modifiers::none());
        assert_eq!(cx.opened_url().as_deref(), Some("https://example.grafana.net/d/abc"));
    }

    #[gpui::test]
    fn a_compact_chart_is_shorter_than_a_full_one(cx: &mut TestAppContext) {
        let source = format!("```ktrlr-chart\n{BODY}```\n");
        let full = open(&source, Density::Full, cx).debug_bounds("chart-card").expect("full card").size.height;
        let compact = open(&source, Density::Compact, cx).debug_bounds("chart-card").expect("compact card").size.height;
        assert!(compact < full, "{compact:?} < {full:?}");
    }

    #[gpui::test]
    fn a_bad_body_shows_its_error_above_the_source_and_no_chart(cx: &mut TestAppContext) {
        let cx = open("```ktrlr-chart\ntitle: Rate\nstart: 0\nstep: 0\nseries:\n  - name: a\n    values: [1]\n```\n", Density::Full, cx);
        assert!(cx.debug_bounds("fence-invalid").is_some());
        assert!(cx.debug_bounds("chart-card").is_none());
    }

    #[gpui::test]
    fn a_non_web_link_makes_a_bad_body_with_no_button(cx: &mut TestAppContext) {
        let body = BODY.replace("https://example.grafana.net/d/abc", "file:///etc/passwd");
        let cx = open(&format!("```ktrlr-chart\n{body}```\n"), Density::Full, cx);
        assert!(cx.debug_bounds("fence-invalid").is_some());
        assert!(cx.debug_bounds("chart-link-0").is_none());
    }
}
