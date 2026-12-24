//! The workflow view: one workflow as a graph of nodes and wires. It opens as a tab
//! (`{ "view": "workflow", "props": { "workflow": "<machine>/<id>" } }`) from `workflow.open` or a click
//! on a row of the Workflows panel. The daemon owns the workflow: the view reads `workflow.get` and
//! reads again when an `inbox.*` event moves `daemon::inbox_changes`, so an edit to the file in the
//! person's editor shows here. The view pans, zooms, selects a node to read its description and
//! settings and runs `workflow.preview`. Its writes are a node added from the palette (`palette`) and a
//! wire drawn between ports, each sent as `workflow.change` and undone with its opposite; anything else
//! changes by editing the file.

pub mod geometry;
pub mod graph;
pub mod palette;
pub mod panel;
pub mod preview;

use crate::ui::tokens;
use std::cell::Cell;
use std::rc::Rc;

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_base::input::{InputEvent, InputState};
use serde_json::{Value, json};

use crate::daemon;
use crate::settings::{self, color as c, z};
use crate::status::RunStatus;
use crate::ui::mono;
use crate::ui::side_width::{Side, SideWidth, Size, Spec};
use crate::ui::{self, Button, ButtonKind, Icon};
use geometry::{FIT_PADDING, MAX_ZOOM, MIN_ZOOM, NODE_GAP, NODE_HEADER, NODE_LINE, NODE_PAD_Y, NODE_WIDTH, NodeShape, OUTPUT_ROW, Point, Viewport, ZOOM_STEP};
use graph::{Graph, Workflow};
use preview::{NodeState, Preview};

pub const VIEW: &str = "workflow";
/// The sidebar section id of the Workflows panel, and the content id its view answers to.
pub const SECTION: &str = "workflows";
pub const PANEL_VIEW: &str = "workflows-panel";

const SIDE: Spec = Spec { key: "flow.drawer", side: Side::Right, default: Size::Px(360.0), min: 280.0, max_share: 0.6 };
const PALETTE: Spec = Spec { key: "flow.palette", side: Side::Left, default: Size::Px(232.0), min: 200.0, max_share: 0.4 };
const SAMPLE_HEIGHT: f32 = 160.0;

const GRID_SPACING: f32 = 24.0;
/// A grid that would be closer than this on screen is left out: it turns to noise.
const GRID_LEAST_SPACING: f32 = 8.0;
const WIRE_WIDTH: f32 = 1.5;
const PORT_SIZE: f32 = 8.0;
const TILE_SIZE: f32 = 24.0;
const TILE_ICON: f32 = 14.0;
const MARK_SIZE: f32 = 14.0;
const NODE_PAD_LEFT: f32 = 10.0;
const NODE_PAD_RIGHT: f32 = 12.0;
const LINE_HEIGHT_FOR_WHEEL: f32 = 20.0;
/// Wheel pixels per e-fold of zoom while the modifier is held.
const WHEEL_ZOOM_PIXELS: f32 = 100.0;

/// A workflow is `<machine>/<id>`, or a bare `<id>` for this machine. Answers the first form.
pub fn normalize_workflow(workflow: &str) -> Result<String, String> {
    let parts: Vec<&str> = workflow.split('/').collect();
    match parts.as_slice() {
        [name] if !name.is_empty() => Ok(format!("local/{name}")),
        [machine, name] if !machine.is_empty() && !name.is_empty() => Ok(workflow.to_owned()),
        _ => Err(format!("workflow {workflow:?} is <machine>/<id> or <id>, as `ktrl workflow list` or the Workflows panel shows it")),
    }
}

enum Load {
    Loading,
    Ready(Workflow),
    NotFound,
    Failed(String),
}

/// What a read of the workflow answers.
type Fetched = Result<Workflow, Missing>;

enum Missing {
    NotFound,
    Failed(String),
}

fn fetch(workflow: &str) -> Fetched {
    match daemon::call("workflow.get", json!({ "workflow": workflow })) {
        Ok(reply) => Ok(Workflow::from_reply(&reply)),
        Err(e) if e.data.kind == ktrlr_proto::ErrorKind::NotFound => Err(Missing::NotFound),
        Err(e) => Err(Missing::Failed(e.message)),
    }
}

/// A node field as the side panel shows it: a string as written, anything else as JSON.
fn field_text(value: &Value) -> String {
    value.as_str().map_or_else(|| value.to_string(), str::to_owned)
}

impl Focusable for FlowView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

pub struct FlowView {
    workflow: String,
    load: Load,
    /// Why the last read failed while the last good answer still shows.
    read_error: Option<String>,
    /// Each node's top-left corner, by node index.
    places: Vec<Point>,
    focus: FocusHandle,
    viewport: Viewport,
    /// The canvas as the last paint saw it, in design px.
    canvas: Rc<Cell<Option<Point>>>,
    canvas_origin: Rc<Cell<Point2>>,
    /// The graph is fitted to the canvas as soon as both are known: on the first load and on Fit.
    fit_pending: bool,
    /// The last fit still holds: nothing panned or zoomed since, so a canvas that changes size (the panel folds, the window
    /// grows) fits the graph again.
    fitted: bool,
    /// Where the last pan event was, while the pointer pans.
    panning: Option<Point2>,
    /// A wire being drawn from an output port, while the button is down.
    wiring: Option<Wiring>,
    /// The wire a click picked. A node and a wire are never both selected.
    selected_wire: Option<WireRef>,
    events_seen: u64,
    /// The node the side panel shows, by id, so it stays selected across reads of the file.
    selected: Option<String>,
    side_width: SideWidth,
    preview: Option<Preview>,
    previewing: bool,
    preview_error: Option<String>,
    palette: palette::Palette,
    palette_width: SideWidth,
    /// How to undo each change this tab sent, newest last.
    undo: Vec<Vec<Value>>,
    /// The changes on their way to the daemon; nothing else is sent until they are answered.
    sending: Option<Vec<Value>>,
    change_error: Option<String>,
    /// The name last told to the tab.
    titled: Option<String>,
    _watch: Task<()>,
}

pub enum FlowViewEvent {
    /// The tab asks to be named after the workflow once it is read.
    Titled(String),
    /// Open in editor: the window opens the workflow's file in the person's editor (`file.edit`).
    Edit(String),
    /// A right-click on a node or a wire: the window opens its menu at the pointer. The value is the `workflow.remove` arguments
    /// that name it.
    Menu(Value),
    /// A notification the window shows as a toast.
    Toast(Value),
}

/// A wire by the ids of its ends, so a selection outlives a read of the file.
#[derive(Clone, Debug, PartialEq)]
pub struct WireRef {
    pub from: String,
    pub out: usize,
    pub to: String,
}

impl WireRef {
    pub fn from_args(args: &Value) -> Option<WireRef> {
        Some(WireRef { from: args["from"].as_str()?.to_owned(), out: args["out"].as_u64().unwrap_or(0) as usize, to: args["to"].as_str()?.to_owned() })
    }

    fn args(&self) -> Value {
        json!({ "from": self.from, "out": self.out, "to": self.to })
    }
}

impl EventEmitter<FlowViewEvent> for FlowView {}

/// The canvas's top-left corner in window px, for the wheel's anchor.
type Point2 = gpui::Point<Pixels>;

impl crate::ui::side_width::OwnSidebar for FlowView {
    fn fold_sidebar(&mut self, hidden: Option<bool>, cx: &mut Context<Self>) {
        if self.side_width.fold(hidden) {
            cx.notify();
        }
    }

    #[cfg(test)]
    fn sidebar_hidden(&self) -> bool {
        self.side_width.hidden()
    }
}

/// The toast for what a change left behind (`warnings` of `workflow.change`), if anything.
fn warnings_toast(warnings: &Value) -> Option<Value> {
    let lines: Vec<&str> = warnings.as_array()?.iter().filter_map(Value::as_str).collect();
    if lines.is_empty() {
        return None;
    }
    Some(json!({ "title": "Removed, but other nodes still name it", "body": lines.join("\n"), "level": "needs" }))
}

/// A wire in hand: from output `out` of node `from` (an index into the graph), with the pointer at `at` in world px.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Wiring {
    from: usize,
    out: usize,
    at: Point,
}

impl FlowView {
    pub fn from_props(props: &Value, cx: &mut Context<Self>) -> Self {
        let workflow = props["workflow"].as_str().unwrap_or_default().to_owned();
        let watch = daemon::watch_view(cx, |this: &mut Self, cx| {
            if this.read_again() {
                this.load(cx);
            }
        });
        let view = FlowView {
            workflow,
            load: Load::Loading,
            read_error: None,
            places: Vec::new(),
            focus: cx.focus_handle(),
            viewport: Viewport::default(),
            canvas: Rc::new(Cell::new(None)),
            canvas_origin: Rc::new(Cell::new(Point2::default())),
            fit_pending: true,
            fitted: false,
            panning: None,
            wiring: None,
            selected_wire: None,
            events_seen: daemon::inbox_changes(),
            selected: None,
            side_width: SideWidth::load(SIDE),
            preview: None,
            previewing: false,
            preview_error: None,
            palette: palette::Palette::new(),
            palette_width: SideWidth::load(PALETTE),
            undo: Vec::new(),
            sending: None,
            change_error: None,
            titled: None,
            _watch: watch,
        };
        view.load(cx);
        view.load_types(cx);
        view
    }

    /// Reads the node types of the workflow's machine for the palette.
    fn load_types(&self, cx: &mut Context<Self>) {
        if cfg!(test) {
            return;
        }
        let machine = self.workflow.split_once('/').map_or("local", |(machine, _)| machine).to_owned();
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move { daemon::call("workflow.node_types", json!({ "machine": machine })) }).await;
            let _ = this.update(cx, |this, cx| {
                this.palette.types = match result {
                    Ok(reply) => palette::Types::Ready(palette::NodeType::list_from_reply(&reply)),
                    Err(e) => palette::Types::Failed(e.message),
                };
                cx.notify();
            });
        })
        .detach();
    }

    /// Sends `changes` (`workflow.change`). `undoable`: a change the person made, whose opposite Undo sends later.
    fn change(&mut self, changes: Vec<Value>, undoable: bool, cx: &mut Context<Self>) -> bool {
        if self.sending.is_some() || self.graph().is_none() && !changes.iter().any(|c| c["op"] == "add_node") {
            return false;
        }
        self.sending = Some(changes.clone());
        self.change_error = None;
        cx.notify();
        if cfg!(test) {
            return true;
        }
        let workflow = self.workflow.clone();
        cx.spawn(async move |this, cx| {
            let body = json!({ "workflow": workflow, "changes": changes });
            let result = cx.background_executor().spawn(async move { daemon::call("workflow.change", body) }).await;
            let _ = this.update(cx, |this, cx| this.changed(result.map_err(|e| e.message), undoable, cx));
        })
        .detach();
        true
    }

    /// The daemon's answer to the changes in flight: keep their undo, select the node a drop made and read the file again.
    fn changed(&mut self, result: Result<Value, String>, undoable: bool, cx: &mut Context<Self>) {
        if self.sending.take().is_none() {
            return;
        }
        match result {
            Ok(reply) => {
                let added: Vec<String> = reply["added"].as_array().into_iter().flatten().filter_map(|id| id.as_str().map(str::to_owned)).collect();
                let undo = reply["undo"].as_array().cloned().unwrap_or_default();
                if undoable && !undo.is_empty() {
                    self.undo.push(undo);
                }
                if let Some(toast) = warnings_toast(&reply["warnings"]) {
                    cx.emit(FlowViewEvent::Toast(toast));
                }
                if let Some(id) = added.last() {
                    self.selected = Some(id.clone());
                }
                self.load(cx);
            }
            Err(e) => self.change_error = Some(e),
        }
        cx.notify();
    }

    /// Removes `node` or `wire`, else what is selected, with its undo. False when there is nothing to remove or a change is on its way.
    pub fn remove(&mut self, node: Option<String>, wire: Option<WireRef>, cx: &mut Context<Self>) -> bool {
        let change = match (node.or_else(|| self.selected.clone()), wire.or_else(|| self.selected_wire.clone())) {
            (Some(id), _) => json!({ "op": "remove_node", "id": id }),
            (None, Some(wire)) => json!({ "op": "remove_wire", "from": wire.from, "out": wire.out, "to": wire.to }),
            (None, None) => return false,
        };
        let sent = self.change(vec![change], true, cx);
        if sent {
            self.selected = None;
            self.selected_wire = None;
        }
        sent
    }

    /// Sends the opposite of the last change this tab made. False when there is none, or a change is on its way.
    pub fn undo(&mut self, cx: &mut Context<Self>) -> bool {
        if self.sending.is_some() {
            return false;
        }
        let Some(changes) = self.undo.pop() else { return false };
        self.change(changes, false, cx)
    }

    /// Adds a node of `kind` with its top-left corner at the world point `at`, on the grid.
    fn add_node(&mut self, kind: &str, at: Point, cx: &mut Context<Self>) -> bool {
        let snap = |v: f32| ((v / GRID_SPACING).round() * GRID_SPACING) as f64;
        self.change(vec![json!({ "op": "add_node", "type": kind, "pos": [snap(at.0), snap(at.1)] })], true, cx)
    }

    /// A palette row let go over the canvas: the node's header lands under the pointer.
    fn drop_type(&mut self, kind: &str, position: gpui::Point<Pixels>, cx: &mut Context<Self>) {
        let world = self.viewport.to_world(self.canvas_point(position));
        self.add_node(kind, (world.0 - geometry::HEADER_PORT, world.1 - geometry::HEADER_PORT), cx);
    }

    /// A double-click on a palette row, or Enter in its filter: the node goes in the middle of the view.
    fn add_in_middle(&mut self, kind: &str, cx: &mut Context<Self>) {
        let world = self.viewport.to_world(self.center());
        self.add_node(kind, (world.0 - NODE_WIDTH / 2.0, world.1 - geometry::node_height(1) / 2.0), cx);
    }

    /// Shows or hides the node palette. Every workflow tab shares the choice.
    pub fn toggle_palette(&mut self, cx: &mut Context<Self>) {
        self.palette_width.toggle();
        cx.notify();
    }

    pub fn palette_shown(&self) -> bool {
        !self.palette_width.hidden()
    }

    /// The palette's filter is made on the first draw: an input needs the window.
    fn ensure_filter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.palette.filter.is_some() {
            return;
        }
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("Filter node types"));
        cx.subscribe(&filter, |this, _, event: &InputEvent, cx| match event {
            InputEvent::Change => cx.notify(),
            InputEvent::PressEnter { .. } => {
                if let Some(kind) = this.palette.first(cx).map(|t| t.kind.clone()) {
                    this.add_in_middle(&kind, cx);
                }
            }
            _ => {}
        })
        .detach();
        self.palette.filter = Some(filter);
    }

    fn palette_panel(&self, cx: &mut Context<Self>) -> Div {
        let width = self.palette_width.drawn_width().max(PALETTE.min);
        let body = palette::body(
            &self.palette,
            width,
            |this: &mut Self, kind, cx| this.add_in_middle(kind, cx),
            |this: &mut Self, group, cx| {
                if !this.palette.folded.remove(group) {
                    this.palette.folded.insert(group.to_owned());
                }
                cx.notify();
            },
            cx,
        );
        let header = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(z(8.0))
            .h(z(ui::shell::BAR))
            .pl(z(14.0))
            .pr(z(8.0))
            .border_b_1()
            .border_color(c("border"))
            .child(div().flex_1().text_size(z(tokens::text::FIELD)).font_weight(FontWeight::SEMIBOLD).child("Nodes"))
            .child(div().flex_none().text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child(self.palette.ready().len().to_string()));
        self.palette_width.panel("flow-palette-edge", |v: &mut Self| &mut v.palette_width, cx).flex().flex_col().bg(c("chrome")).child(header).child(body)
    }

    fn load(&self, cx: &mut Context<Self>) {
        // A window test seeds the state it wants, and there is no daemon to ask.
        if cfg!(test) {
            return;
        }
        let workflow = self.workflow.clone();
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move { fetch(&workflow) }).await;
            let _ = this.update(cx, |this, cx| this.apply(result, cx));
        })
        .detach();
    }

    /// The workflow reads again when it changed, and on any news while the last read failed (`daemon::read_again`).
    fn read_again(&mut self) -> bool {
        let failed = matches!(self.load, Load::Failed(_)) || self.read_error.is_some();
        daemon::read_again(&mut self.events_seen, daemon::inbox_changes(), failed)
    }

    fn apply(&mut self, result: Fetched, cx: &mut Context<Self>) {
        match result {
            Ok(workflow) => {
                self.read_error = None;
                self.name_the_tab(&workflow, cx);
                self.adopt(workflow);
            }
            Err(Missing::NotFound) => self.load = Load::NotFound,
            Err(Missing::Failed(e)) if matches!(self.load, Load::Ready(_)) => self.read_error = Some(e),
            Err(Missing::Failed(e)) => self.load = Load::Failed(e),
        }
        cx.notify();
    }

    /// Tells the tab the workflow's name, once per change, so a rename the person made stays until the workflow's own name moves.
    fn name_the_tab(&mut self, workflow: &Workflow, cx: &mut Context<Self>) {
        let title = workflow.title().to_owned();
        if self.titled.as_ref() != Some(&title) {
            self.titled = Some(title.clone());
            cx.emit(FlowViewEvent::Titled(title));
        }
    }

    /// Shows `workflow`. A file that stopped parsing has no graph: the last one read stays on the canvas under its error,
    /// so a typo in the editor does not blank the tab.
    fn adopt(&mut self, mut workflow: Workflow) {
        let previous = match std::mem::replace(&mut self.load, Load::Loading) {
            Load::Ready(previous) => Some(previous),
            _ => None,
        };
        if workflow.graph.is_none() && workflow.error.is_some() {
            if let Some(previous) = &previous {
                workflow.graph = previous.graph.clone();
                workflow.description = workflow.description.or_else(|| previous.description.clone());
            }
        }
        if previous.as_ref() != Some(&workflow) {
            self.preview = None;
            self.preview_error = None;
        }
        self.places = workflow.graph.as_ref().map(Graph::places).unwrap_or_default();
        if !workflow.graph.as_ref().is_some_and(|g| self.selected.as_ref().is_some_and(|id| g.nodes.iter().any(|n| &n.id == id))) {
            self.selected = None;
        }
        if !workflow.graph.as_ref().is_some_and(|g| self.selected_wire.as_ref().is_some_and(|w| g.wire_index(w).is_some())) {
            self.selected_wire = None;
        }
        self.load = Load::Ready(workflow);
        self.fit_if_pending();
    }

    /// A window test seeds the state it wants, and there is no daemon to ask.
    #[cfg(test)]
    pub fn seed(&mut self, reply: &Value, cx: &mut Context<Self>) {
        self.apply(Ok(Workflow::from_reply(reply)), cx);
    }

    #[cfg(test)]
    pub fn select(&mut self, node: Option<&str>, cx: &mut Context<Self>) {
        self.selected = node.map(str::to_owned);
        cx.notify();
    }

    #[cfg(test)]
    pub fn selected_node(&self) -> Option<&str> {
        self.selected.as_deref()
    }

    fn workflow(&self) -> Option<&Workflow> {
        match &self.load {
            Load::Ready(workflow) => Some(workflow),
            _ => None,
        }
    }

    /// Starts a preview of the saved workflow. False when one already runs or there is no graph to run.
    pub fn run_preview(&mut self, cx: &mut Context<Self>) -> bool {
        if self.previewing || self.graph().is_none() {
            return false;
        }
        self.previewing = true;
        self.preview_error = None;
        cx.notify();
        if cfg!(test) {
            return true;
        }
        let workflow = self.workflow.clone();
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move { daemon::call("workflow.preview", json!({ "workflow": workflow })) }).await;
            let _ = this.update(cx, |this, cx| {
                this.previewing = false;
                match result {
                    Ok(reply) => this.preview = Some(Preview::from_reply(&reply)),
                    Err(e) => this.preview_error = Some(e.message),
                }
                cx.notify();
            });
        })
        .detach();
        true
    }

    /// The graph the canvas draws, while it has nodes.
    fn graph(&self) -> Option<&Graph> {
        self.workflow()?.graph.as_ref().filter(|g| !g.nodes.is_empty())
    }

    fn bounds(&self) -> Option<(f32, f32, f32, f32)> {
        geometry::content_bounds(&self.placed(self.graph()?))
    }

    /// Fits the graph once the canvas size is known. True when it moved the view.
    fn fit_if_pending(&mut self) -> bool {
        if !self.fit_pending {
            return false;
        }
        let (Some(bounds), Some(canvas)) = (self.bounds(), self.canvas.get()) else { return false };
        self.viewport = Viewport::fit(bounds, canvas);
        self.fit_pending = false;
        self.fitted = true;
        true
    }

    fn measured(&mut self, size: Point, cx: &mut Context<Self>) {
        if self.canvas.get() != Some(size) && self.fitted {
            self.fit_pending = true;
        }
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
        self.fitted = false;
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
            self.fitted = false;
            cx.notify();
        }
    }

    fn placed(&self, graph: &Graph) -> Vec<(Point, NodeShape)> {
        self.places.iter().copied().zip(graph.nodes.iter().map(|n| n.shape.clone())).collect()
    }

    /// A window position as a canvas point, in design px.
    fn canvas_point(&self, position: gpui::Point<Pixels>) -> Point {
        Self::to_design(position - self.canvas_origin.get())
    }

    /// The wires as curves in canvas px, each with whether the preview sent messages along it.
    fn wire_curves(&self, graph: &Graph) -> Vec<([Point; 4], bool, bool)> {
        let chosen = self.selected_wire.as_ref().and_then(|w| graph.wire_index(w));
        self.world_wires(graph)
            .into_iter()
            .zip(&graph.wires)
            .enumerate()
            .map(|(i, (curve, wire))| {
                let from = &graph.nodes[wire.from];
                let lit = self.node_state(from) == NodeState::Done && matches!(self.node_state(&graph.nodes[wire.to]), NodeState::Done | NodeState::Failed);
                (curve.map(|p| self.viewport.to_screen(p)), lit, chosen == Some(i))
            })
            .collect()
    }

    /// Each wire's curve in world px, in the graph's order.
    fn world_wires(&self, graph: &Graph) -> Vec<[Point; 4]> {
        graph
            .wires
            .iter()
            .map(|wire| geometry::wire_curve(geometry::output_port(self.places[wire.from], &graph.nodes[wire.from].shape, wire.out), geometry::input_port(self.places[wire.to])))
            .collect()
    }

    /// The wire under a window position, by its ends.
    fn wire_under(&self, position: gpui::Point<Pixels>) -> Option<WireRef> {
        let graph = self.graph()?;
        let at = self.viewport.to_world(self.canvas_point(position));
        let index = geometry::wire_at(&self.world_wires(graph), at, geometry::WIRE_REACH / self.viewport.zoom)?;
        Some(graph.wire_ref(index))
    }

    /// A right-click on a node or a wire selects it and asks the window for its menu.
    fn context_menu(&mut self, position: gpui::Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        let at = self.viewport.to_world(self.canvas_point(position));
        let node = self.graph().and_then(|graph| geometry::node_at(&self.placed(graph), at).map(|i| graph.nodes[i].id.clone()));
        let args = match (node, self.wire_under(position)) {
            (Some(id), _) => {
                self.selected = Some(id.clone());
                self.selected_wire = None;
                json!({ "node": id })
            }
            (None, Some(wire)) => {
                self.selected = None;
                let args = json!({ "wire": wire.args() });
                self.selected_wire = Some(wire);
                args
            }
            (None, None) => return,
        };
        cx.notify();
        cx.emit(FlowViewEvent::Menu(args));
    }

    /// The wire in hand as a curve in canvas px: to the target's input port once it is over one, else to the pointer.
    fn held_wire(&self, graph: &Graph) -> Option<[Point; 4]> {
        let wiring = self.wiring.as_ref()?;
        let start = geometry::output_port(self.places[wiring.from], &graph.nodes[wiring.from].shape, wiring.out);
        let end = self.wire_target().map_or(wiring.at, |to| geometry::input_port(self.places[to]));
        Some(geometry::wire_curve(start, end).map(|p| self.viewport.to_screen(p)))
    }

    fn node_state(&self, node: &graph::Node) -> NodeState {
        NodeState::of(self.preview.as_ref(), self.previewing, &node.id, node.shape.inputs > 0)
    }

    /// A press on an output port starts a wire; on a node or a wire it selects it; anywhere else it starts a pan and shows the
    /// workflow in the side panel.
    fn press(&mut self, position: gpui::Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        let at = self.viewport.to_world(self.canvas_point(position));
        if let Some((from, out)) = self.graph().and_then(|graph| geometry::output_at(&self.placed(graph), at)) {
            self.wiring = Some(Wiring { from, out, at });
            cx.notify();
            return;
        }
        let hit = self.graph().and_then(|graph| geometry::node_at(&self.placed(graph), at).map(|i| graph.nodes[i].id.clone()));
        self.selected_wire = None;
        match (hit, self.wire_under(position)) {
            (Some(id), _) => self.selected = Some(id),
            (None, Some(wire)) => {
                self.selected = None;
                self.selected_wire = Some(wire);
            }
            (None, None) => {
                self.selected = None;
                self.panning = Some(position);
            }
        }
        cx.notify();
    }

    /// Where the wire in hand would land: the index of a node that takes it.
    fn wire_target(&self) -> Option<usize> {
        let wiring = self.wiring.as_ref()?;
        geometry::wire_target(&self.placed(self.graph()?), wiring.at, wiring.from)
    }

    /// Lets go of the wire in hand: over a node with an input it becomes a wire in the file (`add_wire`), with its undo.
    fn release_wire(&mut self, cx: &mut Context<Self>) -> bool {
        let target = self.wire_target();
        let Some(wiring) = self.wiring.take() else { return false };
        cx.notify();
        let (Some(graph), Some(to)) = (self.graph(), target) else { return false };
        let (from, to) = (graph.nodes[wiring.from].id.clone(), graph.nodes[to].id.clone());
        if graph.wires.iter().any(|w| w.from == wiring.from && w.out == wiring.out && graph.nodes[w.to].id == to) {
            return false;
        }
        self.change(vec![json!({ "op": "add_wire", "from": from, "out": wiring.out, "to": to })], true, cx)
    }

    fn pan_to(&mut self, position: gpui::Point<Pixels>, cx: &mut Context<Self>) {
        let Some(last) = self.panning.replace(position) else { return };
        self.viewport = self.viewport.panned(Self::to_design(position - last));
        self.fitted = false;
        cx.notify();
    }

    /// `canvas_has_keys`: the graph holds the keyboard, not the palette's filter, so Delete and Backspace are not typing.
    fn key(&mut self, event: &KeyDownEvent, canvas_has_keys: bool, cx: &mut Context<Self>) -> bool {
        let key = &event.keystroke;
        if key.modifiers.modified() {
            return false;
        }
        match key.key.as_str() {
            "delete" | "backspace" if canvas_has_keys => self.remove(None, None, cx),
            "escape" => {
                let dropped = self.wiring.take().is_some() || self.panning.take().is_some() || self.selected.take().is_some() || self.selected_wire.take().is_some();
                if dropped {
                    cx.notify();
                }
                dropped
            }
            _ => false,
        }
    }

    fn top_bar(&self, cx: &mut Context<Self>) -> Div {
        let can_preview = !self.previewing && self.graph().is_some();
        let preview_tip = if self.previewing {
            "Running the workflow"
        } else if self.graph().is_none() {
            "There is nothing to run"
        } else {
            "Run the workflow on each source's last poll, without saving anything"
        };
        let (title, machine) = match self.workflow() {
            Some(workflow) => (workflow.title().to_owned(), workflow.machine.clone()),
            None => {
                let (machine, name) = self.workflow.split_once('/').unwrap_or(("", &self.workflow));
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
            .child(
                ui::icon_button("flow-palette", Icon::Layers, self.palette_shown())
                    .debug_selector(|| "flow-palette".into())
                    .tooltip(|_, cx| cx.new(|_| ui::Tip("Node palette".into())).into())
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_palette(cx))),
            )
            .child(div().min_w_0().truncate().text_size(z(tokens::text::FIELD)).font_weight(FontWeight::SEMIBOLD).child(title))
            .child(div().flex_none().text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child(machine))
            .child(div().flex_1())
            .child(self.bar_button(
                "flow-edit",
                "Open in editor",
                ButtonKind::Secondary,
                "Edit the workflow's file in your editor (settings.json editor); the graph follows the file",
                true,
                |this, cx| cx.emit(FlowViewEvent::Edit(this.workflow.clone())),
                cx,
            ))
            .child(self.bar_button(
                "flow-preview",
                "Preview",
                ButtonKind::Secondary,
                preview_tip,
                can_preview,
                |this, cx| {
                    this.run_preview(cx);
                },
                cx,
            ))
            .child(
                ui::icon_button("flow-panel", Icon::Sidebar, !self.side_width.hidden())
                    .debug_selector(|| "flow-panel".into())
                    .tooltip(|_, cx| cx.new(|_| ui::Tip("Descriptions panel (B)".into())).into())
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_panel(cx))),
            )
    }

    /// Shows or hides the descriptions panel; the graph takes its width. Every workflow tab shares the
    /// choice, kept in shared.json with the panel's width (`flow.drawer`).
    pub fn toggle_panel(&mut self, cx: &mut Context<Self>) {
        self.side_width.toggle();
        cx.notify();
    }

    pub fn panel_shown(&self) -> bool {
        !self.side_width.hidden()
    }

    /// A bar button that stays put and fades when there is nothing to do; its tooltip says why.
    fn bar_button(
        &self,
        id: &'static str,
        label: &'static str,
        kind: ButtonKind,
        tooltip: &'static str,
        enabled: bool,
        act: fn(&mut Self, &mut Context<Self>),
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let button = Button::new(id, label, kind).compact().disabled(!enabled).on_click(cx.listener(move |this, _, _, cx| act(this, cx)));
        div()
            .id(SharedString::from(format!("{id}-slot")))
            .flex_none()
            .when(!enabled, |d| d.opacity(tokens::fade::DISABLED))
            .tooltip(move |_: &mut Window, cx: &mut App| cx.new(|_| ui::Tip(tooltip.into())).into())
            .child(button)
    }

    fn band(text: String) -> Div {
        div().flex_none().px(z(14.0)).py(z(8.0)).border_b_1().border_color(c("border")).text_size(z(tokens::text::BODY)).line_height(z(18.0)).text_color(c("dim")).whitespace_normal().child(text)
    }

    fn message(&self) -> Option<String> {
        match &self.load {
            Load::Loading => Some("Loading the workflow...".to_owned()),
            Load::NotFound => Some(format!("There is no workflow {:?}.", self.workflow)),
            Load::Failed(e) => Some(format!("Could not read the workflow: {e}")),
            Load::Ready(workflow) if workflow.graph.is_none() => Some("This workflow does not parse, so there is no graph to show. Fix its file and the graph comes back.".to_owned()),
            Load::Ready(_) if self.graph().is_none() => Some("This workflow has no nodes. Add them to its file.".to_owned()),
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
        let curves = self.wire_curves(graph);
        let held = self.held_wire(graph);
        let drag = c(settings::DRAG);
        let quiet = c("dim");
        let focus = c("focus");
        let lit = c(RunStatus::Succeeded.token());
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
                for (curve, ran, chosen) in &curves {
                    let mut path = PathBuilder::stroke(z(if *chosen { WIRE_WIDTH * 2.0 } else { WIRE_WIDTH }));
                    path.move_to(at(curve[0]));
                    path.cubic_bezier_to(at(curve[3]), at(curve[1]), at(curve[2]));
                    if let Ok(path) = path.build() {
                        window.paint_path(
                            path,
                            if *chosen {
                                focus
                            } else if *ran {
                                lit
                            } else {
                                quiet
                            },
                        );
                    }
                }
                if let Some(curve) = held {
                    let mut path = PathBuilder::stroke(z(WIRE_WIDTH));
                    path.move_to(at(curve[0]));
                    path.cubic_bezier_to(at(curve[3]), at(curve[1]), at(curve[2]));
                    if let Ok(path) = path.build() {
                        window.paint_path(path, drag);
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
        let outputs = node.shape.outputs;
        let tint = c(node.kind.token());
        let port = |left: f32, offset: f32| {
            div().absolute().left(z((left - PORT_SIZE / 2.0) * k)).top(z((offset - PORT_SIZE / 2.0) * k)).size(z(PORT_SIZE * k)).rounded_full().bg(tint).border_1().border_color(c("surface"))
        };
        let selected = self.selected.as_deref() == Some(node.id.as_str());
        let state = self.node_state(node);
        let run = self.preview.as_ref().and_then(|p| p.of(&node.id));
        let problem = self.workflow().and_then(|w| w.node_error(&node.id)).map(str::to_owned);
        let failed = state == NodeState::Failed || problem.is_some();
        let (run_line, run_color) = Self::run_line(state, run, problem);
        let line = |text: String| div().h(z(NODE_LINE * k)).flex().items_center().min_w_0().child(div().min_w_0().truncate().child(text));
        let mark = div().flex_none().size(z(MARK_SIZE * k)).flex().items_center().justify_center().children(state.run_status().map(|status| match state {
            NodeState::Skipped => ui::icon(Icon::Ban, MARK_SIZE * k, c(status.token())).into_any_element(),
            _ => ui::status_mark::run_mark(status, MARK_SIZE * k),
        }));
        let tile = div().flex_none().size(z(TILE_SIZE * k)).rounded(z(tokens::radius::MD * k)).bg(tokens::tint(tint, tokens::Tint::Fill)).flex().items_center().justify_center().child(ui::icon(
            node.card.icon(),
            TILE_ICON * k,
            tint,
        ));
        let header = div()
            .h(z(NODE_HEADER * k))
            .flex()
            .items_center()
            .gap(z(8.0 * k))
            .child(tile)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(
                        div().truncate().text_size(z(tokens::text::BODY * k)).font_weight(FontWeight::SEMIBOLD).text_color(if selected { c("focus") } else { c("foreground") }).child(node.id.clone()),
                    )
                    .child(div().truncate().text_size(z(tokens::text::CAPTION * k)).text_color(c("dim")).child(node.card.label.clone())),
            )
            .child(mark);
        let output_rows = (outputs > 1).then(|| {
            div().flex().flex_col().mr(z(-NODE_PAD_RIGHT * k)).children((0..outputs).map(|i| {
                div().h(z(OUTPUT_ROW * k)).flex().items_center().justify_end().pr(z(NODE_PAD_RIGHT * k)).text_size(z(tokens::text::CAPTION * k)).text_color(c("dim")).child(format!("Output {}", i + 1))
            }))
        });
        let landing = self.wiring.is_some() && self.wire_target() == Some(index);
        let input = (node.shape.inputs > 0).then(|| port(0.0, geometry::HEADER_PORT).when(landing, |p| p.bg(c(settings::DRAG))));
        let output_ports = (0..outputs).map(|i| port(NODE_WIDTH, geometry::output_offset(i, outputs)));
        div()
            .absolute()
            .left(z(x))
            .top(z(y))
            .w(z(NODE_WIDTH * k))
            .h(z(geometry::node_height(outputs) * k))
            .rounded(z(tokens::radius::LG * k))
            .bg(if selected { c("row_step") } else { c("raised") })
            .border_1()
            .border_color(if selected {
                c("focus")
            } else if failed {
                ui::danger()
            } else {
                c("border")
            })
            .when(state == NodeState::Skipped, |d| d.opacity(tokens::fade::INACTIVE))
            .child(
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .gap(z(NODE_GAP * k))
                    .py(z(NODE_PAD_Y * k))
                    .pl(z(NODE_PAD_LEFT * k))
                    .pr(z(NODE_PAD_RIGHT * k))
                    .overflow_hidden()
                    .child(header)
                    .child(line(node.card.summary.clone()).font_family(mono()).text_size(z(tokens::text::CAPTION * k)).text_color(c("muted")))
                    .child(line(run_line).text_size(z(tokens::text::CAPTION * k)).text_color(run_color))
                    .children(output_rows),
            )
            .children(input)
            .children(output_ports)
    }

    /// A card's run line: what the preview did with the node, or what is wrong with it.
    fn run_line(state: NodeState, run: Option<&preview::NodeRun>, problem: Option<String>) -> (String, Hsla) {
        let first_line = |text: &str| text.lines().next().unwrap_or_default().to_owned();
        match (state, run) {
            (NodeState::Failed, Some(run)) => (first_line(run.error.as_deref().unwrap_or_default()), ui::danger()),
            _ if problem.is_some() && state != NodeState::Running => (first_line(&problem.unwrap_or_default()), ui::danger()),
            (NodeState::Running, _) => ("Running".to_owned(), c("muted")),
            (NodeState::Done, Some(run)) => (run.summary(), c("muted")),
            (NodeState::Skipped, _) => ("No input this run".to_owned(), c("dim")),
            _ => ("Not run yet".to_owned(), c("dim")),
        }
    }

    /// The side panel: the selected node, else the workflow. Descriptions are Markdown.
    fn side(&self, cx: &mut Context<Self>) -> Div {
        let workflow = self.workflow();
        let node = self.selected.as_deref().and_then(|id| self.graph()?.nodes.iter().find(|n| n.id == id));
        let (title, detail) = match (node, workflow) {
            (Some(node), _) => (node.id.clone(), node.node_type.clone()),
            (None, Some(workflow)) => (workflow.title().to_owned(), "workflow".to_owned()),
            (None, None) => (self.workflow.clone(), "workflow".to_owned()),
        };
        let header = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(z(8.0))
            .h(z(ui::shell::BAR))
            .pl(z(16.0))
            .pr(z(8.0))
            .border_b_1()
            .border_color(c("border"))
            .child(div().min_w_0().truncate().text_size(z(tokens::text::FIELD)).font_weight(FontWeight::SEMIBOLD).child(title))
            .child(div().flex_none().text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child(detail))
            .child(div().flex_1())
            .child(
                // Kept in place and faded while the workflow shows, so the header does not shift.
                ui::icon_button("flow-side-back", Icon::Close, false).when(node.is_none(), |b| b.cursor_default().opacity(0.0)).when(node.is_some(), |b| {
                    b.tooltip(|_, cx| cx.new(|_| ui::Tip("Show the workflow".into())).into()).on_click(cx.listener(|this, _, _, cx| {
                        this.selected = None;
                        cx.notify();
                    }))
                }),
            );
        let machine = crate::address::machine(&self.workflow).map(str::to_owned);
        let description = |id: &'static str, text: Option<&String>, hint: &'static str| match text {
            Some(text) => div().child(crate::markdown::Body::new(id, text.clone()).from_machine(machine.clone())).into_any_element(),
            None => div().text_size(z(tokens::text::BODY)).line_height(z(18.0)).text_color(c("dim")).whitespace_normal().child(hint).into_any_element(),
        };
        let section = |label: &'static str| div().flex().flex_col().gap(z(6.0)).child(ui::section_label(label));
        let body = div().id("flow-side-body").flex_1().min_h_0().overflow_y_scroll().flex().flex_col().gap(z(16.0)).p(z(16.0));
        let body = match (node, workflow) {
            (Some(node), _) => {
                let run = self.preview.as_ref().and_then(|p| p.of(&node.id));
                let error = workflow.and_then(|w| w.node_error(&node.id)).map(str::to_owned);
                body.child(description("flow-node-description", node.description.as_ref(), "This node has no description. Add `description:` to it in the workflow's file to say why it is there."))
                    .children(error.map(|e| section("Problem").child(div().text_size(z(tokens::text::BODY)).text_color(ui::danger()).whitespace_normal().child(e))))
                    .when(!node.fields.is_empty(), |d| d.child(section("Settings").children(node.fields.iter().map(|(key, value)| Self::setting(key, value)))))
                    .children(run.map(Self::run_section))
            }
            (None, Some(workflow)) => body
                .child(description("flow-workflow-description", workflow.description.as_ref(), "This workflow has no description. Add `description:` to its file to say what it is for."))
                .when(!workflow.path.is_empty(), |d| {
                    d.child(section("File").child(div().font_family(mono()).text_size(z(tokens::text::DETAIL)).text_color(c("muted")).whitespace_normal().child(workflow.path.clone())))
                }),
            (None, None) => body,
        };
        self.side_width.panel("flow-side-edge", |v: &mut Self| &mut v.side_width, cx).flex().flex_col().bg(c("chrome")).child(header).child(body)
    }

    /// One of a node's settings: its key, then its value. A value over several lines (a script's code) is a code block.
    fn setting(key: &str, value: &Value) -> Div {
        let text = field_text(value);
        let value = if text.contains('\n') {
            div()
                .id(SharedString::from(format!("flow-setting-{key}")))
                .max_h(z(SAMPLE_HEIGHT * 2.0))
                .overflow_y_scroll()
                .px(z(10.0))
                .py(z(8.0))
                .rounded(z(tokens::radius::LG))
                .border_1()
                .border_color(c("border"))
                .bg(c("canvas"))
                .font_family(mono())
                .text_size(z(tokens::text::DETAIL))
                .whitespace_normal()
                .child(text)
                .into_any_element()
        } else {
            div().min_w_0().text_size(z(tokens::text::BODY)).whitespace_normal().child(text).into_any_element()
        };
        div().flex().flex_col().gap(z(2.0)).child(div().text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child(key.to_owned())).child(value)
    }

    /// What the preview says about one node: errors, logs and the messages it sent on.
    fn run_section(run: &preview::NodeRun) -> Div {
        let label = |text: &'static str| div().flex().text_size(z(tokens::text::BODY)).text_color(c("muted")).child(text);
        let block = |id: String, text: String, color: Hsla| {
            div()
                .id(SharedString::from(id))
                .max_h(z(SAMPLE_HEIGHT))
                .overflow_y_scroll()
                .px(z(10.0))
                .py(z(8.0))
                .rounded(z(tokens::radius::LG))
                .border_1()
                .border_color(c("border"))
                .bg(c("canvas"))
                .font_family(mono())
                .text_size(z(tokens::text::DETAIL))
                .text_color(color)
                .whitespace_normal()
                .child(text)
        };
        let samples = |port: usize, (count, sample): &(usize, Vec<Value>)| {
            let text = if sample.is_empty() { "none".to_owned() } else { serde_json::to_string_pretty(sample).unwrap_or_default() };
            div().flex().flex_col().gap(z(6.0)).child(label("Sent").child(format!(" (output {}, {count})", port + 1))).child(block(format!("flow-run-sent-{port}"), text, c("foreground")))
        };
        div()
            .flex()
            .flex_col()
            .gap(z(14.0))
            .pt(z(12.0))
            .border_t_1()
            .border_color(c("border"))
            .child(div().text_size(z(tokens::text::BODY)).text_color(c("dim")).child(run.summary()))
            .children(run.error.clone().map(|e| div().flex().flex_col().gap(z(6.0)).child(label("Error")).child(block("flow-run-error".into(), e, c("danger")))))
            .when(!run.logs.is_empty(), |d| d.child(div().flex().flex_col().gap(z(6.0)).child(label("Logs")).child(block("flow-run-logs".into(), run.logs.join("\n"), c("foreground")))))
            .children(run.emitted.iter().enumerate().map(|(i, port)| samples(i, port)))
            .when(!run.items.is_empty(), |d| d.child(div().flex().flex_col().gap(z(6.0)).child(label("Items")).child(block("flow-run-items".into(), run.items.join("\n"), c("foreground")))))
    }

    fn controls(&self, cx: &mut Context<Self>) -> Div {
        let tip = |tip: &'static str| move |_: &mut Window, cx: &mut App| cx.new(|_| ui::Tip(tip.into())).into();
        let live = self.graph().is_some();
        let zoom = self.viewport.zoom;
        let button = |id: &'static str, icon: Icon, label: &'static str, enabled: bool, act: Box<dyn Fn(&mut Self, &mut Context<Self>)>| {
            let button = ui::icon_button(id, icon, false).debug_selector(move || id.into()).tooltip(tip(label));
            if enabled { button.on_click(cx.listener(move |this, _, _, cx| act(this, cx))) } else { button.cursor_default().opacity(tokens::fade::DISABLED) }
        };
        div()
            .absolute()
            .top(z(8.0))
            .right(z(8.0))
            .flex()
            .items_center()
            .gap(z(2.0))
            .p(z(2.0))
            .rounded(z(tokens::radius::LG))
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
                    .text_size(z(tokens::text::CAPTION))
                    .text_color(c("muted"))
                    .when(!live, |d| d.opacity(tokens::fade::DISABLED))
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
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let _view = crate::bench::view("flow", cx);
        self.ensure_filter(window, cx);
        let error = self.workflow().and_then(|w| w.error.clone()).map(|e| match self.workflow().is_some_and(|w| w.graph.is_some()) {
            true => format!("The newest text of this workflow's file was refused, so the last good one runs: {e}"),
            false => format!("This workflow's file does not parse: {e}"),
        });
        let read_error = self.read_error.clone().map(|e| format!("Inbox is not reachable: {e}"));
        let preview_error = self.preview_error.clone().map(|e| format!("Could not preview the workflow: {e}"));
        let change_error = self.change_error.clone().map(|e| format!("Could not change the workflow: {e}"));
        let graph = self.graph().cloned();
        let cursor = if self.wiring.is_some() {
            CursorStyle::Crosshair
        } else if self.panning.is_some() {
            CursorStyle::ClosedHand
        } else {
            CursorStyle::OpenHand
        };
        let side = self.side(cx);
        let palette = self.palette_panel(cx);
        let canvas = div()
            .id("flow-canvas")
            .debug_selector(|| "flow-canvas".into())
            .relative()
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_hidden()
            .cursor(cursor)
            // Clear at rest, so a drop's outline moves nothing.
            .border_1()
            .border_color(transparent_black())
            .drag_over::<palette::PaletteDrag>(|style, _, _, _| style.border_color(c(settings::DRAG)))
            .on_drop(cx.listener(|this, drag: &palette::PaletteDrag, window, cx| this.drop_type(&drag.kind, window.mouse_position(), cx)))
            .on_mouse_down(MouseButton::Left, cx.listener(|this, event: &MouseDownEvent, window, cx| this.press(event.position, window, cx)))
            .on_mouse_down(MouseButton::Right, cx.listener(|this, event: &MouseDownEvent, window, cx| this.context_menu(event.position, window, cx)))
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                if this.wiring.is_some() {
                    let at = this.viewport.to_world(this.canvas_point(event.position));
                    match (&mut this.wiring, event.pressed_button) {
                        (Some(wiring), Some(MouseButton::Left)) => wiring.at = at,
                        _ => this.wiring = None,
                    }
                    cx.notify();
                    return;
                }
                if this.panning.is_none() {
                    return;
                }
                if event.pressed_button == Some(MouseButton::Left) {
                    this.pan_to(event.position, cx);
                } else {
                    this.panning = None;
                    cx.notify();
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.release_wire(cx);
                    this.panning = None;
                    cx.notify();
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.wiring = None;
                    this.panning = None;
                    cx.notify();
                }),
            )
            .on_scroll(cx.listener(|this, event: &ScrollEvent, _, cx| {
                this.wheel(event, cx);
                cx.stop_propagation();
            }))
            .child(self.grid())
            .when_some(graph.as_ref(), |d, graph| d.child(self.wires(graph, cx)).children((0..graph.nodes.len()).map(|i| self.node_card(graph, i))))
            .when_some(self.message(), |d, message| {
                d.child(div().absolute().size_full().flex().items_center().justify_center().px(z(FIT_PADDING)).text_size(z(tokens::text::BODY)).text_color(c("dim")).child(message))
            })
            .child(self.controls(cx));
        div()
            .id("flow-view")
            .debug_selector(|| "flow-view".into())
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                let canvas_has_keys = this.focus.is_focused(window);
                if this.key(event, canvas_has_keys, cx) {
                    cx.stop_propagation();
                }
            }))
            .size_full()
            .flex()
            .flex_col()
            .bg(c("surface"))
            .text_color(c("foreground"))
            .font_family(settings::get().ui_font_family.clone())
            .child(self.top_bar(cx))
            .children(error.map(Self::band))
            .children(preview_error.map(Self::band))
            .children(change_error.map(Self::band))
            .children(read_error.map(Self::band))
            .child(div().flex().flex_1().min_h_0().when(self.palette_shown(), |d| d.child(palette)).child(canvas).when(!self.side_width.hidden(), |d| d.child(side)))
            .when(self.side_width.resizing(), |d| d.child(SideWidth::drag_listener(|v: &mut Self| &mut v.side_width, cx)))
            .when(self.palette_width.resizing(), |d| d.child(SideWidth::drag_listener(|v: &mut Self| &mut v.palette_width, cx)))
    }
}

#[cfg(test)]
mod tests {
    use super::normalize_workflow;

    #[test]
    fn a_bare_workflow_is_local_and_a_qualified_one_stays() {
        assert_eq!(normalize_workflow("wf-3k9x0abq").unwrap(), "local/wf-3k9x0abq");
        assert_eq!(normalize_workflow("box/wf-3k9x0abq").unwrap(), "box/wf-3k9x0abq");
        for bad in ["", "/wf-3k9x0abq", "box/", "a/b/c"] {
            assert!(normalize_workflow(bad).is_err(), "{bad:?}");
        }
    }

    /// A tab restored with the window reads before the daemon answers: the next news reads the workflow again.
    #[gpui::test]
    fn a_failed_read_tries_again_on_the_next_news(cx: &mut gpui::TestAppContext) {
        cx.update(ktrlr_shell::init);
        let (view, visual) = cx.add_window_view(|_, cx| super::FlowView::from_props(&serde_json::json!({ "workflow": "local/wf-1" }), cx));
        view.update(visual, |v, cx| {
            v.apply(Err(super::Missing::Failed("no ktrl daemon answers".into())), cx);
            assert!(v.read_again());
        });
    }

    fn workflow(description: Option<&str>) -> serde_json::Value {
        serde_json::json!({
            "id": "wf-1", "machine": "box", "path": "/home/me/.config/ktrlr/workflows/wf-1.yaml", "text": "", "error": null,
            "graph": { "name": "Work", "description": description, "nodes": [
                { "id": "prs", "type": "github", "pos": null, "description": "Mine, open.", "fields": { "query": "is:open author:@me" } },
                { "id": "mine", "type": "deliver", "pos": null, "fields": { "inbox": "in-1" } }
            ], "wires": [{ "from": "prs", "to": "mine" }] },
            "ports": { "prs": { "inputs": 0, "outputs": 1 }, "mine": { "inputs": 1, "outputs": 0 } },
            "node_errors": {}
        })
    }

    #[gpui::test]
    fn a_link_in_a_description_belongs_to_the_workflows_machine(cx: &mut gpui::TestAppContext) {
        use crate::links::click_tests::{Opened, PREVIEW, PREVIEW_HERE, click_body};
        cx.update(ktrlr_shell::init);
        for (machine, opened) in [("box", Opened::On("box".into(), 3000)), ("local", Opened::Here(PREVIEW_HERE.into()))] {
            let (view, visual) = cx.add_window_view(|_, cx| super::FlowView::from_props(&serde_json::json!({ "workflow": format!("{machine}/wf-1") }), cx));
            let mut reply = workflow(Some(PREVIEW));
            reply["machine"] = machine.into();
            view.update(visual, |v, cx| v.seed(&reply, cx));
            assert_eq!(click_body(visual, "flow-workflow-description"), opened, "{machine}");
        }
    }

    /// t-8a70u8yw: the descriptions panel hides so the graph takes its width, and the next workflow tab starts with it
    /// hidden too.
    #[gpui::test]
    fn the_descriptions_panel_hides_and_the_graph_takes_its_width(cx: &mut gpui::TestAppContext) {
        use serde_json::json;
        cx.update(ktrlr_shell::init);
        let (view, visual) = cx.add_window_view(|_, cx| super::FlowView::from_props(&json!({ "workflow": "box/wf-1" }), cx));
        view.update(visual, |v, cx| v.seed(&workflow(Some("Triage.")), cx));
        let draw = |visual: &mut gpui::VisualTestContext| {
            visual.update(|window, cx| window.draw(cx).clear(cx));
            visual.run_until_parked();
            (visual.debug_bounds("flow-canvas").expect("the canvas draws").size.width, visual.debug_bounds("flow-side-edge").is_some())
        };
        let (with_panel, shown) = draw(visual);
        assert!(shown, "the panel shows by default");
        view.update(visual, |v, cx| v.toggle_panel(cx));
        let (without_panel, shown) = draw(visual);
        assert!(!shown, "the panel is gone");
        assert!(without_panel > with_panel, "the graph takes the panel's width: {without_panel:?} > {with_panel:?}");
        assert!(super::SideWidth::load(super::SIDE).hidden(), "the choice is kept for the next tab");
        view.update(visual, |v, cx| v.toggle_panel(cx));
        assert!(draw(visual).1, "and it comes back");
        view.update(visual, |v, cx| crate::ui::side_width::OwnSidebar::fold_sidebar(v, None, cx));
        assert!(!draw(visual).1, "Toggle Sidebar folds the panel");
        view.update(visual, |v, cx| crate::ui::side_width::OwnSidebar::fold_sidebar(v, Some(false), cx));
        assert!(draw(visual).1, "and shows it");
    }

    /// An edit to the file that does not parse keeps the last graph on the canvas, under its error; the next good read replaces it.
    #[gpui::test]
    fn a_file_that_stops_parsing_keeps_the_last_graph_and_says_why(cx: &mut gpui::TestAppContext) {
        use serde_json::json;
        cx.update(ktrlr_shell::init);
        let (view, visual) = cx.add_window_view(|_, cx| super::FlowView::from_props(&json!({ "workflow": "box/wf-1" }), cx));
        view.update(visual, |v, cx| {
            v.seed(&workflow(Some("Triage.")), cx);
            v.select(Some("prs"), cx);
            v.preview = Some(super::Preview::default());
            let broken = json!({ "id": "wf-1", "machine": "box", "path": "/p", "text": "nodes: [", "error": "bad yaml", "graph": null, "ports": {} });
            v.seed(&broken, cx);
            let shown = v.workflow().unwrap();
            assert_eq!(shown.error.as_deref(), Some("bad yaml"));
            assert_eq!(shown.graph.as_ref().map(|g| g.nodes.len()), Some(2), "the last graph stays");
            assert_eq!(shown.description.as_deref(), Some("Triage."));
            assert_eq!(v.selected_node(), Some("prs"), "the node stays selected");
            assert!(v.preview.is_none(), "a changed file clears the preview");

            v.seed(&workflow(None), cx);
            assert_eq!(v.workflow().unwrap().error, None);
            assert_eq!(v.workflow().unwrap().description, None, "a good read is taken as it is");

            let mut fewer = workflow(None);
            fewer["graph"]["nodes"] = json!([{ "id": "mine", "type": "deliver", "fields": {} }]);
            fewer["graph"]["wires"] = json!([]);
            v.seed(&fewer, cx);
            assert_eq!(v.selected_node(), None, "a node that left the file is no longer selected");
        });
    }

    /// Each run state gets its own line on the card; a node's problem shows until a preview runs it.
    #[gpui::test]
    fn every_run_state_has_its_own_run_line(cx: &mut gpui::TestAppContext) {
        use super::NodeState::*;
        use serde_json::json;
        cx.update(ktrlr_shell::init);
        cx.update(|_| {
            let preview = super::Preview::from_reply(&json!({ "nodes": [
                { "id": "a", "kind": "script", "received": 3, "emitted": [{ "count": 2, "sample": [] }], "dropped": 1, "logs": [], "error": null, "items": [] },
                { "id": "b", "kind": "script", "received": 1, "emitted": [{ "count": 0, "sample": [] }], "dropped": 1, "logs": [], "error": "boom\nat line 2", "items": [] }
            ] }));
            let line = |state, id: &str, problem: Option<&str>| super::FlowView::run_line(state, preview.of(id), problem.map(str::to_owned)).0;
            assert_eq!(line(Idle, "x", None), "Not run yet");
            assert_eq!(line(Idle, "x", Some("no inbox in-gone")), "no inbox in-gone");
            assert_eq!(line(Running, "a", Some("no inbox in-gone")), "Running");
            assert_eq!(line(Done, "a", None), "3 in \u{b7} 2 out \u{b7} 1 dropped");
            assert_eq!(line(Failed, "b", None), "boom", "the error's first line");
            assert_eq!(line(Skipped, "x", None), "No input this run");
        });
    }

    /// The graph fits again when the canvas changes size (the panel folds), until the person pans or zooms.
    #[gpui::test]
    fn the_fit_follows_the_canvas_until_the_view_is_moved(cx: &mut gpui::TestAppContext) {
        use serde_json::json;
        cx.update(ktrlr_shell::init);
        let (view, visual) = cx.add_window_view(|_, cx| super::FlowView::from_props(&json!({ "workflow": "box/wf-1" }), cx));
        view.update(visual, |v, cx| {
            v.seed(&workflow(None), cx);
            v.measured((300.0, 400.0), cx);
            let narrow = v.viewport;
            v.measured((1200.0, 400.0), cx);
            assert_ne!(v.viewport, narrow, "a wider canvas fits again");
            v.zoom_by(1.25, (10.0, 10.0), cx);
            let moved = v.viewport;
            v.measured((600.0, 400.0), cx);
            assert_eq!(v.viewport, moved, "a zoom keeps the view where the person put it");
        });
    }

    fn node_types() -> serde_json::Value {
        serde_json::json!({ "machine": "box", "types": [
            { "type": "github", "label": "GitHub search", "icon": "pull-request", "group": "Sources", "about": "Polls.", "inputs": 0, "fields": {} },
            { "type": "notify", "label": "Notification", "icon": "bell", "group": "Deliver", "about": "Rings.", "inputs": 1, "fields": {} }
        ] })
    }

    /// t-bu2552hy: a palette row dragged onto the canvas sends add_node at the pointer, on the grid.
    #[gpui::test]
    fn dragging_a_palette_row_onto_the_graph_adds_that_node_where_it_lands(cx: &mut gpui::TestAppContext) {
        use gpui::{MouseButton, px};
        use serde_json::json;
        cx.update(ktrlr_shell::init);
        let (view, visual) = cx.add_window_view(|_, cx| super::FlowView::from_props(&json!({ "workflow": "box/wf-1" }), cx));
        view.update(visual, |v, cx| {
            v.seed(&workflow(None), cx);
            v.palette.types = super::palette::Types::Ready(super::palette::NodeType::list_from_reply(&node_types()));
            if !v.palette_shown() {
                v.toggle_palette(cx);
            }
        });
        visual.update(|window, cx| window.draw(cx).clear(cx));
        visual.run_until_parked();
        let row = visual.debug_bounds("flow-palette-notify").expect("the palette lists the notify type");
        let canvas = visual.debug_bounds("flow-canvas").expect("the canvas draws");
        let drop_at = canvas.center();
        visual.simulate_mouse_down(row.center(), MouseButton::Left, Default::default());
        visual.simulate_mouse_move(row.center() + gpui::point(px(12.0), px(0.0)), MouseButton::Left, Default::default());
        visual.simulate_mouse_move(drop_at, MouseButton::Left, Default::default());
        visual.simulate_mouse_up(drop_at, MouseButton::Left, Default::default());
        view.update(visual, |v, _| {
            let sent = v.sending.clone().expect("the drop sends a change");
            assert_eq!((sent.len(), sent[0]["op"].as_str(), sent[0]["type"].as_str()), (1, Some("add_node"), Some("notify")), "{sent:?}");
            let pos: Vec<f64> = sent[0]["pos"].as_array().unwrap().iter().map(|p| p.as_f64().unwrap()).collect();
            assert!(pos.iter().all(|p| p % 24.0 == 0.0), "on the grid: {pos:?}");
            let world = v.viewport.to_world(v.canvas_point(drop_at));
            assert!((pos[0] as f32 - (world.0 - super::geometry::HEADER_PORT)).abs() <= 12.0, "the node lands under the pointer: {pos:?} vs {world:?}");
        });
    }

    /// The daemon's answer keeps the undo; Undo sends remove_node for the node it made, and then has nothing left.
    #[gpui::test]
    fn undo_removes_the_node_a_drop_added(cx: &mut gpui::TestAppContext) {
        use serde_json::json;
        cx.update(ktrlr_shell::init);
        let (view, visual) = cx.add_window_view(|_, cx| super::FlowView::from_props(&json!({ "workflow": "box/wf-1" }), cx));
        view.update(visual, |v, cx| {
            v.seed(&workflow(None), cx);
            assert!(v.add_node("notify", (100.0, 50.0), cx));
            assert!(!v.add_node("github", (0.0, 0.0), cx), "one change at a time");
            assert_eq!(v.sending.as_ref().unwrap()[0]["pos"], json!([96.0, 48.0]));
            v.changed(Ok(json!({ "id": "wf-1", "machine": "box", "added": ["notify-1"], "undo": [{ "op": "remove_node", "id": "notify-1" }] })), true, cx);
            assert_eq!(v.selected_node(), Some("notify-1"), "the new node is selected");
            assert!(v.undo(cx));
            assert_eq!(v.sending.clone().unwrap(), [json!({ "op": "remove_node", "id": "notify-1" })]);
            v.changed(Ok(json!({ "id": "wf-1", "machine": "box", "added": [], "undo": [{ "op": "add_node", "type": "notify", "id": "notify-1" }] })), false, cx);
            assert!(!v.undo(cx), "an undo is not itself undone");

            assert!(v.add_node("notify", (0.0, 0.0), cx));
            v.changed(Err("node \"x\" exists".into()), true, cx);
            assert!(v.change_error.is_some() && !v.undo(cx), "a refused change leaves nothing to undo");
        });
    }

    /// t-bu2552hy: a drag from an output port onto a node with an input sends add_wire, and Undo sends remove_wire. A drag
    /// that ends on the grid, or onto a wire that exists, sends nothing.
    #[gpui::test]
    fn dragging_from_an_output_port_onto_a_node_wires_them(cx: &mut gpui::TestAppContext) {
        use gpui::{MouseButton, point};
        use serde_json::json;
        cx.update(ktrlr_shell::init);
        let mut reply = workflow(None);
        reply["graph"]["nodes"].as_array_mut().unwrap().push(json!({ "id": "ping", "type": "notify", "pos": null, "fields": { "title": "{{ title }}" } }));
        reply["ports"]["ping"] = json!({ "inputs": 1, "outputs": 0 });
        let (view, visual) = cx.add_window_view(|_, cx| super::FlowView::from_props(&json!({ "workflow": "box/wf-1" }), cx));
        view.update(visual, |v, cx| v.seed(&reply, cx));
        visual.update(|window, cx| window.draw(cx).clear(cx));
        visual.run_until_parked();
        let on_window = |v: &super::FlowView, world: super::Point| {
            let (x, y) = v.viewport.to_screen(world);
            v.canvas_origin.get() + point(crate::settings::z(x), crate::settings::z(y))
        };
        let drag = |visual: &mut gpui::VisualTestContext, to_node: Option<&str>| {
            let (from, to) = view.read_with(visual, |v, _| {
                let graph = v.graph().unwrap();
                let prs = graph.nodes.iter().position(|n| n.id == "prs").unwrap();
                let from = on_window(v, super::geometry::output_port(v.places[prs], &graph.nodes[prs].shape, 0));
                let to = match to_node {
                    Some(id) => {
                        let i = graph.nodes.iter().position(|n| n.id == id).unwrap();
                        on_window(v, (v.places[i].0 + super::NODE_WIDTH / 2.0, v.places[i].1 + 20.0))
                    }
                    None => on_window(v, (-400.0, -400.0)),
                };
                (from, to)
            });
            visual.simulate_mouse_down(from, MouseButton::Left, Default::default());
            visual.simulate_mouse_move(to, MouseButton::Left, Default::default());
            view.read_with(visual, |v, _| assert!(v.wiring.is_some(), "the press on the port holds a wire"));
            visual.simulate_mouse_up(to, MouseButton::Left, Default::default());
        };
        drag(visual, None);
        view.read_with(visual, |v, _| assert!(v.wiring.is_none() && v.sending.is_none(), "let go on the grid: nothing"));
        drag(visual, Some("mine"));
        view.read_with(visual, |v, _| assert!(v.sending.is_none(), "prs already feeds mine"));
        drag(visual, Some("ping"));
        view.update(visual, |v, cx| {
            assert_eq!(v.sending.clone().unwrap(), [json!({ "op": "add_wire", "from": "prs", "out": 0, "to": "ping" })]);
            assert_eq!(v.selected_node(), None, "a wire drag does not select its source");
            v.changed(Ok(json!({ "id": "wf-1", "machine": "box", "added": [], "undo": [{ "op": "remove_wire", "from": "prs", "out": 0, "to": "ping" }] })), true, cx);
            assert!(v.undo(cx));
            assert_eq!(v.sending.clone().unwrap(), [json!({ "op": "remove_wire", "from": "prs", "out": 0, "to": "ping" })]);
        });
    }

    /// t-lqnu5cbn: Delete on a selected node removes it; Backspace on a clicked wire removes the wire; each undoes with what the
    /// daemon answered. Backspace while the palette's filter has the keyboard is typing and removes nothing.
    #[gpui::test]
    fn delete_removes_the_selected_node_and_backspace_a_clicked_wire_and_both_undo(cx: &mut gpui::TestAppContext) {
        use gpui::{Modifiers, MouseButton, point};
        use serde_json::json;
        cx.update(ktrlr_shell::init);
        let (view, visual) = cx.add_window_view(|_, cx| super::FlowView::from_props(&json!({ "workflow": "box/wf-1" }), cx));
        view.update(visual, |v, cx| v.seed(&workflow(None), cx));
        visual.update(|window, cx| window.draw(cx).clear(cx));
        visual.run_until_parked();
        let on_window = |v: &super::FlowView, world: super::Point| {
            let (x, y) = v.viewport.to_screen(world);
            v.canvas_origin.get() + point(crate::settings::z(x), crate::settings::z(y))
        };
        let click = |visual: &mut gpui::VisualTestContext, at: gpui::Point<gpui::Pixels>| {
            visual.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
            visual.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
        };

        let mine = view.read_with(visual, |v, _| on_window(v, (v.places[1].0 + 100.0, v.places[1].1 + 30.0)));
        click(visual, mine);
        assert_eq!(view.read_with(visual, |v, _| v.selected_node().map(str::to_owned)), Some("mine".to_owned()));
        visual.simulate_keystrokes("delete");
        view.update(visual, |v, cx| {
            assert_eq!(v.sending.clone().unwrap(), [json!({ "op": "remove_node", "id": "mine" })]);
            assert_eq!(v.selected_node(), None, "the removed node is no longer selected");
            let back = json!([{ "op": "add_node", "type": "deliver", "id": "mine", "fields": { "inbox": "in-1" } }, { "op": "add_wire", "from": "prs", "out": 0, "to": "mine" }]);
            v.changed(Ok(json!({ "id": "wf-1", "machine": "box", "added": [], "undo": back.clone() })), true, cx);
            assert!(v.undo(cx));
            assert_eq!(json!(v.sending.clone().unwrap()), back, "undo sends what the daemon said brings it back");
            v.changed(Ok(json!({ "id": "wf-1", "machine": "box", "added": ["mine"], "undo": [] })), false, cx);
            v.select(None, cx);
        });

        let middle = view.read_with(visual, |v, _| {
            let curve = v.world_wires(v.graph().unwrap())[0];
            on_window(v, ((curve[0].0 + curve[3].0) / 2.0, (curve[0].1 + curve[3].1) / 2.0))
        });
        click(visual, middle);
        view.read_with(visual, |v, _| {
            assert_eq!(v.selected_wire, Some(super::WireRef { from: "prs".into(), out: 0, to: "mine".into() }), "a click on a wire selects it");
            assert!(v.panning.is_none(), "and does not pan");
        });
        visual.update(|window, cx| window.draw(cx).clear(cx));
        let filter = view.read_with(visual, |v, _| v.palette.filter.clone()).expect("the palette's filter");
        visual.update(|window, cx| filter.update(cx, |f, cx| f.focus(window, cx)));
        visual.simulate_keystrokes("backspace");
        assert!(view.read_with(visual, |v, _| v.sending.is_none()), "Backspace in the filter is typing");
        view.update_in(visual, |v, window, cx| window.focus(&v.focus, cx));
        visual.simulate_keystrokes("backspace");
        view.update(visual, |v, cx| {
            assert_eq!(v.sending.clone().unwrap(), [json!({ "op": "remove_wire", "from": "prs", "out": 0, "to": "mine" })]);
            v.changed(Ok(json!({ "id": "wf-1", "machine": "box", "added": [], "undo": [{ "op": "add_wire", "from": "prs", "out": 0, "to": "mine" }] })), true, cx);
            assert!(v.undo(cx));
            assert_eq!(v.sending.clone().unwrap(), [json!({ "op": "add_wire", "from": "prs", "out": 0, "to": "mine" })]);
        });
    }

    /// A right-click on a node selects it and asks for its menu, named by the arguments of workflow.remove; a removal that leaves a
    /// node naming the removed one asks for a toast.
    #[gpui::test]
    fn a_right_click_asks_for_the_remove_menu_and_warnings_ask_for_a_toast(cx: &mut gpui::TestAppContext) {
        use gpui::{Modifiers, MouseButton, point};
        use serde_json::json;
        use std::cell::RefCell;
        use std::rc::Rc;
        cx.update(ktrlr_shell::init);
        let (view, visual) = cx.add_window_view(|_, cx| super::FlowView::from_props(&json!({ "workflow": "box/wf-1" }), cx));
        let events: Rc<RefCell<Vec<serde_json::Value>>> = Rc::default();
        let seen = events.clone();
        visual.update(|_, cx| {
            cx.subscribe(&view, move |_, event: &super::FlowViewEvent, _| match event {
                super::FlowViewEvent::Menu(args) => seen.borrow_mut().push(json!({ "menu": args })),
                super::FlowViewEvent::Toast(toast) => seen.borrow_mut().push(json!({ "toast": toast })),
                _ => {}
            })
            .detach();
        });
        view.update(visual, |v, cx| v.seed(&workflow(None), cx));
        visual.update(|window, cx| window.draw(cx).clear(cx));
        visual.run_until_parked();
        let at = view.read_with(visual, |v, _| {
            let (x, y) = v.viewport.to_screen((v.places[0].0 + 100.0, v.places[0].1 + 30.0));
            v.canvas_origin.get() + point(crate::settings::z(x), crate::settings::z(y))
        });
        visual.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
        assert_eq!(events.borrow().as_slice(), [json!({ "menu": { "node": "prs" } })]);
        view.update(visual, |v, cx| {
            assert_eq!(v.selected_node(), Some("prs"));
            assert!(v.remove(None, None, cx));
            v.changed(Ok(json!({ "id": "wf-1", "machine": "box", "added": [], "undo": [], "warnings": ["node \"split\" names \"prs\" in code"] })), true, cx);
            assert!(!v.undo(cx), "an empty undo is not kept");
        });
        let last = events.borrow().last().cloned().unwrap();
        assert_eq!(last["toast"]["body"], "node \"split\" names \"prs\" in code", "{last}");
    }

    /// Esc leaves the node and shows the workflow again; a second Esc has nothing to do.
    #[gpui::test]
    fn escape_goes_back_to_the_workflow(cx: &mut gpui::TestAppContext) {
        use serde_json::json;
        cx.update(ktrlr_shell::init);
        let (view, visual) = cx.add_window_view(|_, cx| super::FlowView::from_props(&json!({ "workflow": "box/wf-1" }), cx));
        let escape = gpui::KeyDownEvent { keystroke: gpui::Keystroke::parse("escape").unwrap(), is_held: false, prefer_character_input: false };
        view.update(visual, |v, cx| {
            v.seed(&workflow(None), cx);
            v.select(Some("prs"), cx);
            assert!(v.key(&escape, true, cx));
            assert_eq!(v.selected_node(), None);
            assert!(!v.key(&escape, true, cx));
        });
    }
}
