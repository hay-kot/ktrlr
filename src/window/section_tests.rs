/// A mod that reports the heights a test puts in `probe.heights`: its total, then its smallest if it says one.
const PROBE: &str = r#"
import { View, div } from "gpui-kit";
import { shared, setSectionHeight } from "ktrlr";
export default class Probe extends View {
  render() {
    const heights = shared("probe.heights");
    if (heights) setSectionHeight(...heights);
    return div().size_full();
  }
}
"#;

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
    let (view, cx) = open_window(cx, "probe", PROBE, layout);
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
    let reports = |cx: &mut gpui::VisualTestContext, heights: &[f32]| {
        crate::mods::set_shared("probe.heights".into(), serde_json::json!(heights));
        settle(cx);
    };
    let tall = |cx: &mut gpui::VisualTestContext, id: &str| f32::from(section_bounds(&view, cx, id).size.height);

    drag_smallest(&view, cx, "probe");
    assert!((tall(cx, "probe") - 90.0).abs() <= 1.0, "a section that reports nothing keeps the layout's min: {}", tall(cx, "probe"));

    // One row: whole, with nothing but the list's own end under it.
    show_inboxes(&view, cx, Ok(inboxes(1)));
    show_workflows(&view, cx, Ok(workflows(1)));
    reports(cx, &[73.0]);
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
    reports(cx, &[500.0]);
    for id in ["inbox", "workflows", "probe"] {
        drag_smallest(&view, cx, id);
    }
    for (id, third) in [("inbox", "inbox-panel-row-local/in-2"), ("workflows", "workflows-panel-row-local/wf-10")] {
        assert!(under(cx, id, third) >= 0.0, "{id} keeps three whole rows in view");
    }
    let heights = ["inbox", "workflows", "probe"].map(|id| tall(cx, id));
    assert!(heights.iter().all(|h| (h - heights[0]).abs() <= 1.0) && heights[0] < 200.0, "one smallest height for every long list: {heights:?}");

    for (id, fourth) in [("inbox", "inbox-panel-row-local/in-3"), ("workflows", "workflows-panel-row-local/wf-11")] {
        assert!(under(cx, id, fourth) < 0.0, "{id} keeps three rows and no fourth");
    }

    // A mod that knows where its third row ends says so: a bar above its rows, or labels among them.
    reports(cx, &[500.0, 210.0]);
    drag_smallest(&view, cx, "probe");
    assert!((tall(cx, "probe") - 210.0).abs() <= 1.0, "a mod's own smallest height counts: {}", tall(cx, "probe"));
    reports(cx, &[150.0, 210.0]);
    drag_smallest(&view, cx, "probe");
    assert!((tall(cx, "probe") - 150.0).abs() <= 1.0, "never more than all it draws: {}", tall(cx, "probe"));

    // Empty: the hint shows whole.
    show_inboxes(&view, cx, Ok(inboxes(0)));
    show_workflows(&view, cx, Ok(workflows(0)));
    for (id, hint) in [("inbox", "inbox-panel-empty"), ("workflows", "workflows-panel-empty")] {
        drag_smallest(&view, cx, id);
        let space = under(cx, id, hint);
        assert!((space - 8.0).abs() <= 1.0, "{id} ends at its hint: {space}");
    }
    // A mod's header and its hint of two lines, and no rows.
    for heights in [&[95.0][..], &[95.0, 95.0]] {
        reports(cx, heights);
        drag_smallest(&view, cx, "probe");
        assert!((tall(cx, "probe") - 95.0).abs() <= 1.0, "an empty mod section ends at its hint: {}", tall(cx, "probe"));
    }
}

/// The rows each section draws, top to bottom, the ones below its edge included. A section draws its title first, so a title
/// starts the next one.
fn drawn_rows(cx: &mut gpui::VisualTestContext) -> Vec<Vec<gpui::Bounds<gpui::Pixels>>> {
    use crate::ui::section::{Drawn, probe};
    probe::take();
    cx.update(|window, cx| {
        window.refresh();
        window.draw(cx).clear(cx);
    });
    let mut sections: Vec<Vec<gpui::Bounds<gpui::Pixels>>> = Vec::new();
    for (what, bounds) in probe::take() {
        match what {
            Drawn::Title => sections.push(Vec::new()),
            Drawn::Row(_) => sections.last_mut().expect("a title comes first").push(bounds),
            _ => {}
        }
    }
    sections
}

#[test]
fn a_labelled_section_dragged_to_its_smallest_ends_at_its_third_row() {
    in_own_process("smallest_labelled_sections");
}

/// Machine and group labels take room of their own: they never push one of the three rows out.
#[gpui::test]
fn smallest_labelled_sections(cx: &mut gpui::TestAppContext) {
    use super::session_tree::{DRIVE_SECTION_VIEW, RUNS_SECTION_VIEW, SCHEDULES_SECTION_VIEW, TASKS_SECTION_VIEW};
    use crate::sharing::tree::{HOSTING_VIEW, JOINED_VIEW};
    use serde_json::json;
    if !running_alone("smallest_labelled_sections") {
        return;
    }
    let views = [
        ("pinned", "pinned"),
        ("inbox", crate::inbox_view::PANEL_VIEW),
        ("workflows", crate::flow_view::PANEL_VIEW),
        ("tasks", TASKS_SECTION_VIEW),
        ("schedules", SCHEDULES_SECTION_VIEW),
        ("runs", RUNS_SECTION_VIEW),
        ("shares-hosting", HOSTING_VIEW),
        ("shares-joined", JOINED_VIEW),
        ("chats", "chats"),
        ("sessions", "sessions"),
        ("drive", DRIVE_SECTION_VIEW),
    ];
    let (view, cx) = sidebar(cx, &views.map(|(id, v)| (id, v, false)), 3500.0);
    let dragged = &views[..views.len() - 1];
    let check = |cx: &mut gpui::VisualTestContext, state: &str| {
        for (id, _) in dragged {
            drag_smallest(&view, cx, id);
        }
        let end = 4.0 * crate::settings::zoom();
        let rows = drawn_rows(cx);
        assert_eq!(rows.len(), views.len(), "one title each");
        let wrong: Vec<String> = dragged
            .iter()
            .zip(&rows)
            .filter_map(|((id, _), rows)| {
                let last = rows.get(2).or(rows.last()).unwrap_or_else(|| panic!("{id} has rows"));
                let space = f32::from(section_bounds(&view, cx, id).bottom() - last.bottom());
                ((space - end).abs() > 1.0).then(|| format!("{id} of {} rows ends {space} under its third or last row", rows.len()))
            })
            .collect();
        assert!(wrong.is_empty(), "{state}: {wrong:#?}");
    };
    fill_sections(&view, cx, &["local"]);
    check(cx, "one machine");
    fill_sections(&view, cx, &["local", "box"]);
    check(cx, "two machines");
    let inboxes = ["local", "box"].map(|m| json!({ "id": format!("{m}/in-0"), "machine": m, "title": "Inbox", "position": 0 }));
    let one_each = json!({
        "machines": [{ "name": "local", "state": "connected" }, { "name": "box", "state": "connected" }],
        "inboxes": inboxes,
        "folders": [],
    });
    show_inboxes(&view, cx, Ok(one_each));
    check(cx, "two machines with one inbox each");
    view.update_in(cx, |this, window, cx| {
        for _ in 0..5 {
            this.run("app.zoom_in", json!({}), window, cx);
        }
    });
    settle(cx);
    assert!((crate::settings::zoom() - 1.5).abs() < 0.01, "zoomed: {}", crate::settings::zoom());
    check(cx, "zoomed in");
}

#[test]
fn a_listed_section_leaves_room_for_the_strip_of_a_machine_that_does_not_answer() {
    in_own_process("listed_sections_strip");
}

#[gpui::test]
fn listed_sections_strip(cx: &mut gpui::TestAppContext) {
    use super::session_tree::{DRIVE_SECTION_VIEW, RUNS_SECTION_VIEW, SCHEDULES_SECTION_VIEW, TASKS_SECTION_VIEW};
    use serde_json::json;
    if !running_alone("listed_sections_strip") {
        return;
    }
    let views =
        [("tasks", TASKS_SECTION_VIEW, true), ("schedules", SCHEDULES_SECTION_VIEW, true), ("runs", RUNS_SECTION_VIEW, true), ("drive", DRIVE_SECTION_VIEW, true), ("sessions", "sessions", false)];
    let (view, cx) = sidebar(cx, &views, 2400.0);
    fill_sections(&view, cx, &["local", "box"]);
    crate::daemon::set_machines_for_test(vec![json!({ "name": "local", "link": "connected" }), json!({ "name": "box", "link": "offline", "error": "ssh timed out" })]);
    view.update(cx, |_, cx| cx.notify());
    settle(cx);
    let strips = ["tasks-section-error", "schedules-section-error", "runs-section-error", "drive-section-error"];
    for dragged in [false, true] {
        let rows = drawn_rows(cx);
        for (((id, ..), strip), rows) in views.iter().zip(strips).zip(&rows) {
            if dragged {
                drag_smallest(&view, cx, id);
            }
            let strip = cx.debug_bounds(strip).unwrap_or_else(|| panic!("{id} shows no strip"));
            let last = rows.last().unwrap();
            assert!(last.bottom() <= strip.top(), "the strip covers no row of {id}: {last:?} {strip:?}");
            let space = f32::from(section_bounds(&view, cx, id).bottom() - strip.bottom());
            assert!(space.abs() <= 1.0, "{id} ends at its strip: {space}");
        }
    }
}

/// Rows for every native section on each of `machines`: groups, terminals, a folder, tags, counts and an alert among them.
fn fill_sections(view: &gpui::Entity<super::AppWindow>, cx: &mut gpui::VisualTestContext, machines: &[&str]) {
    use serde_json::{Value, json};
    let on = |machine: &str, id: &str| if machine == "local" { id.to_owned() } else { format!("{machine}/{id}") };
    let each = |make: &dyn Fn(&str) -> Vec<Value>| machines.iter().flat_map(|m| make(m)).collect::<Vec<Value>>();
    let terminals = |m: &str, id: &str| json!([{ "name": "agent", "role": "agent", "address": on(m, &format!("{id}a")) }, { "name": "shell", "role": "shell", "address": on(m, &format!("{id}b")) }]);
    let session = |m: &str, id: &str, extra: Value| {
        let mut row = json!({ "id": on(m, id), "machine": m, "name": id, "state": "active", "path": format!("/r/{id}"), "props": { "ktrlr.color": "swatch_red" }, "terminals": terminals(m, id) });
        row.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        row
    };
    crate::daemon::set_machines_for_test(machines.iter().map(|m| json!({ "name": m, "link": "connected" })).collect());
    crate::daemon::set_workspaces_for_test(each(&|m| {
        let schedule = json!({ "id": "daily", "name": "Daily", "cron": "0 8 * * *", "prompt": "p", "disabled": false, "on_missed": "run", "tags": ["ops"] });
        vec![json!({ "id": format!("{m}/workspace/home"), "machine": m, "key": "home", "name": "Home", "tags": [], "schedules": [schedule] })]
    }));
    crate::daemon::set_sessions_for_test(each(&|m| {
        let chat = |id: &str, state: &str| session(m, id, json!({ "kind": "chat", "workspace": format!("{m}/workspace/home"), "state": state }));
        vec![session(m, "web", json!({ "kind": "code", "repo": "acme/web" })), session(m, "api", json!({ "kind": "code", "repo": "acme/api" })), chat("dns", "active"), chat("old", "stopped")]
    }));
    crate::daemon::set_pins_for_test(each(&|m| vec![json!({ "machine": m, "kind": "session", "target": "web", "pinned_at": "2026-12-05T10:00:00Z" }), json!({ "machine": m, "kind": "terminal", "target": "apib", "pinned_at": "2026-12-05T10:00:00Z" })]));
    crate::daemon::set_tasks_for_test(each(&|m| vec![json!({ "id": on(m, "t-1"), "machine": m, "title": "Plan", "status": "open", "tags": ["ops"] })]));
    crate::daemon::set_runs_for_test(each(&|m| {
        vec![json!({ "run": { "id": on(m, "r-1"), "machine": m, "kind": "command", "title": "Build", "status": "failed", "links": {}, "created_at": 1, "tags": ["ops"] }, "steps": [] })]
    }));
    crate::daemon::set_drive_tags_for_test(&each(&|m| vec![json!({ "kind": "drive", "id": format!("{m}/drive/shared/notes.md"), "machine": m, "project": format!("{m}/drive/shared"), "path": "notes.md", "tags": ["ops"] })]));
    crate::daemon::replace_shares_for_test(json!({ "shares": each(&|m| vec![json!({ "id": "sh-1", "machine": m, "session": on(m, "web"), "agent": "claude", "state": "live", "created_at": 1 })]), "machines": [] }));
    crate::daemon::apply_joined_for_test("local", json!({ "id": "sj-1", "machine": "local", "state": "live", "host": "Sam", "agent": "claude", "name": "Me", "revision": 1, "created_at": 1 }));
    crate::daemon::mark_joined_listed_for_test();
    let listed: Vec<Value> = machines.iter().map(|m| json!({ "name": m, "state": "connected" })).collect();
    let inbox = |m: &str, id: &str, folder: Value, unread: u64| json!({ "id": format!("{m}/{id}"), "machine": m, "title": id, "position": 1, "folder": folder, "unread": unread, "tags": ["ops"] });
    show_inboxes(
        view,
        cx,
        Ok(json!({
            "machines": listed,
            "folders": each(&|m| vec![json!({ "id": format!("{m}/f-1"), "machine": m, "name": "Work", "position": 0, "collapsed": false })]),
            "inboxes": each(&|m| vec![inbox(m, "in-a", json!(format!("{m}/f-1")), 2), inbox(m, "in-b", json!(format!("{m}/f-1")), 0), inbox(m, "in-c", json!(null), 3)]),
        })),
    );
    let workflow = |m: &str, id: &str, error: Value| json!({ "id": format!("{m}/{id}"), "machine": m, "title": id, "error": error, "tags": ["ops"] });
    let off = |m: &str| json!({ "id": format!("{m}/wf-off"), "machine": m, "title": "wf-off", "on": false, "new": false, "stopped": "it is switched off on this machine", "tags": ["ops"] });
    show_workflows(view, cx, Ok(json!({ "machines": listed, "sources": [], "workflows": each(&|m| vec![workflow(m, "wf-a", json!(null)), workflow(m, "wf-b", json!("bad wire")), off(m)]) })));
}

#[test]
fn every_section_draws_in_the_same_columns() {
    in_own_process("sections_line_up");
}

/// t-0lrz0fvx: titles, labels, hints, rows, names, marks and row heights line up across the sidebar, with rows of one machine, of
/// two, and with none.
#[gpui::test]
fn sections_line_up(cx: &mut gpui::TestAppContext) {
    use super::session_tree::{DRIVE_SECTION_VIEW, RUNS_SECTION_VIEW, SCHEDULES_SECTION_VIEW, TASKS_SECTION_VIEW};
    use crate::sharing::tree::{HOSTING_VIEW, JOINED_VIEW};
    use crate::ui::section::{self, Drawn, probe};
    use crate::ui::sidebar_icons::ROW_ICON;
    use crate::ui::tree::{ROW_HEIGHT, STEP};
    if !running_alone("sections_line_up") {
        return;
    }
    let views = [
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
    let (view, cx) = sidebar(cx, &views.map(|(id, v)| (id, v, true)), 4000.0);
    let zoom = crate::settings::zoom();
    let mut wrong: Vec<String> = Vec::new();
    for state in ["empty", "one machine", "two machines"] {
        match state {
            "empty" => {
                crate::daemon::set_sessions_for_test(vec![]);
                crate::daemon::set_pins_for_test(vec![]);
                crate::daemon::set_tasks_for_test(vec![]);
                crate::daemon::set_runs_for_test(vec![]);
                show_inboxes(&view, cx, Ok(inboxes(0)));
                show_workflows(&view, cx, Ok(workflows(0)));
            }
            "one machine" => fill_sections(&view, cx, &["local"]),
            _ => fill_sections(&view, cx, &["local", "box"]),
        }
        view.update(cx, |_, cx| cx.notify());
        settle(cx);
        probe::take();
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
        let all = probe::take();
        for (id, _) in views {
            let section = section_bounds(&view, cx, id);
            let mut here: Vec<_> = all.iter().filter(|(_, b)| section.contains(&b.center())).copied().collect();
            here.sort_by(|a, b| a.1.top().partial_cmp(&b.1.top()).unwrap());
            let has = |what: Drawn| here.iter().any(|(d, _)| *d == what);
            let mut expected = vec![Drawn::Title, Drawn::HeaderEnd];
            if state == "empty" {
                expected.push(Drawn::Hint);
            } else {
                expected.push(Drawn::Lead(0));
            }
            if state != "empty" {
                if ["shares-hosting", "shares-joined", "chats", "sessions"].contains(&id) {
                    expected.push(Drawn::Group);
                }
                let leaves = ["shares-hosting", "shares-joined", "chats", "sessions"].contains(&id);
                expected.push(Drawn::Text(usize::from(leaves)));
                if ["inbox", "workflows", "tasks", "schedules", "runs", "drive", "sessions"].contains(&id) {
                    expected.push(Drawn::Mark);
                }
            }
            // Pinned names a row's machine on the row, and the two share sections in the group.
            if state == "two machines" && !["pinned", "shares-hosting", "shares-joined"].contains(&id) {
                expected.push(Drawn::Machine);
            }
            wrong.extend(expected.into_iter().filter(|what| !has(*what)).map(|what| format!("{state}: {id} draws no {what:?}")));
            let left = |b: &gpui::Bounds<gpui::Pixels>| f32::from(b.left() - section.left()) / zoom;
            let right = |b: &gpui::Bounds<gpui::Pixels>| f32::from(section.right() - b.right()) / zoom;
            let mut check = |what: Drawn, is: f32, want: f32| {
                if (is - want).abs() > 0.6 {
                    wrong.push(format!("{state}: {id} {what:?} is at {is}, not {want}"));
                }
            };
            for (what, b) in &here {
                match what {
                    Drawn::Title | Drawn::Machine | Drawn::Group | Drawn::Hint => check(*what, left(b), section::EDGE),
                    Drawn::HeaderEnd => check(*what, right(b), section::EDGE),
                    Drawn::Lead(level) => check(*what, left(b), section::ROW + STEP * *level as f32),
                    Drawn::Text(level) => check(*what, left(b), section::ROW + ROW_ICON + section::PART_GAP + STEP * *level as f32),
                    Drawn::Row(level) => {
                        if *level == 0 {
                            check(*what, f32::from(b.size.height) / zoom, ROW_HEIGHT);
                        }
                        let marks = here.iter().filter(|(d, m)| *d == Drawn::Mark && b.contains(&m.center())).map(|(_, m)| right(m));
                        if let Some(last) = marks.min_by(|a, b| a.partial_cmp(b).unwrap()) {
                            check(Drawn::Mark, last, section::EDGE);
                        }
                    }
                    Drawn::Mark => {}
                }
            }
            let rows: Vec<_> = here.iter().filter(|(d, _)| matches!(d, Drawn::Row(_))).collect();
            for pair in rows.windows(2) {
                let ((a, above), (b, below)) = (pair[0], pair[1]);
                let gap = f32::from(below.top() - above.bottom()) / zoom;
                let labelled = here.iter().any(|(d, l)| matches!(d, Drawn::Machine | Drawn::Group) && l.top() >= above.bottom() && l.bottom() <= below.top());
                if a == b && !labelled {
                    let want = if f32::from(below.size.height) / zoom > 29.0 { section::ROW_GAP } else { 0.0 };
                    check(*b, gap, want);
                }
            }
        }
    }
    wrong.dedup();
    assert!(wrong.is_empty(), "{} things are out of line:\n{}", wrong.len(), wrong.join("\n"));
}

#[test]
fn a_rows_buttons_show_on_hover_only_and_then_hide_its_title() {
    in_own_process("hover_buttons_backing");
}

/// t-iyvqguru: under the pointer, every row kind with hover buttons backs them in its own colour, opaque, from its top to its bottom
/// and out to its right edge, with a fade before the first button, and nothing on the row moves. At rest no row, selected or not, shows a button's backing or its fade (Hayden: hover only).
#[gpui::test]
fn hover_buttons_backing(cx: &mut gpui::TestAppContext) {
    use super::session_tree::{DRIVE_SECTION_VIEW, RUNS_SECTION_VIEW, SCHEDULES_SECTION_VIEW, TASKS_SECTION_VIEW};
    use crate::sharing::tree::HOSTING_VIEW;
    use crate::ui::section::{self, Drawn, probe};
    use crate::ui::sidebar_icons::ROW_BUTTON;
    use gpui::{Background, Bounds, Focusable as _, Modifiers, Pixels, ScaledPixels, point, px};
    if !running_alone("hover_buttons_backing") {
        return;
    }
    let views = [
        ("pinned", "pinned"),
        ("inbox", crate::inbox_view::PANEL_VIEW),
        ("workflows", crate::flow_view::PANEL_VIEW),
        ("tasks", TASKS_SECTION_VIEW),
        ("schedules", SCHEDULES_SECTION_VIEW),
        ("runs", RUNS_SECTION_VIEW),
        ("drive", DRIVE_SECTION_VIEW),
        ("shares-hosting", HOSTING_VIEW),
        ("chats", "chats"),
        ("sessions", "sessions"),
    ];
    let (view, cx) = sidebar(cx, &views.map(|(id, v)| (id, v, true)), 4000.0);
    view.update_in(cx, |this, window, cx| {
        this.model.add_space("web", "", "/r/web", crate::model::Tab::new("a", "", "pa", "weba"));
        this.documents.entry(String::new()).or_default().available = true;
        this.sync(window, cx);
    });
    fill_sections(&view, cx, &["local"]);
    let draw = |cx: &mut gpui::VisualTestContext| {
        cx.run_until_parked();
        probe::take();
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
        probe::take()
    };
    let backing_of = |cx: &mut gpui::VisualTestContext, id: &str, what: &Drawn, row: &Bounds<Pixels>, width: f32| {
        let quads: Vec<(Background, Bounds<ScaledPixels>)> = cx.update(|window, _| window.painted_quads().iter().map(|q| (q.background, q.bounds)).collect());
        let scale = cx.update(|window, _| window.scale_factor());
        let near = |a: ScaledPixels, b: Pixels| (a.as_f32() - f32::from(b) * scale).abs() <= 1.0;
        let on_row = |b: &Bounds<ScaledPixels>| near(b.top(), row.top()) && near(b.bottom(), row.bottom());
        let backing = ["row_step", "row_selected", "row_cursor"].into_iter().find_map(|fill| {
            let solid: Background = crate::settings::color(&format!("{fill}_solid")).into();
            quads.iter().find(|(color, b)| *color == solid && on_row(b) && near(b.right(), row.right())).map(|(_, b)| (fill, *b))
        });
        let (fill, backing) = backing?;
        let own: Background = crate::settings::color(fill).into();
        assert!(quads.iter().any(|(color, b)| *color == own && on_row(b)), "{id} {what:?}: the backing is {fill} and the row is not");
        let least = crate::settings::z(section::BUTTONS_END + ROW_BUTTON);
        assert!(backing.size.width.as_f32() >= f32::from(least) * scale - 1.0, "{id} {what:?}: the backing is as wide as its buttons");
        let fade = quads.iter().any(|(color, b)| color.as_solid().is_none() && on_row(b) && (b.right().as_f32() - backing.left().as_f32()).abs() <= 1.0);
        assert!(fade, "{id} {what:?} at {width}: the title is cut with no fade");
        Some(fill)
    };
    // The sidebar at its usual width and at its narrowest.
    for width in [280.0, 160.0] {
        cx.simulate_resize(gpui::size(px(width), px(4000.0)));
        settle(cx);
        cx.simulate_mouse_move(point(px(0.0), px(0.0)), None, Modifiers::none());
        let rest = draw(cx);
        let solids = ["row_step_solid", "row_selected_solid", "row_cursor_solid"].map(|token| Background::from(crate::settings::color(token)));
        cx.update(|window, _| {
            let scale = window.scale_factor();
            for (what, row) in rest.iter().filter(|(d, _)| matches!(d, Drawn::Row(_))) {
                let shown = window.painted_quads().into_iter().filter(|q| row.scale(scale).contains(&q.bounds.center())).find(|q| solids.contains(&q.background) || (q.background.as_solid().is_none() && !q.background.is_transparent()));
                assert!(shown.is_none(), "{what:?} at {width} shows its buttons' backing at rest: {shown:?}");
            }
        });
        let mut fills = std::collections::BTreeSet::new();
        let mut kinds = std::collections::BTreeSet::new();
        for (what, row) in rest.iter().filter(|(d, _)| matches!(d, Drawn::Row(_))) {
            let id = views.iter().map(|(id, _)| *id).find(|id| section_bounds(&view, cx, id).contains(&row.center())).expect("a row is in a section");
            cx.simulate_mouse_move(row.center(), None, Modifiers::none());
            let hovered = draw(cx);
            assert_eq!(rest, hovered, "{id} {what:?} at {width}: hovering moves something");
            let Some(fill) = backing_of(cx, id, what, row, width) else {
                // A terminal no tab shows has no buttons, so no backing.
                assert!(["pinned", "chats", "sessions"].contains(&id), "{id} {what:?} at {width}: no opaque backing in the row's own colour");
                continue;
            };
            fills.insert(fill);
            kinds.insert((id, *what == Drawn::Row(0)));
        }
        assert!(fills.contains("row_selected") && fills.contains("row_step"), "a selected row and a plain one were looked at: {fills:?}");
        for (id, _) in views {
            assert!(kinds.contains(&(id, true)), "no row of {id} has a backing at {width}: {kinds:?}");
        }
        for id in ["inbox", "shares-hosting", "sessions"] {
            assert!(kinds.contains(&(id, false)), "no nested row of {id} has a backing at {width}: {kinds:?}");
        }
        let focus = view.update(cx, |this, cx| {
            let inbox = this.inbox_panel.as_ref().expect("the inbox feature makes the panel").0.focus_handle(cx);
            [("inbox", inbox), ("shares-hosting", this.share_trees.as_ref().expect("a section shows them").hosting.focus_handle(cx))]
        });
        for (id, handle) in focus {
            cx.update(|window, cx| handle.focus(window, cx));
            cx.simulate_keystrokes("down");
            let mut fills = std::collections::BTreeSet::new();
            for (what, row) in rest.iter().filter(|(d, _)| matches!(d, Drawn::Row(_))) {
                if section_bounds(&view, cx, id).contains(&row.center()) {
                    cx.simulate_mouse_move(row.center(), None, Modifiers::none());
                    draw(cx);
                    fills.extend(backing_of(cx, id, what, row, width));
                }
            }
            assert!(fills.contains("row_cursor"), "no row of {id} at {width} is the keyboard's: {fills:?}");
        }
    }
}

/// The solid fills behind a row's buttons are mixed over `section_body`, so a shipped sidebar section on another background shows a
/// patch of the wrong colour at the end of a hovered row.
#[test]
fn every_shipped_sidebar_section_sits_on_the_colour_its_buttons_are_backed_for() {
    let mut seen = std::collections::BTreeSet::new();
    for (name, text) in super::LAYOUTS {
        let layout: crate::layout::Node = serde_json::from_str(text).unwrap();
        let Some(sections) = layout.find(super::session_tree::SECTIONS) else { continue };
        for section in sections.children().iter().filter(|n| n.title.is_some()) {
            let background = serde_json::to_value(&section.background).unwrap();
            assert_eq!(background, "section_body", "{name}: {}", section.id);
            seen.insert(*name);
        }
    }
    assert_eq!(seen, ["code", "main", "share"].into());
}
