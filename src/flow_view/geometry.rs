//! The flow canvas's geometry with no GPUI types: the automatic layout of nodes that have no
//! saved place, where ports sit on a node, the curve of a wire and the pan and zoom transform.
//! World units are design px at 100% zoom.

pub const NODE_WIDTH: f32 = 208.0;
const NODE_MIN_HEIGHT: f32 = 60.0;
const NODE_PORT_MARGIN: f32 = 22.0;
pub const PORT_PITCH: f32 = 20.0;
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

pub fn node_height(inputs: usize, outputs: usize) -> f32 {
    let ports = inputs.max(outputs) as f32;
    NODE_MIN_HEIGHT.max(ports * PORT_PITCH + NODE_PORT_MARGIN)
}

/// Where the `index`th of `count` ports sits down a node's edge, from the node's top.
pub fn port_offset(index: usize, count: usize, height: f32) -> f32 {
    let middle = (count.saturating_sub(1)) as f32 / 2.0;
    height / 2.0 + (index as f32 - middle) * PORT_PITCH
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
            next_top[depth[i]] = top + node_height(node.inputs, node.outputs) + ROW_GAP;
            (depth[i] as f32 * (NODE_WIDTH + COLUMN_GAP), top)
        })
        .collect()
}

/// Where a wire starts: the right edge of `from`.
pub fn output_port(origin: Point, node: &NodeShape, index: usize) -> Point {
    let height = node_height(node.inputs, node.outputs);
    (origin.0 + NODE_WIDTH, origin.1 + port_offset(index, node.outputs, height))
}

/// Where a wire ends: the left edge of `to`.
pub fn input_port(origin: Point, node: &NodeShape, index: usize) -> Point {
    let height = node_height(node.inputs, node.outputs);
    (origin.0, origin.1 + port_offset(index, node.inputs, height))
}

/// A wire's cubic curve: it leaves to the right and arrives from the left, with handles half
/// the distance apart (at least `WIRE_HANDLE_MIN`, so a wire that goes backwards still loops out).
pub fn wire_curve(from: Point, to: Point) -> [Point; 4] {
    let handle = ((to.0 - from.0).abs() / 2.0).max(WIRE_HANDLE_MIN);
    [from, (from.0 + handle, from.1), (to.0 - handle, to.1), to]
}

pub fn curve_point(curve: &[Point; 4], t: f32) -> Point {
    let u = 1.0 - t;
    let weights = [u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t];
    curve.iter().zip(weights).fold((0.0, 0.0), |sum, (p, w)| (sum.0 + p.0 * w, sum.1 + p.1 * w))
}

/// How close a click is to a wire to pick it, in the screen px of the canvas.
pub const WIRE_HIT: f32 = 6.0;
/// How close a press is to a port to take it, in the same px.
pub const PORT_HIT: f32 = 10.0;
const CURVE_SAMPLES: usize = 32;

fn segment_distance(p: Point, a: Point, b: Point) -> f32 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let length_squared = dx * dx + dy * dy;
    let t = if length_squared == 0.0 { 0.0 } else { (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / length_squared).clamp(0.0, 1.0) };
    ((p.0 - (a.0 + t * dx)).powi(2) + (p.1 - (a.1 + t * dy)).powi(2)).sqrt()
}

/// How far `p` is from a curve, found on a polyline of samples.
pub fn distance_to_wire(curve: &[Point; 4], p: Point) -> f32 {
    let mut last = curve[0];
    let mut nearest = f32::MAX;
    for step in 1..=CURVE_SAMPLES {
        let next = curve_point(curve, step as f32 / CURVE_SAMPLES as f32);
        nearest = nearest.min(segment_distance(p, last, next));
        last = next;
    }
    nearest
}

/// The wire nearest to `p`, when one is within `within`. Curves and `p` are in the same space.
pub fn wire_at(curves: &[[Point; 4]], p: Point, within: f32) -> Option<usize> {
    curves
        .iter()
        .enumerate()
        .map(|(i, curve)| (i, distance_to_wire(curve, p)))
        .filter(|(_, distance)| *distance <= within)
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(i, _)| i)
}

/// The point nearest to `p`, when one is within `within`.
pub fn nearest_within(points: &[Point], p: Point, within: f32) -> Option<usize> {
    points
        .iter()
        .enumerate()
        .map(|(i, q)| (i, ((q.0 - p.0).powi(2) + (q.1 - p.1).powi(2)).sqrt()))
        .filter(|(_, distance)| *distance <= within)
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(i, _)| i)
}

/// The node under a world point. Later nodes are drawn over earlier ones, so they win.
pub fn node_at(nodes: &[(Point, NodeShape)], p: Point) -> Option<usize> {
    nodes.iter().rposition(|(origin, node)| {
        p.0 >= origin.0 && p.0 <= origin.0 + NODE_WIDTH && p.1 >= origin.1 && p.1 <= origin.1 + node_height(node.inputs, node.outputs)
    })
}

/// The box around some nodes, `(left, top, right, bottom)`.
pub fn content_bounds(nodes: &[(Point, NodeShape)]) -> Option<(f32, f32, f32, f32)> {
    nodes.iter().map(|(origin, node)| (origin.0, origin.1, origin.0 + NODE_WIDTH, origin.1 + node_height(node.inputs, node.outputs))).reduce(
        |a, b| (a.0.min(b.0), a.1.min(b.1), a.2.max(b.2), a.3.max(b.3)),
    )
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
        assert_eq!(at[1].1, node_height(0, 5) + ROW_GAP);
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
    fn ports_spread_evenly_around_the_middle_of_the_edge() {
        let height = node_height(1, 3);
        let offsets: Vec<f32> = (0..3).map(|i| port_offset(i, 3, height)).collect();
        assert_eq!(offsets[1], height / 2.0);
        assert_eq!(offsets[1] - offsets[0], PORT_PITCH);
        assert_eq!(offsets[2] - offsets[1], PORT_PITCH);
        assert_eq!(port_offset(0, 1, height), height / 2.0);
        assert!(offsets[0] > 0.0 && offsets[2] < height, "every port sits inside the node");
    }

    #[test]
    fn a_wire_runs_from_the_right_edge_of_its_source_to_the_left_edge_of_its_target() {
        let source = shape(None, 0, 2);
        let target = shape(None, 1, 0);
        let from = output_port((0.0, 0.0), &source, 1);
        let to = input_port((400.0, 100.0), &target, 0);
        assert_eq!(from.0, NODE_WIDTH);
        assert_eq!(to.0, 400.0);
        let curve = wire_curve(from, to);
        assert_eq!((curve[0], curve[3]), (from, to));
        assert_eq!(curve_point(&curve, 0.0), from);
        assert_eq!(curve_point(&curve, 1.0), to);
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
    fn a_click_near_a_wire_picks_it_and_one_far_away_does_not() {
        let near = wire_curve((0.0, 0.0), (200.0, 100.0));
        let far = wire_curve((0.0, 300.0), (200.0, 400.0));
        let on = curve_point(&near, 0.5);
        assert!(distance_to_wire(&near, on) < 0.5);
        assert!(distance_to_wire(&near, (on.0 + 3.0, on.1 + 3.0)) < WIRE_HIT);
        assert_eq!(wire_at(&[far, near], (on.0, on.1 + 2.0), WIRE_HIT), Some(1));
        assert_eq!(wire_at(&[far, near], (on.0, on.1 + 40.0), WIRE_HIT), None);
    }

    #[test]
    fn of_two_wires_the_closer_one_is_picked() {
        let a = wire_curve((0.0, 0.0), (200.0, 0.0));
        let b = wire_curve((0.0, 8.0), (200.0, 8.0));
        assert_eq!(wire_at(&[a, b], (100.0, 6.0), 10.0), Some(1));
        assert_eq!(wire_at(&[a, b], (100.0, 1.0), 10.0), Some(0));
    }

    #[test]
    fn a_point_is_taken_by_the_nearest_port_inside_the_radius() {
        let ports = [(0.0, 0.0), (0.0, 20.0)];
        assert_eq!(nearest_within(&ports, (2.0, 14.0), PORT_HIT), Some(1));
        assert_eq!(nearest_within(&ports, (30.0, 0.0), PORT_HIT), None);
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
        assert_eq!(bounds.3, 200.0 + node_height(1, 0));
        assert!(content_bounds(&[]).is_none());
    }
}
