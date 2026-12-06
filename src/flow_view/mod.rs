//! The flow view: one inbox sheet as a graph of nodes and wires, read only. It opens as a tab
//! (`{ "view": "flow", "props": { "sheet": "<machine>/<sheet>" } }`) from `flow.open` or a click
//! on a sheet's heading in the Inbox panel. The daemon owns the sheet: the view reads
//! `inbox_sheet.get` and reads again when an `inbox.*` event moves `daemon::inbox_changes`.

pub mod geometry;
pub mod sheet;

use std::cell::Cell;
use std::rc::Rc;

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use serde_json::{Value, json};

use crate::daemon;
use crate::settings::{self, color as c, z};
use crate::ui::{self, Icon};
use geometry::{FIT_PADDING, MAX_ZOOM, MIN_ZOOM, NODE_WIDTH, NodeShape, Point, Viewport, ZOOM_STEP};
use sheet::{Graph, Sheet};

pub const VIEW: &str = "flow";

const GRID_SPACING: f32 = 24.0;
/// A grid that would be closer than this on screen is left out: it turns to noise.
const GRID_LEAST_SPACING: f32 = 8.0;
const WIRE_WIDTH: f32 = 1.5;
const PORT_SIZE: f32 = 8.0;
const KIND_EDGE: f32 = 3.0;
const NODE_RADIUS: f32 = 8.0;
const LINE_HEIGHT_FOR_WHEEL: f32 = 20.0;
/// Wheel pixels per e-fold of zoom while the modifier is held.
const WHEEL_ZOOM_PIXELS: f32 = 100.0;
const DISABLED_OPACITY: f32 = 0.4;

/// A sheet is `<machine>/<sheet>`, or a bare `<sheet>` for this machine. Answers the first form.
pub fn normalize_sheet(sheet: &str) -> Result<String, String> {
    let parts: Vec<&str> = sheet.split('/').collect();
    match parts.as_slice() {
        [name] if !name.is_empty() => Ok(format!("local/{name}")),
        [machine, name] if !machine.is_empty() && !name.is_empty() => Ok(sheet.to_owned()),
        _ => Err(format!("sheet {sheet:?} is <machine>/<sheet> or <sheet>, as `ktrl inbox sheet list` or the Inbox panel shows it")),
    }
}

enum Load {
    Loading,
    Ready(Sheet),
    NotFound,
    Failed(String),
}

/// What a read of the sheet answers.
type Fetched = Result<Sheet, Missing>;

enum Missing {
    NotFound,
    Failed(String),
}

fn fetch(sheet: &str) -> Fetched {
    match daemon::call("inbox_sheet.get", json!({ "sheet": sheet })) {
        Ok(reply) => Ok(Sheet::from_reply(&reply)),
        Err(e) if e.data.kind == ktrlr_proto::ErrorKind::NotFound => Err(Missing::NotFound),
        Err(e) => Err(Missing::Failed(e.message)),
    }
}

pub struct FlowView {
    sheet: String,
    load: Load,
    /// Why the last read failed while the last good answer still shows.
    read_error: Option<String>,
    places: Vec<Point>,
    viewport: Viewport,
    /// The canvas as the last paint saw it, in design px.
    canvas: Rc<Cell<Option<Point>>>,
    canvas_origin: Rc<Cell<Point2>>,
    /// The graph is fitted to the canvas as soon as both are known: on the first load and on Fit.
    fit_pending: bool,
    dragging: Option<gpui::Point<Pixels>>,
    events_seen: u64,
    _watch: Task<()>,
}

/// The canvas's top-left corner in window px, for the wheel's anchor.
type Point2 = gpui::Point<Pixels>;

impl FlowView {
    pub fn from_props(props: &Value, cx: &mut Context<Self>) -> Self {
        let sheet = props["sheet"].as_str().unwrap_or_default().to_owned();
        // A watcher outlives the test that made it, and the next test that changes daemon state wakes its task from another thread.
        let changes = (!cfg!(test)).then(daemon::watch);
        let watch = cx.spawn(async move |this, cx| {
            let Some(changes) = changes else { return };
            while changes.recv().await.is_ok() {
                let moved = this.update(cx, |this, cx| {
                    let now = daemon::inbox_changes();
                    if now != this.events_seen {
                        this.events_seen = now;
                        this.load(cx);
                    }
                });
                if moved.is_err() {
                    break;
                }
            }
        });
        let view = FlowView {
            sheet,
            load: Load::Loading,
            read_error: None,
            places: Vec::new(),
            viewport: Viewport::default(),
            canvas: Rc::new(Cell::new(None)),
            canvas_origin: Rc::new(Cell::new(Point2::default())),
            fit_pending: true,
            dragging: None,
            events_seen: daemon::inbox_changes(),
            _watch: watch,
        };
        view.load(cx);
        view
    }

    fn load(&self, cx: &mut Context<Self>) {
        // A window test seeds the state it wants, and there is no daemon to ask.
        if cfg!(test) {
            return;
        }
        let sheet = self.sheet.clone();
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move { fetch(&sheet) }).await;
            let _ = this.update(cx, |this, cx| this.apply(result, cx));
        })
        .detach();
    }

    fn apply(&mut self, result: Fetched, cx: &mut Context<Self>) {
        match result {
            Ok(sheet) => {
                self.read_error = None;
                self.places = sheet.graph.as_ref().map(Graph::places).unwrap_or_default();
                self.load = Load::Ready(sheet);
                self.fit_if_pending();
            }
            Err(Missing::NotFound) => self.load = Load::NotFound,
            Err(Missing::Failed(e)) if matches!(self.load, Load::Ready(_)) => self.read_error = Some(e),
            Err(Missing::Failed(e)) => self.load = Load::Failed(e),
        }
        cx.notify();
    }

    fn graph(&self) -> Option<&Graph> {
        match &self.load {
            Load::Ready(sheet) => sheet.graph.as_ref().filter(|g| !g.nodes.is_empty()),
            _ => None,
        }
    }

    fn bounds(&self) -> Option<(f32, f32, f32, f32)> {
        let graph = self.graph()?;
        let placed: Vec<(Point, NodeShape)> = self.places.iter().copied().zip(graph.nodes.iter().map(|n| n.shape.clone())).collect();
        geometry::content_bounds(&placed)
    }

    /// Fits the graph once the canvas size is known. True when it moved the view.
    fn fit_if_pending(&mut self) -> bool {
        if !self.fit_pending {
            return false;
        }
        let (Some(bounds), Some(canvas)) = (self.bounds(), self.canvas.get()) else { return false };
        self.viewport = Viewport::fit(bounds, canvas);
        self.fit_pending = false;
        true
    }

    fn measured(&mut self, size: Point, cx: &mut Context<Self>) {
        self.canvas.set(Some(size));
        if self.fit_if_pending() {
            cx.notify();
        }
    }

    fn center(&self) -> Point {
        self.canvas.get().map_or((0.0, 0.0), |(w, h)| (w / 2.0, h / 2.0))
    }

    fn zoom_by(&mut self, factor: f32, anchor: Point, cx: &mut Context<Self>) {
        self.viewport = self.viewport.zoomed_about(anchor, self.viewport.zoom * factor);
        cx.notify();
    }

    fn to_design(delta: gpui::Point<Pixels>) -> Point {
        let zoom = settings::zoom();
        (f32::from(delta.x) / zoom, f32::from(delta.y) / zoom)
    }

    fn wheel(&mut self, event: &ScrollEvent, cx: &mut Context<Self>) {
        let delta = Self::to_design(event.delta.pixel_delta(px(LINE_HEIGHT_FOR_WHEEL)));
        if event.modifiers.control || event.modifiers.platform {
            let anchor = Self::to_design(event.position - self.canvas_origin.get());
            self.zoom_by((delta.1 / WHEEL_ZOOM_PIXELS).exp(), anchor, cx);
        } else {
            self.viewport = self.viewport.panned(delta);
            cx.notify();
        }
    }

    fn drag_to(&mut self, position: gpui::Point<Pixels>, cx: &mut Context<Self>) {
        let Some(last) = self.dragging.replace(position) else { return };
        self.viewport = self.viewport.panned(Self::to_design(position - last));
        cx.notify();
    }

    fn end_drag(&mut self, cx: &mut Context<Self>) {
        if self.dragging.take().is_some() {
            cx.notify();
        }
    }

    fn top_bar(&self) -> Div {
        let (title, machine) = match &self.load {
            Load::Ready(sheet) => (sheet.title().to_owned(), sheet.machine.clone()),
            _ => {
                let (machine, name) = self.sheet.split_once('/').unwrap_or(("", &self.sheet));
                (name.to_owned(), machine.to_owned())
            }
        };
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(z(8.0))
            .h(z(ui::shell::BAR))
            .px(z(14.0))
            .border_b_1()
            .border_color(c("border"))
            .child(div().min_w_0().truncate().text_size(z(13.5)).font_weight(FontWeight::SEMIBOLD).child(title))
            .child(div().flex_none().text_size(z(11.5)).text_color(c("dim")).child(machine))
    }

    fn band(text: String) -> Div {
        div().flex_none().px(z(14.0)).py(z(8.0)).border_b_1().border_color(c("border")).text_size(z(12.0)).line_height(z(18.0)).text_color(c("dim")).whitespace_normal().child(text)
    }

    fn message(&self) -> Option<String> {
        match &self.load {
            Load::Loading => Some("Loading the sheet...".to_owned()),
            Load::NotFound => Some(format!("There is no sheet {:?}.", self.sheet)),
            Load::Failed(e) => Some(format!("Could not read the sheet: {e}")),
            Load::Ready(sheet) if sheet.graph.is_none() => Some("This sheet does not parse, so there is no graph to show.".to_owned()),
            Load::Ready(_) if self.graph().is_none() => Some("This sheet has no nodes.".to_owned()),
            Load::Ready(_) => None,
        }
    }

    fn grid(&self) -> impl IntoElement {
        let viewport = self.viewport;
        let dots = c("foreground").opacity(0.12);
        canvas(
            |_, _, _| (),
            move |bounds, _, window, _| {
                let spacing = GRID_SPACING * viewport.zoom;
                if spacing < GRID_LEAST_SPACING {
                    return;
                }
                let (step, dot) = (z(spacing), z(1.0));
                let start = |pan: f32| z(pan.rem_euclid(spacing));
                let mut y = bounds.origin.y + start(viewport.pan.1);
                while y < bounds.bottom() {
                    let mut x = bounds.origin.x + start(viewport.pan.0);
                    while x < bounds.right() {
                        window.paint_quad(fill(Bounds::new(point(x, y), gpui::size(dot, dot)), dots));
                        x += step;
                    }
                    y += step;
                }
            },
        )
        .absolute()
        .size_full()
    }

    /// The wires, and the canvas's size for the fit.
    fn wires(&self, graph: &Graph, cx: &mut Context<Self>) -> impl IntoElement {
        let viewport = self.viewport;
        let curves: Vec<[Point; 4]> = graph
            .wires
            .iter()
            .map(|wire| {
                let (from, to) = (&graph.nodes[wire.from], &graph.nodes[wire.to]);
                let start = geometry::output_port(self.places[wire.from], &from.shape, wire.out);
                let end = geometry::input_port(self.places[wire.to], &to.shape, 0);
                geometry::wire_curve(start, end).map(|p| viewport.to_screen(p))
            })
            .collect();
        let color = c("dim");
        let view = cx.entity().downgrade();
        let origin = self.canvas_origin.clone();
        canvas(
            |_, _, _| (),
            move |bounds, _, window, cx| {
                origin.set(bounds.origin);
                let zoom = settings::zoom();
                let size = (f32::from(bounds.size.width) / zoom, f32::from(bounds.size.height) / zoom);
                let _ = view.update(cx, |view, cx| view.measured(size, cx));
                let at = |p: Point| bounds.origin + gpui::point(z(p.0), z(p.1));
                for curve in &curves {
                    let mut path = PathBuilder::stroke(z(WIRE_WIDTH));
                    path.move_to(at(curve[0]));
                    path.cubic_bezier_to(at(curve[3]), at(curve[1]), at(curve[2]));
                    if let Ok(path) = path.build() {
                        window.paint_path(path, color);
                    }
                }
            },
        )
        .absolute()
        .size_full()
    }

    fn node_card(&self, graph: &Graph, index: usize) -> Div {
        let node = &graph.nodes[index];
        let k = self.viewport.zoom;
        let (x, y) = self.viewport.to_screen(self.places[index]);
        let height = geometry::node_height(node.shape.inputs, node.shape.outputs);
        let tint = c(node.kind.token());
        let port = |left: f32, offset: f32| {
            div()
                .absolute()
                .left(z((left - PORT_SIZE / 2.0) * k))
                .top(z((offset - PORT_SIZE / 2.0) * k))
                .size(z(PORT_SIZE * k))
                .rounded_full()
                .bg(tint)
                .border_1()
                .border_color(c("surface"))
        };
        let inputs = (0..node.shape.inputs).map(|i| port(0.0, geometry::port_offset(i, node.shape.inputs, height)));
        let outputs = (0..node.shape.outputs).map(|i| port(NODE_WIDTH, geometry::port_offset(i, node.shape.outputs, height)));
        div()
            .absolute()
            .left(z(x))
            .top(z(y))
            .w(z(NODE_WIDTH * k))
            .h(z(height * k))
            .rounded(z(NODE_RADIUS * k))
            .bg(c("raised"))
            .border_1()
            .border_color(c("border"))
            // A press on a node is not the start of a pan.
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(div().absolute().left_0().top_0().bottom_0().w(z(KIND_EDGE * k)).rounded_l(z(NODE_RADIUS * k)).bg(tint))
            .child(
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .justify_center()
                    .gap(z(2.0 * k))
                    .pl(z(14.0 * k))
                    .pr(z(12.0 * k))
                    .overflow_hidden()
                    .child(div().truncate().text_size(z(12.5 * k)).text_color(c("foreground")).child(node.id.clone()))
                    .child(div().truncate().text_size(z(11.0 * k)).text_color(c("dim")).child(node.node_type.clone())),
            )
            .children(inputs)
            .children(outputs)
    }

    fn controls(&self, cx: &mut Context<Self>) -> Div {
        let tip = |tip: &'static str| move |_: &mut Window, cx: &mut App| cx.new(|_| ui::Tip(tip.into())).into();
        let live = self.graph().is_some();
        let zoom = self.viewport.zoom;
        let button = |id: &'static str, icon: Icon, label: &'static str, enabled: bool, act: Box<dyn Fn(&mut Self, &mut Context<Self>)>| {
            let button = ui::icon_button(id, icon, false).debug_selector(move || id.into()).tooltip(tip(label));
            if enabled { button.on_click(cx.listener(move |this, _, _, cx| act(this, cx))) } else { button.cursor_default().opacity(DISABLED_OPACITY) }
        };
        div()
            .absolute()
            .top(z(8.0))
            .right(z(8.0))
            .flex()
            .items_center()
            .gap(z(2.0))
            .p(z(2.0))
            .rounded(z(8.0))
            .border_1()
            .border_color(c("border"))
            .bg(c("chrome"))
            // A press on a control is not the start of a pan.
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(button("flow-zoom-out", Icon::Minus, "Zoom out", live && zoom > MIN_ZOOM, Box::new(|this, cx| this.zoom_by(1.0 / ZOOM_STEP, this.center(), cx))))
            .child(
                div()
                    .debug_selector(|| "flow-zoom".into())
                    .flex()
                    .items_center()
                    .justify_center()
                    .h(z(24.0))
                    .min_w(z(40.0))
                    .px(z(4.0))
                    .text_size(z(11.0))
                    .text_color(c("muted"))
                    .when(!live, |d| d.opacity(DISABLED_OPACITY))
                    .child(format!("{}%", (zoom * 100.0).round() as u32)),
            )
            .child(button("flow-zoom-in", Icon::Plus, "Zoom in", live && zoom < MAX_ZOOM, Box::new(|this, cx| this.zoom_by(ZOOM_STEP, this.center(), cx))))
            .child(button(
                "flow-fit",
                Icon::Expand,
                "Fit the graph to the view",
                live,
                Box::new(|this, cx| {
                    this.fit_pending = true;
                    this.fit_if_pending();
                    cx.notify();
                }),
            ))
    }
}

impl Render for FlowView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let error = match &self.load {
            Load::Ready(sheet) => sheet.error.clone().map(|e| format!("The newest text of this sheet was refused, so the last good one runs: {e}")),
            _ => None,
        };
        let read_error = self.read_error.clone().map(|e| format!("Inbox is not reachable: {e}"));
        let graph = self.graph().cloned();
        let canvas = div()
            .id("flow-canvas")
            .debug_selector(|| "flow-canvas".into())
            .relative()
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .cursor(if self.dragging.is_some() { CursorStyle::ClosedHand } else { CursorStyle::OpenHand })
            .on_mouse_down(MouseButton::Left, cx.listener(|this, event: &MouseDownEvent, _, cx| {
                this.dragging = Some(event.position);
                cx.notify();
            }))
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                if this.dragging.is_none() {
                    return;
                }
                if event.pressed_button == Some(MouseButton::Left) {
                    this.drag_to(event.position, cx);
                } else {
                    this.end_drag(cx);
                }
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _, _, cx| this.end_drag(cx)))
            .on_mouse_up_out(MouseButton::Left, cx.listener(|this, _, _, cx| this.end_drag(cx)))
            .on_scroll(cx.listener(|this, event: &ScrollEvent, _, cx| {
                this.wheel(event, cx);
                cx.stop_propagation();
            }))
            .child(self.grid())
            .when_some(graph.as_ref(), |d, graph| d.child(self.wires(graph, cx)).children((0..graph.nodes.len()).map(|i| self.node_card(graph, i))))
            .when_some(self.message(), |d, message| {
                d.child(div().absolute().size_full().flex().items_center().justify_center().px(z(FIT_PADDING)).text_size(z(12.5)).text_color(c("dim")).child(message))
            })
            .child(self.controls(cx));
        div()
            .id("flow-view")
            .size_full()
            .flex()
            .flex_col()
            .bg(c("surface"))
            .text_color(c("foreground"))
            .font_family(settings::get().ui_font_family.clone())
            .child(self.top_bar())
            .children(error.map(Self::band))
            .children(read_error.map(Self::band))
            .child(canvas)
    }
}

#[cfg(test)]
mod tests {
    use super::normalize_sheet;

    #[test]
    fn a_bare_sheet_is_local_and_a_qualified_one_stays() {
        assert_eq!(normalize_sheet("work").unwrap(), "local/work");
        assert_eq!(normalize_sheet("box/work").unwrap(), "box/work");
        for bad in ["", "/work", "box/", "a/b/c"] {
            assert!(normalize_sheet(bad).is_err(), "{bad:?}");
        }
    }
}
