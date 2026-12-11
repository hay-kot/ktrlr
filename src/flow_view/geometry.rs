//! The flow canvas's geometry with no GPUI types: the automatic layout of nodes that have no
//! saved place, where ports sit on a node, the curve of a wire and the pan and zoom transform.
//! World units are design px at 100% zoom.

pub const NODE_WIDTH: f32 = 208.0;
/// Room above a node's header and under its last row.
pub const NODE_PAD_Y: f32 = 9.0;
/// A node's header: its icon tile beside its id and type.
pub const NODE_HEADER: f32 = 30.0;
/// A node's summary line and its run line.
pub const NODE_LINE: f32 = 14.0;
/// Between a node's rows.
pub const NODE_GAP: f32 = 6.0;
/// One labeled output of a node with several outputs, at the bottom of the node.
pub const OUTPUT_ROW: f32 = 18.0;
const COLUMN_GAP: f32 = 88.0;
const ROW_GAP: f32 = 28.0;
const WIRE_HANDLE_MIN: f32 = 56.0;

pub const MIN_ZOOM: f32 = 0.25;
pub const MAX_ZOOM: f32 = 2.5;
/// What the zoom buttons multiply the zoom by.
pub const ZOOM_STEP: f32 = 1.25;
/// Space kept around the graph when it fits the canvas.
pub const FIT_PADDING: f32 = 48.0;
/// The most `fit` zooms in: a lone node does not fill the canvas.
const FIT_MAX_ZOOM: f32 = 1.0;

pub type Point = (f32, f32);

/// What the layout needs of a node.
#[derive(Clone, Debug, PartialEq)]
pub struct NodeShape {
    pub pos: Option<Point>,
    pub inputs: usize,
    pub outputs: usize,
}

/// A node's height: the header, the summary and run lines, and a labeled row per output when it has several. The run line keeps
/// its room before any preview, so a preview never moves a node.
pub fn node_height(outputs: usize) -> f32 {
    let rows = if outputs > 1 { NODE_GAP + outputs as f32 * OUTPUT_ROW } else { 0.0 };
    2.0 * NODE_PAD_Y + NODE_HEADER + 2.0 * (NODE_GAP + NODE_LINE) + rows
}

/// Where a node's input sits from its top, and its output when it has one: beside the header.
pub const HEADER_PORT: f32 = NODE_PAD_Y + NODE_HEADER / 2.0;

/// Where the `index`th of `count` outputs sits from the node's top: beside the header when it is the only one, else on its
/// labeled row.
pub fn output_offset(index: usize, count: usize) -> f32 {
    if count <= 1 {
        return HEADER_PORT;
    }
    node_height(count) - NODE_PAD_Y - (count - index) as f32 * OUTPUT_ROW + OUTPUT_ROW / 2.0
}

/// The depth of each node: the longest path from a node with no incoming wire. A cycle does not
/// loop: a depth never passes the node count.
fn depths(count: usize, wires: &[(usize, usize)]) -> Vec<usize> {
    let mut depth = vec![0usize; count];
    for _ in 0..count {
        let mut moved = false;
        for &(from, to) in wires {
            if from != to && depth[from] + 1 > depth[to] && depth[from] + 1 < count {
                depth[to] = depth[from] + 1;
                moved = true;
            }
        }
        if !moved {
            break;
        }
    }
    depth
}

/// Each node's top-left corner. A node with a saved place keeps it. The others go in columns by
/// depth (the longest path from a source), top to bottom in file order inside a column. `wires`
/// are `(from, to)` node indexes.
pub fn layout(nodes: &[NodeShape], wires: &[(usize, usize)]) -> Vec<Point> {
    let depth = depths(nodes.len(), wires);
    let mut next_top: Vec<f32> = Vec::new();
    nodes
        .iter()
        .enumerate()
        .map(|(i, node)| {
            if let Some(pos) = node.pos {
                return pos;
            }
            if next_top.len() <= depth[i] {
                next_top.resize(depth[i] + 1, 0.0);
            }
            let top = next_top[depth[i]];
            next_top[depth[i]] = top + node_height(node.outputs) + ROW_GAP;
            (depth[i] as f32 * (NODE_WIDTH + COLUMN_GAP), top)
        })
        .collect()
}

/// Where a wire starts: the right edge of `from`.
pub fn output_port(origin: Point, node: &NodeShape, index: usize) -> Point {
    (origin.0 + NODE_WIDTH, origin.1 + output_offset(index, node.outputs))
}

/// Where a wire ends: the left edge of `to`. A node has one input at most.
pub fn input_port(origin: Point) -> Point {
    (origin.0, origin.1 + HEADER_PORT)
}

/// A wire's cubic curve: it leaves to the right and arrives from the left, with handles half
/// the distance apart (at least `WIRE_HANDLE_MIN`, so a wire that goes backwards still loops out).
pub fn wire_curve(from: Point, to: Point) -> [Point; 4] {
    let handle = ((to.0 - from.0).abs() / 2.0).max(WIRE_HANDLE_MIN);
    [from, (from.0 + handle, from.1), (to.0 - handle, to.1), to]
}

/// The node under a world point. Later nodes are drawn over earlier ones, so they win.
pub fn node_at(nodes: &[(Point, NodeShape)], p: Point) -> Option<usize> {
    nodes.iter().rposition(|(origin, node)| p.0 >= origin.0 && p.0 <= origin.0 + NODE_WIDTH && p.1 >= origin.1 && p.1 <= origin.1 + node_height(node.outputs))
}

/// How far from a port's centre a press still takes it, in world px: a port is drawn 8 px wide, too small to hit exactly.
pub const PORT_REACH: f32 = 10.0;

/// The output port under a world point, as `(node, output)`. Later nodes win, as in `node_at`.
pub fn output_at(nodes: &[(Point, NodeShape)], p: Point) -> Option<(usize, usize)> {
    let near = |port: Point| (port.0 - p.0).hypot(port.1 - p.1) <= PORT_REACH;
    nodes.iter().enumerate().rev().find_map(|(i, (origin, node))| (0..node.outputs).find(|&out| near(output_port(*origin, node, out))).map(|out| (i, out)))
}

/// The node a wire from `from` lands on when let go at a world point: one with an input whose port or card is under it.
/// A wire never lands on its own source.
pub fn wire_target(nodes: &[(Point, NodeShape)], p: Point, from: usize) -> Option<usize> {
    let takes = |i: usize| i != from && nodes[i].1.inputs > 0;
    let on_port = nodes.iter().enumerate().rev().find(|(i, (origin, _))| {
        takes(*i) && {
            let port = input_port(*origin);
            (port.0 - p.0).hypot(port.1 - p.1) <= PORT_REACH
        }
    });
    on_port.map(|(i, _)| i).or_else(|| node_at(nodes, p).filter(|&i| takes(i)))
}

/// How far from a wire a press still takes it, in screen px.
pub const WIRE_REACH: f32 = 6.0;

/// The point at `t` (0 to 1) along a cubic curve.
fn on_curve(c: &[Point; 4], t: f32) -> Point {
    let u = 1.0 - t;
    let (a, b, d, e) = (u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t);
    (a * c[0].0 + b * c[1].0 + d * c[2].0 + e * c[3].0, a * c[0].1 + b * c[1].1 + d * c[2].1 + e * c[3].1)
}

fn to_segment(p: Point, a: Point, b: Point) -> f32 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let length = dx * dx + dy * dy;
    let t = if length == 0.0 { 0.0 } else { (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / length).clamp(0.0, 1.0) };
    (p.0 - (a.0 + t * dx)).hypot(p.1 - (a.1 + t * dy))
}

/// The wire nearest `p` within `reach`, by its index in `curves`. Each curve is measured as 32 straight pieces: close enough
/// for a pointer, and cheap.
pub fn wire_at(curves: &[[Point; 4]], p: Point, reach: f32) -> Option<usize> {
    const PIECES: usize = 32;
    let distance = |curve: &[Point; 4]| (0..PIECES).map(|i| to_segment(p, on_curve(curve, i as f32 / PIECES as f32), on_curve(curve, (i + 1) as f32 / PIECES as f32))).fold(f32::INFINITY, f32::min);
    curves.iter().enumerate().map(|(i, curve)| (i, distance(curve))).filter(|(_, d)| *d <= reach).min_by(|a, b| a.1.total_cmp(&b.1)).map(|(i, _)| i)
}

/// The box around some nodes, `(left, top, right, bottom)`.
pub fn content_bounds(nodes: &[(Point, NodeShape)]) -> Option<(f32, f32, f32, f32)> {
    nodes.iter().map(|(origin, node)| (origin.0, origin.1, origin.0 + NODE_WIDTH, origin.1 + node_height(node.outputs))).reduce(|a, b| (a.0.min(b.0), a.1.min(b.1), a.2.max(b.2), a.3.max(b.3)))
}

/// Screen = world * zoom + pan, both in design px of the canvas.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Viewport {
    pub zoom: f32,
    pub pan: Point,
}

impl Default for Viewport {
    fn default() -> Self {
        Viewport { zoom: 1.0, pan: (FIT_PADDING, FIT_PADDING) }
    }
}

impl Viewport {
    pub fn to_screen(self, world: Point) -> Point {
        (world.0 * self.zoom + self.pan.0, world.1 * self.zoom + self.pan.1)
    }

    pub fn to_world(self, screen: Point) -> Point {
        ((screen.0 - self.pan.0) / self.zoom, (screen.1 - self.pan.1) / self.zoom)
    }

    pub fn panned(self, by: Point) -> Self {
        Viewport { pan: (self.pan.0 + by.0, self.pan.1 + by.1), ..self }
    }

    /// Zooms to `zoom` (kept between `MIN_ZOOM` and `MAX_ZOOM`) so the world point under
    /// `anchor` (a canvas point) stays under it.
    pub fn zoomed_about(self, anchor: Point, zoom: f32) -> Self {
        let zoom = zoom.clamp(MIN_ZOOM, MAX_ZOOM);
        let world = self.to_world(anchor);
        Viewport { zoom, pan: (anchor.0 - world.0 * zoom, anchor.1 - world.1 * zoom) }
    }

    /// The zoom that shows `bounds` whole in a canvas of `canvas`, with the graph centered. It
    /// never zooms in past 100%.
    pub fn fit(bounds: (f32, f32, f32, f32), canvas: Point) -> Self {
        let (width, height) = ((bounds.2 - bounds.0).max(1.0), (bounds.3 - bounds.1).max(1.0));
        let room = ((canvas.0 - 2.0 * FIT_PADDING).max(1.0), (canvas.1 - 2.0 * FIT_PADDING).max(1.0));
        let zoom = (room.0 / width).min(room.1 / height).clamp(MIN_ZOOM, FIT_MAX_ZOOM);
        Viewport { zoom, pan: ((canvas.0 - width * zoom) / 2.0 - bounds.0 * zoom, (canvas.1 - height * zoom) / 2.0 - bounds.1 * zoom) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shape(pos: Option<Point>, inputs: usize, outputs: usize) -> NodeShape {
        NodeShape { pos, inputs, outputs }
    }

    #[test]
    fn a_press_near_an_output_port_takes_it_and_a_wire_lands_on_a_port_or_a_card_with_an_input() {
        let nodes = [((0.0, 0.0), shape(None, 0, 2)), ((300.0, 0.0), shape(None, 1, 1)), ((300.0, 200.0), shape(None, 0, 1))];
        let out2 = output_port(nodes[0].0, &nodes[0].1, 1);
        assert_eq!(output_at(&nodes, (out2.0 + 6.0, out2.1 - 6.0)), Some((0, 1)));
        assert_eq!(output_at(&nodes, (NODE_WIDTH / 2.0, 20.0)), None, "the card's middle is not a port");
        let input = input_port(nodes[1].0);
        assert_eq!(wire_target(&nodes, (input.0 - 8.0, input.1), 0), Some(1), "just left of the card, on its port");
        assert_eq!(wire_target(&nodes, (400.0, 40.0), 0), Some(1), "anywhere on the card");
        assert_eq!(wire_target(&nodes, (400.0, 230.0), 0), None, "a source has no input");
        assert_eq!(wire_target(&nodes, (400.0, 40.0), 1), None, "not onto its own source");
        assert_eq!(wire_target(&nodes, (900.0, 900.0), 0), None);
    }

    #[test]
    fn a_press_near_a_wire_takes_the_nearest_one() {
        let low = wire_curve((0.0, 0.0), (200.0, 0.0));
        let high = wire_curve((0.0, 40.0), (200.0, 40.0));
        assert_eq!(wire_at(&[low, high], (100.0, 4.0), WIRE_REACH), Some(0));
        assert_eq!(wire_at(&[low, high], (100.0, 37.0), WIRE_REACH), Some(1));
        assert_eq!(wire_at(&[low, high], (100.0, 20.0), WIRE_REACH), None, "between them is the grid");
    }

    #[test]
    fn nodes_without_a_place_go_in_columns_by_longest_path() {
        // a -> b -> d and a -> d, c alone: d is two steps from a, so it sits in column 2.
        let nodes = [shape(None, 0, 1), shape(None, 1, 1), shape(None, 0, 1), shape(None, 1, 0)];
        let at = layout(&nodes, &[(0, 1), (1, 3), (0, 3)]);
        let column = |i: usize| (at[i].0 / (NODE_WIDTH + COLUMN_GAP)).round() as usize;
        assert_eq!([column(0), column(1), column(2), column(3)], [0, 1, 0, 2]);
        assert!(at[2].1 > at[0].1, "a second node in a column goes under the first");
        assert_eq!(at[0].1, 0.0);
    }

    #[test]
    fn rows_stack_by_node_height_so_tall_nodes_do_not_overlap() {
        let nodes = [shape(None, 0, 5), shape(None, 0, 1)];
        let at = layout(&nodes, &[]);
        assert_eq!(at[1].1, node_height(5) + ROW_GAP);
    }

    #[test]
    fn a_saved_place_is_kept_and_takes_no_row() {
        let nodes = [shape(Some((500.0, 300.0)), 0, 1), shape(None, 0, 1)];
        let at = layout(&nodes, &[]);
        assert_eq!(at[0], (500.0, 300.0));
        assert_eq!(at[1], (0.0, 0.0));
    }

    #[test]
    fn a_cycle_does_not_hang_and_keeps_every_depth_below_the_node_count() {
        let nodes = [shape(None, 1, 1), shape(None, 1, 1), shape(None, 1, 1)];
        let at = layout(&nodes, &[(0, 1), (1, 2), (2, 0), (1, 1)]);
        assert_eq!(at.len(), 3);
        assert!(at.iter().all(|p| p.0 <= 2.0 * (NODE_WIDTH + COLUMN_GAP)));
    }

    #[test]
    fn a_lone_port_sits_by_the_header_and_several_outputs_sit_on_their_rows() {
        assert_eq!(output_offset(0, 1), HEADER_PORT);
        assert_eq!(output_offset(0, 0), HEADER_PORT);
        let height = node_height(3);
        let offsets: Vec<f32> = (0..3).map(|i| output_offset(i, 3)).collect();
        assert_eq!(offsets[1] - offsets[0], OUTPUT_ROW);
        assert_eq!(offsets[2] - offsets[1], OUTPUT_ROW);
        assert_eq!(offsets[2], height - NODE_PAD_Y - OUTPUT_ROW / 2.0, "the last output sits on the last row");
        assert!(offsets[0] > HEADER_PORT + NODE_HEADER / 2.0, "the rows sit under the header");
    }

    #[test]
    fn only_several_outputs_make_a_node_taller() {
        assert_eq!(node_height(0), node_height(1));
        assert_eq!(node_height(2) - node_height(1), NODE_GAP + 2.0 * OUTPUT_ROW);
    }

    #[test]
    fn a_wire_runs_from_the_right_edge_of_its_source_to_the_left_edge_of_its_target() {
        let source = shape(None, 0, 2);
        let from = output_port((0.0, 0.0), &source, 1);
        let to = input_port((400.0, 100.0));
        assert_eq!(from.0, NODE_WIDTH);
        assert_eq!(to.0, 400.0);
        let curve = wire_curve(from, to);
        assert_eq!((curve[0], curve[3]), (from, to));
        assert!(curve[1].0 > from.0 && curve[2].0 < to.0);
    }

    #[test]
    fn a_wire_that_goes_backwards_still_leaves_right_and_arrives_from_the_left() {
        let curve = wire_curve((500.0, 0.0), (100.0, 0.0));
        assert!(curve[1].0 > 500.0 && curve[2].0 < 100.0);
        let close = wire_curve((10.0, 0.0), (12.0, 50.0));
        assert!(close[1].0 - 10.0 >= WIRE_HANDLE_MIN);
    }

    #[test]
    fn zooming_about_a_point_keeps_the_world_point_under_it() {
        let view = Viewport { zoom: 1.0, pan: (30.0, 20.0) };
        let anchor = (200.0, 150.0);
        let world = view.to_world(anchor);
        let zoomed = view.zoomed_about(anchor, 1.6);
        let after = zoomed.to_screen(world);
        assert!((after.0 - anchor.0).abs() < 1e-3 && (after.1 - anchor.1).abs() < 1e-3);
        assert_eq!(view.zoomed_about(anchor, 100.0).zoom, MAX_ZOOM);
        assert_eq!(view.zoomed_about(anchor, 0.0).zoom, MIN_ZOOM);
    }

    #[test]
    fn to_world_undoes_to_screen() {
        let view = Viewport { zoom: 0.7, pan: (-40.0, 12.0) };
        let back = view.to_world(view.to_screen((123.0, -45.0)));
        assert!((back.0 - 123.0).abs() < 1e-3 && (back.1 + 45.0).abs() < 1e-3);
    }

    #[test]
    fn fit_shows_the_whole_graph_centered_and_never_zooms_in_past_100_percent() {
        let canvas = (800.0, 600.0);
        let wide = Viewport::fit((0.0, 0.0, 2000.0, 400.0), canvas);
        assert!(wide.zoom < 1.0);
        let left = wide.to_screen((0.0, 0.0));
        let right = wide.to_screen((2000.0, 400.0));
        assert!(left.0 >= 0.0 && right.0 <= canvas.0 && left.1 >= 0.0 && right.1 <= canvas.1);
        assert!(((left.0 + right.0) / 2.0 - canvas.0 / 2.0).abs() < 1e-3);
        let small = Viewport::fit((0.0, 0.0, 100.0, 50.0), canvas);
        assert_eq!(small.zoom, 1.0);
    }

    #[test]
    fn the_node_drawn_last_wins_where_two_overlap() {
        let nodes = [((0.0, 0.0), shape(None, 1, 1)), ((100.0, 10.0), shape(None, 1, 1))];
        assert_eq!(node_at(&nodes, (150.0, 30.0)), Some(1));
        assert_eq!(node_at(&nodes, (20.0, 30.0)), Some(0));
        assert_eq!(node_at(&nodes, (900.0, 30.0)), None);
    }

    #[test]
    fn content_bounds_cover_every_node() {
        let nodes = [((0.0, 0.0), shape(None, 0, 1)), ((300.0, 200.0), shape(None, 1, 0))];
        let bounds = content_bounds(&nodes).unwrap();
        assert_eq!((bounds.0, bounds.1, bounds.2), (0.0, 0.0, 300.0 + NODE_WIDTH));
        assert_eq!(bounds.3, 200.0 + node_height(0));
        assert!(content_bounds(&[]).is_none());
    }
}
