//! The workflow view: one workflow as a graph of nodes and wires. It opens as a tab
//! (`{ "view": "workflow", "props": { "workflow": "<machine>/<id>" } }`) from `workflow.open` or a click
//! on a row of the Workflows panel. The daemon owns the workflow: the view reads
//! `workflow.get` and reads again when an `inbox.*` event moves `daemon::inbox_changes`. The
//! person moves nodes, draws or removes wires and edits a node's fields in a drawer on a local draft,
//! and Save sends the whole graph through `workflow.put`. Preview runs the saved workflow through
//! `workflow.preview` and shows what each node took in and sent on.

pub mod edit;
pub mod geometry;
pub mod inbox_pick;
pub mod panel;
pub mod preview;
pub mod graph;

use crate::ui::tokens;
use std::cell::Cell;
use std::rc::Rc;

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_base::input::{InputEvent, InputState, TextareaState};
use serde_json::{Value, json};

use crate::daemon;
use crate::settings::{self, color as c, z};
use crate::ui::mono;
use crate::ui::side_width::{Side, SideWidth, Size, Spec};
use crate::ui::{self, Button, ButtonKind, Icon, Select, SelectEvent};
use geometry::{FIT_PADDING, MAX_ZOOM, MIN_ZOOM, NODE_WIDTH, NodeShape, Point, Viewport, ZOOM_STEP};
use edit::Draft;
use preview::Preview;
use graph::{FieldKind, FieldSpec, Graph, Workflow};

pub const VIEW: &str = "workflow";
/// The sidebar section id of the Workflows panel, and the content id its view answers to.
pub const SECTION: &str = "workflows";
pub const PANEL_VIEW: &str = "workflows-panel";

const DRAWER: Spec = Spec { key: "flow.drawer", side: Side::Right, default: Size::Px(360.0), min: 280.0, max_share: 0.6 };
const CODE_FIELD_HEIGHT: f32 = 220.0;
const SAMPLE_HEIGHT: f32 = 160.0;

const GRID_SPACING: f32 = 24.0;
/// A grid that would be closer than this on screen is left out: it turns to noise.
const GRID_LEAST_SPACING: f32 = 8.0;
const WIRE_WIDTH: f32 = 1.5;
const PORT_SIZE: f32 = 8.0;
const KIND_DOT: f32 = 6.0;
const NODE_RADIUS: f32 = 8.0;
const LINE_HEIGHT_FOR_WHEEL: f32 = 20.0;
/// Wheel pixels per e-fold of zoom while the modifier is held.
const WHEEL_ZOOM_PIXELS: f32 = 100.0;
const SELECTED_WIRE_WIDTH: f32 = 2.5;
const SAVE_KEYS: &str = if cfg!(target_os = "macos") { "\u{2318}S" } else { "Ctrl+S" };

fn default_text(value: &Value) -> String {
    value.as_str().map_or_else(|| value.to_string(), str::to_owned)
}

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

/// What the pointer is doing since it went down on the canvas. Positions in `Wire` are canvas px.
enum Pointer {
    Idle,
    Pan(gpui::Point<Pixels>),
    /// `grab` is where in the node (world units) the press landed.
    Node { index: usize, grab: Point },
    Wire { from: usize, out: usize, at: Point, target: Option<usize> },
}

pub struct FlowView {
    workflow: String,
    load: Load,
    /// Why the last read failed while the last good answer still shows.
    read_error: Option<String>,
    /// The edits on the canvas, and what they started from. They differ when there is something to save.
    draft: Draft,
    saved: Draft,
    selected_wire: Option<usize>,
    saving: bool,
    /// Set by a save that landed: the read it starts brings back the view's own write, which is no change on disk.
    own_write: bool,
    save_error: Option<String>,
    /// A newer answer that came while there were unsaved edits: kept aside, not drawn.
    changed_on_disk: Option<Workflow>,
    focus: FocusHandle,
    viewport: Viewport,
    /// The canvas as the last paint saw it, in design px.
    canvas: Rc<Cell<Option<Point>>>,
    canvas_origin: Rc<Cell<Point2>>,
    /// The graph is fitted to the canvas as soon as both are known: on the first load and on Fit.
    fit_pending: bool,
    pointer: Pointer,
    events_seen: u64,
    /// The node whose fields the drawer shows.
    selected_node: Option<usize>,
    drawer: Option<Drawer>,
    /// The drawer's inputs no longer match the draft (a revert, a new read): build them again at the next paint.
    drawer_stale: bool,
    drawer_width: SideWidth,
    /// The last preview and the draft it ran, shown while the canvas still holds that draft.
    preview: Option<(Draft, Preview)>,
    previewing: bool,
    preview_error: Option<(Draft, String)>,
    /// The name last told to the tab.
    titled: Option<String>,
    /// The inboxes of the workflow's machine, for a deliver node's picker.
    inboxes: Vec<inbox_pick::InboxChoice>,
    _watch: Task<()>,
}

pub enum FlowViewEvent {
    /// The tab asks to be named after the workflow once it is read.
    Titled(String),
    /// The person chose "New inbox..." in the deliver node `node`: the window asks for a title, makes the inbox on `machine` and
    /// answers with `inbox_made`.
    NewInbox { machine: String, node: usize },
}

impl EventEmitter<FlowViewEvent> for FlowView {}

enum FieldInput {
    Line(Entity<InputState>),
    Area(Entity<TextareaState>),
    /// A deliver node's inbox: pick one of the machine's inboxes, or make one.
    Pick(Entity<Select>),
}

struct DrawerField {
    spec: FieldSpec,
    input: FieldInput,
}

struct Drawer {
    node: usize,
    fields: Vec<DrawerField>,
    _subscriptions: Vec<Subscription>,
}

/// The canvas's top-left corner in window px, for the wheel's anchor.
type Point2 = gpui::Point<Pixels>;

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
            draft: Draft::default(),
            saved: Draft::default(),
            selected_wire: None,
            saving: false,
            own_write: false,
            save_error: None,
            changed_on_disk: None,
            focus: cx.focus_handle(),
            viewport: Viewport::default(),
            canvas: Rc::new(Cell::new(None)),
            canvas_origin: Rc::new(Cell::new(Point2::default())),
            fit_pending: true,
            pointer: Pointer::Idle,
            events_seen: daemon::inbox_changes(),
            selected_node: None,
            drawer: None,
            drawer_stale: false,
            drawer_width: SideWidth::load(DRAWER),
            preview: None,
            previewing: false,
            preview_error: None,
            titled: None,
            inboxes: Vec::new(),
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
        let (workflow, machine) = (self.workflow.clone(), self.machine());
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move { fetch(&workflow) }).await;
            let _ = this.update(cx, |this, cx| this.apply(result, cx));
            // A failed read leaves the last list: a node that names an inbox still shows it.
            let wanted = machine.clone();
            let inboxes = cx.background_executor().spawn(async move { daemon::call("inbox.list", json!({ "machine": machine })).map(|reply| inbox_pick::choices_from_reply(&reply, &wanted)) }).await;
            if let Ok(choices) = inboxes {
                let _ = this.update(cx, |this, cx| this.apply_inboxes(choices, cx));
            }
        })
        .detach();
    }

    /// The machine the workflow lives on: its read says, until then its id does.
    fn machine(&self) -> String {
        match &self.load {
            Load::Ready(workflow) if !workflow.machine.is_empty() => workflow.machine.clone(),
            _ => self.workflow.split_once('/').map_or_else(|| "local".to_owned(), |(machine, _)| machine.to_owned()),
        }
    }

    /// Takes the inboxes of the machine and gives every open picker its rows.
    fn apply_inboxes(&mut self, choices: Vec<inbox_pick::InboxChoice>, cx: &mut Context<Self>) {
        if self.inboxes == choices {
            return;
        }
        self.inboxes = choices;
        let machine = self.machine();
        let Some(drawer) = &self.drawer else { return };
        for field in &drawer.fields {
            if let FieldInput::Pick(select) = &field.input {
                let value = self.draft.field_text(drawer.node, &field.spec.name);
                let (items, selected) = (inbox_pick::items(&self.inboxes), inbox_pick::selected(&value, &machine, &self.inboxes));
                select.update(cx, |select, cx| {
                    select.set_items(items, cx);
                    select.set_selected(selected, cx);
                });
            }
        }
        cx.notify();
    }

    /// The window made the inbox the person asked for in a deliver node: the node names it now.
    pub fn inbox_made(&mut self, node: usize, inbox: &str, cx: &mut Context<Self>) {
        let Some(spec) = self.graph().and_then(|g| g.field_specs(node).iter().find(|f| inbox_pick::is_inbox_field(&g.nodes[node].node_type, &f.name)).cloned()) else { return };
        self.draft.set_field(node, &spec, inbox);
        self.drawer_stale = true;
        self.edited(cx);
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
                if std::mem::take(&mut self.own_write) && self.dirty() {
                    self.saved = workflow.graph.as_ref().map(Draft::new).unwrap_or_default();
                    self.changed_on_disk = None;
                    self.load = Load::Ready(workflow);
                } else if self.dirty() || self.saving {
                    if !matches!(&self.load, Load::Ready(current) if *current == workflow) {
                        self.changed_on_disk = Some(workflow);
                    }
                } else {
                    self.adopt(workflow);
                }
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

    /// Shows `workflow` and drops every edit.
    fn adopt(&mut self, workflow: Workflow) {
        let unchanged = matches!(&self.load, Load::Ready(current) if *current == workflow);
        let selected = self.selected_node.and_then(|i| Some((i, self.graph()?.nodes.get(i)?.id.clone())));
        self.draft = workflow.graph.as_ref().map(Draft::new).unwrap_or_default();
        self.saved = self.draft.clone();
        self.selected_wire = None;
        self.changed_on_disk = None;
        self.load = Load::Ready(workflow);
        self.selected_node = selected.and_then(|(i, id)| (self.graph()?.nodes.get(i)?.id == id).then_some(i));
        self.drawer_stale = true;
        if !unchanged {
            self.preview = None;
            self.preview_error = None;
        }
        self.fit_if_pending();
    }

    /// A window test seeds the state it wants, and there is no daemon to ask.
    #[cfg(test)]
    pub fn seed(&mut self, reply: &Value, cx: &mut Context<Self>) {
        self.apply(Ok(Workflow::from_reply(reply)), cx);
    }

    #[cfg(test)]
    pub fn select_node(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.selected_node = Some(index);
        self.sync_drawer(window, cx);
        cx.notify();
    }

    /// The focus of the drawer's first field, once the drawer is built.
    #[cfg(test)]
    pub fn first_field_focus(&self, cx: &App) -> Option<FocusHandle> {
        self.drawer.as_ref()?.fields.first().map(|field| match &field.input {
            FieldInput::Line(state) => state.read(cx).focus_handle(cx),
            FieldInput::Area(state) => state.read(cx).focus_handle(cx),
            FieldInput::Pick(select) => select.read(cx).focus_handle().clone(),
        })
    }

    #[cfg(test)]
    pub fn drawer_open(&self) -> bool {
        self.drawer.is_some()
    }

    #[cfg(test)]
    pub fn seed_inboxes(&mut self, reply: &Value, cx: &mut Context<Self>) {
        let machine = self.machine();
        self.apply_inboxes(inbox_pick::choices_from_reply(reply, &machine), cx);
    }

    /// The drawer's inbox picker: its rows' values, and the value it shows.
    #[cfg(test)]
    pub fn picker(&self, cx: &App) -> Option<(Vec<String>, Option<String>)> {
        self.drawer.as_ref()?.fields.iter().find_map(|f| match &f.input {
            FieldInput::Pick(select) => {
                let select = select.read(cx);
                Some((select.items().iter().map(|i| i.value.to_string()).collect(), select.selected().map(|i| i.value.to_string())))
            }
            _ => None,
        })
    }

    /// Picks a row of the drawer's inbox picker, as a click on it does.
    #[cfg(test)]
    pub fn pick(&mut self, value: &str, cx: &mut Context<Self>) {
        let Some(drawer) = &self.drawer else { return };
        let Some((spec, select)) = drawer.fields.iter().find_map(|f| if let FieldInput::Pick(select) = &f.input { Some((f.spec.clone(), select.clone())) } else { None }) else { return };
        let node = drawer.node;
        let item = select.read(cx).items().iter().find(|i| i.value == value).cloned().expect("a row with that value");
        select.update(cx, |s, cx| s.set_selected(Some(item), cx));
        self.inbox_picked(node, &spec, &select, value, cx);
    }

    #[cfg(test)]
    pub fn field_value(&self, node: usize, name: &str) -> String {
        self.draft.field_text(node, name)
    }

    #[cfg(test)]
    pub fn unsaved(&self) -> bool {
        self.dirty()
    }

    #[cfg(test)]
    pub fn canvas_focused(&self, window: &Window) -> bool {
        self.focus.is_focused(window)
    }

    fn dirty(&self) -> bool {
        self.draft != self.saved
    }

    fn edited(&mut self, cx: &mut Context<Self>) {
        self.save_error = None;
        cx.notify();
    }

    fn revert(&mut self, cx: &mut Context<Self>) {
        if !self.dirty() || self.saving {
            return;
        }
        match self.changed_on_disk.take() {
            Some(workflow) => self.adopt(workflow),
            None => {
                self.draft = self.saved.clone();
                self.selected_wire = None;
                self.drawer_stale = true;
            }
        }
        self.edited(cx);
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let Load::Ready(workflow) = &self.load else { return };
        let Some(graph) = &workflow.graph else { return };
        if !self.dirty() || self.saving {
            return;
        }
        let put = self.draft.to_graph(&workflow.raw_graph, graph);
        let sent = self.draft.clone();
        let workflow_id = self.workflow.clone();
        self.saving = true;
        self.save_error = None;
        cx.notify();
        // A window test seeds the state it wants, and there is no daemon to ask.
        if cfg!(test) {
            return;
        }
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move { daemon::call("workflow.put", json!({ "workflow": workflow_id, "graph": put })) }).await;
            let _ = this.update(cx, |this, cx| {
                this.saving = false;
                match result {
                    Ok(_) => {
                        this.saved = sent;
                        this.changed_on_disk = None;
                        this.own_write = true;
                        this.load(cx);
                    }
                    Err(e) => this.save_error = Some(e.message),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Runs the draft on each source's last poll: the saved file while there are no edits, else the draft's graph.
    fn run_preview(&mut self, cx: &mut Context<Self>) {
        if self.saving || self.previewing {
            return;
        }
        let Some(args) = self.preview_args() else { return };
        let sent = self.draft.clone();
        self.previewing = true;
        cx.notify();
        if cfg!(test) {
            return;
        }
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move { daemon::call("workflow.preview", args) }).await;
            let _ = this.update(cx, |this, cx| this.previewed(sent, result.map_err(|e| e.message), cx));
        })
        .detach();
    }

    fn preview_args(&self) -> Option<Value> {
        let Load::Ready(workflow) = &self.load else { return None };
        let graph = workflow.graph.as_ref().filter(|g| !g.nodes.is_empty())?;
        Some(match self.dirty() {
            true => json!({ "workflow": self.workflow, "graph": self.draft.to_graph(&workflow.raw_graph, graph) }),
            false => json!({ "workflow": self.workflow }),
        })
    }

    fn previewed(&mut self, sent: Draft, result: Result<Value, String>, cx: &mut Context<Self>) {
        self.previewing = false;
        match result {
            Ok(reply) => {
                self.preview = Some((sent, Preview::from_reply(&reply)));
                self.preview_error = None;
            }
            Err(e) => self.preview_error = Some((sent, e)),
        }
        cx.notify();
    }

    /// The preview, while it still describes what is on the canvas.
    fn shown_preview(&self) -> Option<&Preview> {
        self.preview.as_ref().filter(|(ran, _)| *ran == self.draft).map(|(_, preview)| preview)
    }

    fn shown_preview_error(&self) -> Option<&str> {
        self.preview_error.as_ref().filter(|(ran, _)| *ran == self.draft).map(|(_, e)| e.as_str())
    }

    /// The workflow as the canvas draws it: the daemon's graph with the draft's script ports.
    fn graph(&self) -> Option<Graph> {
        match &self.load {
            Load::Ready(workflow) => workflow.graph.as_ref().filter(|g| !g.nodes.is_empty()).map(|g| self.draft.shaped(g)),
            _ => None,
        }
    }

    fn bounds(&self) -> Option<(f32, f32, f32, f32)> {
        let graph = self.graph()?;
        let placed: Vec<(Point, NodeShape)> = self.draft.places.iter().copied().zip(graph.nodes.iter().map(|n| n.shape.clone())).collect();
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

    /// A window position as a canvas point, in design px.
    fn canvas_point(&self, position: gpui::Point<Pixels>) -> Point {
        Self::to_design(position - self.canvas_origin.get())
    }

    /// The wires as curves in canvas px.
    fn wire_curves(&self, graph: &Graph) -> Vec<[Point; 4]> {
        self.draft
            .wires
            .iter()
            .map(|wire| {
                let (from, to) = (&graph.nodes[wire.from], &graph.nodes[wire.to]);
                // A dangling wire leaves the last port there is: its own is gone until the count comes back.
                let out = wire.out.min(from.shape.outputs.saturating_sub(1));
                let start = geometry::output_port(self.draft.places[wire.from], &from.shape, out);
                let end = geometry::input_port(self.draft.places[wire.to], &to.shape, 0);
                geometry::wire_curve(start, end).map(|p| self.viewport.to_screen(p))
            })
            .collect()
    }

    /// Every output port in canvas px, as `(node, port, place)`.
    fn output_ports(&self, graph: &Graph) -> Vec<(usize, usize, Point)> {
        graph
            .nodes
            .iter()
            .enumerate()
            .flat_map(|(i, node)| {
                (0..node.shape.outputs).map(move |out| (i, out, node)).map(move |(i, out, node)| {
                    let at = geometry::output_port(self.draft.places[i], &node.shape, out);
                    (i, out, self.viewport.to_screen(at))
                })
            })
            .collect()
    }

    /// The input port a wire from `from`'s output `out` would land on at `at`, when the draft takes it.
    fn wire_target(&self, graph: &Graph, from: usize, out: usize, at: Point) -> Option<usize> {
        let ports: Vec<(usize, Point)> = graph
            .nodes
            .iter()
            .enumerate()
            .filter(|(i, node)| node.shape.inputs > 0 && self.draft.can_wire(graph, from, out, *i).is_ok())
            .map(|(i, node)| (i, self.viewport.to_screen(geometry::input_port(self.draft.places[i], &node.shape, 0))))
            .collect();
        let points: Vec<Point> = ports.iter().map(|(_, p)| *p).collect();
        geometry::nearest_within(&points, at, geometry::PORT_HIT).map(|i| ports[i].0)
    }

    fn press(&mut self, position: gpui::Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        let at = self.canvas_point(position);
        let Some(graph) = self.graph() else {
            self.pointer = Pointer::Pan(position);
            return;
        };
        let ports = self.output_ports(&graph);
        let points: Vec<Point> = ports.iter().map(|(_, _, p)| *p).collect();
        if let Some(i) = geometry::nearest_within(&points, at, geometry::PORT_HIT) {
            let (from, out, _) = ports[i];
            self.selected_wire = None;
            self.pointer = Pointer::Wire { from, out, at, target: None };
        } else if let Some(index) = {
            let placed: Vec<(Point, NodeShape)> = self.draft.places.iter().copied().zip(graph.nodes.iter().map(|n| n.shape.clone())).collect();
            geometry::node_at(&placed, self.viewport.to_world(at))
        } {
            let world = self.viewport.to_world(at);
            let place = self.draft.places[index];
            self.selected_wire = None;
            if self.selected_node != Some(index) {
                self.selected_node = Some(index);
                self.drawer_stale = true;
            }
            self.pointer = Pointer::Node { index, grab: (world.0 - place.0, world.1 - place.1) };
        } else {
            self.selected_wire = geometry::wire_at(&self.wire_curves(&graph), at, geometry::WIRE_HIT);
            self.close_drawer();
            self.pointer = Pointer::Pan(position);
        }
        cx.notify();
    }

    fn close_drawer(&mut self) {
        self.selected_node = None;
        self.drawer = None;
        self.drawer_stale = false;
    }

    /// Builds the drawer's inputs from the draft: one per field of the node's type.
    fn sync_drawer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.drawer_stale = false;
        self.drawer = None;
        let Some(node) = self.selected_node else { return };
        let Some(graph) = self.graph() else { return };
        let (mut fields, mut subscriptions) = (Vec::new(), Vec::new());
        let node_type = graph.nodes.get(node).map(|n| n.node_type.clone()).unwrap_or_default();
        let machine = self.machine();
        for spec in graph.field_specs(node) {
            let text = self.draft.field_text(node, &spec.name);
            let placeholder = SharedString::from(spec.default.as_ref().map(default_text).unwrap_or_default());
            let input = if inbox_pick::is_inbox_field(&node_type, &spec.name) {
                let (items, selected) = (inbox_pick::items(&self.inboxes), inbox_pick::selected(&text, &machine, &self.inboxes));
                let select = cx.new(|cx| {
                    let mut select = Select::new("flow-inbox-pick", window, cx);
                    select.set_leading_icon(Some(Icon::Inbox));
                    select.set_placeholder("Pick an inbox", cx);
                    select.searchable("Search inboxes", Some(Rc::new(inbox_pick::rows)), window, cx);
                    select.set_items(items, cx);
                    select.set_selected(selected, cx);
                    select
                });
                let field = spec.clone();
                subscriptions.push(cx.subscribe_in(&select, window, move |this, select, SelectEvent::Change(item), _, cx| this.inbox_picked(node, &field, select, item.value.as_ref(), cx)));
                FieldInput::Pick(select)
            } else if spec.kind == FieldKind::Code {
                let state = cx.new(|cx| TextareaState::new(window, cx).placeholder(placeholder).rows(10));
                state.update(cx, |s, cx| {
                    s.set_editor_style(ui::input_style());
                    s.set_value(text, window, cx);
                });
                let field = spec.clone();
                subscriptions.push(cx.subscribe_in(&state, window, move |this, state, event: &InputEvent, _, cx| {
                    if let InputEvent::Change = event {
                        let typed = state.read(cx).value().to_string();
                        this.field_typed(node, &field, &typed, cx);
                    }
                }));
                FieldInput::Area(state)
            } else {
                let state = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
                state.update(cx, |s, cx| {
                    s.set_editor_style(ui::input_style());
                    s.set_value(text, window, cx);
                });
                let field = spec.clone();
                subscriptions.push(cx.subscribe_in(&state, window, move |this, state, event: &InputEvent, _, cx| {
                    if let InputEvent::Change = event {
                        let typed = state.read(cx).value().to_string();
                        this.field_typed(node, &field, &typed, cx);
                    }
                }));
                FieldInput::Line(state)
            };
            fields.push(DrawerField { spec: spec.clone(), input });
        }
        if fields.iter().any(|f| matches!(f.input, FieldInput::Pick(_))) {
            let weak = cx.entity().downgrade();
            subscriptions.push(cx.intercept_keystrokes(move |event, window, cx| {
                if weak.update(cx, |this, cx| this.pick_key(&event.keystroke, window, cx)).unwrap_or(false) {
                    cx.stop_propagation();
                }
            }));
        }
        self.drawer = Some(Drawer { node, fields, _subscriptions: subscriptions });
    }

    /// The picker takes its keys (arrows, Enter, Esc, typing) before the canvas's own handlers see them.
    fn pick_key(&mut self, keystroke: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(drawer) = &self.drawer else { return false };
        let selects: Vec<Entity<Select>> = drawer.fields.iter().filter_map(|f| if let FieldInput::Pick(select) = &f.input { Some(select.clone()) } else { None }).collect();
        selects.into_iter().any(|select| select.update(cx, |s, cx| s.handle_key(keystroke, window, cx)))
    }

    /// A row of the inbox picker: an inbox becomes the node's field, "New inbox..." asks the window for one and leaves the field as it was.
    fn inbox_picked(&mut self, node: usize, spec: &FieldSpec, select: &Entity<Select>, value: &str, cx: &mut Context<Self>) {
        if value != inbox_pick::NEW_INBOX {
            self.draft.set_field(node, spec, value);
            return self.edited(cx);
        }
        let machine = self.machine();
        let before = inbox_pick::selected(&self.draft.field_text(node, &spec.name), &machine, &self.inboxes);
        select.update(cx, |select, cx| select.set_selected(before, cx));
        cx.emit(FlowViewEvent::NewInbox { machine, node });
    }

    fn field_typed(&mut self, node: usize, spec: &FieldSpec, text: &str, cx: &mut Context<Self>) {
        self.draft.set_field(node, spec, text);
        self.edited(cx);
    }

    fn drag_to(&mut self, position: gpui::Point<Pixels>, cx: &mut Context<Self>) {
        let at = self.canvas_point(position);
        match &mut self.pointer {
            Pointer::Idle => return,
            Pointer::Pan(last) => {
                let delta = Self::to_design(position - *last);
                *last = position;
                self.viewport = self.viewport.panned(delta);
            }
            Pointer::Node { index, grab } => {
                let world = self.viewport.to_world(at);
                let to = (world.0 - grab.0, world.1 - grab.1);
                let index = *index;
                self.draft.move_node(index, to);
                self.save_error = None;
            }
            Pointer::Wire { from, out, .. } => {
                let (from, out) = (*from, *out);
                let target = self.graph().and_then(|graph| self.wire_target(&graph, from, out, at));
                self.pointer = Pointer::Wire { from, out, at, target };
            }
        }
        cx.notify();
    }

    fn end_drag(&mut self, cx: &mut Context<Self>) {
        match std::mem::replace(&mut self.pointer, Pointer::Idle) {
            Pointer::Idle => return,
            Pointer::Wire { from, out, target: Some(to), .. } => {
                if let Some(graph) = self.graph() {
                    if self.draft.add_wire(&graph, from, out, to).is_ok() {
                        self.selected_wire = None;
                        self.save_error = None;
                    }
                }
            }
            _ => {}
        }
        cx.notify();
    }

    fn delete_selected_wire(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(index) = self.selected_wire.take() else { return false };
        self.draft.remove_wire(index);
        self.edited(cx);
        true
    }

    /// `canvas_focused`: the keyboard is on the canvas, not in one of the drawer's inputs.
    fn key(&mut self, event: &KeyDownEvent, canvas_focused: bool, cx: &mut Context<Self>) -> bool {
        let key = &event.keystroke;
        if key.modifiers.secondary(cx) && key.key == "s" {
            self.save(cx);
            return true;
        }
        if key.modifiers.modified() {
            return false;
        }
        match key.key.as_str() {
            "backspace" | "delete" if canvas_focused => self.delete_selected_wire(cx),
            "escape" if !matches!(self.pointer, Pointer::Idle) => {
                self.pointer = Pointer::Idle;
                cx.notify();
                true
            }
            "escape" if self.selected_wire.take().is_some() => {
                cx.notify();
                true
            }
            "escape" if self.selected_node.is_some() => {
                self.close_drawer();
                cx.notify();
                true
            }
            _ => false,
        }
    }

    fn top_bar(&self, cx: &mut Context<Self>) -> Div {
        let dirty = self.dirty();
        let can_preview = !self.saving && !self.previewing && self.graph().is_some();
        let saving = self.saving;
        let pick = |on: &'static str, off: &'static str| if saving { "Saving" } else if dirty { on } else { off };
        let revert_tip = pick("Drop the unsaved changes", "No changes");
        let save_tip = pick("Save the workflow", "No changes");
        let preview_tip = if self.previewing {
            "Running the workflow"
        } else if self.graph().is_none() {
            "There is nothing to run"
        } else if dirty {
            "Run the workflow with your unsaved edits on each source's last poll"
        } else {
            "Run the workflow on each source's last poll, without saving"
        };
        let (title, machine) = match &self.load {
            Load::Ready(workflow) => (workflow.title().to_owned(), workflow.machine.clone()),
            _ => {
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
            .child(div().min_w_0().truncate().text_size(z(tokens::text::FIELD)).font_weight(FontWeight::SEMIBOLD).child(title))
            .child(div().flex_none().text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child(machine))
            .child(div().flex_1())
            .child(
                div()
                    .id("flow-unsaved")
                    .flex_none()
                    .text_size(z(tokens::text::DETAIL))
                    .text_color(c("dim"))
                    .opacity(if dirty { 1.0 } else { 0.0 })
                    .child(if self.saving { "Saving..." } else { "Unsaved changes" }),
            )
            .child(self.bar_button("flow-preview", "Preview", ButtonKind::Secondary, None, preview_tip, can_preview, |this, cx| this.run_preview(cx), cx))
            .child(self.bar_button("flow-revert", "Revert", ButtonKind::Secondary, None, revert_tip, dirty && !self.saving, |this, cx| this.revert(cx), cx))
            .child(self.bar_button("flow-save", "Save", ButtonKind::Primary, Some(SAVE_KEYS), save_tip, dirty && !self.saving, |this, cx| this.save(cx), cx))
    }

    /// A bar button that stays put and fades when there is nothing to do; its tooltip says why.
    #[allow(clippy::too_many_arguments)]
    fn bar_button(
        &self,
        id: &'static str,
        label: &'static str,
        kind: ButtonKind,
        keys: Option<&'static str>,
        tooltip: &'static str,
        enabled: bool,
        act: fn(&mut Self, &mut Context<Self>),
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let button = Button::new(id, label, kind).compact().disabled(!enabled).on_click(cx.listener(move |this, _, _, cx| act(this, cx)));
        let button = match keys {
            Some(keys) => button.kbd(keys),
            None => button,
        };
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
            Load::Ready(workflow) if workflow.graph.is_none() => Some("This workflow does not parse, so there is no graph to show.".to_owned()),
            Load::Ready(_) if self.graph().is_none() => Some("This workflow has no nodes.".to_owned()),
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
        let dangling = self.draft.dangling(graph);
        let selected = self.selected_wire;
        let live = match &self.pointer {
            Pointer::Wire { from, out, at, .. } => {
                let start = geometry::output_port(self.draft.places[*from], &graph.nodes[*from].shape, *out);
                Some(geometry::wire_curve(self.viewport.to_screen(start), *at))
            }
            _ => None,
        };
        let (quiet, focus, drag, danger) = (c("dim"), c("focus"), c(settings::DRAG), c("danger"));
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
                let mut stroke = |curve: &[Point; 4], width: f32, color: Hsla| {
                    let mut path = PathBuilder::stroke(z(width));
                    path.move_to(at(curve[0]));
                    path.cubic_bezier_to(at(curve[3]), at(curve[1]), at(curve[2]));
                    if let Ok(path) = path.build() {
                        window.paint_path(path, color);
                    }
                };
                for (i, curve) in curves.iter().enumerate() {
                    if selected != Some(i) {
                        stroke(curve, WIRE_WIDTH, if dangling.contains(&i) { danger } else { quiet });
                    }
                }
                if let Some(curve) = selected.and_then(|i| curves.get(i)) {
                    stroke(curve, SELECTED_WIRE_WIDTH, focus);
                }
                if let Some(curve) = &live {
                    stroke(curve, WIRE_WIDTH, drag);
                }
            },
        )
        .absolute()
        .size_full()
    }

    fn node_card(&self, graph: &Graph, index: usize) -> Div {
        let node = &graph.nodes[index];
        let k = self.viewport.zoom;
        let (x, y) = self.viewport.to_screen(self.draft.places[index]);
        let height = geometry::node_height(node.shape.inputs, node.shape.outputs);
        let tint = c(node.kind.token());
        let port = |left: f32, offset: f32, hot: bool| {
            div()
                .absolute()
                .left(z((left - PORT_SIZE / 2.0) * k))
                .top(z((offset - PORT_SIZE / 2.0) * k))
                .size(z(PORT_SIZE * k))
                .rounded_full()
                .bg(if hot { c(settings::DRAG) } else { tint })
                .border_1()
                .border_color(if hot { c(settings::DRAG) } else { c("surface") })
        };
        let drop_target = matches!(self.pointer, Pointer::Wire { target: Some(t), .. } if t == index);
        let selected = self.selected_node == Some(index);
        let run = self.shown_preview().and_then(|p| p.of(&node.id));
        let inputs = (0..node.shape.inputs).map(|i| port(0.0, geometry::port_offset(i, node.shape.inputs, height), drop_target));
        let outputs = (0..node.shape.outputs).map(|i| port(NODE_WIDTH, geometry::port_offset(i, node.shape.outputs, height), false));
        div()
            .absolute()
            .left(z(x))
            .top(z(y))
            .w(z(NODE_WIDTH * k))
            .h(z(height * k))
            .rounded(z(NODE_RADIUS * k))
            .bg(if selected { c("row_step") } else { c("raised") })
            .border_1()
            .border_color(if selected { c("focus") } else { c("border") })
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
                    .child(div().truncate().text_size(z(12.5 * k)).text_color(if selected { c("focus") } else { c("foreground") }).child(node.id.clone()))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(z(6.0 * k))
                            .child(div().flex_none().size(z(KIND_DOT * k)).rounded_full().bg(tint))
                            .child(div().truncate().text_size(z(11.0 * k)).text_color(c("dim")).child(node.node_type.clone())),
                    )
                    .children(run.map(|run| {
                        let color = if run.error.is_some() { c("danger") } else { c("muted") };
                        div().truncate().text_size(z(10.5 * k)).text_color(color).child(run.summary())
                    })),
            )
            .children(inputs)
            .children(outputs)
    }

    /// The drawer of the selected node: its fields, then what the last preview made of it.
    fn drawer(&self, window: &mut Window, cx: &mut Context<Self>) -> Option<Div> {
        let drawer = self.drawer.as_ref()?;
        let graph = self.graph()?;
        let node = graph.nodes.get(drawer.node)?;
        let run = self.shown_preview().and_then(|p| p.of(&node.id));
        let fields = drawer.fields.iter().map(|field| {
            let label = field.spec.name.clone();
            let optional = !field.spec.required;
            match &field.input {
                FieldInput::Line(state) => ui::form::text_field(label, optional, state, state.read(cx).focus_handle(cx).is_focused(window)),
                FieldInput::Pick(select) => ui::form::form_field(label, optional, select.clone()),
                FieldInput::Area(state) => {
                    let focused = state.read(cx).focus_handle(cx).is_focused(window);
                    ui::form::text_area_field(label, optional, state, focused, CODE_FIELD_HEIGHT).font_family(mono())
                }
            }
        });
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
            .child(div().min_w_0().truncate().text_size(z(tokens::text::FIELD)).font_weight(FontWeight::SEMIBOLD).child(node.id.clone()))
            .child(div().flex_none().text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child(node.node_type.clone()))
            .child(div().flex_1())
            .child(ui::icon_button("flow-drawer-close", Icon::Close, false).tooltip(|_, cx| cx.new(|_| ui::Tip("Close".into())).into()).on_click(cx.listener(|this, _, _, cx| {
                this.close_drawer();
                cx.notify();
            })));
        let body = div()
            .id("flow-drawer-body")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(z(14.0))
            .p(z(16.0))
            .children(fields)
            .children(run.map(Self::run_section));
        Some(self.drawer_width.panel("flow-drawer-edge", |v: &mut Self| &mut v.drawer_width, cx).flex().flex_col().bg(c("chrome")).child(header).child(body))
    }

    /// What the preview says about one node: errors, logs and the messages it sent on.
    fn run_section(run: &preview::NodeRun) -> Div {
        let label = |text: &'static str| div().flex().text_size(z(tokens::text::BODY)).text_color(c("muted")).child(text);
        let block = |id: String, text: String, color: Hsla| {
            div().id(SharedString::from(id)).max_h(z(SAMPLE_HEIGHT)).overflow_y_scroll().px(z(10.0)).py(z(8.0)).rounded(z(tokens::radius::LG)).border_1().border_color(c("border")).bg(c("canvas")).font_family(mono()).text_size(z(tokens::text::DETAIL)).text_color(color).whitespace_normal().child(text)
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
        if self.drawer_stale {
            self.sync_drawer(window, cx);
        }
        let error = match &self.load {
            Load::Ready(workflow) => workflow.error.clone().map(|e| format!("The newest text of this workflow was refused, so the last good one runs: {e}")),
            _ => None,
        };
        let read_error = self.read_error.clone().map(|e| format!("Inbox is not reachable: {e}"));
        let graph = self.graph();
        let notes = [
            self.changed_on_disk.is_some().then(|| "This workflow changed on disk. Your edits are kept, and Save overwrites the file.".to_owned()),
            self.save_error.clone().map(|e| format!("Could not save the workflow: {e}")),
            self.shown_preview_error().map(|e| format!("Could not preview the workflow: {e}")),
            graph.as_ref().map(|g| self.draft.dangling(g).len()).filter(|n| *n > 0).map(|n| match n {
                1 => "A red wire leaves an output its script no longer has. Raise outputs again or remove the wire before Save.".to_owned(),
                n => format!("{n} red wires leave outputs their script no longer has. Raise outputs again or remove them before Save."),
            }),
        ];
        let cursor = match self.pointer {
            Pointer::Pan(_) => CursorStyle::ClosedHand,
            Pointer::Node { .. } | Pointer::Wire { .. } => CursorStyle::Crosshair,
            Pointer::Idle => CursorStyle::OpenHand,
        };
        let drawer = self.drawer(window, cx);
        let canvas = div()
            .id("flow-canvas")
            .debug_selector(|| "flow-canvas".into())
            .relative()
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_hidden()
            .cursor(cursor)
            .on_mouse_down(MouseButton::Left, cx.listener(|this, event: &MouseDownEvent, window, cx| this.press(event.position, window, cx)))
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                if matches!(this.pointer, Pointer::Idle) {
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
                d.child(div().absolute().size_full().flex().items_center().justify_center().px(z(FIT_PADDING)).text_size(z(tokens::text::BODY)).text_color(c("dim")).child(message))
            })
            .child(self.controls(cx));
        div()
            .id("flow-view")
            .debug_selector(|| "flow-view".into())
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                let canvas_focused = this.focus.is_focused(window);
                if this.key(event, canvas_focused, cx) {
                    // Esc from a drawer field closes the drawer with it: the canvas takes the keyboard back.
                    if !canvas_focused && this.drawer.is_none() {
                        window.focus(&this.focus, cx);
                    }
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
            .children(notes.into_iter().flatten().map(Self::band))
            .children(read_error.map(Self::band))
            .child(div().flex().flex_1().min_h_0().child(canvas).children(drawer))
            .when(self.drawer_width.resizing(), |d| d.child(SideWidth::drag_listener(|v: &mut Self| &mut v.drawer_width, cx)))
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

    /// Preview runs the draft with its edits, and its result shows only while the canvas holds that draft.
    #[gpui::test]
    fn preview_runs_the_unsaved_draft(cx: &mut gpui::TestAppContext) {
        use serde_json::json;
        cx.update(ktrlr_shell::init);
        let (view, visual) = cx.add_window_view(|_, cx| super::FlowView::from_props(&json!({ "workflow": "box/wf-1" }), cx));
        let workflow = json!({
            "id": "wf-1", "machine": "box", "text": "", "error": null,
            "graph": { "name": "Work", "nodes": [{ "id": "split", "type": "script", "pos": [0, 0], "fields": { "code": "a" } }], "wires": [] },
            "ports": { "split": { "inputs": 1, "outputs": 1 } },
            "types": [{ "type": "script", "kind": "script", "inputs": 1, "outputs": 1, "fields": [{ "name": "code", "kind": "code", "required": true, "default": null }] }]
        });
        let reply = json!({ "machine": "box", "workflow": "wf-1", "nodes": [{ "id": "split", "kind": "script", "received": 2, "emitted": [{ "count": 1, "sample": [] }], "dropped": 1, "logs": [], "error": null, "items": [] }] });
        view.update(visual, |v, cx| {
            v.apply(Ok(super::Workflow::from_reply(&workflow)), cx);
            assert_eq!(v.preview_args(), Some(json!({ "workflow": "box/wf-1" })), "a clean draft runs the saved file");

            let code = v.graph().unwrap().field_specs(0).iter().find(|f| f.name == "code").cloned().unwrap();
            v.draft.set_field(0, &code, "b");
            let args = v.preview_args().unwrap();
            assert_eq!(args["graph"]["nodes"][0]["fields"]["code"], json!("b"), "an edited draft runs its graph: {args}");

            let sent = v.draft.clone();
            v.previewed(sent, Ok(reply.clone()), cx);
            assert!(v.shown_preview().is_some(), "the preview of the unsaved draft shows");
            v.draft.set_field(0, &code, "c");
            assert!(v.shown_preview().is_none(), "a later edit hides it");
            v.draft.set_field(0, &code, "b");
            assert!(v.shown_preview().is_some(), "and undoing the edit shows it again");

            v.previewed(v.draft.clone(), Err("bad wire".into()), cx);
            assert_eq!(v.shown_preview_error(), Some("bad wire"));
            v.draft.set_field(0, &code, "a");
            assert_eq!(v.shown_preview_error(), None, "an error belongs to the draft it ran");
        });
    }
}
