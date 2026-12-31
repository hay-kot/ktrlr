/// A sidebar of `sections` (block id, its view, whether it is auto) in a window `height` px tall, drawn until it holds still.
fn sidebar<'a>(cx: &'a mut gpui::TestAppContext, sections: &[(&str, &str, bool)], height: f32) -> (gpui::Entity<super::AppWindow>, &'a mut gpui::VisualTestContext) {
    use serde_json::json;
    std::fs::create_dir_all(crate::mods::app_dir()).unwrap();
    std::fs::write(crate::mods::app_dir().join("features.json"), r#"{ "inbox": true, "chats": true, "tasks": true, "runs": true, "drive": true }"#).unwrap();
    let blocks: Vec<serde_json::Value> = sections
        .iter()
        .map(|(id, view, auto)| {
            let content = view.strip_prefix("mod:").map_or(json!({ "view": view }), |name| json!({ "mod": name }));
            json!({ "id": id, "title": id, "type": "block", "auto": auto, "size": { "weight": 1 }, "min": 90, "content": content })
        })
        .collect();
    let layout = json!({ "id": "root", "type": "row", "children": [
        { "id": super::session_tree::SECTIONS, "type": "column", "divider": { "width": 1, "color": "border" }, "children": blocks }
    ] });
    let (view, cx) = open_window(cx, "probe", "export default class X {}", layout);
    view.update_in(cx, |this, window, cx| {
        this.reload_config(window, cx);
        this.sync(window, cx);
    });
    cx.simulate_resize(gpui::size(gpui::px(280.0), gpui::px(height)));
    settle(cx);
    (view, cx)
}

fn settle(cx: &mut gpui::VisualTestContext) {
    for _ in 0..4 {
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }
}

fn section_bounds(view: &gpui::Entity<super::AppWindow>, cx: &mut gpui::VisualTestContext, id: &str) -> gpui::Bounds<gpui::Pixels> {
    view.update(cx, |this, _| this.bounds.borrow().get(id).copied().unwrap_or_else(|| panic!("{id} is not drawn")))
}

fn show_inboxes(view: &gpui::Entity<super::AppWindow>, cx: &mut gpui::VisualTestContext, reply: Result<serde_json::Value, String>) {
    view.update(cx, |this, cx| {
        let panel = this.inbox_panel.as_ref().expect("the inbox feature makes the panel").0.clone();
        panel.update(cx, |p, cx| p.apply(reply.map(|r| crate::inbox_view::panel::Listing::from_reply(&r)), cx));
    });
    settle(cx);
}

fn show_workflows(view: &gpui::Entity<super::AppWindow>, cx: &mut gpui::VisualTestContext, reply: Result<serde_json::Value, String>) {
    view.update(cx, |this, cx| {
        let panel = this.workflows_panel.as_ref().expect("the inbox feature makes the panel").0.clone();
        panel.update(cx, |p, cx| p.apply(reply.map(|r| crate::flow_view::panel::Listing::from_reply(&r)), cx));
    });
    settle(cx);
}

/// `count` inboxes on this computer: `local/in-0` and on.
fn inboxes(count: usize) -> serde_json::Value {
    use serde_json::json;
    let rows: Vec<serde_json::Value> = (0..count).map(|i| json!({ "id": format!("local/in-{i}"), "machine": "local", "title": format!("Inbox {i}"), "position": i })).collect();
    json!({ "machines": [{ "name": "local", "state": "connected" }], "inboxes": rows, "folders": [] })
}

/// `count` workflows on this computer: `local/wf-0` and on.
fn workflows(count: usize) -> serde_json::Value {
    use serde_json::json;
    let rows: Vec<serde_json::Value> = (0..count).map(|i| json!({ "id": format!("local/wf-{i}"), "machine": "local", "title": format!("Workflow {i}"), "error": null })).collect();
    json!({ "machines": [{ "name": "local", "state": "connected" }], "workflows": rows, "sources": [] })
}

#[test]
fn an_auto_inbox_and_workflows_section_is_as_tall_as_what_it_draws() {
    in_own_process("auto_panels");
}

#[gpui::test]
fn auto_panels(cx: &mut gpui::TestAppContext) {
    if !running_alone("auto_panels") {
        return;
    }
    let (view, cx) = sidebar(cx, &[("inbox", "inbox-panel", true), ("workflows", "workflows-panel", true), ("sessions", "sessions", false)], 1200.0);
    show_inboxes(&view, cx, Ok(inboxes(1)));
    show_workflows(&view, cx, Ok(workflows(1)));
    // The space under `last`, the lowest thing the section draws.
    let under = |cx: &mut gpui::VisualTestContext, id: &str, last: &'static str| {
        let row = cx.debug_bounds(last).unwrap_or_else(|| panic!("{last} is not drawn"));
        f32::from(section_bounds(&view, cx, id).bottom() - row.bottom())
    };
    let ends_at = |space: f32, room: f32| (space - room).abs() <= 1.0;
    let space = under(cx, "inbox", "inbox-panel-row-local/in-0");
    assert!(ends_at(space, 4.0), "the inbox section ends at its one row: {space}");
    let space = under(cx, "workflows", "workflows-panel-row-local/wf-0");
    assert!(ends_at(space, 4.0), "the workflows section ends at its one row: {space}");

    show_inboxes(&view, cx, Ok(inboxes(3)));
    show_workflows(&view, cx, Ok(workflows(3)));
    let space = under(cx, "inbox", "inbox-panel-row-local/in-2");
    assert!(ends_at(space, 4.0), "it grows with new inboxes: {space}");
    let space = under(cx, "workflows", "workflows-panel-row-local/wf-2");
    assert!(ends_at(space, 4.0), "it grows with new workflows: {space}");

    // A failed read keeps the rows and adds the strip under them.
    show_inboxes(&view, cx, Err("connection refused".into()));
    show_workflows(&view, cx, Err("connection refused".into()));
    for (id, row, strip) in [("inbox", "inbox-panel-row-local/in-2", "inbox-panel-error"), ("workflows", "workflows-panel-row-local/wf-2", "workflows-panel-error")] {
        let space = under(cx, id, strip);
        assert!(ends_at(space, 0.0), "{id} ends at its strip: {space}");
        let (row, strip) = (cx.debug_bounds(row).unwrap(), cx.debug_bounds(strip).unwrap());
        assert!(row.bottom() <= strip.top(), "the strip covers no row of {id}");
    }

    show_inboxes(&view, cx, Ok(inboxes(0)));
    show_workflows(&view, cx, Ok(workflows(0)));
    for (id, hint) in [("inbox", "inbox-panel-empty"), ("workflows", "workflows-panel-empty")] {
        let space = under(cx, id, hint);
        assert!(ends_at(space, 8.0), "{id} ends at its hint: {space}");
    }
}

#[test]
fn every_native_section_reports_its_height() {
    in_own_process("sections_report");
}

#[gpui::test]
fn sections_report(cx: &mut gpui::TestAppContext) {
    use super::session_tree::{DRIVE_SECTION_VIEW, RUNS_SECTION_VIEW, SCHEDULES_SECTION_VIEW, TASKS_SECTION_VIEW};
    use crate::sharing::tree::{HOSTING_VIEW, JOINED_VIEW};
    if !running_alone("sections_report") {
        return;
    }
    let sections = [
        ("pinned", "pinned"),
        ("inbox", crate::inbox_view::PANEL_VIEW),
        ("workflows", crate::flow_view::PANEL_VIEW),
        ("tasks", TASKS_SECTION_VIEW),
        ("schedules", SCHEDULES_SECTION_VIEW),
        ("runs", RUNS_SECTION_VIEW),
        ("drive", DRIVE_SECTION_VIEW),
        ("shares-hosting", HOSTING_VIEW),
        ("shares-joined", JOINED_VIEW),
        ("chats", "chats"),
        ("sessions", "sessions"),
    ];
    let (view, cx) = sidebar(cx, &sections.map(|(id, view)| (id, view, true)), 2400.0);
    let silent: Vec<&str> = view.update(cx, |this, _| sections.iter().map(|(id, _)| *id).filter(|id| this.section_content_height(id).is_none()).collect());
    assert_eq!(silent, Vec::<&str>::new(), "these say no height, so auto height cannot follow their rows");
}

/// Drags the edge under section `id` up as far as it goes, and lets go.
fn drag_smallest(view: &gpui::Entity<super::AppWindow>, cx: &mut gpui::VisualTestContext, id: &str) {
    use gpui::{Modifiers, MouseButton, point, px};
    let section = section_bounds(view, cx, id);
    let edge = point(section.center().x, section.bottom() + px(0.5));
    cx.simulate_mouse_down(edge, MouseButton::Left, Modifiers::none());
    for up in [20.0, 60.0, 2000.0] {
        cx.simulate_mouse_move(point(edge.x, edge.y - px(up)), MouseButton::Left, Modifiers::none());
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }
    cx.simulate_mouse_up(point(edge.x, edge.y - px(2000.0)), MouseButton::Left, Modifiers::none());
    settle(cx);
    view.update(cx, |this, _| assert!(!this.shown_chrome().find(id).unwrap().auto, "a drag chooses the height"));
}

#[test]
fn a_section_dragged_to_its_smallest_cuts_no_row_and_leaves_no_gap() {
    in_own_process("smallest_sections");
}

#[gpui::test]
fn smallest_sections(cx: &mut gpui::TestAppContext) {
    if !running_alone("smallest_sections") {
        return;
    }
    let (view, cx) = sidebar(cx, &[("inbox", "inbox-panel", false), ("workflows", "workflows-panel", false), ("probe", "mod:probe", false), ("sessions", "sessions", false)], 1200.0);
    let under = |cx: &mut gpui::VisualTestContext, id: &str, last: &'static str| {
        let row = cx.debug_bounds(last).unwrap_or_else(|| panic!("{last} is not drawn"));
        f32::from(section_bounds(&view, cx, id).bottom() - row.bottom())
    };
    let reports = |cx: &mut gpui::VisualTestContext, height: Option<f32>| {
        view.update(cx, |this, cx| {
            match height {
                Some(height) => this.section_content.borrow_mut().insert("probe".into(), height),
                None => this.section_content.borrow_mut().remove("probe"),
            };
            cx.notify();
        });
        settle(cx);
    };
    let tall = |cx: &mut gpui::VisualTestContext, id: &str| f32::from(section_bounds(&view, cx, id).size.height);

    // One row: whole, with nothing but the list's own end under it.
    show_inboxes(&view, cx, Ok(inboxes(1)));
    show_workflows(&view, cx, Ok(workflows(1)));
    reports(cx, Some(73.0));
    for id in ["inbox", "workflows", "probe"] {
        drag_smallest(&view, cx, id);
    }
    for (id, row) in [("inbox", "inbox-panel-row-local/in-0"), ("workflows", "workflows-panel-row-local/wf-0")] {
        let space = under(cx, id, row);
        assert!((space - 4.0).abs() <= 1.0, "{id} ends at its one row: {space}");
    }
    assert!((tall(cx, "probe") - 73.0).abs() <= 1.0, "a mod's section ends at the height it reports: {}", tall(cx, "probe"));

    // A row added later still shows whole while the list is short.
    show_inboxes(&view, cx, Ok(inboxes(2)));
    show_workflows(&view, cx, Ok(workflows(2)));
    for (id, row) in [("inbox", "inbox-panel-row-local/in-1"), ("workflows", "workflows-panel-row-local/wf-1")] {
        let space = under(cx, id, row);
        assert!((space - 4.0).abs() <= 1.0, "{id} grew with its second row: {space}");
    }

    // Many rows: the same few stay in view in every section.
    show_inboxes(&view, cx, Ok(inboxes(12)));
    show_workflows(&view, cx, Ok(workflows(12)));
    reports(cx, Some(500.0));
    for id in ["inbox", "workflows", "probe"] {
        drag_smallest(&view, cx, id);
    }
    for (id, third) in [("inbox", "inbox-panel-row-local/in-2"), ("workflows", "workflows-panel-row-local/wf-10")] {
        assert!(under(cx, id, third) >= 0.0, "{id} keeps three whole rows in view");
    }
    let heights = ["inbox", "workflows", "probe"].map(|id| tall(cx, id));
    assert!(heights.iter().all(|h| (h - heights[0]).abs() <= 1.0) && heights[0] < 200.0, "one smallest height for every long list: {heights:?}");

    // Empty: the hint shows whole.
    show_inboxes(&view, cx, Ok(inboxes(0)));
    show_workflows(&view, cx, Ok(workflows(0)));
    for (id, hint) in [("inbox", "inbox-panel-empty"), ("workflows", "workflows-panel-empty")] {
        drag_smallest(&view, cx, id);
        let space = under(cx, id, hint);
        assert!((space - 8.0).abs() <= 1.0, "{id} ends at its hint: {space}");
    }

    reports(cx, None);
    drag_smallest(&view, cx, "probe");
    assert!((tall(cx, "probe") - 90.0).abs() <= 1.0, "a section that reports nothing keeps the layout's min: {}", tall(cx, "probe"));
}
