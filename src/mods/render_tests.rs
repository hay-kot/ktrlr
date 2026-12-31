//! Shipped JS descriptions and native rendering regressions.
use super::*;
use gpui::TestAppContext;
use ktrlr_shell::{ShellRuntime, plugin::DescriptionSession, policy::Policy};
use std::{
    cell::Cell,
    collections::{BTreeMap, BTreeSet},
    rc::Rc,
    sync::atomic::{AtomicU64, Ordering},
    time::Instant,
};

#[gpui::test]
fn mod_text_selection_stays_in_its_shell_root(cx: &mut TestAppContext) {
    use gpui::*;
    use gpui_base::{SelectableText, TextSelection, TextView, TextViewState};
    use ktrlr_shell::ShellRoot;

    struct Column {
        texts: Vec<Entity<TextViewState>>,
        label: &'static str,
    }
    impl Render for Column {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .flex()
                .flex_col()
                .size_full()
                .gap(px(20.))
                .children(self.texts.iter().map(|text| TextView::new(text).scrollable(false).selectable(true)))
                .child(SelectableText::new("plain", format!("{} plain text", self.label)).document_order(u64::MAX))
        }
    }
    struct Columns {
        roots: Vec<Entity<ShellRoot>>,
    }
    impl Render for Columns {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().flex().size_full().children(self.roots.iter().map(|root| div().w(px(240.)).h_full().child(root.clone())))
        }
    }
    cx.update(ktrlr_shell::init);
    let mut texts = Vec::new();
    let (_, cx) = cx.add_window_view(|window, cx| {
        let roots = ["LEFT", "CENTER", "RIGHT"]
            .into_iter()
            .map(|label| {
                let blocks = ["first", "middle", "second"].into_iter().map(|block| cx.new(|cx| TextViewState::markdown(&format!("{label} {block} block"), cx))).collect::<Vec<_>>();
                texts.push(blocks.clone());
                let content = cx.new(|_| Column { texts: blocks, label }).into();
                cx.new(|cx| ShellRoot::new(content, window, cx))
            })
            .collect();
        Columns { roots }
    });
    cx.run_until_parked();
    let bounds = |column: usize, block: usize, cx: &mut VisualTestContext| texts[column][block].read_with(cx, |text, _| text.bounds());
    let start = bounds(1, 0, cx).origin + point(px(1.), px(10.));
    let inside = bounds(1, 2, cx);
    let neighbor = bounds(2, 2, cx);
    for end in [point(inside.right() - px(1.), inside.top() + px(10.)), point(neighbor.right() - px(1.), neighbor.top() + px(10.)), point(px(900.), px(400.)), point(px(-20.), px(400.))] {
        cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_move(end, Some(MouseButton::Left), Modifiers::default());
        cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::default());
        cx.run_until_parked();
        let copied = cx.update(|window, cx| TextSelection::selected_text(window, cx));
        assert!(copied.contains("CENTER first block"), "{copied:?}");
        assert!(copied.contains("CENTER middle block"), "end {end:?}: {copied:?}");
        assert!(copied.contains("CENTER second block"), "end {end:?}: {copied:?}");
        assert!(!copied.contains("LEFT") && !copied.contains("RIGHT"), "{copied:?}");
        if end.y == px(400.) {
            assert!(copied.contains("CENTER plain text"), "{copied:?}");
        }
        cx.simulate_mouse_move(neighbor.center(), None, Modifiers::default());
        assert_eq!(cx.update(|window, cx| TextSelection::selected_text(window, cx)), copied);
    }
}

struct Staged(crate::TestScratch);
impl Staged {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = crate::test_scratch(&format!("render-{}", NEXT.fetch_add(1, Ordering::Relaxed)));
        let staged = Self(path);
        for (folder, files) in [("mods", DEFAULT_MODS), ("frame", FRAME_MODS)] {
            for (name, bytes) in files {
                let path = staged.0.join(folder).join(name);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                if *name == "notifications/main.js" {
                    std::fs::write(path, [pinned_date().as_bytes(), bytes].concat()).unwrap();
                } else {
                    std::fs::write(path, bytes).unwrap();
                }
            }
        }
        staged
    }
    fn entries(&self) -> Vec<String> {
        let mut entries = Vec::new();
        for folder in ["mods", "frame"] {
            for entry in std::fs::read_dir(self.0.join(folder)).unwrap() {
                let entry = entry.unwrap();
                assert!(entry.path().join("main.js").is_file(), "missing main.js: {:?}", entry.path());
                entries.push(format!("{folder}/{}", entry.file_name().to_str().unwrap()));
            }
        }
        entries.sort();
        entries
    }
    fn wrapper(&self, entry: &str, setup: &str) -> PathBuf {
        let dir = self.0.clone();
        std::fs::write(dir.join("main.js"), format!("import Real from './{entry}/main.js'; export default class Scenario extends Real {{ init(props, cx) {{ super.init(props, cx); {setup} }} }}"))
            .unwrap();
        dir
    }
}

#[derive(Default)]
struct Calls {
    unexpected: Vec<String>,
    effects: Vec<(String, Vec<Value>)>,
    shared: BTreeMap<String, Value>,
}

fn updates(app: &str, core: &str) -> Value {
    json!({
        "app": {"version":"0.1.0", "updates":app != "source", "ready": (app == "ready").then_some("0.1.1")},
        "core": {"version":"0.1.5", "ready":(core == "ready").then_some("0.1.6"), "managed":(core == "managed").then_some("homebrew"), "error":(core == "error").then_some("offline"), "updating":core == "updating"},
        "daemon": {"state":"connected", "version":"0.1.0", "newer":false, "replaced":null, "error":null, "hint":null},
        "checked":1700000000, "checks":app != "source", "checking":false,
        "daily_count": {"sends":false, "off":null}
    })
}

fn fixture(populated: bool, props: Value, update: Value) -> BTreeMap<String, Value> {
    let program = json!({"key":"pi", "name":"Pi", "icon":null, "tint":true, "tile":"#334455", "color":"#aabbcc", "shell":false, "agent":true});
    let mut values = BTreeMap::from([
        ("props".into(), props),
        ("checking".into(), json!(false)),
        ("machines".into(), json!([{ "name": null, "layout": "ready" }])),
        ("daemonMachines".into(), json!([])),
        ("workspaces".into(), json!([])),
        ("notifications".into(), json!({ "unread": 0, "changed": 0 })),
        ("plugins".into(), json!({ "changed": 0 })),
        ("sharing".into(), json!({ "changed": 0 })),
        ("needsYou".into(), json!({ "count": 0, "shown": false })),
        ("spaces".into(), json!([])),
        ("agents".into(), json!([])),
        ("terminals".into(), json!([])),
        ("terminalRows".into(), Value::Null),
        ("panes".into(), json!([])),
        ("focused".into(), Value::Null),
        ("layout".into(), serde_json::from_str(include_str!("../../defaults/layouts/main.json")).unwrap()),
        ("layoutOptions".into(), json!({})),
        ("pageSidebar".into(), json!(null)),
        ("layouts".into(), json!(crate::window::shipped_layouts())),
        ("features".into(), crate::features::snapshot()),
        ("featureEnabled".into(), json!(true)),
        ("modEnabled".into(), json!(true)),
        ("nodeEnabled".into(), json!(true)),
        ("supports".into(), json!({ "supported": true })),
        ("pages".into(), json!([{ "id": "code", "layout": "code", "title": "Code", "icon": "code", "feature": "sessions", "pinned": true, "active": true }])),
        ("views".into(), json!({ "code": [], "tasks": [] })),
        ("viewKinds".into(), json!([{ "kind": "tasks", "title": "Tasks", "icon": "tasks" }])),
        (
            "pageKinds".into(),
            json!([{ "layout": "code", "title": "Code", "icon": "code", "feature": "sessions", "pinned": true, "group": "Work" }, { "layout": "tasks", "title": "Tasks", "icon": "tasks", "feature": "tasks", "pinned": false, "group": "Work" }, { "layout": "runs", "title": "Runs", "icon": "runs", "feature": "runs", "single": true, "group": "Activity" }]),
        ),
        ("theme".into(), serde_json::to_value(&*crate::settings::theme()).unwrap()),
        ("settings".into(), serde_json::to_value(crate::settings::Settings::default()).unwrap()),
        ("themes".into(), json!([{"name":"graphite", "colors": &*crate::settings::theme()}])),
        ("fonts".into(), json!(["Monospace", "Sans"])),
        ("updates".into(), update),
        ("colorProblems".into(), json!([])),
        ("soundProblem".into(), Value::Null),
        ("window".into(), json!({"platform":"linux","titlebar":"none","buttons":true,"maximized":false,"fullscreen":false,"active":true,"visible":true})),
        ("placement".into(), Value::Null),
        ("home".into(), json!("/fixture")),
        ("appHome".into(), json!("/fixture/app")),
        ("modDir".into(), json!("/fixture/app/mods/fixture")),
        ("paletteEntries".into(), json!([])),
        ("inkOn".into(), json!("#ffffff")),
        ("tint".into(), json!("#e5a33a14")),
        ("shell".into(), crate::ui::shell::spec()),
        ("spawnNext".into(), Value::Null),
        (
            "keys".into(),
            Value::Array(
                serde_json::from_str::<BTreeMap<String, BTreeMap<String, String>>>(include_str!("../../defaults/keys.json"))
                    .unwrap()
                    .into_iter()
                    .flat_map(|(section, bindings)| bindings.into_iter().map(move |(keys, action)| json!({"section":section,"keys":keys,"action":action})))
                    .collect(),
            ),
        ),
        (
            "commands".into(),
            Value::Array(
                crate::commands::COMMANDS
                    .iter()
                    .map(|c| json!({"name":c.name,"about":c.about,"args":c.args.iter().map(|a| json!({"name":a.name,"required":a.required})).collect::<Vec<_>>()}))
                    .collect(),
            ),
        ),
    ]);
    if populated {
        values.insert("spaces".into(), json!([
            {"id":"s1","index":1,"name":"Local","folder":"/fixture/project","machine":null,"branch":"main","active":true,"status":"working","tabs":[{"id":"tab1","index":1,"name":"Build","label":"Build","active":true,"status":"working","panes":1,"zoomed":false,"settled":false,"settled_at":null,"unseen":false,"changed_at":1700000000000i64,"working_since":1700000000000i64}]},
            {"id":"s2","index":2,"name":"Remote","folder":"/remote/project","machine":"remote","branch":null,"active":false,"status":"done","tabs":[{"id":"tab2","index":1,"name":"Done","label":"Done","active":true,"status":"done","panes":1,"zoomed":false,"settled":false,"settled_at":null,"unseen":false,"changed_at":null,"working_since":null}]}
        ]));
        values.insert("panes".into(), json!([{"pane":"p1","terminal":"t1","tab":"tab1","title":"Build","cwd":"/fixture/project","branch":"main","status":"working","app":"pi","program":program,"focused":true,"zoomed":false}, {"pane":"p2","terminal":"t2","tab":"tab2","title":"Remote task","cwd":"/remote/project","branch":null,"status":"done","app":"pi","program":program,"focused":false,"zoomed":false}]));
        values.insert("terminals".into(), json!([{"address":"t1","name":"Build","title":"Build","argv":["pi"],"parent":null,"labels":{},"state":"running","status":"working","report":{"app":"pi"},"program":program,"cwd":"/fixture/project"}, {"address":"t2","name":"Remote task","title":"Remote task","argv":["pi"],"parent":null,"labels":{},"state":"running","status":"done","report":{"app":"pi"},"program":program,"cwd":"/remote/project"}]));
        values.insert("agents".into(), json!([{"address":"t1","pane":"p1","space":"s1","space_name":"Local","tab":"tab1","tab_index":1,"tab_name":"Build","status":"working","app":"pi","program":program,"title":"Build","seq":1,"focused":true}, {"address":"t2","pane":"p2","space":"s2","space_name":"Remote","tab":"tab2","tab_index":1,"tab_name":"Done","status":"done","app":"pi","program":program,"title":"Remote task","seq":2,"focused":false}]));
        values.insert("focused".into(), json!({"space":"s1","tab":"tab1","pane":"p1","terminal":"t1","agent":"t1","shown":null,"cwd":"/fixture/project"}));
    }
    values
}

fn module(mut values: BTreeMap<String, Value>, calls: Rc<RefCell<Calls>>) -> HostModule {
    let settings_frame = values.contains_key("unavailableLayoutOptions");
    // Not a host function: the rows `notification.list` answers with.
    let notification_rows = values.remove("notificationRows");
    let mut module = HostModule::new("ktrlr");
    // What shared() held before the mod started (a value saved in an earlier session).
    let seed = values.remove("sharedSeed").unwrap_or(Value::Null);
    let release_notes = values.remove("releaseNotes").unwrap_or(json!([]));
    for (name, value) in values {
        module = match ["spaces", "panes", "agents"].into_iter().find(|list| *list == name) {
            Some(list) => module.shared_function(list, move |_| {
                let rows = to_host(&value);
                Ok(SharedValue::new(list, rows.clone(), move || rows))
            }),
            None => module.function(name, move |_| Ok(to_host(&value))),
        };
    }
    let shared = calls.clone();
    module = module.function("shared", move |a| {
        let key = a.string(0)?;
        Ok(shared.borrow().shared.get(key).or_else(|| seed.get(key)).map(to_host).unwrap_or(HostValue::Null))
    });
    let shared = calls.clone();
    module = module.function("setShared", move |a| {
        shared.borrow_mut().shared.insert(a.string(0)?.into(), from_host(a.value(1)?));
        Ok(HostValue::Null)
    });
    for name in [
        "run",
        "playSound",
        "setAgentOrder",
        "setSectionEmpty",
        "setSectionHeight",
        "setWindowTitle",
        "setBadge",
        "openPath",
        "setPaletteEntries",
        "spawn",
        "spawnWrite",
        "spawnKill",
        "openOverlay",
        "closeOverlay",
        "notify",
        "presentUpdateNotes",
    ] {
        let calls = calls.clone();
        module = module.function(name, move |a| {
            if name == "run" {
                let command = a.string(0)?;
                let command = crate::commands::find(command).unwrap_or_else(|| panic!("unknown shipped mod command {command}"));
                let args = a.get(1).map(from_host).unwrap_or(Value::Null);
                crate::commands::validate_args(command, &args).unwrap();
            }
            calls.borrow_mut().effects.push((name.into(), (0..2).filter_map(|i| a.get(i).map(from_host)).collect()));
            Ok(if name == "openOverlay" || name == "notify" { "fixture-overlay".into() } else { HostValue::Null })
        });
    }
    let recorded = calls.clone();
    module = module.async_function("daemonCall", move |a| {
        let method = a.string(0)?.to_owned();
        let input = a.get(1).map(from_host).unwrap_or(Value::Null);
        if method == "notification.read" {
            recorded.borrow_mut().effects.push((method.clone(), vec![input.clone()]));
        }
        let reply = match (method.as_str(), input["target"].as_str()) {
            ("machine.add", Some("host")) => json!({"ok":false,"error":{"kind":"unavailable","message":"hc: unknown host key","hint":"","reason":"host_key"}}),
            ("machine.list", _) => json!({"ok":true,"result":{"machines":[]}}),
            ("notification.list", _) => json!({"ok":true,"result":{"notifications":notification_rows.clone().unwrap_or(json!([])),"unread":0}}),
            ("notification.read", _) => json!({"ok":true,"result":{"changed":1}}),
            _ => json!({"ok":false,"error":{"kind":"internal","message":format!("unexpected daemonCall {method}"),"hint":"","reason":null}}),
        };
        Ok(std::future::ready(Ok(to_host(&reply))))
    });
    module = module.async_function("knownAgents", |_| Ok(async { Ok(HostValue::Array(vec![])) }));
    module = module.async_function("releaseNotes", move |_| Ok(std::future::ready(Ok(to_host(&release_notes)))));
    module = module.async_function("pickFolder", |_| Ok(async { Ok(HostValue::Null) }));
    module = module.async_function("pickFiles", |_| Ok(async { Ok(HostValue::Null) }));
    module = module.async_function("nextCommand", |_| Ok(std::future::pending::<ktrlr_shell::HostResult>()));
    module = module.cancellable_async_function("watchFolder", HostValue::Array(vec![]), |_| Ok(std::future::pending::<ktrlr_shell::HostResult>()));
    for name in ["exec", "hc", "readTextFile", "writeTextFile"] {
        let calls = calls.clone();
        module = module.async_function(name, move |a| {
            let first = a.get(0).map(from_host).unwrap_or(Value::Null);
            let reply = match name {
                "readTextFile" if first == "/fixture/app/settings.json" || first == "/fixture/.ssh/config" => Some(Value::Null),
                "writeTextFile" if first == "/fixture/app/settings.json" => Some(Value::Null),
                "readTextFile" => first
                    .as_str()
                    .and_then(|p| p.strip_prefix("/fixture/app/layouts/"))
                    .and_then(|p| p.strip_suffix(".json"))
                    .filter(|n| crate::window::shipped_layouts().contains(n))
                    .map(|_| json!("{}")),
                "hc" if first == json!(["machine", "ls", "--json"]) => Some(json!({"code":0,"stdout":"{\"machines\":[{\"name\":\"remote\",\"state\":\"online\"}]}","stderr":""})),
                "hc" if first == json!(["machine", "add", "host", "--json"]) => Some(json!({"code":1,"stdout":"{\"error\":{\"kind\":\"host_key\",\"message\":\"unknown host key\"}}","stderr":""})),
                // The files panel lists a folder with sh: kind and name pairs.
                "exec" if first == "sh" && a.get(1).map(from_host).and_then(|v| v.get(2).cloned()) == Some(json!("files")) => {
                    Some(json!({"code":0,"stdout":"d\u{0}src\u{0}f\u{0}README.md\u{0}","stderr":""}))
                }
                "exec" if first == "wsl.exe" && a.get(1).map(from_host) == Some(json!(["--list", "--quiet"])) => Some(json!({"code":0,"stdout":"Ubuntu\nDebian\ndocker-desktop\n","stderr":""})),
                "exec"
                    if first == "git"
                        && [
                            json!(["rev-parse", "--show-toplevel"]),
                            json!(["rev-parse", "--path-format=absolute", "--show-toplevel"]),
                            json!(["rev-parse", "--path-format=absolute", "--git-common-dir"]),
                            json!(["status", "--porcelain=v2", "--branch"]),
                            json!(["--no-optional-locks", "-c", "core.fsmonitor=false", "status", "--porcelain=v2", "--branch"]),
                            json!(["--no-optional-locks", "-c", "core.fsmonitor=false", "status", "--porcelain"]),
                            json!(["rev-parse", "--abbrev-ref", "HEAD"]),
                        ]
                        .contains(&a.get(1).map(from_host).unwrap_or(Value::Null)) =>
                {
                    Some(json!({"code":128,"stdout":"","stderr":"fixture: not a git repository"}))
                }
                _ => None,
            };
            let result = if let Some(reply) = reply {
                Ok(to_host(&reply))
            } else {
                let message = format!("unexpected {name}: {first}, {:?}", a.get(1));
                calls.borrow_mut().unexpected.push(message.clone());
                Err(HostError::new(message))
            };
            Ok(std::future::ready(result))
        });
    }
    let module = super::shared_components(module);
    if settings_frame { module.declarations(super::settings_frame_declarations()) } else { module.declarations(DECLARATIONS) }
}

/// One copy of the lists serves every mod, so an edit has to fail in the mod that tries it and stay unseen by the others.
#[gpui::test]
fn a_mod_that_edits_a_shared_list_fails_and_the_others_see_it_unchanged(cx: &mut TestAppContext) {
    cx.update(ktrlr_shell::init);
    let staged = Staged::new();
    let root = |name: &str, source: &str| {
        let root = staged.0.join(name);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("main.js"), source).unwrap();
        root
    };
    let editor = root(
        "editor",
        r#"
import { View, div } from 'gpui-kit';
import { agents, panes, spaces } from 'ktrlr';
const edits = {
  row: () => { spaces()[0].title = 'edited'; },
  nested: () => { spaces()[0].tabs[0].name = 'edited'; },
  nestedList: () => { spaces()[0].tabs.push({ id: 'edited' }); },
  sort: () => { panes().sort((a, b) => a.pane < b.pane ? 1 : -1); },
  push: () => { agents().push({ address: 'edited' }); },
  field: () => { agents()[0].program.name = 'edited'; },
};
const attempt = edit => { try { edit(); return 'no error'; } catch (e) { return e.name; } };
export default class Editor extends View {
  render() {
    globalThis.__editorLists = [spaces(), panes(), agents()];
    const copy = [...panes()].sort((a, b) => a.pane < b.pane ? 1 : -1)[0].pane + ' ' + { ...spaces()[0], title: 'mine' }.title;
    return div().child(Object.entries(edits).map(([name, edit]) => name + ' ' + attempt(edit)).join(', ') + ', copy ' + copy);
  }
}
"#,
    );
    let reader = root(
        "reader",
        r#"
import { View, div } from 'gpui-kit';
import { agents, panes, spaces } from 'ktrlr';
export default class Reader extends View {
  render() {
    const lists = [spaces(), panes(), agents()];
    const same = globalThis.__editorLists?.every((list, i) => list === lists[i]);
    return div().child(JSON.stringify(lists)).child('same copy: ' + same);
  }
}
"#,
    );
    let values = fixture(true, Value::Null, Value::Null);
    publish_spaces(values["spaces"].clone());
    publish_panes(values["panes"].clone());
    publish_agents(values["agents"].clone());
    let policy = |name: &str, copy| super::with_ui_module(Policy::new()).with_host_module(super::module(Instance { name: name.into(), props: Value::Null }, copy, &staged.0)).unwrap();
    let runtime = ShellRuntime::new_isolated().unwrap();
    let window = cx.add_window(|_, _| Empty);
    window
        .update(cx, |_, window, cx| {
            let mut editor = DescriptionSession::load(runtime.clone(), &editor, policy("editor", 901), window, cx).unwrap();
            let mut reader = DescriptionSession::load(runtime.clone(), &reader, policy("reader", 902), window, cx).unwrap();
            let before = reader.describe(window, cx).unwrap();
            assert!(before.contains("Remote task") && before.contains("same copy: undefined"), "{before}");
            let tree = editor.describe(window, cx).unwrap();
            for edit in ["row", "nested", "nestedList", "sort", "push", "field"] {
                assert!(tree.contains(&format!("{edit} TypeError")), "{edit}: {tree}");
            }
            assert!(tree.contains("copy p2 mine"), "a copy is the mod's own: {tree}");
            let after = reader.describe(window, cx).unwrap();
            assert_eq!(after.replace("same copy: true", "same copy: undefined"), before);
            assert!(after.contains("same copy: true"), "both mods read one copy: {after}");

            publish_spaces(json!([{"id":"s9","title":"Renamed","tabs":[]}]));
            let moved = reader.describe(window, cx).unwrap();
            assert!(moved.contains("Renamed"), "a published change shows at once: {moved}");
        })
        .unwrap();
    for publish in [publish_spaces, publish_panes, publish_agents] {
        publish(json!([]));
    }
    window.update(cx, |_, window, _| window.remove_window()).unwrap();
    cx.run_until_parked();
}

#[gpui::test]
fn mod_copies_share_code_without_sharing_props_state_or_lifetime(cx: &mut TestAppContext) {
    cx.update(ktrlr_shell::init);
    let staged = Staged::new();
    let root = staged.0.join("cache");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(
        root.join("main.js"),
        r#"
import { View, div } from 'gpui-kit';
import { props, mark, next } from 'copy';
const evaluation = mark();
const row = globalThis.__template(value => div().child(value));
export default class Panel extends View {
  init(_, cx) {
    if (props() === 'bad') throw Error('bad props');
    this.count = 0;
    this.count++;
    this.async = 'waiting';
    cx.spawn(async cx => { await next(); this.async = props(); cx.notify(); });
  }
  render() { return row(props() + ':' + this.count + ':' + evaluation + ':' + this.async); }
}
"#,
    )
    .unwrap();
    let marks = Rc::new(Cell::new(0));
    let policy = |name: &'static str| {
        let marks = marks.clone();
        Policy::new()
            .with_host_module(
                HostModule::new("copy")
                    .function("props", move |_| Ok(name.into()))
                    .function("mark", move |_| {
                        marks.set(marks.get() + 1);
                        Ok((marks.get() as f64).into())
                    })
                    .async_function("next", |_| Ok(std::future::ready(Ok(HostValue::Null)))),
            )
            .unwrap()
    };
    let runtime = ShellRuntime::new_isolated().unwrap();
    let window = cx.add_window(|_, _| Empty);
    let (first, mut second) = window
        .update(cx, |_, window, cx| {
            let mut first = DescriptionSession::load(runtime.clone(), &root, policy("A"), window, cx).unwrap();
            let mut second = DescriptionSession::load(runtime.clone(), &root, policy("B"), window, cx).unwrap();
            assert!(first.describe(window, cx).unwrap().contains("A:1:1"));
            assert!(second.describe(window, cx).unwrap().contains("B:1:1"));
            assert!(DescriptionSession::load(runtime.clone(), &root, policy("bad"), window, cx).is_err());
            (first, second)
        })
        .unwrap();
    cx.run_until_parked();
    drop(first);
    cx.run_until_parked();
    window
        .update(cx, |_, window, cx| {
            let tree = second.describe(window, cx).unwrap();
            assert!(tree.contains("B:1:1:B"), "{tree}");
        })
        .unwrap();
    drop(second);
    cx.run_until_parked();
    window
        .update(cx, |_, window, cx| {
            let mut reopened = DescriptionSession::load(runtime.clone(), &root, policy("C"), window, cx).unwrap();
            assert!(reopened.describe(window, cx).unwrap().contains("C:1:1"));
        })
        .unwrap();
    assert_eq!(marks.get(), 1, "reopening and failed init must reuse evaluated code");
    window.update(cx, |_, window, _| window.remove_window()).unwrap();
    cx.run_until_parked();
}

#[gpui::test]
fn changes_retries_when_the_files_copy_owning_its_git_scan_closes_or_reloads(cx: &mut TestAppContext) {
    use std::time::Duration;

    cx.update(ktrlr_shell::init);
    for started in [false, true] {
        for reload in [false, true] {
            let staged = Staged::new();
            let runtime = ShellRuntime::new_isolated().unwrap();
            let files_entry = staged.0.join("mods/files/main.js");
            let files_source = std::fs::read_to_string(&files_entry).unwrap();
            // GPUI advances the timers, so use the same clock for scan timestamps.
            // Files loads first and sets Date.now() for both mods in this VM.
            std::fs::write(&files_entry, format!("import {{ now }} from 'test-clock'; Date.now = now;\n{files_source}")).unwrap();
            let revision = Rc::new(Cell::new(0));
            let source_revision = revision.clone();
            runtime.set_source_revision_provider(move |_| Some(source_revision.get()));
            let git_calls = Rc::new(Cell::new(0));
            let calls = git_calls.clone();
            let preview_reads = Rc::new(Cell::new(0));
            let reads = preview_reads.clone();
            let mut values = fixture(true, Value::Null, updates("current", "current"));
            values.insert("focused".into(), Value::Null);
            let ktrlr = module(values, Rc::new(RefCell::new(Calls::default())))
                .async_function("exec", |a| {
                    assert_eq!(a.string(0)?, "sh");
                    Ok(std::future::ready(Ok(to_host(&json!({"code":0,"stdout":"f\0recovered.txt\0","stderr":""})))))
                })
                .async_function("daemonCall", move |a| {
                    let method = a.string(0)?.to_owned();
                    let blocked = if method == "repo.status" {
                        calls.set(calls.get() + 1);
                        started && calls.get() == 1
                    } else if method == "file.list" {
                        false
                    } else {
                        assert_eq!(method, "repo.diff");
                        reads.set(reads.get() + 1);
                        false
                    };
                    let reply = if method == "repo.status" {
                        json!({"ok":true,"result":{"state":"repo","root":"/fixture/project","has_head":false,"total":1,"limited":false,
                            "entries":[{"path":"recovered.txt","xy":"??","add":0,"del":0,"binary":false}]}})
                    } else if method == "file.list" {
                        json!({"ok":true,"result":{"machine":"local","path":"/fixture/project","entries":[{"name":"recovered.txt","dir":false}],"truncated":false}})
                    } else {
                        json!({"ok":true,"result":{"kind":"text","added":1,"lines":["@@ -0,0 +1,1 @@","+recovered diff"]}})
                    };
                    Ok(async move { if blocked { std::future::pending().await } else { Ok(to_host(&reply)) } })
                });
            let executor = cx.executor();
            let epoch = executor.now();
            let clock = HostModule::new("test-clock").function("now", move |_| Ok((executor.now().duration_since(epoch).as_millis() as f64).into()));
            let policy = Policy::new().with_host_module(ktrlr).unwrap().with_host_module(clock).unwrap();
            ktrlr_shell::policy::set_default(policy);

            let window = cx.add_window(|_, _| Empty);
            let mut visual = gpui::VisualTestContext::from_window(window.into(), cx);
            let files = visual.update(|window, cx| runtime.try_load(staged.0.join("mods/files"), window, cx).unwrap());
            visual.run_until_parked();
            let changes = visual.update(|window, cx| {
                let root = runtime.try_load(staged.0.join("mods/changes"), window, cx).unwrap();
                let view: gpui::Entity<ktrlr_shell::ScriptView> = root.read(cx).content().clone().downcast().unwrap();
                window.replace_root(cx, |_, _| RootedView(root));
                view
            });
            visual.run_until_parked();
            if started {
                visual.executor().advance_clock(Duration::from_millis(25));
                visual.run_until_parked();
            }
            assert_eq!(git_calls.get(), usize::from(started));

            visual.update(|window, cx| {
                if reload {
                    std::fs::write(
                        &files_entry,
                        r#"
                        import { View, div } from "gpui-kit";
                        export default class extends View { render() { return div(); } }
                    "#,
                    )
                    .unwrap();
                    revision.set(1);
                    runtime.reload_now(&files, window, cx).unwrap();
                } else {
                    runtime.close_now(&files, Instant::now() + Duration::from_millis(250), window, cx);
                }
            });
            drop(files);
            visual.run_until_parked();
            for _ in 0..4 {
                visual.executor().advance_clock(Duration::from_millis(50));
                visual.run_until_parked();
            }
            assert_eq!(git_calls.get(), 1 + usize::from(started), "started={started}, reload={reload}");
            let tree = visual.update(|window, cx| {
                window.draw(cx).clear(cx);
                changes.read(cx).snapshot().unwrap().debug_tree()
            });
            assert!(tree.contains("recovered.txt"), "{tree}");
            assert_eq!(preview_reads.get(), 1, "started={started}, reload={reload}");
            visual.update(|window, _| window.remove_window());
        }
    }
}

#[gpui::test]
fn mod_code_revisions_share_successes_and_failures_without_poisoning_old_copies(cx: &mut TestAppContext) {
    cx.update(ktrlr_shell::init);
    let staged = Staged::new();
    let root = staged.0.join("cache");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(
        root.join("main.js"),
        r#"
import { View, div } from 'gpui-kit';
import { version } from './part.js';
export default class Panel extends View { render() { return div().child('version:' + version); } }
"#,
    )
    .unwrap();
    std::fs::write(root.join("part.js"), "import { mark } from 'copy'; mark(); export const version = 1;").unwrap();
    let marks = Rc::new(Cell::new(0));
    let policy = || {
        let marks = marks.clone();
        Policy::new()
            .with_host_module(HostModule::new("copy").function("mark", move |_| {
                marks.set(marks.get() + 1);
                Ok(HostValue::Null)
            }))
            .unwrap()
    };
    let runtime = ShellRuntime::new_isolated().unwrap();
    let window = cx.add_window(|_, _| Empty);
    window
        .update(cx, |_, window, cx| {
            let mut old = DescriptionSession::load(runtime.clone(), &root, policy(), window, cx).unwrap();
            for version in [2, 3] {
                std::fs::write(root.join("part.js"), format!("import {{ mark }} from 'copy'; mark(); export const version = {version};{}", " ".repeat(version))).unwrap();
                for _ in 0..20 {
                    let mut new = DescriptionSession::load(runtime.clone(), &root, policy(), window, cx).unwrap();
                    assert!(new.describe(window, cx).unwrap().contains(&format!("version:{version}")));
                }
            }
            assert_eq!(marks.get(), 3);
            std::fs::write(root.join("part.js"), "import { mark } from 'copy'; mark(); throw Error('broken save'); export const version = 4;").unwrap();
            for _ in 0..20 {
                assert!(DescriptionSession::load(runtime.clone(), &root, policy(), window, cx).is_err());
            }
            assert_eq!(marks.get(), 4, "a failed revision evaluates once, not on every open");
            assert!(old.describe(window, cx).unwrap().contains("version:1"));
            std::fs::write(root.join("part.js"), "import { mark } from 'copy'; mark(); export const version = 5;").unwrap();
            let mut fixed = DescriptionSession::load(runtime.clone(), &root, policy(), window, cx).unwrap();
            assert!(fixed.describe(window, cx).unwrap().contains("version:5"));
            assert_eq!(marks.get(), 5);
            assert!(DescriptionSession::load(runtime.clone(), &root, Policy::new(), window, cx).is_err(), "an ungranted host module must not reuse another policy's linked class");
        })
        .unwrap();
    window.update(cx, |_, window, _| window.remove_window()).unwrap();
    cx.run_until_parked();
}

#[gpui::test]
fn mod_host_imports_keep_sync_async_and_missing_export_surfaces_distinct(cx: &mut TestAppContext) {
    cx.update(ktrlr_shell::init);
    let staged = Staged::new();
    let root = staged.0.join("cache");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(
        root.join("main.js"),
        r#"
import { View, div } from 'gpui-kit';
import { value } from 'copy';
export default class Panel extends View {
  init() { this.kind = typeof value(); }
  render() { return div().child('kind:' + this.kind); }
}
"#,
    )
    .unwrap();
    let runtime = ShellRuntime::new_isolated().unwrap();
    let window = cx.add_window(|_, _| Empty);
    window
        .update(cx, |_, window, cx| {
            let sync = HostModule::new("copy").function("value", |_| Ok(HostValue::Number(1.0)));
            let mut a = DescriptionSession::load(runtime.clone(), &root, Policy::new().with_host_module(sync).unwrap(), window, cx).unwrap();
            assert!(a.describe(window, cx).unwrap().contains("kind:number"));
            let asynchronous = HostModule::new("copy").async_function("value", |_| Ok(std::future::ready(Ok(HostValue::Null))));
            let mut b = DescriptionSession::load(runtime.clone(), &root, Policy::new().with_host_module(asynchronous).unwrap(), window, cx).unwrap();
            assert!(b.describe(window, cx).unwrap().contains("kind:object"));
            let missing = HostModule::new("copy").function("other", |_| Ok(HostValue::Null));
            assert!(DescriptionSession::load(runtime.clone(), &root, Policy::new().with_host_module(missing).unwrap(), window, cx).is_err());
            assert!(a.describe(window, cx).unwrap().contains("kind:number"));
        })
        .unwrap();
    window.update(cx, |_, window, _| window.remove_window()).unwrap();
    cx.run_until_parked();
}

struct Empty;
impl gpui::Render for Empty {
    fn render(&mut self, _: &mut gpui::Window, _: &mut gpui::Context<Self>) -> impl gpui::IntoElement {
        gpui::div()
    }
}

fn describe(cx: &mut TestAppContext, staged: &Staged, entry: &str, populated: bool, props: Value, update: Value, setup: Option<&str>) -> anyhow::Result<String> {
    describe_with_values(cx, staged, entry, fixture(populated, props, update), setup)
}

fn describe_with_values(cx: &mut TestAppContext, staged: &Staged, entry: &str, values: BTreeMap<String, Value>, setup: Option<&str>) -> anyhow::Result<String> {
    describe_with_effects(cx, staged, entry, values, setup).map(|(tree, _)| tree)
}

/// The description, and every host effect the mod called, in order.
fn describe_with_effects(cx: &mut TestAppContext, staged: &Staged, entry: &str, values: BTreeMap<String, Value>, setup: Option<&str>) -> anyhow::Result<(String, Vec<(String, Vec<Value>)>)> {
    describe_with_shared(cx, staged, entry, values, setup).map(|(tree, effects, _)| (tree, effects))
}

/// The description, the host effects, and the shared state the mod left.
fn describe_with_shared(
    cx: &mut TestAppContext,
    staged: &Staged,
    entry: &str,
    mut values: BTreeMap<String, Value>,
    setup: Option<&str>,
) -> anyhow::Result<(String, Vec<(String, Vec<Value>)>, BTreeMap<String, Value>)> {
    if entry == "frame/settings" {
        values.insert("unavailableLayoutOptions".into(), json!({}));
    }
    let calls = Rc::new(RefCell::new(Calls::default()));
    static NEXT_STORE: AtomicU64 = AtomicU64::new(0);
    let policy = super::with_ui_module(Policy::new())
        .with_storage_path(staged.0.join(format!("store-{}.json", NEXT_STORE.fetch_add(1, Ordering::Relaxed))))
        .with_capabilities(Capabilities::new().storage(true).read_roots([staged.0.clone()]))
        .with_host_module(module(values, calls.clone()))?;
    let runtime = ShellRuntime::new_isolated()?;
    let root = setup.map(|s| staged.wrapper(entry, s)).unwrap_or_else(|| staged.0.join(entry));
    let window = cx.add_window(|_, _| Empty);
    let result = window.update(cx, |_, window, cx| {
        let mut session = DescriptionSession::load(runtime, root, policy, window, cx)?;
        let first = session.describe(window, cx)?;
        let second = session.describe(window, cx)?;
        assert!(!first.is_empty() && !second.is_empty(), "empty description: {entry}");
        Ok(second)
    })?;
    window.update(cx, |_, window, _| window.remove_window())?;
    // localStorage writes land on the executor: let them finish while the
    // staged folder is still there, or they recreate it after its drop.
    cx.run_until_parked();
    assert!(calls.borrow().unexpected.is_empty(), "{entry}: {:?}", calls.borrow().unexpected);
    let (effects, shared) = (calls.borrow().effects.clone(), calls.borrow().shared.clone());
    result.map(|tree| (tree, effects, shared))
}

fn props() -> Value {
    json!({"overlay":"o1","pane":"p1","terminal":"t1","space":"s1","tab":"pane","target":{"pane":"p1","terminal":"t1","id":"s1","space":"s1"},"title":"Fixture","value":"Name","message":"A prefilled message","command":{"name":"space.rename","args":{"id":"s1"}},"notification":{"title":"Finished","body":"Build done","action":{"name":"app.help"}},"action":"new"})
}

#[gpui::test]
fn shipped_initial_descriptions(cx: &mut TestAppContext) {
    cx.update(ktrlr_shell::init);
    let start = Instant::now();
    let staged = Staged::new();
    let entries = staged.entries();
    let mut count = 0;
    for entry in &entries {
        for populated in [false, true] {
            let mut values = fixture(populated, props(), updates("current", "current"));
            if matches!(entry.as_str(), "mods/sidebar" | "mods/sheet-tabs") {
                values.insert("checking".into(), json!(true));
            }
            describe_with_values(cx, &staged, entry, values, None).unwrap_or_else(|e| panic!("{entry}/{}: {e:#}", if populated { "populated" } else { "empty" }));
            count += 1;
        }
    }
    eprintln!("{count} initial-description cases ({} entries, each twice): {:?}", entries.len(), start.elapsed());
}

/// t-rd1ourhx: opening the palette gave every session a color Hayden never picked. Lists
/// that show spaces read `color` from spaces(); none of them writes one, and a space
/// without a color shows the neutral mark.
#[gpui::test]
fn showing_spaces_never_assigns_them_a_color(cx: &mut TestAppContext) {
    cx.update(ktrlr_shell::init);
    let staged = Staged::new();
    for (entry, props, setup) in [("frame/palette", props(), Some("this.scope = 'goto'; cx.notify();")), ("frame/palette", props(), None), ("mods/sidebar", json!({"part":"spaces"}), None)] {
        let mut values = fixture(true, props, updates("current", "current"));
        values.insert("checking".into(), json!(true));
        let (tree, _, shared) = describe_with_shared(cx, &staged, entry, values, setup).unwrap();
        assert!(!shared.contains_key("space.colors"), "{entry} wrote colors: {:?}", shared.get("space.colors"));
        assert!(tree.contains("Local"), "{entry} shows the spaces: {tree}");
    }
}

/// t-ot2x2ch6: with one machine picked the palette lists that machine's places, and another machine's only under
/// "Other machines" when nothing in scope matches.
#[gpui::test]
fn the_palette_lists_the_scoped_machines_places(cx: &mut TestAppContext) {
    cx.update(ktrlr_shell::init);
    let staged = Staged::new();
    let palette = |cx: &mut TestAppContext, scope: Value, query: &str| {
        let mut values = fixture(true, props(), updates("current", "current"));
        values.insert("checking".into(), json!(true));
        values.insert("sharedSeed".into(), json!({ "machine.scope": scope }));
        let setup = format!("this.scope = 'goto'; this.query = {query:?}; cx.notify();");
        describe_with_values(cx, &staged, "frame/palette", values, Some(&setup)).unwrap()
    };
    let tree = palette(cx, json!({ "machine": "remote" }), "");
    assert!(tree.contains("text \"Remote\"") && !tree.contains("text \"Local\""), "only remote's places: {tree}");
    let tree = palette(cx, json!({ "machine": "remote" }), "build");
    assert!(tree.contains("text \"Other machines\""), "nothing on remote matches, so this computer's shows apart: {tree}");
    let tree = palette(cx, json!(null), "build");
    assert!(!tree.contains("Other machines"), "every machine is in scope: {tree}");
}

#[gpui::test]
fn ktrlr_sidebar_renders_its_lists_and_menus(cx: &mut TestAppContext) {
    cx.update(ktrlr_shell::init);
    let staged = Staged::new();
    for (props, expected) in [
        (json!({"part":"spaces"}), "Sessions"),
        (json!({"part":"agents"}), "Agents"),
        (json!({"part":"top"}), "Search"),
        (json!({"part":"foot"}), "sidebar-settings"),
        (json!({"menu":"machines"}), "Manage machines"),
        (json!({"menu":"space","space":"s1"}), "Color"),
    ] {
        let mut values = fixture(true, props, updates("current", "current"));
        values.insert("checking".into(), json!(true));
        let tree = describe_with_values(cx, &staged, "mods/sidebar", values, None).unwrap();
        assert!(tree.contains(expected), "{tree}");
    }
}

/// t-lhqsntjy: the sections menu opens with no row highlighted, so no section reads as the chosen one, and every
/// section has its own icon, not the square fallback.
#[gpui::test]
fn the_sections_menu_opens_with_no_row_highlighted_and_an_icon_per_section(cx: &mut TestAppContext) {
    cx.update(ktrlr_shell::init);
    let staged = Staged::new();
    let mut values = fixture(true, json!({"menu":"sections"}), updates("current", "current"));
    values.insert("layout".into(), serde_json::from_str(include_str!("../../defaults/layouts/code.json")).unwrap());
    let tree = describe_with_values(cx, &staged, "mods/sidebar", values, None).unwrap();
    let rows: Vec<&str> = tree.lines().filter(|l| l.contains(":id[Str(\"menu-item-")).collect();
    assert!(rows.len() > 1, "{tree}");
    for row in rows {
        assert!(!row.contains(" .bg["), "a row is filled on open, so it reads as chosen: {row}");
    }
    assert!(tree.contains("text \"Inbox\"") && tree.contains("icons/ui/inbox.svg"), "Inbox has its icon: {tree}");
    assert!(!tree.contains("\"icons/ui/square.svg\""), "no section falls back to the square: {tree}");
}

/// t-ot2x2ch6: the page bar shows the window's machine scope (shared `machine.scope`) on every page, and its menu
/// checks one choice and gives a machine that does not answer its link state. t-v8yvywwi: the picker sits at the
/// bar's far right. t-tvvh0y9b: it is an icon alone in every scope, one machine tints it with the accent, and the
/// tooltip names the machine.
#[gpui::test]
fn the_machine_picker_shows_the_windows_machine_scope(cx: &mut TestAppContext) {
    cx.update(ktrlr_shell::init);
    let staged = Staged::new();
    let linked = json!([{ "name": "remote", "link": "offline", "error": "ssh: timed out" }]);
    for (scope, label) in
        [(json!(null), "All machines"), (json!({ "machine": "remote" }), "remote"), (json!({ "machine": "local" }), "This computer"), (json!({ "machine": null, "last": "remote" }), "All machines")]
    {
        let mut values = fixture(true, json!({}), updates("current", "current"));
        values.insert("sharedSeed".into(), json!({ "machine.scope": scope }));
        values.insert("daemonMachines".into(), linked.clone());
        let bar = describe_with_values(cx, &staged, "mods/page-bar", values, None).unwrap();
        let picker = bar.find("page-machine").map(|at| &bar[at..]).unwrap_or_else(|| panic!("no picker: {bar}"));
        assert!(picker.contains(&format!(":tooltip[Str(\"{label}")), "{label}: {bar}");
        assert!(!bar.contains(&format!("text \"{label}\"")), "the picker is an icon alone: {bar}");
        let picker_end = picker.find("page-bell").unwrap_or(picker.len());
        let icon = picker[..picker_end].lines().find(|l| l.contains("svg \"icons/ui/")).unwrap_or_default();
        let tinted = icon.contains(".text_color");
        assert_eq!(tinted, scope["machine"].is_string(), "only one machine picked tints the icon: {picker}");
        assert!(bar.find("page-bell").is_some_and(|bell| bell < bar.find("page-machine").unwrap()), "the picker sits right of the bell: {bar}");

        let mut values = fixture(true, json!({"menu":"machines"}), updates("current", "current"));
        values.insert("sharedSeed".into(), json!({ "machine.scope": scope }));
        values.insert("daemonMachines".into(), linked.clone());
        let menu = describe_with_values(cx, &staged, "mods/sidebar", values, None).unwrap();
        for item in ["All machines", "This computer", "remote", "offline", "Add machine", "Manage machines"] {
            assert!(menu.contains(&format!("\"{item}\"")), "{item} missing: {menu}");
        }
        assert_eq!(menu.matches("check.svg").count(), 1, "one scope is checked: {menu}");
    }
    let mut values = fixture(true, json!({"part":"foot"}), updates("current", "current"));
    values.insert("sharedSeed".into(), json!({ "machine.scope": { "machine": "remote" } }));
    let foot = describe_with_values(cx, &staged, "mods/sidebar", values, None).unwrap();
    assert!(!foot.contains("sidebar-machines"), "the picker left the sidebar foot: {foot}");
}

/// hc-bsqvyci8, hc-ql3lreiy: the page menu lists each page's saved views under it. t-nw9jcpju: a view hangs
/// on a tree guide in the icon column, not a second indented icon, and its query is a tooltip, not text.
#[gpui::test]
fn the_page_menu_lists_saved_views_under_their_page(cx: &mut TestAppContext) {
    cx.update(ktrlr_shell::init);
    let staged = Staged::new();
    let mut values = fixture(true, json!({}), updates("current", "current"));
    values.insert(
        "views".into(),
        json!({ "code": [{ "id": "watched", "name": "Watched Sessions", "query": "tag:watched" }], "tasks": [{ "id": "orch", "name": "Orchestrator Backlog", "query": "tag:orchestrator" }] }),
    );
    let tree = describe_with_values(cx, &staged, "mods/page-menu", values, None).unwrap();
    let at = |text: &str| tree.find(&format!("\"{text}\"")).unwrap_or_else(|| panic!("{text} missing: {tree}"));
    assert!(at("Code") < at("Watched Sessions") && at("Watched Sessions") < at("Tasks") && at("Tasks") < at("Orchestrator Backlog"), "{tree}");
    assert!(tree.contains("page-menu-view-tasks-orch") && tree.contains("Filter: tag:orchestrator"), "{tree}");
    assert!(!tree.contains("\"tag:orchestrator\"") && !tree.contains("filter.svg"), "the query only in the tooltip, and no filter icon: {tree}");
    assert!(at("Work") < at("Code") && at("Orchestrator Backlog") < at("Activity") && at("Activity") < at("Runs"), "a label over each group: {tree}");
    assert_eq!(tree.matches("page-menu-group-").count(), 2, "one label per group, not per page: {tree}");
}

/// The page bar's bell is always there and shows the window's `badge` count, not the history's whole unread count:
/// muted rows and `notifications.badge` off leave it lower or at 0 (t-9s4rh01a).
#[gpui::test]
fn the_page_bar_bell_shows_the_badge_count(cx: &mut TestAppContext) {
    cx.update(ktrlr_shell::init);
    let staged = Staged::new();
    for unread in [0, 7, 250] {
        let mut values = fixture(true, json!({}), updates("current", "current"));
        values.insert("notifications".into(), json!({ "unread": 307, "badge": unread, "changed": 1 }));
        let tree = describe_with_values(cx, &staged, "mods/page-bar", values, None).unwrap();
        assert!(tree.contains("page-bell") && tree.contains("Notifications"), "the bell never goes away: {tree}");
        assert!(tree.contains("ktrlr.BarButton \"page-bell-button\"") && tree.contains("bell.svg"), "the bar's one counted button: {tree}");
        assert!(tree.contains(&format!("(\"count\", Number({unread}.0))")), "{unread}: {tree}");
    }
}

/// t-h02p7efz: the Needs you button shows only while the app says so, and it can show with nothing to count.
#[gpui::test]
fn the_page_bar_shows_the_needs_you_button_when_the_app_says_so(cx: &mut TestAppContext) {
    cx.update(ktrlr_shell::init);
    let staged = Staged::new();
    for (count, shown) in [(0, false), (0, true), (3, true)] {
        let mut values = fixture(true, json!({}), updates("current", "current"));
        values.insert("needsYou".into(), json!({ "count": count, "shown": shown }));
        let tree = describe_with_values(cx, &staged, "mods/page-bar", values, None).unwrap();
        assert_eq!(tree.contains("ktrlr.BarButton \"page-needs-you-button\"") && tree.contains("alert.svg"), shown, "{tree}");
        assert_eq!(tree.contains("(\"count\", Number(3.0))"), count == 3, "{tree}");
    }
}

/// t-o7qq8p2d: the page bar draws an icon-only tab in the real renderer without its label, and its filter mark.
#[gpui::test]
fn the_page_bar_draws_an_icon_only_tab_without_its_label(cx: &mut TestAppContext) {
    cx.update(ktrlr_shell::init);
    let staged = Staged::new();
    for icon_only in [false, true] {
        let mut values = fixture(true, json!({}), updates("current", "current"));
        let page =
            json!({ "id": "code-2", "layout": "code", "title": "Shells", "icon": "terminal", "pinned": true, "icon_only": icon_only, "query": "kind:chat", "filter_changed": true, "active": true });
        values.insert("pages".into(), json!([page]));
        let tree = describe_with_values(cx, &staged, "mods/page-bar", values, None).unwrap();
        assert!(tree.contains("terminal.svg") && tree.contains("filter.svg"), "the icon and the filter's mark: {tree}");
        assert_eq!(tree.contains(r#"text "Shells""#), !icon_only, "only a full tab draws its name: {tree}");
        assert_eq!(tree.contains("page-filter-code-2"), icon_only, "{tree}");
        assert!(!tree.contains("page-close-code-2"), "a pinned tab has no X: {tree}");
    }
}

/// The instant the notifications mod takes as now in these tests: 2026-01-15T12:07:30Z. Rows minutes
/// old must fall on the same local day as now in every time zone; a zone's offset is a whole number
/// of quarter hours, so this instant is 7 to 52 minutes past a local hour, never just after midnight.
/// With the wall clock, the popup tests failed between 00:00 and 00:04 local time.
const NOTIFICATIONS_NOW: i64 = 1_768_478_850;

/// A prelude for the notifications mod that makes `new Date()` and `Date.now()` answer `NOTIFICATIONS_NOW`.
fn pinned_date() -> String {
    format!(
        "const PinnedDate = Date; globalThis.Date = class extends PinnedDate {{ constructor(...a) {{ super(...(a.length ? a : [{ms}])); }} static now() {{ return {ms}; }} }};\n",
        ms = NOTIFICATIONS_NOW * 1000
    )
}

/// The daemon's timestamp for `seconds` before `NOTIFICATIONS_NOW`.
fn iso_ago(seconds: i64) -> String {
    let now = NOTIFICATIONS_NOW - seconds;
    // Days since 1970 to a civil date (Hinnant's algorithm).
    let z = now.div_euclid(86_400) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let (day, month) = (doy - (153 * mp + 2) / 5 + 1, if mp < 10 { mp + 3 } else { mp - 9 });
    let year = yoe + era * 400 + i64::from(month <= 2);
    let of_day = now.rem_euclid(86_400);
    format!("{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.000000000Z", of_day / 3600, of_day % 3600 / 60, of_day % 60)
}

/// The history popup: rows load from the daemon, group by day, count in the pills, and style unread rows.
#[gpui::test]
fn the_notifications_popup_groups_rows_by_day_and_counts_them(cx: &mut TestAppContext) {
    cx.update(ktrlr_shell::init);
    let staged = Staged::new();
    let ago = iso_ago;
    let row = |id: i64, at: String, level: &str, event: &str, title: &str, read: bool, machine: &str| {
        json!({
            "id": id, "machine": machine, "at": at, "kind": "agent", "level": level, "event": event,
            "title": title, "body": format!("{title} body"), "source": "pi", "read_at": read.then_some("2026-01-01T00:00:00.000000000Z"),
        })
    };
    let rows = json!([
        row(4, ago(60), "needs", "needs_you", "Needs a decision", false, "local"),
        row(3, ago(120), "info", "finished", "Build done", true, "box"),
        row(2, ago(86_400), "info", "stopped", "Stopped midway", true, "local"),
        row(1, ago(40 * 86_400), "info", "raised", "Old note", true, "local"),
    ]);
    let mut values = fixture(true, json!({ "overlay": "o1" }), updates("current", "current"));
    values.insert("notificationRows".into(), rows);
    values.insert("notifications".into(), json!({ "unread": 1, "changed": 1 }));
    let tree = describe_loaded(cx, &staged, "mods/notifications", values);
    for text in ["Today", "Yesterday", "Needs a decision", "Build done", "Stopped midway", "Old note", "Mark all read", "1m", "Yesterday"] {
        assert!(tree.contains(&format!("\"{text}\"")), "{text} missing: {tree}");
    }
    assert_eq!(tree.matches("notif-day-").count(), 3, "Today, Yesterday and an older date: {tree}");
    let at = |text: &str| tree.find(&format!("\"{text}\"")).unwrap_or_else(|| panic!("{text} missing: {tree}"));
    assert!(at("Today") < at("Needs a decision") && at("Needs a decision") < at("Yesterday") && at("Yesterday") < at("Old note"), "{tree}");
    // Pills: All 4, Finished 2 (finished and stopped), Other 1. Needs-you rows have no pill; they are in All.
    assert!(!tree.contains("notif-segment-needs") && !tree.contains("\"Needs you\""), "{tree}");
    for (pill, count) in [("all", "4"), ("finished", "2"), ("other", "1")] {
        let block = &tree[tree.find(&format!("notif-segment-{pill}")).unwrap_or_else(|| panic!("{pill} segment missing: {tree}"))..];
        let counts: Vec<&str> = block.lines().skip(1).take(4).filter(|l| l.trim().starts_with("text ")).collect();
        assert!(counts.last().is_some_and(|l| l.trim() == format!("text \"{count}\"")), "{pill} should count {count}: {counts:?}");
    }
    assert!(tree.contains("box"), "another machine shows in the detail line: {tree}");
    // Unread rows read in the foreground color, read rows muted.
    let title_color = |title: &str| {
        let line = tree.lines().position(|l| l.trim() == format!("text \"{title}\"")).unwrap();
        tree.lines().nth(line - 1).unwrap().to_owned()
    };
    assert_ne!(title_color("Needs a decision"), title_color("Build done"), "unread and read titles differ");
    assert!(title_color("Needs a decision").contains("font_medium") || title_color("Needs a decision").contains(".text_color"), "{tree}");
}

/// The tab and the Unread switch are what the person left them at last time (shared()), and a stale tab is All.
#[gpui::test]
fn the_notifications_popup_opens_on_the_saved_tab_and_unread_switch(cx: &mut TestAppContext) {
    cx.update(ktrlr_shell::init);
    let staged = Staged::new();
    let rows = json!([
        notification_row(3, iso_ago(60), "finished", "Unread finish", Some("s-1"), None),
        { "id": 2, "machine": "local", "at": iso_ago(90), "kind": "agent", "level": "info", "event": "finished", "title": "Read finish", "body": "", "source": "pi", "read_at": "2026-01-01T00:00:00.000000000Z" },
        notification_row(1, iso_ago(120), "raised", "A note", None, None),
    ]);
    let open = |cx: &mut TestAppContext, seed: Value| {
        let mut values = fixture(true, json!({ "overlay": "o1" }), updates("current", "current"));
        values.insert("notificationRows".into(), rows.clone());
        values.insert("notifications".into(), json!({ "unread": 2, "changed": 1 }));
        values.insert("sharedSeed".into(), seed);
        describe_loaded(cx, &staged, "mods/notifications", values)
    };
    let saved = open(cx, json!({ "notifications.filter": "finished", "notifications.unreadOnly": true }));
    assert!(saved.contains("\"Unread finish\""), "{saved}");
    assert!(!saved.contains("\"Read finish\""), "Unread only came back on: {saved}");
    assert!(!saved.contains("\"A note\""), "the Finished tab came back: {saved}");
    let stale = open(cx, json!({ "notifications.filter": "needs" }));
    for title in ["Unread finish", "Read finish", "A note"] {
        assert!(stale.contains(&format!("\"{title}\"")), "a tab that is gone opens All: {title} missing: {stale}");
    }
}

fn notification_row(id: i64, at: String, event: &str, title: &str, session: Option<&str>, terminal: Option<&str>) -> Value {
    json!({
        "id": id, "machine": "local", "at": at, "kind": "agent",
        "level": if event == "needs_you" { "needs" } else { "info" }, "event": event,
        "title": title, "body": format!("{title} body"), "source": "pi",
        "session": session, "terminal": terminal, "read_at": null,
    })
}

fn describe_notification_rows(cx: &mut TestAppContext, rows: Value, unread: i64, terminals: Value) -> String {
    cx.update(ktrlr_shell::init);
    let staged = Staged::new();
    let mut values = fixture(true, json!({ "overlay": "o1" }), updates("current", "current"));
    values.insert("notificationRows".into(), rows);
    values.insert("notifications".into(), json!({ "unread": unread, "changed": 1 }));
    values.insert("terminals".into(), terminals);
    describe_loaded(cx, &staged, "mods/notifications", values)
}

/// Repeats of one event on one session fold into one entry that reads every member.
#[gpui::test]
fn the_notifications_popup_folds_repeats_of_one_event_on_one_session(cx: &mut TestAppContext) {
    let mut rows: Vec<Value> = (1..=5).map(|id| notification_row(id, iso_ago(10 + id * 30), "finished", "Manager finished", Some("s-1"), Some("t1"))).collect();
    rows.push(notification_row(6, iso_ago(400), "needs_you", "Manager needs you", Some("s-1"), Some("t1")));
    rows.push(notification_row(7, iso_ago(500), "finished", "Other finished", Some("s-2"), Some("t2")));
    let tree = describe_notification_rows(cx, json!(rows), 7, json!([]));
    assert_eq!(tree.matches("\"Manager finished\"").count(), 1, "one entry for five rows: {tree}");
    assert!(tree.contains("notif-1-2-3-4-5\""), "the entry carries every member id, so one click reads them all: {tree}");
    assert!(tree.contains("\"\u{d7}5\""), "the count chip: {tree}");
    assert!(tree.contains("\"Manager needs you\"") && tree.contains("\"Other finished\""), "another event or session stays apart: {tree}");
    assert!(!tree.contains("\u{d7}1\""), "{tree}");
}

/// Rows about nothing never fold, even with the same title and event.
#[gpui::test]
fn the_notifications_popup_keeps_rows_without_a_target_apart(cx: &mut TestAppContext) {
    let rows = json!([notification_row(2, iso_ago(60), "raised", "Deploy", None, None), notification_row(1, iso_ago(120), "raised", "Deploy", None, None),]);
    let tree = describe_notification_rows(cx, rows, 2, json!([]));
    assert_eq!(tree.matches("\"Deploy\"").count(), 2, "{tree}");
    assert!(!tree.contains("\u{d7}"), "{tree}");
}

/// The header says the unread count the bell badge shows, not the number of rows.
#[gpui::test]
fn the_notifications_header_shows_the_bell_unread_count(cx: &mut TestAppContext) {
    let rows: Vec<Value> = (1..=4).map(|id| notification_row(id, iso_ago(id * 60), "finished", "Done", Some(&format!("s-{id}")), None)).collect();
    let tree = describe_notification_rows(cx, json!(rows), 1, json!([]));
    assert!(tree.contains("\"1 unread\""), "{tree}");
    let none = describe_notification_rows(cx, json!(rows), 0, json!([]));
    assert!(!none.contains("unread\""), "nothing to say at 0: {none}");
}

/// A filter with nothing in it stays, faded and with no "0".
#[gpui::test]
fn the_notifications_popup_fades_an_empty_filter_without_a_zero(cx: &mut TestAppContext) {
    let rows = json!([notification_row(1, iso_ago(60), "finished", "Done", Some("s-1"), None)]);
    let tree = describe_notification_rows(cx, rows, 1, json!([]));
    assert!(!tree.contains("\"0\""), "{tree}");
    let pill = |key: &str| {
        let at = tree.find(&format!("notif-segment-{key}")).unwrap_or_else(|| panic!("{key} segment missing: {tree}"));
        tree[at..].lines().take(3).collect::<Vec<_>>().join("\n")
    };
    assert!(pill("other").contains("opacity"), "an empty pill fades: {}", pill("other"));
    assert!(!pill("finished").contains("opacity: 0.4") && !pill("finished").contains("opacity(0.4"), "{}", pill("finished"));
}

/// Mounts the staged folder's own main.js as the window's root.
fn mount_staged(cx: &mut TestAppContext, staged: &Staged) -> gpui::VisualTestContext {
    mount_staged_window(cx, staged).1
}

/// `mount_staged`, drawn once, with the script view it renders.
fn mount_script_view(cx: &mut TestAppContext, staged: &Staged) -> (gpui::VisualTestContext, gpui::Entity<ktrlr_shell::ScriptView>) {
    let (window, mut context) = mount_staged_window(cx, staged);
    context.update(|window, cx| window.draw(cx).clear(cx));
    let view = window.root(&mut context).unwrap().read_with(&context, |root, cx| root.0.read(cx).content().clone().downcast().unwrap());
    (context, view)
}

fn mount_staged_window(cx: &mut TestAppContext, staged: &Staged) -> (gpui::WindowHandle<RootedView>, gpui::VisualTestContext) {
    let runtime = ShellRuntime::new_isolated().unwrap();
    let window = cx.add_window(|window, cx| RootedView(runtime.try_load(&staged.0, window, cx).unwrap()));
    let context = gpui::VisualTestContext::from_window(window.into(), cx);
    (window, context)
}

/// Mounts `entry` under the staged mod folder with `values` behind the host module, sized to `window_size`.
/// The shell policy is process-wide, so the default stays set for the rest of the test.
fn mount_clickable(cx: &mut TestAppContext, staged: &Staged, entry: &str, values: BTreeMap<String, Value>, window_size: gpui::Size<gpui::Pixels>) -> (gpui::VisualTestContext, Rc<RefCell<Calls>>) {
    let calls = Rc::new(RefCell::new(Calls::default()));
    ktrlr_shell::policy::set_default(
        super::with_ui_module(Policy::new()).with_capabilities(Capabilities::new().storage(true).read_roots([staged.0.clone()])).with_host_module(module(values, calls.clone())).unwrap(),
    );
    let runtime = ShellRuntime::new_isolated().unwrap();
    let window = cx.add_window(|_, _| Empty);
    let mut visual = gpui::VisualTestContext::from_window(window.into(), cx);
    visual.update(|window, cx| {
        let root = runtime.try_load(staged.0.join(entry), window, cx).unwrap();
        window.replace_root(cx, |_, _| RootedView(root));
    });
    visual.simulate_resize(window_size);
    visual.run_until_parked();
    (visual, calls)
}

fn click(visual: &mut gpui::VisualTestContext, x: f32, y: f32) {
    use gpui::{Modifiers, MouseButton, point, px};

    let position = point(px(x), px(y));
    visual.simulate_mouse_move(position, None, Modifiers::default());
    visual.simulate_mouse_down(position, MouseButton::Left, Modifiers::default());
    visual.simulate_mouse_up(position, MouseButton::Left, Modifiers::default());
    visual.run_until_parked();
}

fn effects(calls: &Rc<RefCell<Calls>>, name: &str) -> Vec<Vec<Value>> {
    calls.borrow().effects.iter().filter(|(n, _)| n == name).map(|(_, a)| a.clone()).collect()
}

/// The x on an entry reads every member and stays put; the body goes to the agent, reads and closes.
#[gpui::test]
fn a_notification_entry_dismisses_with_its_x_and_opens_from_its_body(cx: &mut TestAppContext) {
    use gpui::{px, size};

    cx.update(ktrlr_shell::init);
    let staged = Staged::new();
    let rows: Vec<Value> = (1..=3).map(|id| notification_row(id, iso_ago(10 + id), "finished", "Manager finished", Some("s-1"), Some("t1"))).collect();
    let mut values = fixture(true, json!({ "overlay": "o1" }), updates("current", "current"));
    values.insert("notificationRows".into(), json!(rows));
    values.insert("notifications".into(), json!({ "unread": 3, "changed": 1 }));
    let (mut visual, calls) = mount_clickable(cx, &staged, "mods/notifications", values, size(px(360.), px(600.)));

    click(&mut visual, 341., 145.);
    assert_eq!(effects(&calls, "notification.read"), vec![vec![json!({"ids": [1, 2, 3]})]], "the x reads every member once");
    assert!(effects(&calls, "run").is_empty() && effects(&calls, "closeOverlay").is_empty(), "the x neither navigates nor closes: {:?}", calls.borrow().effects);

    calls.borrow_mut().effects.clear();
    click(&mut visual, 150., 145.);
    assert_eq!(effects(&calls, "run").len(), 1, "the body goes to the agent: {:?}", calls.borrow().effects);
    assert_eq!(effects(&calls, "notification.read"), vec![vec![json!({"ids": [1, 2, 3]})]]);
    assert_eq!(effects(&calls, "closeOverlay").len(), 1);
}

/// t-if5z1k3g: a toast's x only dismisses (reads its history row, no action); its body still goes to the agent.
#[gpui::test]
fn a_toast_dismisses_with_its_x_and_opens_from_its_body(cx: &mut TestAppContext) {
    use gpui::{px, size};

    cx.update(ktrlr_shell::init);
    let staged = Staged::new();
    let toast = json!({ "overlay": "o1", "title": "Manager finished", "body": "Sidebar pass", "level": "info",
        "action": { "name": "agent.focus", "args": { "terminal": "t1" } }, "read": { "ids": [7] } });
    let values = fixture(true, toast, updates("current", "current"));
    let (mut visual, calls) = mount_clickable(cx, &staged, "mods/toast", values, size(px(360.), px(80.)));

    click(&mut visual, 343., 17.);
    assert_eq!(effects(&calls, "notification.read"), vec![vec![json!({"ids": [7]})]], "the x reads the row: {:?}", calls.borrow().effects);
    assert!(effects(&calls, "run").is_empty(), "the x never goes to the agent: {:?}", calls.borrow().effects);
    assert_eq!(effects(&calls, "closeOverlay").len(), 1, "and closes the toast");

    calls.borrow_mut().effects.clear();
    click(&mut visual, 120., 17.);
    assert_eq!(effects(&calls, "run"), vec![vec![json!("agent.focus"), json!({ "terminal": "t1" })]], "the body goes to the agent: {:?}", calls.borrow().effects);
    assert_eq!(effects(&calls, "closeOverlay").len(), 1);
}

/// The Unread control is a switch like the settings frame's, not a text button.
#[gpui::test]
fn the_notifications_unread_control_is_a_switch(cx: &mut TestAppContext) {
    let mut read = notification_row(1, iso_ago(60), "finished", "Seen already", Some("s-1"), None);
    read["read_at"] = json!("2026-01-01T00:00:00.000000000Z");
    let fresh = notification_row(2, iso_ago(30), "finished", "Fresh one", Some("s-2"), None);
    let tree = describe_notification_rows(cx, json!([fresh, read]), 1, json!([]));
    assert!(tree.contains("notif-unread-only") && tree.contains("\"Unread\""), "a switch, not a text button: {tree}");
    assert!(!tree.contains("Unread only"), "{tree}");
}

/// A finished entry names the agent, not the agent's last terminal title that sits in the body.
#[gpui::test]
fn a_finished_notification_names_the_program_and_not_the_body(cx: &mut TestAppContext) {
    let program = json!({"key":"claude", "name":"Claude", "icon":"icons/claude.svg", "tint":true, "tile":null, "color":null, "shell":false, "agent":true});
    let rows =
        json!([notification_row(2, iso_ago(60), "finished", "Manager finished", Some("s-1"), Some("t1")), notification_row(1, iso_ago(120), "needs_you", "Approve Bash", Some("s-2"), Some("t2")),]);
    let terminals = json!([{"address":"t1","name":"x","program":program}]);
    let tree = describe_notification_rows(cx, rows, 2, terminals);
    assert!(tree.contains("\"Claude\""), "{tree}");
    assert!(tree.contains("icons/claude.svg"), "the program's icon: {tree}");
    assert!(!tree.contains("\"Manager finished body\""), "a finished row hides the body: {tree}");
    assert!(tree.contains("\"Approve Bash body\""), "a needs-you row shows what it waits on: {tree}");
}

/// Times read "now", minutes, "Yesterday" and a short date.
#[gpui::test]
fn the_notifications_popup_shows_relative_times(cx: &mut TestAppContext) {
    let rows = json!([
        notification_row(4, iso_ago(20), "raised", "A", None, None),
        notification_row(3, iso_ago(4 * 60 + 5), "raised", "B", None, None),
        notification_row(2, iso_ago(86_400), "raised", "C", None, None),
        notification_row(1, iso_ago(40 * 86_400), "raised", "D", None, None),
    ]);
    let tree = describe_notification_rows(cx, rows, 4, json!([]));
    assert!(tree.contains("\"now\"") && tree.contains("\"4m\""), "{tree}");
    let yesterday = tree.matches("\"Yesterday\"").count();
    assert_eq!(yesterday, 2, "the day divider and the row time: {tree}");
    assert!(
        tree.lines().any(|l| l.trim().starts_with("text \"") && ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"].iter().any(|m| l.contains(&format!("\"{m} ")))),
        "a short date: {tree}"
    );
}

/// The footer shows only at the 200 row limit.
#[gpui::test]
fn the_notifications_popup_has_no_footer_under_the_limit(cx: &mut TestAppContext) {
    let tree = describe_notification_rows(cx, json!([notification_row(1, iso_ago(60), "finished", "Done", None, None)]), 1, json!([]));
    assert!(!tree.contains("Showing"), "{tree}");
}

#[gpui::test]
fn the_notifications_popup_says_when_there_is_nothing(cx: &mut TestAppContext) {
    cx.update(ktrlr_shell::init);
    let staged = Staged::new();
    let values = fixture(true, json!({ "overlay": "o1" }), updates("current", "current"));
    let tree = describe_loaded(cx, &staged, "mods/notifications", values);
    assert!(tree.contains("No notifications yet"), "{tree}");
    assert!(tree.contains("Mark all read"), "the button stays, faded: {tree}");
}

/// The description after the mod's async loads finished.
fn describe_loaded(cx: &mut TestAppContext, staged: &Staged, entry: &str, values: BTreeMap<String, Value>) -> String {
    let calls = Rc::new(RefCell::new(Calls::default()));
    let policy = super::with_ui_module(Policy::new()).with_capabilities(Capabilities::new().storage(true).read_roots([staged.0.clone()])).with_host_module(module(values, calls)).unwrap();
    let runtime = ShellRuntime::new_isolated().unwrap();
    let root = staged.0.join(entry);
    let window = cx.add_window(|_, _| Empty);
    let mut session = window
        .update(cx, |_, window, cx| {
            let mut session = DescriptionSession::load(runtime, root, policy, window, cx).unwrap();
            session.describe(window, cx).unwrap();
            session
        })
        .unwrap();
    cx.run_until_parked();
    let tree = window.update(cx, |_, window, cx| session.describe(window, cx).unwrap()).unwrap();
    window.update(cx, |_, window, _| window.remove_window()).unwrap();
    cx.run_until_parked();
    tree
}

/// The view switcher's menu: each view (the tab's checked), then Save and Revert when the tab
/// differs from its view, and Save as.
#[gpui::test]
fn the_view_menu_lists_the_views_and_saves_an_edited_tab(cx: &mut TestAppContext) {
    cx.update(ktrlr_shell::init);
    let staged = Staged::new();
    for (edited, save) in [(true, true), (false, false)] {
        let mut values = fixture(true, json!({ "tab": "view", "target": { "id": "tasks-1" } }), updates("current", "current"));
        values.insert(
            "pages".into(),
            json!([{ "id": "tasks-1", "layout": "tasks", "title": "Backlog", "icon": "tasks", "active": true, "query": "tag:x", "view": { "id": "orch", "name": "Backlog", "edited": edited } }]),
        );
        values.insert("views".into(), json!({ "code": [], "tasks": [{ "id": "orch", "name": "Backlog", "query": "tag:orchestrator" }, { "id": "mine", "name": "Mine", "query": "is:assigned" }] }));
        let tree = describe_with_values(cx, &staged, "mods/menu", values, None).unwrap();
        for item in ["All tasks", "Backlog", "Mine", "Save as view…"] {
            assert!(tree.contains(&format!("\"{item}\"")), "{item} missing: {tree}");
        }
        assert_eq!(tree.contains("\"Save to Backlog\"") && tree.contains("\"Revert\""), save, "edited={edited}: {tree}");
        assert_eq!(tree.matches("check.svg").count(), 1, "the tab's view is checked: {tree}");
    }
}

/// hc-nkvw2nl6: a daemon session's or chat's menu has one Edit... for its name and
/// tags, in place of Rename and Tags...; a plain space only has a name to rename.
#[gpui::test]
fn a_daemon_sessions_menu_edits_name_and_tags_in_one_item(cx: &mut TestAppContext) {
    cx.update(ktrlr_shell::init);
    let staged = Staged::new();
    for (state, wanted, gone) in [(json!("active"), "Edit...", ["Rename", "Tags..."]), (serde_json::Value::Null, "Rename", ["Edit...", "Tags..."])] {
        let mut values = fixture(true, json!({"menu":"space","space":"s1","state":state}), updates("current", "current"));
        values.insert("checking".into(), json!(true));
        let tree = describe_with_values(cx, &staged, "mods/sidebar", values, None).unwrap();
        assert!(tree.contains(wanted), "{state}: {tree}");
        for item in gone {
            assert!(!tree.contains(&format!("\"{item}\"")), "{state}: {item} left: {tree}");
        }
    }
}

/// Hayden keeps herdr's Agents panel on the Code page: each agent with what it is doing.
#[gpui::test]
fn the_agents_list_shows_each_agent_and_its_status(cx: &mut TestAppContext) {
    cx.update(ktrlr_shell::init);
    let staged = Staged::new();
    let tree = describe_with_values(cx, &staged, "mods/sidebar", fixture(true, json!({"part":"agents"}), updates("current", "current")), None).unwrap();
    for expected in ["Build", "Remote task"] {
        assert!(tree.contains(expected), "{expected} missing: {tree}");
    }
}

/// Hayden: the Agents section in Code lists only what waits on him, and goes away when nothing does.
#[gpui::test]
fn needs_you_lists_blocked_and_unseen_done_agents_only(cx: &mut TestAppContext) {
    cx.update(ktrlr_shell::init);
    let staged = Staged::new();
    let program = json!({"key":"pi", "name":"Pi", "icon":null, "tint":true, "tile":"#334455", "color":"#aabbcc", "shell":false, "agent":true});
    let agent = |address: &str, status: &str, seq: u32| json!({"address":address,"pane":format!("p-{address}"),"space":"s1","space_name":"Local","tab":format!("tab-{address}"),"tab_index":1,"tab_name":format!("Task {address}"),"status":status,"app":"pi","program":program,"title":format!("Task {address}"),"seq":seq,"focused":false,"pinned":address == "t4"});
    let terminal = |address: &str, parent: Option<&str>, status: &str| json!({"address":address,"name":address,"title":address,"argv":["pi"],"parent":parent,"labels":{},"state":"live","status":status,"report":{"app":"pi"},"program":program,"cwd":"/fixture/project"});
    let run = |cx: &mut TestAppContext, agents: Vec<Value>, terminals: Vec<Value>| {
        let mut values = fixture(true, json!({"part":"agents","filter":"needs-you"}), updates("current", "current"));
        values.insert(
            "panes".into(),
            json!(agents.iter().map(|a| json!({"pane":a["pane"],"terminal":a["address"],"tab":a["tab"],"title":a["title"],"program":program,"focused":false,"zoomed":false})).collect::<Vec<_>>()),
        );
        values.insert("spaces".into(), json!([{"id":"s1","index":1,"name":"Local","folder":"/fixture/project","machine":null,"branch":null,"active":true,"status":"working","tabs":agents.iter().map(|a| json!({"id":a["tab"],"index":1,"name":a["tab_name"],"named":true,"active":false,"status":a["status"],"panes":1,"zoomed":false})).collect::<Vec<_>>()}]));
        values.insert("agents".into(), json!(agents));
        values.insert("terminals".into(), json!(terminals));
        describe_with_effects(cx, &staged, "mods/sidebar", values, None).unwrap()
    };
    let last = |effects: &[(String, Vec<Value>)], name: &str| effects.iter().rev().find(|(n, _)| n == name).map(|(_, args)| args.clone());

    // t5 is working but has a helper that is blocked: the family's state is blocked, so it lists.
    let agents = vec![agent("t1", "blocked", 1), agent("t2", "done", 2), agent("t3", "working", 3), agent("t4", "idle", 4), agent("t5", "working", 5)];
    let terminals = vec![
        terminal("t1", None, "blocked"),
        terminal("t2", None, "done"),
        terminal("t3", None, "working"),
        terminal("t4", None, "idle"),
        terminal("t5", None, "working"),
        terminal("t6", Some("t5"), "blocked"),
    ];
    let (tree, effects) = run(cx, agents, terminals);
    for shown in ["Task t1", "Task t2", "Task t5"] {
        assert!(tree.contains(shown), "{shown} missing: {tree}");
    }
    for hidden in ["Task t3", "Task t4", "Pinned"] {
        assert!(!tree.contains(hidden), "{hidden} listed: {tree}");
    }
    assert_eq!(last(&effects, "setSectionEmpty"), Some(vec![json!(false)]));
    let order = last(&effects, "setAgentOrder").unwrap();
    for address in ["t1", "t2", "t3", "t4", "t5"] {
        assert!(order[0].as_array().unwrap().contains(&json!(address)), "{address} left out of the order: {order:?}");
    }

    let (tree, effects) = run(cx, vec![agent("t3", "working", 3), agent("t4", "idle", 4)], vec![terminal("t3", None, "working"), terminal("t4", None, "idle")]);
    assert!(!tree.contains("Task t3") && !tree.contains("Agents show up here"), "{tree}");
    assert_eq!(last(&effects, "setSectionEmpty"), Some(vec![json!(true)]));
    assert_eq!(last(&effects, "setAgentOrder").unwrap()[0].as_array().unwrap().len(), 2, "navigation still covers every agent");
}

/// A mod's localStorage write lands on the executor; one that lands after the
/// staged folder's drop recreates it, and the folder outlives the test.
#[gpui::test]
fn a_described_mod_leaves_no_folder_behind(cx: &mut TestAppContext) {
    cx.update(ktrlr_shell::init);
    let staged = Staged::new();
    let path = staged.0.clone();
    describe(cx, &staged, "mods/sidebar", true, json!({"part":"agents"}), updates("current", "current"), None).unwrap();
    drop(staged);
    cx.run_until_parked();
    assert!(!path.exists(), "left behind: {:?}", std::fs::read_dir(&path).map(|d| d.flatten().map(|e| e.file_name()).collect::<Vec<_>>()));
}

/// hc-e0jy8fg4: plain terminal tabs no longer all read "shell": a tab nobody named goes by its
/// terminal's sidebar name (`display`), and a rename still wins.
#[gpui::test]
fn session_tabs_name_unnamed_terminal_tabs_like_the_sidebar(cx: &mut TestAppContext) {
    cx.update(ktrlr_shell::init);
    let staged = Staged::new();
    let tab = |id: &str, name: &str, named: bool, label: &str| json!({"id":id,"index":1,"name":name,"label":label,"named":named,"active":id == "tab1","status":null,"panes":1,"zoomed":false,"settled":false,"settled_at":null,"unseen":false,"changed_at":null,"working_since":null});
    let shell = json!({"key":"zsh","name":"zsh","icon":null,"tint":false,"shell":true,"agent":false});
    let pane =
        |id: &str, tab: &str, display: &str| json!({"pane":id,"terminal":format!("t-{id}"),"tab":tab,"title":"zsh","name":null,"display":display,"program":shell,"focused":false,"zoomed":false});
    let mut values = fixture(true, props(), updates("current", "current"));
    values.insert("spaces".into(), json!([{"id":"terminals","index":1,"name":"~","folder":"","machine":null,"plain":true,"branch":null,"active":true,"status":null,"tabs":[tab("tab1", "shell", false, "api"), tab("tab2", "shell", false, "~"), tab("tab3", "logs", true, "logs")]}]));
    values.insert("panes".into(), json!([pane("p1", "tab1", "api"), pane("p2", "tab2", "~"), pane("p3", "tab3", "web")]));
    let tree = describe_with_values(cx, &staged, "mods/session-tabs", values, None).unwrap();
    for want in ["\"api\"", "\"~\"", "\"logs\""] {
        assert!(tree.contains(want), "{want} missing: {tree}");
    }
    assert!(!tree.contains("\"shell\"") && !tree.contains("\"web\""), "{tree}");
}

#[gpui::test]
fn session_tabs_show_a_dot_only_for_an_unseen_tab_without_a_status(cx: &mut TestAppContext) {
    cx.update(ktrlr_shell::init);
    let staged = Staged::new();
    let tabs = |unseen: bool, status: Value| json!([{"id":"tab1","index":1,"name":"Docs","label":"Docs","named":true,"active":true,"status":status,"panes":1,"zoomed":false,"settled":false,"settled_at":null,"unseen":unseen,"changed_at":null,"working_since":null}]);
    let render = |cx: &mut TestAppContext, unseen: bool, status: Value| {
        let mut values = fixture(true, props(), updates("current", "current"));
        values.insert("spaces".into(), json!([{"id":"s1","index":1,"name":"Local","folder":"/fixture/project","machine":null,"branch":null,"active":true,"status":null,"tabs":tabs(unseen, status)}]));
        values.insert("panes".into(), json!([]));
        describe_with_values(cx, &staged, "mods/session-tabs", values, None).unwrap()
    };
    let seen = render(cx, false, Value::Null);
    let unseen = render(cx, true, Value::Null);
    assert_ne!(seen, unseen, "an unseen tab draws a dot: {unseen}");
    assert_eq!(render(cx, true, json!("done")), render(cx, false, json!("done")), "a status dot takes the dot's place");
}

#[gpui::test]
fn ktrlr_tabs_keep_window_controls_and_the_active_tab_in_narrow_windows(cx: &mut TestAppContext) {
    cx.update(ktrlr_shell::init);
    let staged = Staged::new();
    for platform in ["linux", "windows"] {
        for (width, sidebar, panels) in [(660, 268, true), (530, 268, false), (420, 268, false), (420, 44, true)] {
            let mut values = fixture(true, props(), updates("current", "current"));
            values.insert("checking".into(), json!(true));
            values.insert("window".into(), json!({"platform":platform,"buttons":true,"maximized":true}));
            values.get_mut("settings").unwrap()["zoom"] = json!(1.6);
            values.get_mut("layout").unwrap()["children"][0]["size"]["px"] = json!(sidebar);
            let setup = format!("this.rowWidth = {} * 1.6;", width - sidebar);
            let tree = describe_with_values(cx, &staged, "mods/sheet-tabs", values, Some(&setup)).unwrap();
            for visible in ["tab-tab1", "tab-new", "win-min.svg", "win-restore.svg", "win-close.svg"] {
                assert!(tree.contains(visible), "{platform}, {width}, {sidebar}: {tree}");
            }
            assert_eq!(tree.contains("mods/files/file.svg"), panels, "{tree}");
            assert_eq!(tree.contains("mods/changes/changes.svg"), panels, "{tree}");
            assert!(!tree.contains("open-diff"), "{tree}");
        }
    }
}

/// No tab row has a Diff button (Hayden, t-eygv6tnh): the session status bar under the panes opens the diff.
/// t-ybmusves: the color alone does not tell "needs you" from "done", so the mark differs in shape too.
#[gpui::test]
fn a_tab_that_needs_you_shows_an_exclamation_mark_and_a_done_one_a_dot(cx: &mut TestAppContext) {
    cx.update(ktrlr_shell::init);
    let staged = Staged::new();
    for module in ["mods/session-tabs", "mods/sheet-tabs"] {
        let mut render = |status: &str| {
            let mut values = fixture(true, props(), updates("current", "current"));
            let tab = json!({"id":"tab1","index":1,"name":"Docs","label":"Docs","named":true,"active":true,"status":status,"panes":1,"zoomed":false,"settled":false,"settled_at":null,"unseen":false,"changed_at":null,"working_since":null});
            values.insert("spaces".into(), json!([{"id":"s1","index":1,"name":"Local","folder":"/fixture/project","machine":null,"branch":null,"active":true,"status":status,"tabs":[tab]}]));
            values.insert("panes".into(), json!([]));
            describe_with_values(cx, &staged, module, values, None).unwrap()
        };
        assert!(render("blocked").contains("\"!\""), "{module}");
        assert!(!render("done").contains("\"!\""), "{module}");
    }
}

#[gpui::test]
fn tab_rows_leave_the_diff_to_the_status_bar(cx: &mut TestAppContext) {
    cx.update(ktrlr_shell::init);
    let staged = Staged::new();
    for module in ["mods/session-tabs", "mods/sheet-tabs"] {
        let mut values = fixture(true, props(), updates("current", "current"));
        values.insert("spaces".into(), json!([{"id":"s-1","index":1,"name":"api","folder":"/code/api","machine":null,"plain":false,"branch":"main","active":true,"status":null,"tabs":[]}]));
        let tree = describe_with_values(cx, &staged, module, values, None).unwrap();
        assert!(!tree.contains("open-diff") && !tree.contains("diff.svg"), "{module}: {tree}");
    }
}

/// t-fzvr95ws: a tab bar's + makes the kind of tab its space is for: the space's `new` (a workflow's space makes a
/// workflow), a terminal among plain terminals, the new-tab menu in a session. Both tab bars agree.
#[gpui::test]
fn tab_bar_plus_names_the_kind_its_space_makes(cx: &mut TestAppContext) {
    cx.update(ktrlr_shell::init);
    let staged = Staged::new();
    let space = |id: &str, plain: bool, session: bool, new: Value| json!({"id":id,"index":1,"name":"x","folder":"","machine":null,"plain":plain,"session":session,"branch":null,"active":true,"status":null,"tabs":[],"new":new});
    let workflow = json!({"kind":"workflow","title":"Workflow","icon":"flow","command":"workflow.new"});
    let cases =
        [(space("workflow:local/w1", true, false, workflow), "New workflow"), (space("terminals", true, false, Value::Null), "New terminal"), (space("s-1", false, true, Value::Null), "New tab")];
    for module in ["mods/session-tabs", "mods/sheet-tabs"] {
        for (space, tip) in &cases {
            let mut values = fixture(true, props(), updates("current", "current"));
            values.insert("spaces".into(), json!([space]));
            values.insert("panes".into(), json!([]));
            let tree = describe_with_values(cx, &staged, module, values, None).unwrap();
            assert!(tree.contains(&format!("{tip:?}")), "{module}, {}: wants {tip:?}: {tree}", space["id"]);
        }
    }
}

#[gpui::test]
fn ktrlr_tabs_clear_the_native_traffic_lights_on_a_rail(cx: &mut TestAppContext) {
    cx.update(ktrlr_shell::init);
    let staged = Staged::new();
    for (fullscreen, sidebar, inset) in [(false, 44, 32), (false, 268, 11), (true, 44, 11)] {
        let mut values = fixture(true, props(), updates("current", "current"));
        values.insert("checking".into(), json!(true));
        values.insert("window".into(), json!({"platform":"macos","titlebar":"none","fullscreen":fullscreen,"buttons":false}));
        values.get_mut("layout").unwrap()["children"][0]["size"]["px"] = json!(sidebar);
        let tree = describe_with_values(cx, &staged, "mods/sheet-tabs", values, None).unwrap();
        assert!(tree.lines().next().unwrap().contains(&format!(".pl[Number({inset}.0)]")), "{tree}");
        assert!(!tree.contains("icons/ui/win-"), "{tree}");
    }
}

#[gpui::test]
fn font_pickers_contain_scroll_on_the_wrapper(cx: &mut TestAppContext) {
    cx.update(ktrlr_shell::init);
    let staged = Staged::new();
    for which in ["font", "ui_font"] {
        let mut p = props();
        p["section"] = json!("look");
        let tree = describe(cx, &staged, "frame/settings", true, p, updates("current", "current"), Some(&format!("this.picking = '{which}';"))).unwrap();
        let scroll = tree.lines().find(|line| line.contains(&format!("st-fl-{which}"))).unwrap();
        assert!(scroll.contains("overflow_y_scrollbar"), "{tree}");
        assert!(!scroll.contains("on_scroll_wheel"), "the native scroller must receive the event: {tree}");
        assert_eq!(tree.matches("on_scroll_wheel").count(), 1, "the wrapper must stop scroll chaining: {tree}");
    }
}

struct RootedView(gpui::Entity<ktrlr_shell::ShellRoot>);
impl gpui::Render for RootedView {
    fn render(&mut self, _: &mut gpui::Window, _: &mut gpui::Context<Self>) -> impl gpui::IntoElement {
        self.0.clone()
    }
}

#[gpui::test]
fn a_mod_hears_a_pinch_only_over_its_element(cx: &mut TestAppContext) {
    use gpui::{Modifiers, PinchEvent, TouchPhase, point, px};

    cx.update(ktrlr_shell::init);
    let staged = Staged::new();
    std::fs::write(
        staged.0.join("main.js"),
        r#"
import { View, div } from "gpui-kit";
import { v_flex } from "gpui-base";
export default class Demo extends View {
  init() { this.log = []; }
  render() {
    return v_flex().w(300).h(200)
      .child(div().w(100).h(50).on_pinch((event, cx) => {
        this.log.push(`${event.delta}:${event.touch_phase}:${event.local_position.x}:${event.modifiers.platform}`);
        cx.notify();
      }))
      .child(div().child(`log=${this.log.join(" ")}`));
  }
}
"#,
    )
    .unwrap();
    let (mut context, view) = mount_script_view(cx, &staged);

    let pinch = |x: f32, delta: f32, phase: TouchPhase, platform: bool| PinchEvent { position: point(px(x), px(20.)), delta, modifiers: Modifiers { platform, ..Modifiers::default() }, phase };
    // A hitbox counts as hovered only once the last input is the pointer.
    context.simulate_mouse_move(point(px(20.), px(20.)), None, Modifiers::default());
    context.simulate_event(pinch(20., 0.5, TouchPhase::Moved, true));
    // Outside the element: GPUI only calls the listener on its hitbox.
    context.simulate_event(pinch(250., 0.25, TouchPhase::Moved, false));
    context.simulate_event(pinch(30., -0.25, TouchPhase::Ended, false));
    context.run_until_parked();
    context.update(|window, cx| window.draw(cx).clear(cx));

    let tree = context.update(|_, cx| view.read(cx).snapshot().map(ktrlr_shell::RenderSnapshot::debug_tree).unwrap_or_default());
    assert!(tree.contains("log=0.5:moved:20:true -0.25:ended:30:false"), "{tree}");
}

#[gpui::test]
fn a_mod_hears_mouse_back_and_forward_buttons(cx: &mut TestAppContext) {
    use gpui::{Modifiers, MouseButton, NavigationDirection, point, px};

    cx.update(ktrlr_shell::init);
    let staged = Staged::new();
    std::fs::write(
        staged.0.join("main.js"),
        r#"
import { View, div } from "gpui-kit";
import { v_flex, h_flex, Popover } from "gpui-base";
export default class Demo extends View {
  init() { this.log = []; }
  render() {
    return v_flex().w(300).h(200)
      .child(
        h_flex()
          .child(
            div().id("target").w(100).h(50)
              .on_mouse_down("back", (event, cx) => {
                this.log.push(`down:${event.button}`);
                cx.notify();
              })
              .on_mouse_up("back", (event, cx) => {
                this.log.push(`up:${event.button}`);
                cx.notify();
              })
              .on_mouse_down("forward", (event, cx) => {
                this.log.push(`down:${event.button}`);
                cx.notify();
              })
              .on_mouse_up("forward", (event, cx) => {
                this.log.push(`up:${event.button}`);
                cx.notify();
              })
              .on_mouse_down_out((event, cx) => {
                this.log.push(`out:${event.button}`);
                cx.notify();
              }),
          )
          .child(
            Popover.new("nav-pop")
              .mouse_button("back")
              .on_open_change((open, cx) => {
                this.log.push(`pop:${open}`);
                cx.notify();
              })
              .trigger(div().id("pop-trigger").w(100).h(50).child("trigger"))
              .content(div().child("pop-opened")),
          ),
      )
      .child(div().child(`log=${this.log.join(" ")}`));
  }
}
"#,
    )
    .unwrap();
    let (mut context, view) = mount_script_view(cx, &staged);

    let inside = point(px(20.), px(20.));
    let pop_trigger = point(px(140.), px(20.));
    let outside = point(px(260.), px(20.));
    let back = MouseButton::Navigate(NavigationDirection::Back);
    let forward = MouseButton::Navigate(NavigationDirection::Forward);

    context.simulate_mouse_move(inside, None, Modifiers::default());
    context.simulate_mouse_down(inside, MouseButton::Left, Modifiers::default());
    context.simulate_mouse_up(inside, MouseButton::Left, Modifiers::default());
    context.simulate_mouse_down(inside, back, Modifiers::default());
    context.simulate_mouse_up(inside, back, Modifiers::default());
    context.simulate_mouse_down(inside, forward, Modifiers::default());
    context.simulate_mouse_up(inside, forward, Modifiers::default());
    context.simulate_mouse_down(outside, back, Modifiers::default());
    context.simulate_mouse_up(outside, back, Modifiers::default());
    context.simulate_mouse_down(outside, forward, Modifiers::default());
    context.simulate_mouse_up(outside, forward, Modifiers::default());
    // Left press on a back-button popover trigger must not open it; back press opens it.
    context.simulate_mouse_down(pop_trigger, MouseButton::Left, Modifiers::default());
    context.simulate_mouse_up(pop_trigger, MouseButton::Left, Modifiers::default());
    context.simulate_mouse_down(pop_trigger, back, Modifiers::default());
    context.simulate_mouse_up(pop_trigger, back, Modifiers::default());
    context.run_until_parked();
    context.update(|window, cx| window.draw(cx).clear(cx));

    let tree = context.update(|_, cx| view.read(cx).snapshot().map(ktrlr_shell::RenderSnapshot::debug_tree).unwrap_or_default());
    assert!(
        tree.contains("log=down:back up:back down:forward up:forward out:back out:forward out:left out:back pop:true"),
        "expected back/forward handlers, on_mouse_down_out buttons, and back-button popover: {tree}"
    );
}

#[gpui::test]
fn a_mod_reads_a_text_view_selection_once_it_settles(cx: &mut TestAppContext) {
    use gpui::{Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, VisualTestContext, point, px};

    cx.update(ktrlr_shell::init);
    let staged = Staged::new();
    std::fs::write(
        staged.0.join("main.js"),
        r#"
import { View, div } from "gpui-kit";
import { TextView, v_flex } from "gpui-base";
export default class Demo extends View {
  init() { this.log = []; this.word = "**wörld**"; }
  render() {
    const view = (id, text) => div().h(40).child(TextView.markdown(id, text).selectable(true)
      .on_selection_change((s, cx) => {
        this.log.push(s ? `${s.text}:${text.slice(s.range.start, s.range.end)}:${s.position ? "at" : "-"}` : "null");
        if (s && id === "word") this.word = "replacement";
        cx.notify();
      }));
    return v_flex().w(300).h(200)
      .child(view("drag", "😀 héllo **wörld**"))
      .child(view("word", this.word))
      .child(div().child(`log=${this.log.join(" ")}`));
  }
}
"#,
    )
    .unwrap();
    let (mut context, view) = mount_script_view(cx, &staged);
    let settle = |context: &mut VisualTestContext| {
        context.run_until_parked();
        context.update(|window, cx| window.draw(cx).clear(cx));
        context.run_until_parked();
    };
    let press = |context: &mut VisualTestContext, x: f32, y: f32, click_count: usize| {
        let position = point(px(x), px(y));
        let modifiers = Modifiers::default();
        context.simulate_event(MouseDownEvent { button: MouseButton::Left, position, modifiers, click_count, first_mouse: false });
        context.simulate_event(MouseUpEvent { button: MouseButton::Left, position, modifiers, click_count });
        settle(context);
    };

    let snapshot = |context: &VisualTestContext| view.read_with(context, |view, _| view.snapshot().map(ktrlr_shell::RenderSnapshot::debug_tree).unwrap_or_default());

    // A drag reports on release, with offsets into the Markdown it came from.
    context.simulate_mouse_down(point(px(1.), px(8.)), MouseButton::Left, Modifiers::default());
    context.simulate_mouse_move(point(px(290.), px(8.)), MouseButton::Left, Modifiers::default());
    settle(&mut context);
    let tree = snapshot(&context);
    assert!(tree.contains("log=\""), "{tree}");
    context.simulate_mouse_up(point(px(290.), px(8.)), MouseButton::Left, Modifiers::default());
    settle(&mut context);
    let (copy, select_all) = if cfg!(target_os = "macos") { ("cmd-c", "cmd-a") } else { ("ctrl-c", "ctrl-a") };
    let copied_text = |context: &mut VisualTestContext| {
        context.simulate_keystrokes(copy);
        context.update(|_, cx| cx.read_from_clipboard().unwrap().text().unwrap())
    };
    assert_eq!(copied_text(&mut context), "😀 héllo wörld");
    context.simulate_keystrokes(select_all);
    settle(&mut context);
    assert_eq!(copied_text(&mut context), "😀 héllo wörld");
    // Clicking away clears the selection once.
    press(&mut context, 250., 150., 1);
    press(&mut context, 250., 150., 1);
    // The double-click reports a word. The handler replaces that TextView's
    // source, which also clears its selection without a pointer event.
    press(&mut context, 5., 48., 2);
    settle(&mut context);
    let tree = snapshot(&context);
    // The source range ends at the last selected character, before the `**`.
    assert!(tree.contains("log=😀 héllo wörld:😀 héllo **wörld:at 😀 héllo wörld:😀 héllo **wörld**:- null wörld:wörld:at null\""), "{tree}");
}

#[gpui::test]
fn a_mod_can_show_literal_html_in_a_markdown_text_view(cx: &mut TestAppContext) {
    use gpui::{Modifiers, MouseButton, VisualTestContext, point, px};
    use gpui_base::TextSelection;

    cx.update(ktrlr_shell::init);
    let staged = Staged::new();
    std::fs::write(
        staged.0.join("main.js"),
        r#"
import { View, div } from "gpui-kit";
import { TextView, v_flex } from "gpui-base";
export default class Demo extends View {
  init() { this.mode = 0; }
  render() {
    const source = 'hello <b>bold</b> <span title="*a* &amp;">text</span>\n\n<div>\n*b* &amp;\n</div>';
    const text = TextView.markdown("text", source).selectable(true);
    if (this.mode !== 2) text.raw_html(this.mode === 1);
    return v_flex().w(600)
      .child(div().h(40).child("Next").on_click((_, cx) => {
        this.mode = (this.mode + 1) % 3;
        cx.notify();
      }))
      .child(text);
  }
}
"#,
    )
    .unwrap();
    let mut context = mount_staged(cx, &staged);
    let click = |context: &mut VisualTestContext, y| {
        let position = point(px(8.), px(y));
        context.simulate_mouse_down(position, MouseButton::Left, Modifiers::default());
        context.simulate_mouse_up(position, MouseButton::Left, Modifiers::default());
    };
    let select_all = if cfg!(target_os = "macos") { "cmd-a" } else { "ctrl-a" };

    for literal in [true, false, false, true] {
        context.run_until_parked();
        context.update(|window, cx| window.draw(cx).clear(cx));
        click(&mut context, 48.);
        context.simulate_keystrokes(select_all);
        let text = context.update(|window, cx| TextSelection::selected_text(window, cx));
        if literal {
            assert!(text.contains(r#"hello <b>bold</b> <span title="*a* &amp;">text</span>"#), "{text:?}");
            assert!(text.contains("<div>\n*b* &amp;\n</div>"), "{text:?}");
        } else {
            assert!(text.contains("hello bold text"), "{text:?}");
            assert!(!text.contains("<div>"), "{text:?}");
        }
        click(&mut context, 20.);
    }
}

#[gpui::test]
fn a_mod_highlights_a_markdown_source_range(cx: &mut TestAppContext) {
    use gpui::{Modifiers, MouseButton, VisualTestContext, point, px};

    cx.update(ktrlr_shell::init);
    let staged = Staged::new();
    std::fs::write(
        staged.0.join("main.js"),
        r##"
import { View, div } from "gpui-kit";
import { TextView, v_flex } from "gpui-base";
export default class Demo extends View {
  init() { this.step = 0; }
  render() {
    const match = "**café**";
    const source = `${this.step ? "😀 prefix" : "😀"} ${match} tail`;
    const start = source.indexOf(match);
    const text = TextView.markdown("text", source);
    if (this.step < 2) text.highlight_range(start, start + match.length, "#be3784");
    return v_flex().w(400)
      .child(div().h(40).child(text))
      .child(div().h(40).child("Next").on_click((_, cx) => {
        this.step++;
        cx.notify();
      }));
  }
}
"##,
    )
    .unwrap();
    let mut context = mount_staged(cx, &staged);
    let painted = |context: &mut VisualTestContext| {
        context.run_until_parked();
        context.update(|window, cx| {
            window.draw(cx).clear(cx);
            let color: gpui::Background = gpui::rgb(0xbe3784).into();
            window.painted_quads().into_iter().filter_map(|quad| (quad.background == color).then_some(quad.bounds)).collect::<Vec<_>>()
        })
    };
    let next = |context: &mut VisualTestContext| {
        let pos = point(px(8.), px(55.));
        context.simulate_mouse_down(pos, MouseButton::Left, Modifiers::default());
        context.simulate_mouse_up(pos, MouseButton::Left, Modifiers::default());
    };

    let initial = painted(&mut context);
    let [initial] = initial.as_slice() else {
        panic!("expected a highlight for café: {initial:?}");
    };
    next(&mut context);
    let moved = painted(&mut context);
    let [moved] = moved.as_slice() else {
        panic!("expected the highlight to move with café: {moved:?}");
    };
    assert!(moved.left() > initial.left());
    let width_delta = (moved.size.width - initial.size.width).as_f32().abs();
    assert!(width_delta <= 1.0, "highlight width changed: {initial:?} → {moved:?}");
    next(&mut context);
    assert!(painted(&mut context).is_empty());
}

#[gpui::test]
fn theme_tiles_show_the_full_name_on_hover(cx: &mut TestAppContext) {
    cx.update(ktrlr_shell::init);
    let staged = Staged::new();
    let long = "catppuccin-macchiato";
    let mut p = props();
    p["section"] = json!("look");
    let mut values = fixture(true, p, updates("current", "current"));
    let theme = values["theme"].clone();
    values.insert("themes".into(), json!([{ "name": long, "light": false, "colors": theme }]));
    let mut settings = values["settings"].clone();
    settings["theme_dark"] = json!(long);
    values.insert("settings".into(), settings);
    let tree = describe_with_values(cx, &staged, "frame/settings", values, None).unwrap();
    let tile = tree.lines().find(|l| l.contains(&format!("st-t-{long}"))).unwrap();
    assert!(tile.contains(":tooltip[Str(\"Catppuccin Macchiato\")]"), "the tooltip should show the full title-cased theme name: {tile}");
    // t-3qf4x307: the label wraps to a second line instead of cutting the name.
    let lines: Vec<&str> = tree.lines().collect();
    let text = lines.iter().position(|l| l.contains("text \"Catppuccin Macchiato\"")).unwrap_or_else(|| panic!("no label text: {tree}"));
    let label = lines[text - 1];
    assert!(label.contains("whitespace_normal") && !label.contains("truncate"), "the tile's name should wrap, not be cut: {label}");
}

#[gpui::test]
fn the_session_status_bar_shows_hives_chips_for_a_code_session_only(cx: &mut TestAppContext) {
    cx.update(ktrlr_shell::init);
    let staged = Staged::new();
    let pr = json!({"number": 42, "url": "https://github.com/o/r/pull/42", "state": "open", "draft": true, "checks": "failing", "title": "Fix it", "additions": 5, "deletions": 1});
    let git = json!({"dirty": 3, "ahead": 2, "behind": null, "additions": 12, "deletions": 4, "next": "commit"});
    let mut bar = |space: Value, options: Value| {
        let mut values = fixture(true, props(), updates("current", "current"));
        let shown = &mut values.get_mut("spaces").unwrap()[0];
        for (key, value) in space.as_object().unwrap() {
            shown[key] = value.clone();
        }
        values.insert("layoutOptions".into(), options);
        describe_with_effects(cx, &staged, "mods/session-status", values, None).unwrap()
    };
    let empty = |effects: &[(String, Vec<Value>)]| effects.iter().rev().find(|(name, _)| name == "setSectionEmpty").map(|(_, args)| args[0].clone());
    let session = json!({"session": true, "branch": "feat/x", "repo": "o/r", "machine": "lab", "git": git, "pr": pr, "tags": ["bug", "ui"]});

    let (tree, effects) = bar(session.clone(), json!({}));
    assert_eq!(empty(&effects), Some(json!(false)));
    for (part, why) in [
        ("feat/x", "the branch"),
        ("+12", "lines added"),
        ("−4", "lines removed"),
        ("status-branch-step", "the due step"),
        ("git-commit.svg", "uncommitted is the due step"),
        ("3 uncommitted files", "its tooltip"),
        ("#42", "the pull request"),
        ("git-pull-request-draft.svg", "a draft's icon"),
        ("x.svg", "failing checks"),
        ("Draft · Checks fail", "its tooltip"),
        ("status-copy", "copy link"),
        ("bug, ui", "the tags"),
        ("status-host", "the machine badge"),
        ("lab", "the machine"),
    ] {
        assert!(tree.contains(part), "{why} ({part}): {tree}");
    }
    assert!(!tree.contains("●"), "no round marker: {tree}");
    assert!(tree.contains("status-git") && tree.contains("Click to open the diff"), "the diff is one target that opens the diff: {tree}");
    assert!(!tree.contains("status-dirty") && !tree.contains("status-unpushed"), "no separate git marks beside the step: {tree}");

    let mut clean = session.clone();
    clean["git"] = json!({"dirty": 0, "ahead": 0, "behind": 0, "additions": 0, "deletions": 0});
    clean["pr"] = Value::Null;
    clean["machine"] = Value::Null;
    let (tree, _) = bar(clean, json!({}));
    assert!(
        tree.contains("feat/x") && !tree.contains("status-diff") && !tree.contains("status-branch-step") && !tree.contains("status-pr") && !tree.contains("status-host"),
        "a clean local branch with no pull request: {tree}"
    );

    for (space, options, why) in [(json!({"session": false, "git": null, "pr": null, "branch": "main"}), json!({}), "a plain space"), (session, json!({"status_bar": false}), "the option off")] {
        let (_, effects) = bar(space, options);
        assert_eq!(empty(&effects), Some(json!(true)), "{why} hides the block");
    }
}

#[gpui::test]
fn check_materializes_retained_elements_in_a_rendered_view(cx: &mut TestAppContext) {
    cx.update(ktrlr_shell::init);
    let staged = Staged::new();
    for body in [
        "v_flex().h(400).child(v_virtual_list('rows', 0, 28, (i) => 'a', () => { throw new Error('deferred rows ran'); }))",
        "v_flex().h(400).child(v_virtual_list('rows', 1, 28, (i) => 'a', () => { throw new Error('deferred rows ran'); }))",
        "div().w(100).h(50).left(10).transition('left', 200)",
        "div().w(100).h(50).transition('width', 200)",
        "div().w(100).h(50).left(10).spring('left')",
        "div().opacity(0.5).transition('opacity', 200)",
    ] {
        std::fs::write(
            staged.0.join("main.js"),
            format!("import {{ View, div }} from 'gpui-kit'; import {{ v_flex, v_virtual_list }} from 'gpui-base'; export default class Demo extends View {{ render() {{ return {body}; }} }}"),
        )
        .unwrap();
        let runtime = ShellRuntime::new_isolated().unwrap();
        let window = cx.add_window(|_, _| Empty);
        let description = window.update(cx, |_, window, cx| runtime.check(&staged.0, window, cx)).unwrap().unwrap();
        assert!(!description.is_empty(), "{body}");
        gpui::AnyWindowHandle::from(window).update(cx, |_, window, _| window.remove_window()).unwrap();
    }
}

#[gpui::test]
fn long_space_names_use_the_sidebar_width(cx: &mut TestAppContext) {
    cx.update(ktrlr_shell::init);
    let staged = Staged::new();
    let name = "quarterly infrastructure cost review";
    let mut values = fixture(true, json!({"part":"spaces"}), updates("current", "current"));
    let spaces = values.get_mut("spaces").unwrap().as_array_mut().unwrap();
    spaces[0]["name"] = json!(name);
    // A worktree of the first space's repo, drawn nested under it.
    spaces.insert(1, json!({"id":"s3","index":2,"name":"portal rewrite","folder":"/fixture/portal","machine":null,"branch":null,"active":false,"status":"idle","tabs":[]}));
    // The remote space is on main in a repo named after it: its tail has nothing to show.
    let git = "this.spaces.git[JSON.stringify([null, '/fixture/project'])] = { name: 'ktrlr', branch: 'feature/rate-limiting', ahead: 0, behind: 0, repo: JSON.stringify([null, '/fixture/project/.git']), linked: false };
        this.spaces.git[JSON.stringify([null, '/fixture/portal'])] = { name: 'ktrlr', branch: 'portal-rewrite', ahead: 0, behind: 0, repo: JSON.stringify([null, '/fixture/project/.git']), linked: true };
        this.spaces.git[JSON.stringify(['remote', '/remote/project'])] = { name: 'remote', branch: 'main', ahead: 0, behind: 0, repo: JSON.stringify(['remote', '/remote/project/.git']), linked: false };";
    let tree = describe_with_values(cx, &staged, "mods/sidebar", values, Some(git)).unwrap();
    let lines: Vec<&str> = tree.lines().collect();
    let text = lines.iter().position(|l| l.contains(&format!("text {name:?}"))).unwrap();
    let label = lines[text - 1];
    assert!(!label.contains(".max_w"), "a wider sidebar must show more of the name: {label}");
    assert!(!label.contains(".flex_shrink[Number(0.0)]"), "the name must give way when the row is full: {label}");
    assert!(label.contains(".min_w[Number(48.0)]"), "the name shrinks, but a short one stays readable: {label}");
    let tail = lines[text + 1..].iter().find(|l| l.contains(".justify_end")).unwrap();
    assert!(tail.contains(".flex_auto") && !tail.contains(".flex_1"), "the git tail must start from its text's width, so both sides give way in proportion: {tail}");
    assert!(tail.contains(".min_w[Number(48.0)]"), "the git tail shrinks, but a short one stays readable: {tail}");
    let remote = lines.iter().position(|l| l.contains("text \"Remote\"")).unwrap();
    let empty = lines[remote + 1..].iter().find(|l| l.contains(".justify_end")).unwrap();
    assert!(empty.contains(".min_w[Number(0.0)]"), "an empty git tail must not take room from the name: {empty}");
    let icon = lines.iter().find(|l| l.contains("branch.svg")).expect("the worktree space is nested");
    assert!(icon.contains(".flex_none"), "a worktree's icon keeps its size while the name gives way: {icon}");
}

#[gpui::test]
fn rebuilt_machine_offers_connect_only_for_identity_mismatch(cx: &mut TestAppContext) {
    cx.update(ktrlr_shell::init);
    let staged = Staged::new();
    for (state, why, offered) in [
        ("unreachable", "a different core answers there (\"new-id\")", true),
        ("unreachable", "connection refused", false),
        ("unreachable", "a different core answers there", false),
        ("connected", "a different core answers there (\"new-id\")", false),
    ] {
        let setup = format!("this.spaces.machines = [{{name:'cloud', state:{}, why:{}, target:'host'}}]; this.spaces.folded.add('cloud');", json!(state), json!(why));
        let tree = describe(cx, &staged, "mods/sidebar", false, json!({"part":"spaces"}), updates("current", "current"), Some(&setup)).unwrap();
        assert_eq!(tree.contains("machine-connect-cloud"), offered, "{state}/{why}: {tree}");
        assert_eq!(tree.contains("rebuilt ·"), offered, "{tree}");
        assert_eq!(tree.contains("This machine was rebuilt or replaced. Click to connect to the new one."), offered, "{tree}");
        assert!(!tree.contains("machine-reconnect-"), "reconnect belongs in the machine row: {tree}");
    }
}

#[gpui::test]
fn machine_logout_warning_tracks_current_remote_state(cx: &mut TestAppContext) {
    cx.update(ktrlr_shell::init);
    let staged = Staged::new();
    for state in ["false", "true", "null", "undefined"] {
        let linger = if state == "false" { "{cloud:{logout_linger_user:'-alice'}}" } else { "{}" };
        let setup = format!("this.hosts = []; Object.defineProperty(this, 'added', {{value: [{{name:'cloud', target:'host', link:'connected'}}]}}); this.linger = {linger};");
        let tree = describe(cx, &staged, "mods/machine-add", false, props(), updates("current", "current"), Some(&setup)).unwrap();
        assert_eq!(tree.contains("Agents on cloud stop when you disconnect"), state == "false", "{tree}");
        assert_eq!(tree.contains("ma-logout-copy-cloud"), state == "false", "{tree}");
        if state == "false" {
            assert!(tree.contains("sudo loginctl enable-linger -- -alice"), "{tree}");
        }
        let setup = format!("this.spaces.machines = [{{name:'cloud', target:'host', state:'connected', keeps_running_after_logout:{state}}}];");
        let tree = describe(cx, &staged, "mods/sidebar", false, json!({"part":"spaces"}), updates("current", "current"), Some(&setup)).unwrap();
        assert_eq!(tree.contains("machine-logout-cloud"), state == "false", "{tree}");
    }
}

#[gpui::test]
fn machine_picker_keeps_long_lists_scrollable(cx: &mut TestAppContext) {
    cx.update(ktrlr_shell::init);
    let staged = Staged::new();
    let tree = describe(cx, &staged, "mods/machine-add", false, props(), updates("current", "current"), Some("this.hosts = Array.from({length: 30}, (_, i) => ({alias: `host-${i}`, aliases: []}));"))
        .unwrap();
    let scroll = tree.lines().find(|line| line.contains("ma-hosts")).unwrap();
    assert!(scroll.contains("overflow_y_scroll") && !scroll.contains("overflow_y_scrollbar"), "{tree}");
    assert!(scroll.contains(".min_h[Number(0.0)]"), "{tree}");
    assert!(tree.contains("ma-row-host-29"), "{tree}");
    assert_eq!(tree.matches(".flex_none").count(), 60, "rows must not shrink into the viewport: {tree}");
}

#[gpui::test]
fn machine_add_needing_input_keeps_the_picker_and_shows_instructions(cx: &mut TestAppContext) {
    cx.update(ktrlr_shell::init);
    let staged = Staged::new();
    let calls = Rc::new(RefCell::new(Calls::default()));
    let policy = super::with_ui_module(Policy::new()).with_host_module(module(fixture(false, props(), updates("current", "current")), calls.clone())).unwrap();
    let root = staged.wrapper("mods/machine-add", "this.typed = 'host'; this.add('host', cx);");
    let window = cx.add_window(|_, _| Empty);
    let mut session = window.update(cx, |_, window, cx| DescriptionSession::load(ShellRuntime::new_isolated().unwrap(), root, policy, window, cx).unwrap()).unwrap();
    cx.run_until_parked();
    window
        .update(cx, |_, window, cx| {
            let tree = session.describe(window, cx).unwrap();
            assert!(tree.contains("machine-add"), "{tree}");
            assert!(tree.contains("ma-message-host"), "{tree}");
            assert!(tree.contains("hc machine add host"), "{tree}");
            window.remove_window();
        })
        .unwrap();
    let calls = calls.borrow();
    assert!(calls.unexpected.is_empty(), "{:?}", calls.unexpected);
    assert!(!calls.effects.iter().any(|(name, _)| name == "openOverlay" || name == "closeOverlay"), "the picker stays open without a setup dialog");
}

#[gpui::test]
fn palette_lists_the_entries_mods_declare_in_their_mod_json(cx: &mut TestAppContext) {
    cx.update(ktrlr_shell::init);
    let staged = Staged::new();
    let probe = staged.0.join("mods/probe");
    std::fs::create_dir_all(&probe).unwrap();
    std::fs::write(probe.join("main.js"), "export default () => null;").unwrap();
    std::fs::write(probe.join("mod.json"), r#"{"place":"none","palette":[{"title":"Probe entry","command":"mod.open","args":{"name":"probe"},"words":"zebra"}]}"#).unwrap();
    let mut values = fixture(true, props(), updates("current", "current"));
    values.insert("appHome".into(), json!(staged.0.to_string_lossy()));
    let calls = Rc::new(RefCell::new(Calls::default()));
    let home = staged.0.join("login-home");
    std::fs::create_dir(&home).unwrap();
    let policy = super::with_ui_module(Policy::new())
        .with_storage_path(staged.0.join("store-palette.json"))
        .with_capabilities(capabilities_at(home, staged.0.clone(), true))
        .with_host_module(module(values, calls.clone()))
        .unwrap();
    let root = staged.wrapper("frame/palette", "this.query = 'zebra';");
    let window = cx.add_window(|_, _| Empty);
    let mut session = window.update(cx, |_, window, cx| DescriptionSession::load(ShellRuntime::new_isolated().unwrap(), root, policy, window, cx).unwrap()).unwrap();
    cx.run_until_parked();
    window
        .update(cx, |_, window, cx| {
            let tree = session.describe(window, cx).unwrap();
            assert!(tree.contains("Probe entry"), "{tree}");
            window.remove_window();
        })
        .unwrap();
    cx.run_until_parked();
    assert!(calls.borrow().unexpected.is_empty(), "{:?}", calls.borrow().unexpected);
}

#[gpui::test]
fn option_key_settings_are_only_shown_on_macos(cx: &mut TestAppContext) {
    cx.update(ktrlr_shell::init);
    let staged = Staged::new();
    for platform in ["linux", "windows", "macos"] {
        let mut p = props();
        p["section"] = json!("keyboard");
        let mut values = fixture(true, p, updates("current", "current"));
        values.insert("window".into(), json!({"platform":platform}));
        let tree = describe_with_values(cx, &staged, "frame/settings", values, None).unwrap();
        for value in ["auto", "on", "off", "left", "right"] {
            assert_eq!(tree.contains(&format!("st-option-{value}")), platform == "macos", "{platform}: {tree}");
        }
        assert_eq!(tree.contains("st-s-keyboard"), platform == "macos", "{platform}: {tree}");
    }
}

#[gpui::test]
fn settings_alerts_lists_the_notification_choices(cx: &mut TestAppContext) {
    cx.update(ktrlr_shell::init);
    let staged = Staged::new();
    for platform in ["linux", "macos"] {
        let mut p = props();
        p["section"] = json!("alerts");
        let mut values = fixture(true, p, updates("current", "current"));
        values.insert("window".into(), json!({"platform":platform}));
        let tree = describe_with_values(cx, &staged, "frame/settings", values, Some("this.loaded = true;")).unwrap();
        assert!(tree.contains("Notifications") && tree.contains("Sounds"), "{platform}: {tree}");
        for id in [
            "st-n-desktop",
            "st-n-event-needs_you",
            "st-n-event-finished",
            "st-n-event-stopped",
            "st-n-kind-code",
            "st-n-kind-chat",
            "st-n-kind-terminal",
            "st-n-kind-remote",
            "st-n-dnd",
            "st-n-quiet",
            "st-n-tags",
        ] {
            assert!(tree.contains(id), "{platform}: {id} missing: {tree}");
        }
        assert_eq!(tree.contains("st-n-bounce"), platform == "macos", "the Dock only bounces on macOS: {platform}");
    }
}

#[gpui::test]
fn settings_alerts_reads_the_saved_notifications_and_an_old_notify_on(cx: &mut TestAppContext) {
    cx.update(ktrlr_shell::init);
    let staged = Staged::new();
    let checks = |cx: &mut TestAppContext, text: &str| {
        let mut p = props();
        p["section"] = json!("alerts");
        let values = fixture(true, p, updates("current", "current"));
        let setup = format!("this.person = {text}; this.loaded = true;");
        let tree = describe_with_values(cx, &staged, "frame/settings", values, Some(&setup)).unwrap();
        // The Setup entry in the section list draws a check of its own.
        tree.matches("check.svg").count() - 1
    };
    let all_kinds = 4;
    assert_eq!(checks(cx, "{}"), 3 + all_kinds, "every event and kind by default");
    assert_eq!(checks(cx, r#"{"notify_on":["blocked"]}"#), 1 + all_kinds, "an old notify_on stands in for events");
    assert_eq!(checks(cx, r#"{"notify_on":["blocked"],"notifications":{"events":["finished","stopped"],"kinds":["chat"]}}"#), 2 + 1, "events and kinds as saved");
}

#[gpui::test]
fn settings_look_says_which_color_names_do_nothing(cx: &mut TestAppContext) {
    cx.update(ktrlr_shell::init);
    let staged = Staged::new();
    let tree = |cx: &mut TestAppContext, problems: Value| {
        let mut p = props();
        p["section"] = json!("look");
        let mut values = fixture(true, p, updates("current", "current"));
        values.insert("colorProblems".into(), problems);
        describe_with_values(cx, &staged, "frame/settings", values, Some("this.person = {}; this.loaded = true;")).unwrap()
    };
    assert!(!tree(cx, json!([])).contains("st-color-problem"));
    let line = "settings.json, colors.acent: no such color. Did you mean accent?";
    let shown = tree(cx, json!([line]));
    assert!(shown.contains("st-color-problem-0") && shown.contains(line), "{shown}");
}

#[gpui::test]
fn settings_alerts_sound_row_in_its_three_states_and_the_fallback_reason(cx: &mut TestAppContext) {
    cx.update(ktrlr_shell::init);
    let staged = Staged::new();
    let tree = |cx: &mut TestAppContext, person: &str, problem: Value| {
        let mut p = props();
        p["section"] = json!("alerts");
        let mut values = fixture(true, p, updates("current", "current"));
        values.insert("soundProblem".into(), problem);
        let setup = format!("this.person = {person}; this.loaded = true;");
        describe_with_values(cx, &staged, "frame/settings", values, Some(&setup)).unwrap()
    };
    let default = tree(cx, "{}", Value::Null);
    for id in ["st-sound", "st-sound-preview", "st-sound-reset"] {
        assert!(default.contains(id), "{id} missing: {default}");
    }
    assert!(default.contains("Ktrlr's own sounds."), "{default}");

    let none = tree(cx, r#"{"sounds":{"enabled":false,"file":"sounds/ping.m4a"}}"#, Value::Null);
    assert!(none.contains("No sound.") && !none.contains("ping.m4a"), "{none}");

    let custom = tree(cx, r#"{"sounds":{"enabled":true,"file":"sounds/ping.m4a"}}"#, Value::Null);
    assert!(custom.contains("Custom sound") && custom.contains("ping.m4a"), "{custom}");

    let old = tree(cx, r#"{"sounds":{"done":"/music/done.wav","blocked":"/music/ask.wav"}}"#, Value::Null);
    assert!(old.contains("ask.wav"), "an old settings.json shows its blocked file: {old}");

    let broken = tree(cx, r#"{"sounds":{"file":"sounds/ping.m4a"}}"#, json!("ping.m4a is missing. Playing Ktrlr's sound."));
    assert!(broken.contains("ping.m4a is missing. Playing Ktrlr's sound."), "{broken}");
    let quiet = tree(cx, "{}", json!("ignored"));
    assert!(!quiet.contains("ignored"), "a reason only shows for a custom file: {quiet}");
}

#[gpui::test]
fn settings_sections_and_updates(cx: &mut TestAppContext) {
    cx.update(ktrlr_shell::init);
    let start = Instant::now();
    let staged = Staged::new();
    for section in ["look", "alerts", "updates"] {
        let mut p = props();
        p["section"] = json!(section);
        describe(cx, &staged, "frame/settings", true, p, updates("current", "current"), None).unwrap();
    }
    for (daemon, shown) in [
        (json!({"state":"connected", "version":"0.2.0", "newer":true, "replaced":null, "error":null, "hint":null}), "newer than this app"),
        (json!({"state":"failed", "version":null, "newer":false, "replaced":null, "error":"no ktrl daemon answers", "hint":"build ktrl"}), "no ktrl daemon answers build ktrl"),
    ] {
        let mut p = props();
        p["section"] = json!("updates");
        let mut update = updates("current", "current");
        update["daemon"] = daemon;
        let tree = describe(cx, &staged, "frame/settings", true, p, update, None).unwrap();
        assert!(tree.contains(shown), "{shown}: {tree}");
    }
    let mut p = props();
    p["section"] = json!("features");
    let tree = describe(cx, &staged, "frame/settings", true, p, updates("current", "current"), None).unwrap();
    for f in crate::features::registry() {
        assert!(tree.contains(&f.title) && tree.contains(&f.about), "Features lists {} with what it is for: {tree}", f.id);
    }
    for app in ["source", "current", "ready"] {
        for core in ["current", "ready", "error", "managed", "updating"] {
            let mut p = props();
            p["section"] = json!("updates");
            let tree = describe(cx, &staged, "frame/settings", true, p, updates(app, core), None).unwrap_or_else(|e| panic!("updates/{app}/{core}: {e:#}"));
            if app == "current" && core == "current" {
                assert!(tree.contains("check-app") && tree.contains("check-core"), "both update buttons must exist: {tree}");
            }
            // The daily count's row stays in a build from source, its switch faded there (t-er7y05w2).
            assert!(tree.contains("Send a daily count") && tree.contains("st-daily-count"), "updates/{app}/{core}: {tree}");
            assert_eq!(tree.contains("A build from source never sends it."), app == "source", "updates/{app}/{core}: {tree}");
        }
    }
    // The Channel card's rows, as the real runtime draws them: the Bun stub of the elements lets an
    // element into two parents, which the runtime refuses (8f9971bd).
    let issues = json!([{"task":"t-a", "title":"Search misses folders with a space."}, {"task":"t-b", "title":"A second one."}]);
    for (app, channel, shown) in [
        ("current", json!({"name":"stable", "version":"0.1.0", "missing":false, "known_issues":issues, "withdrawn":[]}), "Known issues"),
        ("current", json!({"name":"stable", "version":"0.0.9", "missing":false, "known_issues":[], "withdrawn":[{"version":"0.1.0", "reason":"Remote terminals drop."}]}), "Remote terminals drop."),
        ("current", json!({"name":"stable", "version":"0.0.9", "missing":false, "known_issues":[], "withdrawn":[]}), "ahead of stable"),
        ("current", json!({"name":"stable", "version":null, "missing":true, "known_issues":[], "withdrawn":[]}), "No stable release yet"),
        ("source", json!(null), "has no channel"),
    ] {
        let mut p = props();
        p["section"] = json!("updates");
        let mut update = updates(app, "current");
        update["channel"] = channel;
        let tree = describe(cx, &staged, "frame/settings", true, p, update, None).unwrap_or_else(|e| panic!("channel {shown}: {e:#}"));
        assert!(tree.contains(shown), "{shown}: {tree}");
    }
    for (checking, checked, asked) in [
        (false, None, false),
        (false, None, true),
        (true, None, false),
        (true, None, true),
        (true, Some(1700000000u64), false),
        (true, Some(1700000000), true),
        (false, Some(1700000000), false),
        (false, Some(1700000000), true),
    ] {
        let mut p = props();
        p["section"] = json!("updates");
        let mut u = updates("current", "current");
        u["checked"] = json!(checked);
        u["checking"] = json!(checking);
        let setup = asked.then_some("this.asked = Date.now();");
        let tree = describe(cx, &staged, "frame/settings", true, p, u, setup).unwrap();
        let succeeded = !checking && checked.is_some();
        assert_eq!(tree.contains("Up to date"), succeeded, "success requires a completed, successful check: {tree}");
        if !checking && checked.is_none() {
            assert!(tree.contains("check-app") && tree.contains("check-core"), "failed checks must remain retryable: {tree}");
        }
        assert!(
            tree.contains(if checking {
                "Checking"
            } else if succeeded {
                "Up to date"
            } else {
                "Check your connection"
            }),
            "check status missing: {tree}"
        );
    }
    eprintln!("27 settings cases, each twice: {:?}", start.elapsed());
}

#[gpui::test]
fn animated_images_advance_with_explicit_and_implicit_ids(cx: &mut TestAppContext) {
    use gpui::{
        Styled as _,
        http_client::{AsyncBody, FakeHttpClient, Response},
    };
    use image::{Delay, Frame, Rgba, RgbaImage, codecs::gif::GifEncoder};
    use std::{sync::Arc, time::Duration};

    cx.update(ktrlr_shell::init);
    let mut bytes = Vec::new();
    {
        let mut encoder = GifEncoder::new(&mut bytes);
        for color in [[255, 0, 0, 255], [0, 255, 0, 255]] {
            encoder.encode_frame(Frame::from_parts(RgbaImage::from_pixel(2, 2, Rgba(color)), 0, 0, Delay::from_numer_denom_ms(20, 1))).unwrap();
        }
    }
    let (ready, waiting) = async_channel::unbounded::<()>();
    let client = FakeHttpClient::create(move |_| {
        let bytes = bytes.clone();
        let waiting = waiting.clone();
        async move {
            waiting.recv().await.unwrap();
            Ok(Response::builder().status(200).body(AsyncBody::from(bytes)).unwrap())
        }
    });
    cx.update(|cx| cx.set_http_client(client));
    let staged = Staged::new();
    for explicit in [false, true] {
        let runtime = ShellRuntime::new_isolated().unwrap();
        let url = format!("https://images.example/animation-{explicit}.gif");
        let source = format!(
            "import {{ View, image }} from 'gpui-kit'; export default class Demo extends View {{ render() {{ return image('{url}'){}.size(20); }} }}",
            if explicit { ".id('clip')" } else { "" }
        );
        std::fs::write(staged.0.join("main.js"), source).unwrap();
        let context = cx.add_empty_window();
        let view = context.update(|window, cx| {
            let root = runtime.try_load(&staged.0, window, cx).unwrap();
            root.read(cx).content().clone()
        });
        struct AnimationRoot(gpui::AnyView);
        impl gpui::Render for AnimationRoot {
            fn render(&mut self, _: &mut gpui::Window, _: &mut gpui::Context<Self>) -> impl gpui::IntoElement {
                self.0.clone().cached(gpui::StyleRefinement::default().size_full())
            }
        }
        // Load while inactive, then tick frames explicitly so the executor can park.
        context.deactivate_window();
        let root = context.update(|window, cx| window.replace_root(cx, |_, _| AnimationRoot(view.clone())));
        context.run_until_parked();
        // A cached subtree must keep its pending load across an unrelated parent draw.
        context.update(|_, cx| root.update(cx, |_, cx| cx.notify()));
        context.run_until_parked();
        ready.try_send(()).unwrap();
        context.run_until_parked();
        let resource = gpui::Resource::Uri(url.into());
        let still: Arc<gpui::RenderImage> = context.update(|_, cx| cx.fetch_asset::<gpui::ImgResourceLoader>(&resource).unwrap().unwrap());
        assert_eq!(still.frame_count(), 1);
        let data = context.update(|window, _| window.displayed_images().into_iter().find(|image| image.frame_count() == 2)).unwrap();
        assert_eq!(data.as_bytes(0).unwrap().as_ptr(), still.as_bytes(0).unwrap().as_ptr());
        context.update(|window, cx| {
            window.replace_root(cx, |_, _| Empty);
            window.activate_window();
        });
        context.run_until_parked();
        context.update(|window, cx| {
            window.replace_root(cx, |_, _| AnimationRoot(view.clone()));
        });
        let draw = |context: &mut gpui::VisualTestContext| {
            context.update(|window, cx| {
                window.simulate_next_frame(cx);
                window.draw(cx).clear(cx);
            });
        };
        draw(context);
        assert!(context.update(|window, _| window.is_window_active()));
        assert_eq!(data.frame_count(), 2);
        assert!(context.update(|window, _| window.has_image_frame_atlas_entry(&data, 0)));
        assert!(!context.update(|window, _| window.has_image_frame_atlas_entry(&data, 1)));
        // GPUI's image clock is wall time, not the test executor's clock.
        std::thread::sleep(Duration::from_millis(25));
        draw(context);
        assert!(context.update(|window, _| window.has_image_frame_atlas_entry(&data, 1)), "the next animation frame must paint (explicit id: {explicit})");
        assert!(context.update(|window, _| window.has_image_frame_atlas_entry(&data, 0)));
        std::thread::sleep(Duration::from_millis(25));
        draw(context);
        assert!(context.update(|window, _| window.has_image_frame_atlas_entry(&data, 0)));
        assert!(context.update(|window, _| window.has_image_frame_atlas_entry(&data, 1)));
        context.update(|window, cx| {
            window.replace_root(cx, |_, _| Empty);
        });
        context.deactivate_window();
    }
}

#[gpui::test]
fn the_updates_page_lists_every_release_and_the_whats_new_window_draws_them_alike(cx: &mut TestAppContext) {
    cx.update(ktrlr_shell::init);
    let staged = Staged::new();
    let notes = json!([
        {"version":"1.8.0","date":"2026-10-26","items":[{"section":"Features","markdown":"**Newest headline** Newest details","marker":null,"fixed":false,"media":[]},{"section":"Features","markdown":"The daemon sends events. Try it: `ktrl events`","marker":"Backend only","fixed":false,"media":[]},{"section":"Fixes","markdown":"Newest fix","marker":null,"fixed":true,"media":[]}],"spotlight":true},
        {"version":"1.7.0","date":"2026-10-25","items":[{"section":"Features","markdown":"**Older headline** Older details","marker":null,"fixed":false,"media":[]},{"section":"Features","markdown":"Another older headline","marker":null,"fixed":false,"media":[]}],"spotlight":true}
    ]);
    let mut update = updates("ready", "current");
    update["notes"] = notes.clone();
    let mut p = props();
    p["section"] = json!("updates");
    let tree = describe(cx, &staged, "frame/settings", true, p, update.clone(), None).unwrap();
    assert!(tree.contains("st-app-update") && tree.contains("st-check-core"));
    assert!(!tree.contains("st-whats-new"), "the notes are on the page, so no button opens them elsewhere");
    // The read is async (scripts/settings.test.ts follows it to the notes): the page draws at once with a quiet line.
    assert!(tree.contains("Release notes") && tree.contains("st-releases-loading"));
    let mut p = props();
    p["notes"] = notes;
    let tree = describe(cx, &staged, "frame/whatsnew", true, p, update, None).unwrap();
    assert!(tree.contains("Newest details") && tree.contains("Older details"));
    assert!(tree.contains("Fixes") && tree.contains("Newest fix") && tree.contains("Features"), "each section is a heading");
    assert!(tree.contains("Backend only") && !tree.contains("[Backend only]"), "a marker is a chip, not brackets");
    assert!(tree.contains("Oct 26") && !tree.contains("2026-10-26"));
}

/// Release channels slice 6: on stable, one merged entry per stable release, its dev releases in a fold. Drawn by the real
/// runtime, folded and open, because each dev release draws the same version's items a second time.
#[gpui::test]
fn a_stable_release_draws_its_span_and_folds_its_dev_releases_in_both_views(cx: &mut TestAppContext) {
    cx.update(ktrlr_shell::init);
    let staged = Staged::new();
    let item = |area: &str, text: &str| json!({"area": area, "section": "Features", "markdown": text, "marker": null, "fixed": false, "media": []});
    let dev = |version: &str, text: &str| json!({"version": version, "date": "2026-10-25", "items": [item("Sessions", text)], "spotlight": false});
    let stable = json!({
        "version": "1.8.0", "date": "2026-10-26", "spotlight": true, "state": "installed",
        "items": [{"area": "", "section": "Known issues", "markdown": "Search misses folders (t-abc)", "marker": null, "fixed": false, "media": []}, item("Sessions", "Merged first"), item("Sessions", "Merged second")],
        "stable": {"since": "1.5.0", "covers": ["1.7.0", "1.8.0"]},
        "dev": [dev("1.8.0", "Dev newest"), dev("1.7.0", "Dev older")],
    });
    let notes = json!([stable, {"version": "1.5.0", "date": "2026-10-20", "items": [item("", "Old")], "spotlight": false, "stable": {"since": null, "covers": ["1.5.0"]}}]);
    let update = updates("current", "current");
    for (open, script) in [(false, ""), (true, "this.devOpen = new Set([\"1.8.0\"]);")] {
        let mut p = props();
        p["section"] = json!("updates");
        let setup = format!("this.releases = {{ notes: {notes} }}; this.releasesShown = 8; {script}");
        // The same notes from the async read too, so it can't land after the setup and change the page.
        let mut values = fixture(true, p, update.clone());
        values.insert("releaseNotes".into(), notes.clone());
        let tree = describe_with_values(cx, &staged, "frame/settings", values, Some(&setup)).unwrap_or_else(|e| panic!("settings, open {open}: {e:#}"));
        assert!(tree.contains("Stable 1.8.0") && tree.contains("2 dev releases since 1.5.0") && tree.contains("The first stable release"), "{tree}");
        assert!(tree.contains("Merged first") && tree.contains("Known issues"), "{tree}");
        assert_eq!(tree.contains("Show the 2 dev releases"), !open, "{tree}");
        assert_eq!(tree.contains("Dev newest") && tree.contains("Dev older") && tree.contains("Hide the dev releases"), open, "{tree}");
        let mut p = props();
        p["notes"] = json!([notes[0].clone()]);
        let tree = describe(cx, &staged, "frame/whatsnew", true, p, update.clone(), Some(script)).unwrap_or_else(|e| panic!("whatsnew, open {open}: {e:#}"));
        assert!(tree.contains("Stable 1.8.0") && tree.contains("Merged second"), "{tree}");
        assert_eq!(tree.contains("Dev older"), open, "{tree}");
    }
}

#[gpui::test]
fn the_welcome_says_why_next_waits_for_the_daemon(cx: &mut TestAppContext) {
    cx.update(ktrlr_shell::init);
    let staged = Staged::new();
    let with_daemon = |daemon: Value| {
        let mut update = updates("current", "current");
        update["daemon"] = daemon;
        update
    };
    let welcome = |cx: &mut TestAppContext, update: Value, page: u32| describe(cx, &staged, "frame/welcome", true, props(), update, Some(&format!("this.page = {page};"))).unwrap();

    for page in 1..=5 {
        let tree = welcome(cx, updates("current", "current"), page);
        assert!(!tree.contains("w-next-why"), "connected: Next says nothing on page {page}: {tree}");
    }
    for page in 1..=3 {
        let tree = welcome(cx, with_daemon(json!({"state":"starting", "version":null, "newer":false, "replaced":null, "error":null, "hint":null})), page);
        assert!(tree.contains("w-next-why") && tree.contains("Waiting for the ktrl daemon (starting)..."), "page {page} saves through the daemon: {tree}");
    }
    let tree = welcome(cx, with_daemon(json!({"state":"failed", "version":null, "newer":false, "replaced":null, "error":"version mismatch", "hint":null})), 2);
    assert!(tree.contains("The ktrl daemon did not start: version mismatch"), "{tree}");
    let tree = welcome(cx, with_daemon(json!({"state":"starting", "version":null, "newer":false, "replaced":null, "error":null, "hint":null})), 4);
    assert!(!tree.contains("w-next-why"), "step 4 saves nothing through the daemon: {tree}");
}

/// The Ready page says the app sends a daily count only when this build sends it and no environment switch
/// turned it off, so the sentence is never false (t-er7y05w2).
#[gpui::test]
fn the_welcome_names_the_daily_count_only_when_it_is_sent(cx: &mut TestAppContext) {
    cx.update(ktrlr_shell::init);
    let staged = Staged::new();
    for (daily_count, said) in [(json!({"sends":true, "off":null}), true), (json!({"sends":true, "off":"CI is set"}), false), (json!({"sends":false, "off":null}), false)] {
        let mut update = updates("current", "current");
        update["daily_count"] = daily_count.clone();
        let tree = describe(cx, &staged, "frame/welcome", true, props(), update, Some("this.page = 5;")).unwrap();
        assert!(tree.contains("Ready"), "{tree}");
        assert_eq!(tree.contains("Ktrlr sends one anonymous count a day") && tree.contains("w-daily-count-settings"), said, "{daily_count}: {tree}");
    }
}

#[gpui::test]
fn local_state_and_overlay_initial_descriptions(cx: &mut TestAppContext) {
    cx.update(ktrlr_shell::init);
    let start = Instant::now();
    let staged = Staged::new();
    for page in 1..=5 {
        let tree = describe(cx, &staged, "frame/welcome", true, props(), updates("current", "current"), Some(&format!("this.page = {page};"))).unwrap();
        let expected = ["Which agents do you use?", "Let your agents drive Ktrlr", "Where are your repos?", "What do you want to see?", "Ready"][page - 1];
        assert!(tree.contains(expected), "welcome page {page}: {tree}");
    }
    for query in ["settings", "zzqxjv"] {
        let tree = describe(cx, &staged, "frame/palette", true, props(), updates("current", "current"), Some(&format!("this.query = {query:?};"))).unwrap();
        // The query sits in a native text field; what the list shows tells it apart.
        // The palette matches letters in order across command descriptions, so the
        // miss query must use letters no description has in that order.
        let expected = if query == "settings" { "Settings" } else { "Nothing matches" };
        assert!(tree.contains(expected), "palette query {query}: {tree}");
    }
    // Reviewed overlay contract table, not extracted from arbitrary JS call sites.
    let scenarios = [
        ("mods/menu", json!({"tab":"pane","target":{"pane":"p1","terminal":"t1"}})),
        ("mods/menu", json!({"tab":"tab","target":{"id":"tab1","space":"s1"}})),
        ("mods/menu", json!({"tab":"space","target":{"id":"s1"}})),
        ("mods/prompt", json!({"machines":true})),
        ("mods/toast", json!({"title":"Done","body":"Build complete","level":"success","action":{"name":"app.help"}})),
        ("mods/peek", json!({"terminal":"t1"})),
        ("mods/peek", json!({"terminal":"missing"})),
    ];
    let entries = staged.entries();
    for (entry, patch) in scenarios {
        assert!(entries.iter().any(|e| e == entry), "orphan scenario: {entry}");
        let mut p = props();
        p.as_object_mut().unwrap().extend(patch.as_object().unwrap().clone());
        let tree = describe(cx, &staged, entry, true, p, updates("current", "current"), None).unwrap();
        if patch["tab"] == "pane" {
            let at = |label: &str| tree.find(label).unwrap_or_else(|| panic!("{label} missing: {tree}"));
            assert!(at("Edit...") < at("Split right"), "Edit, for the terminal's name and tags, leads the pane menu: {tree}");
        }
    }
    eprintln!("18 local-state/overlay cases, each twice: {:?}", start.elapsed());
}

#[gpui::test]
fn duplicate_element_negative_control(cx: &mut TestAppContext) {
    cx.update(ktrlr_shell::init);
    let staged = Staged::new();
    let dir = staged.0.join("negative");
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("main.js"), "import { View, div } from 'gpui-kit'; export default class Bad extends View { render() { const child = div().child('reused'); return div().child(div().child(child)).child(div().child(child)); } }").unwrap();
    let error = describe(cx, &staged, "negative", false, props(), updates("current", "current"), None).unwrap_err();
    assert!(format!("{error:#}").contains("already added to a parent"), "{error:#}");
}

#[gpui::test]
fn shipped_layouts_and_keys(cx: &mut gpui::TestAppContext) {
    let staged = Staged::new();
    let mods: BTreeSet<_> = staged.entries().into_iter().filter_map(|p| p.strip_prefix("mods/").map(str::to_owned)).collect();
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("defaults/layouts");
    let mut layouts = BTreeSet::new();
    fn references(v: &Value, mods: &BTreeSet<String>) {
        match v {
            Value::Object(o) => {
                if let Some(Value::String(name)) = o.get("mod") {
                    assert!(mods.contains(name), "unknown layout mod {name}");
                }
                for v in o.values() {
                    references(v, mods);
                }
            }
            Value::Array(a) => {
                for v in a {
                    references(v, mods);
                }
            }
            _ => {}
        }
    }
    for entry in std::fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let text = std::fs::read_to_string(&path).unwrap();
        serde_json::from_str::<Node>(&text).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        references(&serde_json::from_str::<Value>(&text).unwrap(), &mods);
        layouts.insert(path.file_stem().unwrap().to_str().unwrap().to_owned());
    }
    assert_eq!(layouts, crate::window::shipped_layouts().into_iter().map(str::to_owned).collect());
    let mod_commands = ["ribbon.next"];
    for text in [include_str!("../../defaults/keys.json"), include_str!("../../defaults/keys.macos.json")] {
        cx.read(|cx| crate::keys::parse(text, cx)).unwrap();
        let sections: BTreeMap<String, BTreeMap<String, String>> = serde_json::from_str(text).unwrap();
        for bindings in sections.values() {
            for action in bindings.values() {
                let name = action.split(':').next().unwrap();
                if let Some(command) = crate::commands::find(name) {
                    let args = match action.split_once(':') {
                        Some((_, value)) => {
                            assert!(!command.args.is_empty(), "unexpected shipped key argument {action}");
                            crate::commands::shorthand(command, value)
                        }
                        None => Value::Null,
                    };
                    crate::commands::validate_args(command, &args).unwrap();
                    assert!(crate::commands::missing(command, &args).is_none(), "missing shipped key argument {action}");
                }
                assert!(
                    action == "terminal"
                        || action.starts_with("send:")
                        || crate::commands::COMMANDS.iter().any(|c| c.name == name)
                        || (mod_commands.contains(&name) && mods.contains(name.split('.').next().unwrap())),
                    "unknown shipped key action {action}"
                );
            }
        }
    }
}

#[gpui::test]
fn palette_scrolls_the_selection_into_view(cx: &mut TestAppContext) {
    cx.update(ktrlr_shell::init);
    let staged = Staged::new();
    let mut values = fixture(true, props(), updates("current", "current"));
    let tabs: Vec<Value> = (1..=12)
        .map(|i| json!({"id":format!("tab{i}"),"index":i,"name":format!("Task {i}"),"named":true,"active":i==1,"status":"done","panes":1,"zoomed":false,"settled":false,"settled_at":null,"unseen":false,"changed_at":null,"working_since":null}))
        .collect();
    values.insert(
        "spaces".into(),
        json!([
            {"id":"s1","index":1,"name":"Local","title":"Local","folder":"/fixture/project","machine":null,"branch":"main","active":true,"status":"working","tabs":tabs}
        ]),
    );
    // Selecting the last row (with the arrows) must scroll it into the visible list.
    let tree = describe_with_values(cx, &staged, "frame/palette", values, Some("this.scope = 'goto'; this.at = 999; cx.notify();")).unwrap();
    let top = tree.lines().find(|l| l.contains("pl-") && l.contains(".top[Number(") && l.contains("bg[")).unwrap_or_else(|| panic!("selected row missing: {tree}"));
    let px: f64 = top.split(".top[Number(").nth(1).unwrap().split(")").next().unwrap().parse().unwrap();
    assert!(px <= 9.0 * 40.0 - 40.0, "selected row at {px}px is below the visible list: {tree}");
}

/// Hayden: Go to showed herdr space ids and "1" for tabs. It shows the session's name, repo
/// and branch, and each tab as the tab bar names it; an id only finds its session.
#[gpui::test]
fn palette_go_to_names_sessions_and_tabs_like_the_tree(cx: &mut TestAppContext) {
    cx.update(ktrlr_shell::init);
    let staged = Staged::new();
    let tab = |id: &str, name: &str, named: bool| json!({"id":id,"index":1,"name":name,"named":named,"active":true,"status":null,"panes":1,"zoomed":false,"settled":false,"settled_at":null,"unseen":false,"changed_at":null,"working_since":null});
    let mut tasks = tab("tab2", "2", false);
    tasks["view"] = json!({"kind":"tasks","title":"Tasks","icon":"tasks"});
    let mut values = fixture(true, props(), updates("current", "current"));
    values.insert("spaces".into(), json!([
        {"id":"hive-y940sb","index":1,"name":"hive-y940sb","title":"Fix the login race","repo":"hay-kot/hive","folder":"/fixture/hive","machine":null,"plain":false,"session":true,"branch":"fix/login","active":true,"status":"working","color":"ansi4","tabs":[tab("tab1", "1", false), tasks]},
        {"id":"terminals","index":2,"name":"~","title":"~","repo":null,"folder":"","machine":null,"plain":true,"session":false,"branch":null,"active":false,"status":"working","color":null,"tabs":[tab("tab3", "logs", true)]}
    ]));
    values.insert(
        "panes".into(),
        json!([
            {"pane":"p1","terminal":"t1","tab":"tab1","title":"Claude Code","program":{"key":"claude","name":"Claude","icon":null,"tint":true,"agent":true}}
        ]),
    );
    let tree = describe_with_values(cx, &staged, "frame/palette", values.clone(), Some("this.scope = 'goto'; cx.notify();")).unwrap();
    for want in ["Fix the login race", "hay-kot/hive · fix/login", "\"Claude\"", "\"Tasks\"", "Terminals", "logs", "New session…", "New terminal", "New Tasks tab", "Go to"] {
        assert!(tree.contains(want), "{want} missing: {tree}");
    }
    for gone in ["hive-y940sb", "new space", "\"1\"", "Rename tab"] {
        assert!(!tree.contains(gone), "{gone} shows: {tree}");
    }
    let tree = describe_with_values(cx, &staged, "frame/palette", values.clone(), Some("this.scope = 'goto'; this.query = 'y940'; cx.notify();")).unwrap();
    assert!(tree.contains("Fix the login race") && tree.contains("Claude"), "an id finds its session's tabs: {tree}");
    // A prefix typed first picks the scope; Tab cycles through the scopes that have entries.
    let tree = describe_with_values(cx, &staged, "frame/palette", values.clone(), Some("this.typed('@login'); cx.notify();")).unwrap();
    assert!(tree.contains("Fix the login race") && !tree.contains("Rename tab"), "@ opens Go to: {tree}");
    let tree = describe_with_values(cx, &staged, "frame/palette", values, Some("this.cycle(-1); cx.notify();")).unwrap();
    assert!(tree.contains("Keys") && !tree.contains("Mods"), "no mod entries, no Mods scope: {tree}");
}

#[gpui::test]
fn settings_machines_shows_wsl_distros_on_windows(cx: &mut TestAppContext) {
    cx.update(ktrlr_shell::init);
    let staged = Staged::new();
    let mut p = props();
    p["section"] = json!("machines");
    let mut values = fixture(true, p, updates("current", "current"));
    values.insert("unavailableLayoutOptions".into(), json!({}));
    values.get_mut("window").unwrap()["platform"] = json!("windows");
    let calls = Rc::new(RefCell::new(Calls::default()));
    let policy = super::with_ui_module(Policy::new()).with_host_module(module(values, calls.clone())).unwrap();
    let root = staged.wrapper("frame/settings", "this.picking = 'wsl'; cx.spawn(async (cx) => { await this.loadWsl(); this.selectWsl('Debian', cx); });");
    let window = cx.add_window(|_, _| Empty);
    let mut session = window.update(cx, |_, window, cx| DescriptionSession::load(ShellRuntime::new_isolated().unwrap(), root, policy, window, cx).unwrap()).unwrap();
    cx.run_until_parked();
    let tree = window
        .update(cx, |_, window, cx| {
            let tree = session.describe(window, cx).unwrap();
            window.remove_window();
            tree
        })
        .unwrap();
    assert!(calls.borrow().unexpected.is_empty(), "{:?}", calls.borrow().unexpected);
    assert!(tree.contains("st-wsl-button"), "WSL dropdown button must render on This computer: {tree}");
    // The hint only appears once settings.json accepted the choice (save sets person.wsl).
    assert!(tree.contains("Restart to switch to Debian"), "the chosen distro must be saved and offered a restart: {tree}");

    assert!(tree.contains("st-wsl-restart"), "the pending choice must offer Restart: {tree}");

    // Opening the dropdown lists Windows, Ubuntu, and Debian (excluding docker-desktop).
    let mut p3 = props();
    p3["section"] = json!("machines");
    let mut values3 = fixture(true, p3, updates("current", "current"));
    values3.insert("unavailableLayoutOptions".into(), json!({}));
    values3.get_mut("window").unwrap()["platform"] = json!("windows");
    let calls3 = Rc::new(RefCell::new(Calls::default()));
    let policy3 = super::with_ui_module(Policy::new()).with_host_module(module(values3, calls3.clone())).unwrap();
    let root3 = staged.wrapper("frame/settings", "this.picking = 'wsl';");
    let window3 = cx.add_window(|_, _| Empty);
    let mut session3 = window3.update(cx, |_, window, cx| DescriptionSession::load(ShellRuntime::new_isolated().unwrap(), root3, policy3, window, cx).unwrap()).unwrap();
    cx.run_until_parked();
    let tree3 = window3
        .update(cx, |_, window, cx| {
            let tree = session3.describe(window, cx).unwrap();
            window.remove_window();
            tree
        })
        .unwrap();
    assert!(calls3.borrow().unexpected.is_empty(), "{:?}", calls3.borrow().unexpected);
    assert!(tree3.contains("Popup \"st-wsl-popover\"") && tree3.contains("@trigger") && tree3.contains("@content"), "dropdown must open in an anchored Popup attached to its trigger button: {tree3}");
    assert!(tree3.contains("st-wsl-list"), "dropdown list must render when picking='wsl': {tree3}");
    let list_line = tree3.lines().find(|l| l.contains("st-wsl-list")).unwrap();
    assert!(!list_line.contains(".w_full"), "dropdown popover must not stretch w_full: {list_line}");
    assert!(tree3.contains("st-wsl-windows"), "Windows option must render: {tree3}");
    assert!(tree3.contains("st-wsl-Ubuntu") && tree3.contains("Ubuntu (WSL)"), "Ubuntu (WSL) option must render: {tree3}");
    assert!(tree3.contains("st-wsl-Debian") && tree3.contains("Debian (WSL)"), "Debian (WSL) option must render: {tree3}");
    assert!(!tree3.contains("docker-desktop"), "docker-desktop must be filtered out: {tree3}");

    // A saved but not yet applied choice keeps the picker and the active connection visible.
    let mut p4 = props();
    p4["section"] = json!("machines");
    let mut values4 = fixture(true, p4, updates("current", "current"));
    values4.get_mut("window").unwrap()["platform"] = json!("windows");
    let tree4 = describe_with_values(cx, &staged, "frame/settings", values4, Some("this.wslDistros = ['Ubuntu']; this.person.wsl = 'Ubuntu';")).unwrap();
    assert!(tree4.contains("Restart to switch to Ubuntu"), "pending distro must be explicit: {tree4}");
    assert!(tree4.contains("st-wsl-button") && tree4.contains("Ubuntu (WSL)"), "selector must show the saved choice: {tree4}");
    assert!(tree4.contains("Connected · hc"), "active connection must remain visible: {tree4}");
    let mut local_lines = tree4.lines().skip_while(|line| !line.contains("st-local-machine"));
    let local_row = local_lines.next().expect("This computer row");
    let indent = local_row.len() - local_row.trim_start().len();
    let local = local_lines.take_while(|line| line.len() - line.trim_start().len() > indent).collect::<Vec<_>>().join("\n");
    assert!(local.contains(".w[Number(7.0)] .h[Number(7.0)]"), "This computer's status dot must remain visible: {local}");
}

#[gpui::test]
fn settings_wsl_list_error_keeps_selected_or_active_picker(cx: &mut TestAppContext) {
    cx.update(ktrlr_shell::init);
    let staged = Staged::new();
    for active in [false, true] {
        let mut p = props();
        p["section"] = json!("machines");
        let mut values = fixture(true, p, updates("current", "current"));
        values.get_mut("window").unwrap()["platform"] = json!("windows");
        values.get_mut("settings").unwrap()["wsl"] = if active { json!("Ubuntu") } else { Value::Null };
        let setup = format!("this.wslDistros = []; this.person.wsl = {}; this.wslListError = \"Couldn't list WSL distros: unavailable\";", if active { "null" } else { "'Ubuntu'" });
        let tree = describe_with_values(cx, &staged, "frame/settings", values, Some(&setup)).unwrap();
        assert!(tree.contains("Couldn't list WSL distros: unavailable"), "list failure must be visible: {tree}");
        assert!(tree.contains("st-wsl-button"), "selected or active WSL must keep the picker: {tree}");
    }
}

#[gpui::test]
fn settings_wsl_distinguishes_active_and_pending_distros(cx: &mut TestAppContext) {
    cx.update(ktrlr_shell::init);
    let staged = Staged::new();
    let mut p = props();
    p["section"] = json!("machines");
    let mut values = fixture(true, p, updates("current", "current"));
    values.get_mut("window").unwrap()["platform"] = json!("windows");
    values.get_mut("settings").unwrap()["wsl"] = json!("Ubuntu");
    values.get_mut("updates").unwrap()["core"]["version"] = Value::Null;
    let tree = describe_with_values(cx, &staged, "frame/settings", values, Some("this.wslDistros = ['Ubuntu', 'Debian']; this.person.wsl = 'Debian';")).unwrap();
    assert!(tree.contains("WSL (Ubuntu)"), "active distro remains Ubuntu until restart: {tree}");
    assert!(tree.contains("Restart to switch to Debian"), "pending distro must be explicit even before core version arrives: {tree}");
    assert!(tree.contains("st-wsl-restart"), "restart must not depend on the core version check: {tree}");
}

/// hc-xl3hsx0u: Terminals rows share the Pinned rows' shape: square, full bleed, 4 px apart, the
/// selection tint for the shown one, and a long parent path never hides the name.
#[gpui::test]
fn sidebar_terminal_rows_match_the_pinned_rows(cx: &mut TestAppContext) {
    cx.update(ktrlr_shell::init);
    let staged = Staged::new();
    let shell = json!({"key":"zsh","name":"zsh","icon":null,"tint":false,"shell":true,"agent":false});
    let pane = |id: &str, display: &str, detail: Option<&str>, focused: bool| json!({"pane":id,"terminal":format!("t-{id}"),"tab":format!("tab-{id}"),"title":"zsh","name":null,"display":display,"detail":detail,"cwd":"/srv/a/very/long/parent/path/api","program":shell,"focused":focused,"zoomed":false});
    let tab = |id: &str| json!({"id":format!("tab-{id}"),"index":1,"name":"shell","named":false,"active":true,"status":null,"panes":1,"zoomed":false});
    let mut values = fixture(true, json!({"part":"terminals"}), updates("current", "current"));
    values.insert(
        "spaces".into(),
        json!([{"id":"terminals","index":1,"name":"~","folder":"","machine":null,"plain":true,"session":false,"branch":null,"active":true,"status":null,"tabs":[tab("p1"), tab("p2")]}]),
    );
    values.insert("panes".into(), json!([pane("p1", "api", Some("/srv/a/very/long/parent/path"), true), pane("p2", "~", None, false)]));
    let tree = describe_with_values(cx, &staged, "mods/sidebar", values, None).unwrap();
    let line = |id: &str| tree.lines().find(|l| l.contains(&format!("\"{id}\""))).unwrap_or_else(|| panic!("{id} missing: {tree}")).to_owned();
    assert!(!line("sidebar-terminals").contains(".px["), "the list is full bleed: {tree}");
    for id in ["plain-p1", "plain-p2"] {
        let row = line(id);
        for want in [".h[Number(30.0)]", ".mt[Number(4.0)]", ".pl[Number(26.0)]", ".pr[Number(16.0)]"] {
            assert!(row.contains(want), "{id} lacks {want}: {row}");
        }
        assert!(!row.contains(".rounded") && !row.contains(":tooltip"), "{id} is square with no tooltip: {row}");
    }
    let tint = format!(".bg[Str(\"{}\")]", crate::settings::theme()["row_selected"]);
    assert!(line("plain-p1").contains(&tint) && !line("plain-p1").contains(":hover"), "the shown row has the tint, also under the pointer: {tree}");
    assert!(!line("plain-p2").contains(&tint), "{tree}");
    assert!(!tree.contains(".w[Number(2.0)]"), "no bar: {tree}");
    let name = tree.lines().position(|l| l.trim() == "text \"api\"").unwrap();
    assert!(!tree.lines().nth(name - 1).unwrap().contains(".flex_1"), "the name keeps its width; the detail gives way: {tree}");
}

/// t-8mbryxol, t-2wh8mx8x: a toast is one line, its title then the start of its body; opened (here by a button it
/// waits on) it shows the body and a quiet detail line under the title. t-3hqsvc1f: on one line its tooltip has the
/// whole text, since the pointer never opens it.
#[gpui::test]
fn toast_shows_one_line_and_its_detail_when_open(cx: &mut TestAppContext) {
    cx.update(ktrlr_shell::init);
    let staged = Staged::new();
    let mut p = props();
    p.as_object_mut()
        .unwrap()
        .extend(json!({"title":"ktrlr-gate finished","body":"Fix the sidebar rows\nand more","detail":"hay-kot/ktrlr · Claude","level":"info","fitHeight":true}).as_object().unwrap().clone());
    let tree = describe(cx, &staged, "mods/toast", true, p.clone(), updates("current", "current"), None).unwrap();
    let at = |tree: &str, label: &str| tree.find(label).unwrap_or_else(|| panic!("{label} missing: {tree}"));
    let drawn: String = tree.lines().map(|line| line.split(" :tooltip[").next().unwrap_or_default()).collect::<Vec<_>>().join("\n");
    assert!(at(&drawn, "ktrlr-gate finished") < at(&drawn, "Fix the sidebar rows"), "{tree}");
    assert!(!drawn.contains("and more") && !drawn.contains("hay-kot/ktrlr · Claude"), "one line: the body's first line, no detail: {tree}");
    assert!(tree.contains(r#":tooltip[Str("Fix the sidebar rows\nand more\n\nhay-kot/ktrlr · Claude")]"#), "the tooltip has the whole text: {tree}");
    p["actions"] = json!([{ "label": "Copy", "name": "app.copy", "args": { "text": "x" } }]);
    let tree = describe(cx, &staged, "mods/toast", true, p, updates("current", "current"), None).unwrap();
    assert!(at(&tree, "ktrlr-gate finished") < at(&tree, "and more") && at(&tree, "and more") < at(&tree, "hay-kot/ktrlr · Claude"), "{tree}");
}

/// t-2wh8mx8x (round 2): each level's mark is a line icon in its status colour, never the accent: needs the alert
/// circle in `blocked`, error the x in `danger`, success the check in `working`, info a `muted` dot. No bar or tint.
#[gpui::test]
fn every_toast_level_has_its_own_mark_and_colour(cx: &mut TestAppContext) {
    cx.update(ktrlr_shell::init);
    let staged = Staged::new();
    let tree = |cx: &mut TestAppContext, level: &str| {
        let mut p = props();
        p.as_object_mut().unwrap().extend(json!({"title":"ktrlr-gate needs you","body":"approve Bash: rm -rf target","level":level,"fitHeight":true}).as_object().unwrap().clone());
        describe(cx, &staged, "mods/toast", true, p, updates("current", "current"), None).unwrap()
    };
    let theme = crate::settings::theme();
    for (level, icon, token) in [("needs", Some("alert.svg"), "blocked"), ("error", Some("x.svg"), "danger"), ("success", Some("circle-check.svg"), "working"), ("info", None, "muted")] {
        let tree = tree(cx, level);
        let ink = theme[token].clone().to_lowercase();
        assert!(tree.to_lowercase().contains(&ink), "{level}: drawn in {token}: {tree}");
        match icon {
            Some(icon) => assert!(tree.contains(&format!("icons/ui/{icon}")), "{level}: the {icon} mark: {tree}"),
            None => assert!(!tree.contains("icons/ui/alert.svg") && !tree.contains("circle-check"), "info: a dot, no icon: {tree}"),
        }
        assert!(!tree.contains("\"toast-bar\"") && !tree.contains("\"toast-tint\""), "{level}: no bar or tint: {tree}");
    }
    let accent = theme["accent"].clone().to_lowercase();
    assert!(!tree(cx, "info").to_lowercase().contains(&accent), "info never wears the accent (amber in hive, as needs is)");
}

/// t-2wh8mx8x (round 2): a toast that needs the person and can go to its agent shows the terminal icon button on one
/// line, with a tooltip, and focus on it opens the toast to its small "Go to agent" text button.
#[gpui::test]
fn a_needs_toast_offers_go_to_agent_as_an_icon(cx: &mut TestAppContext) {
    cx.update(ktrlr_shell::init);
    let staged = Staged::new();
    let mut p = props();
    p.as_object_mut()
        .unwrap()
        .extend(json!({"title":"api-retry needs you","body":"approve Bash","level":"needs","fitHeight":true,"action":{"name":"agent.focus","args":{"terminal":"t1"}}}).as_object().unwrap().clone());
    let tree = describe(cx, &staged, "mods/toast", true, p.clone(), updates("current", "current"), None).unwrap();
    let go = tree.lines().find(|l| l.contains("\"toast-go\"")).unwrap_or_else(|| panic!("no icon button: {tree}"));
    assert!(go.contains(":tooltip") || tree.contains("Go to agent"), "the icon says what it does: {tree}");
    assert!(tree.contains("icons/ui/terminal.svg"), "{tree}");
    assert!(!tree.contains("\"toast-go-text\""), "one line: no text button: {tree}");
    p["level"] = json!("info");
    let tree = describe(cx, &staged, "mods/toast", true, p, updates("current", "current"), None).unwrap();
    assert!(!tree.contains("\"toast-go\""), "an info toast goes there on a click, with no button: {tree}");
}

/// t-s12wrxrs: an empty sidebar section says so where its first row would be, where a first row starts, in the row's
/// inset and height, not pressed against the divider under its header.
#[gpui::test]
fn sidebar_empty_hints_take_a_rows_place(cx: &mut TestAppContext) {
    cx.update(ktrlr_shell::init);
    let staged = Staged::new();
    let tree = |cx: &mut TestAppContext, part: &str, empty: bool| {
        let mut values = fixture(true, json!({ "part": part }), updates("current", "current"));
        if empty {
            values.insert("agents".into(), json!([]));
            values.insert("terminals".into(), json!([]));
            values.insert("panes".into(), json!([]));
        }
        describe_with_values(cx, &staged, "mods/sidebar", values, None).unwrap()
    };
    let line = |tree: &str, id: &str| tree.lines().find(|l| l.contains(&format!(":id[Str(\"{id}"))).map(str::to_owned).unwrap_or_else(|| panic!("{id} missing: {tree}"));
    let attr = |line: &str, name: &str| line.split(&format!(" .{name}[")).nth(1).and_then(|r| r.split(']').next()).map(str::to_owned);
    let row = line(&tree(cx, "agents", false), "agent-t");
    for (part, id) in [("agents", "sidebar-agents-empty"), ("terminals", "sidebar-terminals-empty")] {
        let hint = line(&tree(cx, part, true), id);
        assert_eq!(attr(&hint, "mt"), attr(&row, "mt"), "{id} sits as far down as a row: {hint} / {row}");
        assert_eq!(attr(&hint, "px"), Some(format!("Number({:?})", crate::ui::section::EDGE)), "{id} starts under its section's title: {hint}");
        let px = |v: Option<String>| {
            v.and_then(|v| v.trim_start_matches("Number(").trim_end_matches(')').trim_matches(|c| c == '"' || c == 'p' || c == 'x' || c == ')').trim_start_matches("Str(\"").parse::<f32>().ok())
                .unwrap_or_else(|| panic!("{hint}"))
        };
        assert_eq!(2.0 * px(attr(&hint, "py")) + px(attr(&hint, "line_height")), px(attr(&row, "h")), "{id}: one line of it is a row tall: {hint} / {row}");
        assert!(!hint.contains(" .flex"), "{id} wraps, so it is not a flex row: {hint}");
    }
}

/// t-0lrz0fvx: the mod's sections draw in the columns of the Rust ones (`every_section_draws_in_the_same_columns`), which
/// measures positions; a mod's elements have none here, so this reads the insets they are given.
#[gpui::test]
fn the_sidebar_mods_sections_draw_in_the_shared_columns(cx: &mut TestAppContext) {
    use crate::ui::section::{EDGE, LABEL, LABEL_GAP, LEAF, PART_GAP, ROW, ROW_GAP};
    use crate::ui::tree::{ROW_HEIGHT, STEP};
    cx.update(ktrlr_shell::init);
    let staged = Staged::new();
    let program = json!({"key":"pi","name":"Pi","icon":null,"tint":true,"tile":"#334455","color":"#aabbcc","shell":false,"agent":true});
    let agent = |address: &str, status: &str| json!({"address":address,"space":"s1","tab":address,"space_name":"alpha","title":address,"color":null,"status":status,"program":program,"identified":true,"report":{"activity":null,"question":null},"focused":false});
    let helper = |address: &str, parent: Value| json!({"address":address,"name":address,"title":address,"argv":["pi"],"parent":parent,"labels":{},"state":"live","status":"blocked","report":{"app":"pi"},"program":program,"cwd":"/fixture/project"});
    let mut agents = fixture(true, json!({"part":"agents"}), updates("current", "current"));
    agents.insert("agents".into(), json!([agent("t1", "blocked"), agent("t2", "done")]));
    agents.insert("terminals".into(), json!([helper("t1", Value::Null), helper("t2", Value::Null), helper("t3", json!("t1"))]));
    // A focused helper opens its agent's helpers.
    agents.insert("focused".into(), json!({"agent": "t3"}));
    let mut terminals = fixture(true, json!({"part":"terminals"}), updates("current", "current"));
    let pane = json!({"pane":"p1","terminal":"t-p1","tab":"tab-p1","title":"zsh","name":null,"display":"api","detail":null,"cwd":"/srv/api","program":{"key":"zsh","name":"zsh","icon":null,"tint":false,"shell":true,"agent":false},"focused":false,"zoomed":false});
    terminals.insert("spaces".into(), json!([{"id":"terminals","index":1,"name":"~","folder":"","machine":null,"plain":true,"session":false,"branch":null,"active":true,"status":null,"tabs":[{"id":"tab-p1","index":1,"name":"shell","named":false,"active":true,"status":null,"panes":1,"zoomed":false}]}]));
    terminals.insert("panes".into(), json!([pane]));
    let agents = describe_with_values(cx, &staged, "mods/sidebar", agents, None).unwrap();
    let terminals = describe_with_values(cx, &staged, "mods/sidebar", terminals, None).unwrap();
    let check = |tree: &str, id: &str, want: &[(&str, f32)]| {
        let line = tree.lines().find(|l| l.contains(&format!(":id[Str(\"{id}"))).unwrap_or_else(|| panic!("{id} missing: {tree}"));
        for (name, value) in want {
            assert!(line.contains(&format!(" .{name}[Number({value:?})]")), "{id} has no .{name} {value}: {line}");
        }
    };
    let row = [("pl", ROW), ("pr", EDGE), ("h", ROW_HEIGHT), ("mt", ROW_GAP)];
    check(&agents, "sidebar-agents-heading", &[("px", EDGE)]);
    check(&agents, "agent-section-status-blocked", &[("px", EDGE), ("h", LABEL), ("mt", ROW_GAP)]);
    check(&agents, "agent-section-status-done", &[("px", EDGE), ("h", LABEL), ("mt", LABEL_GAP)]);
    check(&agents, "agent-t1", &row);
    check(&agents, "helper-t1-t3", &[("pl", ROW), ("pr", EDGE), ("h", LEAF)]);
    assert!(agents.contains(&format!(".w[Number({STEP:?})] .h[Number({LEAF:?})]")), "a helper hangs one step in from its agent: {agents}");
    check(&terminals, "sidebar-terminals-heading", &[("px", EDGE)]);
    check(&terminals, "plain-p1", &row);
    check(&terminals, "plain-p1", &[("gap", PART_GAP)]);
    // Row buttons show on hover only (Hayden, t-iyvqguru).
    check(&agents, "pin-t1", &[("opacity", 0.0)]);
    let backing = format!(".bg[Str(\"{}\")] .opacity[Number(0.0)]", crate::settings::theme()["row_step_solid"]);
    assert!(terminals.contains(&backing), "the X and its backing are hidden at rest: {terminals}");
}

/// t-whim4h90: the shown agent's row, and a shown helper's, keep the selection tint under the pointer.
#[gpui::test]
fn a_selected_agent_row_keeps_its_tint_under_the_pointer(cx: &mut TestAppContext) {
    cx.update(ktrlr_shell::init);
    let staged = Staged::new();
    let program = json!({"key":"pi", "name":"Pi", "icon":null, "tint":true, "tile":"#334455", "color":"#aabbcc", "shell":false, "agent":true});
    let agent = |address: &str, focused: bool| json!({"address":address,"pane":format!("p-{address}"),"space":"s1","space_name":"Local","tab":format!("tab-{address}"),"tab_index":1,"tab_name":address,"status":"working","app":"pi","program":program,"title":address,"seq":1,"focused":focused,"pinned":false});
    let terminal = |address: &str, parent: Option<&str>| json!({"address":address,"name":address,"title":address,"argv":["pi"],"parent":parent,"labels":{},"state":"live","status":"blocked","report":{"app":"pi"},"program":program,"cwd":"/fixture/project"});
    let mut values = fixture(true, json!({"part":"agents"}), updates("current", "current"));
    values.insert("agents".into(), json!([agent("t1", true), agent("t2", false)]));
    values.insert("terminals".into(), json!([terminal("t1", None), terminal("t2", None), terminal("t3", Some("t2")), terminal("t4", Some("t2"))]));
    values.insert("focused".into(), json!({"agent": "t3"}));
    let tree = describe_with_values(cx, &staged, "mods/sidebar", values, None).unwrap();
    let tint = format!(".bg[Str(\"{}\")]", crate::settings::theme()["row_selected"]);
    for (id, selected) in [("agent-t1", true), ("agent-t2", false), ("helper-t2-t3", true), ("helper-t2-t4", false)] {
        let row = tree.lines().find(|l| l.contains(&format!(":id[Str(\"{id}\")]"))).unwrap_or_else(|| panic!("{id} missing: {tree}"));
        assert_eq!((row.contains(&tint), row.contains(":hover")), (selected, !selected), "{id}: {row}");
    }
}

/// t-whim4h90: a mod and the Settings frame that are already open draw their selected row in the new theme's tint, on dark and
/// light themes of any hue. The app refreshes them after a change (`apply_look` in src/window.rs).
#[gpui::test]
fn an_open_mod_and_settings_take_a_new_themes_row_tint(cx: &mut TestAppContext) {
    cx.update(ktrlr_shell::init);
    let staged = Staged::new();
    let pane = json!({"pane":"p1","terminal":"t1","tab":"tab-p1","title":"zsh","name":null,"display":"api","detail":null,"cwd":"/srv/api","program":{"key":"zsh","name":"zsh","icon":null,"tint":false,"shell":true,"agent":false},"focused":true,"zoomed":false});
    let mut sidebar = fixture(true, json!({"part":"terminals"}), updates("current", "current"));
    sidebar.insert("spaces".into(), json!([{"id":"terminals","index":1,"name":"~","folder":"","machine":null,"plain":true,"session":false,"branch":null,"active":true,"status":null,"tabs":[{"id":"tab-p1","index":1,"name":"shell","named":false,"active":true,"status":null,"panes":1,"zoomed":false}]}]));
    sidebar.insert("panes".into(), json!([pane]));
    let mut look = props();
    look["section"] = json!("look");
    let mut settings = fixture(true, look, updates("current", "current"));
    settings.insert("unavailableLayoutOptions".into(), json!({}));
    let original = crate::settings::get();
    for (entry, id, mut values) in [("mods/sidebar", "plain-p1", sidebar), ("frame/settings", "st-s-look", settings)] {
        values.remove("theme");
        let host = module(values, Rc::default()).function("theme", |_| Ok(to_host(&serde_json::to_value(&*crate::settings::theme()).unwrap())));
        let policy = super::with_ui_module(Policy::new())
            .with_storage_path(staged.0.join(format!("live-{id}.json")))
            .with_capabilities(Capabilities::new().storage(true).read_roots([staged.0.clone()]))
            .with_host_module(host)
            .unwrap();
        let window = cx.add_window(|_, _| Empty);
        window
            .update(cx, |_, window, cx| {
                let mut session = DescriptionSession::load(ShellRuntime::new_isolated().unwrap(), staged.0.join(entry), policy, window, cx).unwrap();
                let mut seen = BTreeSet::new();
                for name in ["hive", "hive-light", "ink", "paper"] {
                    crate::settings::set(crate::settings::Settings { theme: name.into(), ..(*original).clone() });
                    let tint = crate::settings::theme()["row_selected"].clone();
                    let tree = session.describe(window, cx).unwrap();
                    let row = tree.lines().find(|l| l.contains(&format!(":id[Str(\"{id}\")]"))).unwrap_or_else(|| panic!("{id} missing: {tree}"));
                    assert!(row.contains(&format!(".bg[Str(\"{tint}\")]")), "{entry} in {name}: {row}");
                    seen.insert(tint);
                }
                assert_eq!(seen.len(), 4, "each theme has its own tint: {seen:?}");
            })
            .unwrap();
        window.update(cx, |_, window, _| window.remove_window()).unwrap();
        cx.run_until_parked();
    }
    crate::settings::set((*original).clone());
}

/// t-q6qdtv72: Settings sits on the theme's own page colour, its section list on the bars' colour and its
/// cards on the floating surface; the selected section is a quiet selection, as every tree.
#[gpui::test]
fn settings_uses_the_themes_surfaces_and_the_tint_for_what_is_selected(cx: &mut TestAppContext) {
    cx.update(ktrlr_shell::init);
    let staged = Staged::new();
    let mut p = props();
    p["section"] = json!("look");
    let values = fixture(true, p, updates("current", "current"));
    let t = values["theme"].clone();
    let tree = describe_with_values(cx, &staged, "frame/settings", values, None).unwrap();
    let line = |id: &str| tree.lines().find(|l| l.contains(&format!(":id[Str(\"{id}\")]"))).unwrap_or_else(|| panic!("{id} missing: {tree}")).to_owned();
    let has = |line: &str, attr: &str, token: &str| line.contains(&format!(".{attr}[Str({})]", t[token]));
    assert!(has(&line("settings"), "bg", "surface"), "Settings on the theme's page colour: {}", line("settings"));
    assert!(has(&line("st-nav"), "bg", "chrome"), "the section list on the bars' colour: {}", line("st-nav"));
    assert!(tree.lines().any(|l| l.contains(&format!(".rounded[Number({:.1})]", crate::ui::setting::RADIUS)) && has(l, "bg", "popover")), "cards on the floating surface: {tree}");
    let look: Vec<&str> = tree.lines().skip_while(|l| !l.contains(":id[Str(\"st-s-look\")]")).take(4).collect();
    assert!(has(look[0], "bg", "row_selected"), "the selected section is a quiet selection, not a filled pill: {look:?}");
    assert!(!look[0].contains(":hover"), "the pointer does not replace the tint: {look:?}");
    assert!(line("st-s-setup").contains(":hover"), "a row that is not selected shows the pointer: {tree}");
    assert!(!look.iter().any(|l| l.contains(".absolute")), "it has no bar: {look:?}");
    assert!(look.iter().filter(|l| has(l, "text_color", "foreground")).count() == 2, "its icon and title are the normal text colour: {look:?}");
}

#[gpui::test]
fn machine_update_lists_each_outdated_machine_with_its_version_and_the_hubs(cx: &mut TestAppContext) {
    cx.update(ktrlr_shell::init);
    let staged = Staged::new();
    let mut values = fixture(false, props(), updates("current", "current"));
    values.insert(
        "daemonMachines".into(),
        json!([
            {"name": "box", "link": "connected", "version": "0.0.9", "outdated": true},
            {"name": "cloud", "link": "not_installed", "outdated": true},
            {"name": "lab", "link": "connected", "version": "0.1.0", "outdated": false},
        ]),
    );
    let tree = describe_with_values(cx, &staged, "mods/machine-update", values, None).unwrap();
    assert!(tree.contains("mu-row-box") && tree.contains("ktrl 0.0.9 → 0.1.0 · connected"), "{tree}");
    assert!(tree.contains("mu-row-cloud") && tree.contains("not installed → 0.1.0 · ktrl not installed"), "{tree}");
    assert!(!tree.contains("mu-row-lab"), "a current machine is not listed: {tree}");
    let order: Vec<usize> = ["mu-dont-ask", "mu-later", "mu-update-all"].iter().map(|id| tree.find(id).unwrap()).collect();
    assert!(order.windows(2).all(|w| w[0] < w[1]), "Later before the primary Update all: {tree}");
    assert!(tree.contains("\"Update all\"") && tree.contains("\"Later\""), "buttons carry their labels: {tree}");
}

#[gpui::test]
fn settings_machines_show_the_channel_of_a_machine_that_runs_its_own_ktrlr(cx: &mut TestAppContext) {
    cx.update(ktrlr_shell::init);
    let staged = Staged::new();
    let mut p = props();
    p["section"] = json!("machines");
    let mut values = fixture(true, p, updates("current", "current"));
    values.insert(
        "daemonMachines".into(),
        json!([
            {"name": "linux-desk", "target": "me@linux-desk", "link": "connected", "version": "0.1.210", "owner": "app", "channel": "stable", "outdated": false},
            {"name": "vps", "target": "me@vps", "link": "connected", "version": "0.0.9", "owner": "ktrl", "outdated": true},
        ]),
    );
    let tree = describe_with_values(cx, &staged, "frame/settings", values, Some("this.loaded = true;")).unwrap();
    assert!(tree.contains("st-m-channel-linux-desk") && tree.contains("Stable"), "an app-owned machine shows its channel: {tree}");
    assert!(tree.contains("st-m-channel-local"), "This computer shows this app's channel: {tree}");
    assert!(tree.contains("Updates itself with its own Ktrlr."), "{tree}");
    assert!(!tree.contains("st-m-channel-vps"), "a ktrl-owned machine has no channel: {tree}");
    assert!(tree.contains("st-m-update-vps"), "{tree}");
}

/// Draws until the Markdown parsed, then says where the copy button of the block that holds `code` starts.
fn copy_button_top(context: &mut gpui::VisualTestContext, code: &str) -> gpui::Pixels {
    use std::hash::{Hash, Hasher};

    for _ in 0..3 {
        context.run_until_parked();
        context.update(|window, cx| window.draw(cx).clear(cx));
    }
    let found = [code.to_owned(), format!("{code}\n")].iter().find_map(|code| {
        let mut hash = std::collections::hash_map::DefaultHasher::new();
        code.as_str().hash(&mut hash);
        context.debug_bounds(format!("copy-{:x}", hash.finish()).leak())
    });
    found.expect("the block has a copy button").top()
}

fn mount_text_views(cx: &mut TestAppContext, staged: &Staged, views: &str) -> gpui::VisualTestContext {
    cx.update(ktrlr_shell::init);
    cx.update(|cx| ktrlr_shell::set_markdown_host(cx, crate::markdown::body::for_mods));
    let main = format!(
        r##"
import {{ View, div }} from "gpui-kit";
import {{ TextView }} from "gpui-base";
export default class Demo extends View {{
  render() {{
    return div().w(400){views};
  }}
}}
"##
    );
    std::fs::write(staged.0.join("main.js"), main).unwrap();
    mount_staged(cx, staged)
}

#[gpui::test]
fn a_mod_markdown_code_block_gets_the_apps_padding(cx: &mut TestAppContext) {
    let staged = Staged::new();
    let mut context = mount_text_views(cx, &staged, r#".child(TextView.markdown("text", "```sh\none\n```\n\n```sh\ntwo\n```\n"))"#);
    let mut step = || copy_button_top(&mut context, "two") - copy_button_top(&mut context, "one");
    let bare = step();
    cx.update(super::apply_theme);
    assert_eq!(step() - bare, crate::settings::z(24.0), "12 px over the code and 12 under it");
}

/// An HTML view has no header row: the block itself keeps room over the code for the language in its corner.
#[gpui::test]
fn a_mod_html_code_block_keeps_the_room_for_its_language(cx: &mut TestAppContext) {
    let staged = Staged::new();
    let views = r#".child(TextView.html("html", "<pre><code class=\"language-sh\">one</code></pre>")).child(TextView.markdown("text", "```sh\ntwo\n```\n"))"#;
    let mut context = mount_text_views(cx, &staged, views);
    let bare = copy_button_top(&mut context, "two");
    cx.update(super::apply_theme);
    assert_eq!(copy_button_top(&mut context, "two"), bare, "the HTML block over it is as tall as before");
}

#[gpui::test]
fn a_mod_markdown_code_block_gets_the_apps_copy_button(cx: &mut TestAppContext) {
    use std::hash::{Hash, Hasher};

    cx.update(ktrlr_shell::init);
    cx.update(|cx| ktrlr_shell::set_markdown_host(cx, crate::markdown::body::for_mods));
    let staged = Staged::new();
    std::fs::write(
        staged.0.join("main.js"),
        r##"
import { View, div } from "gpui-kit";
import { TextView } from "gpui-base";
export default class Demo extends View {
  render() {
    return div().w(400).child(TextView.markdown("text", "Run:\n\n```sh\nktrl task list\n```\n"));
  }
}
"##,
    )
    .unwrap();
    let mut context = mount_staged(cx, &staged);
    context.run_until_parked();
    context.update(|window, cx| window.draw(cx).clear(cx));
    let selector = |code: &str| {
        let mut hash = std::collections::hash_map::DefaultHasher::new();
        code.hash(&mut hash);
        format!("copy-{:x}", hash.finish())
    };
    let found = ["ktrl task list", "ktrl task list\n"].iter().any(|code| context.debug_bounds(selector(code).leak()).is_some());
    assert!(found, "the code block has the app's copy button");
}
