#[test]
fn dividers_follow_the_current_layout() {
    in_own_process("divider_interaction");
}

#[gpui::test]
fn divider_interaction(cx: &mut gpui::TestAppContext) {
    use gpui::{point, px, size, Background, Modifiers, MouseButton, VisualTestContext};
    use serde_json::json;
    if !running_alone("divider_interaction") { return; }

    let layout = |left: f32| json!({
        "id": "split", "type": "row", "titlebar": "none",
        "divider": { "color": "#00000000", "hover": "#2266aa", "active": "#cc3399" },
        "children": [
            { "id": "left", "type": "block", "size": { "px": left }, "content": { "mod": "divider-probe" } },
            { "id": "right", "type": "column", "divider": { "color": "#00000000", "hover": "#22aa66" }, "children": [
                { "id": "top", "type": "block", "size": { "px": 100 }, "content": { "mod": "divider-probe" } },
                { "id": "bottom", "type": "block", "content": { "mod": "divider-probe" } }
            ] }
        ]
    });
    let (view, cx) = open_window(cx, "divider-probe", "export default () => null;", layout(120.0));
    std::fs::write(crate::mods::app_dir().join("layouts/other.json"), layout(160.0).to_string()).unwrap();
    cx.simulate_resize(size(px(400.0), px(240.0)));

    let draw = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.run_until_parked();
    };
    let active_line = |cx: &mut VisualTestContext| {
        draw(cx);
        cx.update(|window, _| {
            let color: Background = gpui::rgb(0xcc3399).into();
            window.painted_quads().iter().any(|quad| quad.background == color)
        })
    };
    let hovered = |cx: &mut VisualTestContext| {
        draw(cx);
        view.read_with(cx, |this, _| this.divider_hover.iter().any(|(id, index)| id == "split" && *index == 0))
    };
    let switch = |name, cx: &mut VisualTestContext| {
        view.update_in(cx, |this, window, cx| this.switch_layout(Some(name), window, cx));
    };

    draw(cx);
    let edge = point(px(119.0), px(90.0));
    cx.simulate_mouse_move(edge, None, Modifiers::default());
    assert!(hovered(cx));
    cx.simulate_mouse_move(point(px(122.0), px(100.0)), None, Modifiers::default());
    draw(cx);
    assert_eq!(view.read_with(cx, |this, _| this.divider_hover.len()), 2, "both handles cover the junction");
    cx.simulate_mouse_move(edge, None, Modifiers::default());
    switch("test", cx);
    assert!(hovered(cx), "reselecting the layout must keep hover under the stationary pointer");

    view.update_in(cx, |this, window, cx| this.run("layout.hide", json!({ "id": "right" }), window, cx));
    draw(cx);
    let elsewhere = point(px(200.0), px(90.0));
    cx.simulate_mouse_move(elsewhere, None, Modifiers::default());
    view.update_in(cx, |this, window, cx| this.run("layout.show", json!({ "id": "right" }), window, cx));
    assert!(!hovered(cx), "showing the divider again away from the pointer must clear its highlight");
    cx.simulate_mouse_move(edge, None, Modifiers::default());
    assert!(hovered(cx), "the shown divider still responds to hover");

    cx.simulate_mouse_down(edge, MouseButton::Left, Modifiers::default());
    assert!(active_line(cx), "the active color appears before the first drag motion");
    switch("other", cx);
    assert!(!active_line(cx), "the new layout's divider cannot inherit the old drag");
    cx.simulate_mouse_move(elsewhere, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_up(elsewhere, MouseButton::Left, Modifiers::default());
    assert_eq!(
        view.read_with(cx, |this, _| this.chrome.children()[0].size),
        Some(super::Span::Px { px: 160.0 }),
        "the remainder of that gesture cannot resize the new layout",
    );
}

#[test]
fn the_divider_layer_covers_the_window_only_while_a_divider_drags() {
    in_own_process("divider_layer_covers");
}

/// A native view (a Drive page) takes the pointer under it, so a drag across one follows only
/// through a front-most occluding layer, which must not block clicks when nothing drags.
#[gpui::test]
fn divider_layer_covers(cx: &mut gpui::TestAppContext) {
    use gpui::{Modifiers, MouseButton, point, px, size};
    use serde_json::json;
    if !running_alone("divider_layer_covers") { return; }
    let home = crate::mods::app_dir();
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(home.join("features.json"), r#"{ "drive": true }"#).unwrap();
    let layout = json!({ "id":"root", "type":"row", "children":[{"id":"rest","type":"block","content":{"panes": "active"}}] });
    let (view, cx) = open_window(cx, "drag-probe", "export default () => null;", layout);
    cx.simulate_resize(size(px(400.0), px(240.0)));
    let pane = view.update_in(cx, |this, window, cx| {
        this.model.add_space("s-1", "", "/r/app", crate::model::Tab::new("a", "", "pa", "t1"));
        this.documents.entry(String::new()).or_default().available = true;
        let added = this.new_view_tab(Some("s-1".into()), "Doc", crate::drive_view::VIEW, json!({}), true).unwrap();
        this.sync(window, cx);
        added["pane"].as_str().unwrap().to_owned()
    });
    let click = |cx: &mut gpui::VisualTestContext| {
        view.update(cx, |this, _| this.focused_pane = Some("pa".into()));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let at = point(px(200.0), px(120.0));
        cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::default());
        view.read_with(cx, |this, _| this.focused_pane.clone())
    };

    assert_eq!(click(cx).as_deref(), Some(pane.as_str()), "with no drag the pane takes the click");

    view.update(cx, |this, _| this.drag = Some(super::Drag { container: "root".into(), index: 0, axis: super::Axis::Row }));
    assert_eq!(click(cx).as_deref(), Some("pa"), "while a divider drags the layer is in front of the pane");

    view.update(cx, |this, _| this.drag = None);
    assert_eq!(click(cx).as_deref(), Some(pane.as_str()), "and it lets go with the drag");
}

#[test]
fn dragging_squeezed_layout_blocks_never_crashes() {
    in_own_process("squeezed_layout_drag");
}

#[gpui::test]
fn squeezed_layout_drag(cx: &mut gpui::TestAppContext) {
    use gpui::{point, px, size};
    use serde_json::json;
    if !running_alone("squeezed_layout_drag") { return; }
    let block = |id: &str, height: f32| json!({
        "id": id, "type": "block", "size": {"px": height}, "content": {"mod": "drag-probe"}
    });
    let layout = json!({"id": "root", "type": "row", "children": [
        {"id": "sidebar", "type": "column", "size": {"px": 268}, "resizable": false, "children": [
            block("brand", 46.0), block("button", 52.0),
            {"id": "lists", "type": "column", "divider": {"width": 1, "color": "border"}, "children": [
                block("heading", 34.0),
                {"id": "stack", "type": "stack", "children": [
                    {"id": "list", "type": "block", "content": {"mod": "drag-probe"}}
                ]},
                block("zero1", 0.0), block("zero2", 0.0), block("zero3", 0.0), block("zero4", 0.0), block("zero5", 0.0)
            ]},
            block("pendientes", 200.0), block("vistas", 46.0)
        ]}
    ]});
    let (view, cx) = open_window(cx, "drag-probe", "export default () => null;", layout.clone());
    for height in [800.0, 380.0, 344.0, 300.0] {
        cx.simulate_resize(size(px(900.0), px(height)));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        view.update(cx, |this, _| {
            for (container, count) in [("sidebar", 4), ("lists", 6)] {
                for index in 0..count {
                    for y in [-2000.0, 0.0, 2000.0] {
                        this.chrome = serde_json::from_value(layout.clone()).unwrap();
                        let parent = this.chrome.find(container).unwrap();
                        let a = &parent.children()[index];
                        let b = &parent.children()[index + 1];
                        let bounds = this.bounds.borrow();
                        let total = f32::from(bounds[&a.id].size.height + bounds[&b.id].size.height) / super::settings::zoom();
                        drop(bounds);
                        let before = serde_json::to_value(parent).unwrap();
                        this.drag = Some(super::Drag { container: container.into(), index, axis: super::Axis::Column });
                        this.drag_to(point(px(100.0), px(y)));
                        let after = this.chrome.find(container).unwrap();
                        if container == "sidebar" || total <= 48.0 {
                            assert_eq!(serde_json::to_value(after).unwrap(), before, "{container}[{index}], height {height}");
                        } else {
                            for child in &after.children()[index..=index + 1] {
                                if let Some(super::Span::Px { px }) = child.size {
                                    assert!(px >= 0.0 && px <= total, "{}: {px} out of {total}", child.id);
                                }
                            }
                        }
                    }
                }
            }
            this.drag = None;
        });
    }
}

#[test]
fn divider_drags_respect_only_the_sizes_they_write() {
    in_own_process("divider_option_sizes");
}

#[gpui::test]
fn divider_option_sizes(cx: &mut gpui::TestAppContext) {
    use gpui::{Modifiers, MouseButton, VisualTestContext, point, px, size};
    use serde_json::json;
    if !running_alone("divider_option_sizes") { return; }

    let layout = json!({
        "id":"split", "type":"row", "titlebar":"none",
        "options":{"panel":{"kind":"switch","label":"Panel width","default":true,
            "set":{"on":{"panel":{"size":{"px":100}}}}}},
        "children":[
            {"id":"sidebar","type":"block","size":{"px":120},"content":{"mod":"divider-probe"}},
            {"id":"panel","type":"block","size":{"px":80},"content":{"mod":"divider-probe"}},
            {"id":"main","type":"block","content":{"mod":"divider-probe"}}
        ]
    });
    let (view, cx) = open_window(cx, "divider-probe", "export default () => null;", layout);
    cx.simulate_resize(size(px(600.0), px(240.0)));
    let drag = |cx: &mut VisualTestContext, id| {
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let edge = view.read_with(cx, |this, _| this.bounds.borrow()[id].right());
        let start = point(edge - px(1.0), px(90.0));
        let end = point(edge + px(40.0), px(90.0));
        cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_move(end, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::default());
    };

    // Both sides are fixed widths. The divider writes the earlier one.
    drag(cx, "sidebar");
    let changed = super::read_state("test");
    assert_eq!(changed.nodes["sidebar"].size, Some(super::Span::Px { px: 160.0 }));
    assert!(!changed.nodes.contains_key("panel"));
    view.read_with(cx, |this, _| {
        assert_eq!(this.shown_chrome().find("panel").unwrap().size, Some(super::Span::Px { px: 100.0 }));
        assert_eq!(this.chrome.find("panel").unwrap().size, Some(super::Span::Px { px: 80.0 }));
    });

    // The next divider would write the bound panel's width.
    drag(cx, "panel");
    assert_eq!(super::read_state("test"), changed);
}

#[test]
fn dragging_a_pinned_row_sends_pin_move_with_the_row_it_lands_before() {
    in_own_process("pin_drag");
}

#[gpui::test]
fn pin_drag(cx: &mut gpui::TestAppContext) {
    use crate::sessions::tree::NodeId;
    use gpui::MouseButton;
    use serde_json::json;
    if !running_alone("pin_drag") { return; }
    let layout = json!({ "id":"root", "type":"row", "children":[{"id":"pinned","type":"block","content":{"view":"pinned"}}] });
    let (view, cx) = open_window(cx, "unused", "export default class X {}", layout);
    view.update_in(cx, |this, window, cx| {
        this.model.add_space("s-1", "", "/r/one", crate::model::Tab::new("a", "", "pa", "t1"));
        this.model.add_space("s-2", "", "/r/two", crate::model::Tab::new("b", "", "pb", "t2"));
        this.model.add_space("s-3", "", "/r/three", crate::model::Tab::new("c", "", "pc", "t3"));
        this.documents.entry(String::new()).or_default().available = true;
        this.sync(window, cx);
    });
    let session = |id: &str, name: &str, address: &str| json!({"id": id, "name": name, "state": "active", "path": format!("/r/{name}"),
        "terminals": [{"name": "sh", "role": "shell", "address": address}]});
    crate::daemon::set_sessions_for_test(vec![session("s-1", "one", "t1"), session("s-2", "two", "t2"), session("s-3", "three", "t3")]);
    let pin = |kind: &str, target: &str| json!({"machine": "local", "kind": kind, "target": target, "pinned_at": "2026-12-05T10:00:00Z"});
    let in_order = [pin("session", "s-1"), pin("session", "s-2"), pin("terminal", "t3")];
    crate::daemon::set_pins_for_test(in_order.to_vec());
    let fake = FakeCalls::new();
    view.update_in(cx, |this, _, _| {
        this.session_calls = fake.clone();
        let rows = this.pinned_snapshot().map(|(_, _, rows)| rows).expect("loaded");
        this.pinned_tree.toggle(&rows[0]);
    });
    let shown = |view: &gpui::Entity<super::AppWindow>, cx: &mut gpui::VisualTestContext| {
        view.update(cx, |this, _| this.pinned_snapshot().map(|(_, _, rows)| rows.into_iter().filter(|r| r.depth == 0).map(|r| r.id).collect::<Vec<_>>()).unwrap())
    };
    let draw = |cx: &mut gpui::VisualTestContext| {
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.run_until_parked();
    };
    let drag = |cx: &mut gpui::VisualTestContext, from: &'static str, to: &'static str| {
        let (from, to) = (cx.debug_bounds(from).expect("row to drag").center(), cx.debug_bounds(to).expect("row to land on").center());
        cx.simulate_mouse_down(from, MouseButton::Left, Default::default());
        cx.simulate_mouse_move(gpui::point(from.x, from.y - gpui::px(4.0)), MouseButton::Left, Default::default());
        cx.simulate_mouse_move(to, MouseButton::Left, Default::default());
        draw(cx);
        let held = cx.debug_bounds("sessions-drag").is_some();
        cx.simulate_mouse_up(to, MouseButton::Left, Default::default());
        cx.run_until_parked();
        held
    };
    let (one, two) = ("sessions-row-pinned\0s\0s-1", "sessions-row-pinned\0s\0s-2");
    draw(cx);
    assert!(cx.debug_bounds("sessions-row-pinned\0t\0pa").is_some(), "the unfolded session shows its terminal");

    assert!(!drag(cx, "sessions-row-pinned\0t\0pa", two), "a terminal inside a pinned session is not a pin to drag");
    assert!(fake.calls.lock().unwrap().is_empty(), "so nothing moves");

    assert!(drag(cx, one, "sessions-row-pinned\0t\0pc"), "a pinned row is lifted in hand");
    assert_eq!(fake.calls.lock().unwrap().clone(), [("pin.move".to_owned(), json!({"machine": "local", "kind": "session", "target": "s-1"}))], "landing after the last pin names no before");
    let moved = vec![NodeId::Session("s-2".into()), NodeId::Terminal { session: "s-3".into(), pane: "pc".into() }, NodeId::Session("s-1".into())];
    assert_eq!(shown(&view, cx), moved, "the rows keep the new order until the daemon answers");

    let seq = crate::daemon::with_pins(|p| p.seq);
    crate::daemon::apply_event_for_test(json!({"seq": seq + 1, "machine": "local", "type": "pins", "data": {"pins": in_order}}));
    draw(cx);
    assert_eq!(shown(&view, cx), [NodeId::Session("s-1".into()), NodeId::Session("s-2".into()), NodeId::Terminal { session: "s-3".into(), pane: "pc".into() }], "the pins event decides, not the drag");

    fake.calls.lock().unwrap().clear();
    assert!(drag(cx, "sessions-row-pinned\0t\0pc", two));
    assert_eq!(fake.calls.lock().unwrap().clone(), [("pin.move".to_owned(), json!({"machine": "local", "kind": "terminal", "target": "t3", "before": "session:s-2"}))], "landing on a row above puts it before that pin");
}

#[test]
fn dragging_a_session_row_stores_its_groups_new_order() {
    in_own_process("session_drag");
}

#[gpui::test]
fn session_drag(cx: &mut gpui::TestAppContext) {
    use gpui::MouseButton;
    use serde_json::json;
    if !running_alone("session_drag") { return; }
    let layout = json!({ "id":"root", "type":"row", "children":[{"id":"sessions","type":"block","content":{"view":"sessions"}}] });
    let (view, cx) = open_window(cx, "unused", "export default class X {}", layout);
    let named = [("s-1", "alpha", "acme/drag"), ("s-2", "bravo", "acme/drag"), ("s-3", "charlie", "acme/drag"), ("s-4", "delta", "acme/other")];
    view.update_in(cx, |this, window, cx| {
        for (i, (id, name, _)) in named.iter().enumerate() {
            this.model.add_space(id, "", &format!("/r/{name}"), crate::model::Tab::new(&format!("tab{i}"), "", &format!("p{i}"), &format!("t{i}")));
        }
        this.documents.entry(String::new()).or_default().available = true;
        this.sync(window, cx);
    });
    crate::daemon::set_sessions_for_test(named.iter().enumerate().map(|(i, (id, name, repo))| json!({"id": id, "machine": "local", "name": name, "state": "active", "path": format!("/r/{name}"), "repo": repo,
        "terminals": [{"name": "sh", "role": "shell", "address": format!("t{i}")}]})).collect());
    let fake = FakeCalls::new();
    view.update_in(cx, |this, _, _| this.session_calls = fake.clone());
    let shown = |view: &gpui::Entity<super::AppWindow>, cx: &mut gpui::VisualTestContext| {
        view.update(cx, |this, _| this.session_tree.rows(&this.tree_sessions()).into_iter().filter(|r| matches!(r.id, crate::sessions::tree::NodeId::Session(_))).map(|r| r.label).collect::<Vec<_>>())
    };
    let draw = |cx: &mut gpui::VisualTestContext| {
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.run_until_parked();
    };
    let drag = |cx: &mut gpui::VisualTestContext, from: &'static str, to: &'static str| {
        let (from, to) = (cx.debug_bounds(from).expect("row to drag").center(), cx.debug_bounds(to).expect("row to land on").center());
        cx.simulate_mouse_down(from, MouseButton::Left, Default::default());
        cx.simulate_mouse_move(gpui::point(from.x, from.y + gpui::px(4.0)), MouseButton::Left, Default::default());
        cx.simulate_mouse_move(to, MouseButton::Left, Default::default());
        draw(cx);
        let held = cx.debug_bounds("sessions-drag").is_some();
        cx.simulate_mouse_up(to, MouseButton::Left, Default::default());
        cx.run_until_parked();
        held
    };
    draw(cx);
    assert_eq!(shown(&view, cx), ["alpha", "bravo", "charlie", "delta"]);

    assert!(drag(cx, "sessions-row-s\0s-3", "sessions-row-s\0s-1"), "a session row is lifted in hand");
    let order = json!({"ns": crate::daemon::SESSION_ORDER_NS, "key": "repo:acme/drag", "machine": "local", "value": ["s-3", "s-1", "s-2"]});
    assert_eq!(fake.calls.lock().unwrap().clone(), [("kv.set".to_owned(), order)], "the group's order goes to its machine");
    draw(cx);
    assert_eq!(shown(&view, cx), ["charlie", "alpha", "bravo", "delta"], "the rows move before the daemon answers");

    fake.calls.lock().unwrap().clear();
    drag(cx, "sessions-row-s\0s-1", "sessions-row-s\0s-4");
    assert!(fake.calls.lock().unwrap().is_empty(), "a session does not land in another repo's group");
}
