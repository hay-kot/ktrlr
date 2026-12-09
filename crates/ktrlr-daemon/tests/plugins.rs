//! Plugin collections, their problems and the per-machine switches, over the socket.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use ktrlr_daemon::{Daemon, DaemonOptions, Listener, Stream};
use ktrlr_proto::{GENERATION, Paths};
use serde_json::{Value, json};

const TIMEOUT: Duration = Duration::from_secs(30);

struct Harness {
    dir: tempfile::TempDir,
    paths: Paths,
    daemon: Daemon,
}

impl Harness {
    /// A daemon whose `daemon.json` is `config` (none: no file, so the daemon makes its default collection).
    fn start(config: Option<Value>) -> Self {
        Self::start_with(config, |_| {})
    }

    /// Like `start`, with `setup` run on the paths before the daemon opens, so its first read sees the files.
    fn start_with(config: Option<Value>, setup: impl FnOnce(&Paths)) -> Self {
        // /tmp keeps the socket path under sun_path's limit; Windows' temp folder is short enough.
        let tmp = if cfg!(windows) { std::env::temp_dir() } else { "/tmp".into() };
        let dir = tempfile::Builder::new().prefix("kp").tempdir_in(tmp).unwrap();
        let paths = Paths::under(dir.path());
        std::fs::create_dir_all(&paths.run_dir).unwrap();
        std::fs::create_dir_all(&paths.config_home).unwrap();
        if let Some(config) = config {
            std::fs::write(paths.config_home.join("daemon.json"), config.to_string()).unwrap();
        }
        setup(&paths);
        let mut options = DaemonOptions::new(paths.clone());
        options.built_in_plugin = false;
        let daemon = Daemon::open(options).unwrap();
        let listener = Listener::bind(&paths.socket).unwrap();
        let serving = daemon.clone();
        std::thread::spawn(move || serving.serve(listener));
        Harness { dir, paths, daemon }
    }

    fn conn(&self) -> Conn {
        let stream = Stream::connect(&self.paths.socket).unwrap();
        stream.set_read_timeout(Some(TIMEOUT)).unwrap();
        stream.set_write_timeout(Some(TIMEOUT)).unwrap();
        let mut conn = Conn { reader: BufReader::new(stream.try_clone().unwrap()), stream, next_id: 0 };
        conn.call("hello", json!({"generation": GENERATION})).unwrap();
        conn
    }

    fn dir(&self, name: &str) -> PathBuf {
        let path = self.dir.path().join(name);
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    fn config_file(&self, name: &str) -> PathBuf {
        self.paths.config_home.join(name)
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        self.daemon.stop();
    }
}

struct Conn {
    stream: Stream,
    reader: BufReader<Stream>,
    next_id: u64,
}

impl Conn {
    fn read(&mut self) -> Value {
        let mut line = String::new();
        let n = self.reader.read_line(&mut line).expect("a line before the read timeout");
        assert!(n > 0, "the connection closed");
        serde_json::from_str(&line).unwrap()
    }

    fn call(&mut self, method: &str, params: Value) -> Result<Value, Value> {
        self.next_id += 1;
        let id = self.next_id;
        writeln!(self.stream, "{}", json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})).unwrap();
        loop {
            let mut reply = self.read();
            if reply["id"] != json!(id) {
                continue;
            }
            return match reply.get_mut("error") {
                Some(error) => Err(error.take()),
                None => Ok(reply["result"].take()),
            };
        }
    }

    fn event_until(&mut self, kind: &str) -> Value {
        let deadline = Instant::now() + TIMEOUT;
        while Instant::now() < deadline {
            let line = self.read();
            if line["method"] == "event" && line["params"]["type"] == kind {
                return line["params"]["data"].clone();
            }
        }
        panic!("no {kind} event");
    }
}

fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + TIMEOUT;
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn index(name: &str, entries: &str) -> String {
    format!("schema: 1\nname: {name}\nplugins:\n{entries}")
}

fn entry(name: &str, folder: &str) -> String {
    format!("  - {{name: {name}, folder: {folder}, description: \"{name} plugin\"}}\n")
}

fn write_index(collection: &Path, text: &str) {
    std::fs::write(collection.join("ktrlr-plugins.yaml"), text).unwrap();
}

fn plugins(conn: &mut Conn) -> Vec<Value> {
    conn.call("plugin.list", json!({})).unwrap()["plugins"].as_array().unwrap().clone()
}

fn row(conn: &mut Conn, collection: &str, name: &str) -> Value {
    plugins(conn).into_iter().find(|p| p["collection"] == collection && p["name"] == name).unwrap_or_else(|| panic!("no {collection}/{name}"))
}

fn kinds(row: &Value) -> Vec<&str> {
    row["problems"].as_array().unwrap().iter().map(|p| p["kind"].as_str().unwrap()).collect()
}

fn messages(row: &Value) -> String {
    row["problems"].as_array().unwrap().iter().map(|p| p["message"].as_str().unwrap()).collect::<Vec<_>>().join("; ")
}

fn collections(conn: &mut Conn) -> Vec<Value> {
    conn.call("plugin_collection.list", json!({})).unwrap()["collections"].as_array().unwrap().clone()
}

fn collection_named(conn: &mut Conn, name: &str) -> Option<Value> {
    collections(conn).into_iter().find(|c| c["name"] == name)
}

#[test]
fn each_broken_entry_shows_its_problem_on_that_entry_and_the_rest_keep_working() {
    let h = Harness::start(Some(json!({"plugins": {"collections": []}})));
    let (first, second, outside) = (h.dir("first"), h.dir("second"), h.dir("outside"));
    for folder in ["good", "brokenyaml", "dup"] {
        std::fs::create_dir_all(first.join(folder)).unwrap();
    }
    std::fs::write(first.join("good/plugin.yaml"), "schema: 1\nbin: [bin/x]\n").unwrap();
    std::fs::create_dir_all(first.join("good/bin")).unwrap();
    std::fs::write(first.join("good/bin/x"), "#!/bin/sh\n").unwrap();
    #[cfg(unix)]
    std::fs::set_permissions(first.join("good/bin/x"), std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    std::fs::write(first.join("brokenyaml/plugin.yaml"), "name: nope\n").unwrap();
    let locked = first.join("locked");
    std::fs::create_dir_all(&locked).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
    }
    let cannot_read_locked = std::fs::read_dir(&locked).is_err();
    let nowhere = outside.join("nowhere");
    write_index(
        &first,
        &index(
            "first",
            &format!(
                "{}  - {{name: Bad_Name, folder: x, description: d}}\n  - {{name: nodesc, folder: nodesc}}\n{}  - {{name: gone, folder: gone, description: d}}\n  - {{name: far, path: '{}', description: d}}\n{}{}",
                entry("good", "good"),
                entry("brokenyaml", "brokenyaml"),
                nowhere.display(),
                entry("locked", "locked"),
                entry("dup", "dup"),
            ),
        ),
    );
    std::fs::create_dir_all(second.join("dup")).unwrap();
    write_index(&second, &index("second", &format!("{}  - {{name: theirs, path: '{}', description: d}}\n", entry("dup", "dup"), outside.display())));

    let mut conn = h.conn();
    for path in [&first, &second] {
        conn.call("plugin_collection.add", json!({"path": path.to_str().unwrap()})).unwrap();
    }

    let good = row(&mut conn, "first", "good");
    assert_eq!((good["state"].as_str(), kinds(&good)), (Some("ok"), vec![]), "{good}");
    assert_eq!(good["origin"], "mine");

    let bad_name = row(&mut conn, "first", "Bad_Name");
    assert_eq!((kinds(&bad_name), bad_name["state"].as_str(), bad_name["enabled"].clone()), (vec!["entry"], Some("problem"), json!(false)));
    assert!(messages(&bad_name).contains("not a plugin name"), "{bad_name}");
    let nodesc = row(&mut conn, "first", "nodesc");
    assert!(kinds(&nodesc) == ["entry"] && messages(&nodesc).contains("description is missing"), "{nodesc}");

    let yaml = row(&mut conn, "first", "brokenyaml");
    assert_eq!(kinds(&yaml), ["plugin_yaml"], "{yaml}");
    assert!(messages(&yaml).contains("belongs in the collection index"), "{yaml}");
    assert_eq!(yaml["state"], "problem");

    let gone = row(&mut conn, "first", "gone");
    assert_eq!(kinds(&gone), ["folder_missing"], "{gone}");
    let far = row(&mut conn, "first", "far");
    assert_eq!(kinds(&far), ["path_missing"], "{far}");
    assert!(messages(&far).contains("path missing"), "{far}");

    let theirs = row(&mut conn, "second", "theirs");
    assert_eq!((kinds(&theirs), theirs["origin"].clone()), (vec!["outside_path"], json!("collection")), "{theirs}");
    assert!(messages(&theirs).contains("collection that is not yours"), "{theirs}");

    assert!(cannot_read_locked || cfg!(windows) || !cfg!(unix), "a test that runs as root cannot lock a folder");
    if cannot_read_locked {
        let locked_row = row(&mut conn, "first", "locked");
        assert_eq!(kinds(&locked_row), ["unreadable"], "{locked_row}");
        assert!(messages(&locked_row).contains("unreadable folder"), "{locked_row}");
    }

    let dup = plugins(&mut conn).into_iter().filter(|p| p["name"] == "dup").collect::<Vec<_>>();
    assert_eq!(dup.len(), 2, "{dup:?}");
    assert_eq!((dup[0]["collection"].clone(), kinds(&dup[0])), (json!("first"), vec![]));
    assert_eq!((dup[1]["collection"].clone(), kinds(&dup[1])), (json!("second"), vec!["duplicate"]));
    assert_eq!(messages(&dup[1]), "id taken by first/dup");

    let shown = conn.call("plugin.show", json!({"plugin": "good"})).unwrap();
    assert_eq!((shown["name"].clone(), shown["manifest"]["bin"].clone(), shown["index_entry"]["folder"].clone()), (json!("good"), json!(["bin/x"]), json!("good")));
    let shown = conn.call("plugin.show", json!({"plugin": "brokenyaml"})).unwrap();
    assert_eq!(shown["manifest"], Value::Null);

    assert!(conn.call("daemon.status", json!({})).is_ok(), "the daemon still serves other ops");
    assert!(conn.call("repo.list", json!({})).is_ok());
    let ktrlr = row_named(&mut conn, "ktrlr");
    assert_eq!((ktrlr["origin"].clone(), ktrlr["enabled"].clone(), ktrlr["can_toggle"].clone(), ktrlr["state"].clone()), (json!("built-in"), json!(true), json!(false), json!("ok")));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
}

fn row_named(conn: &mut Conn, name: &str) -> Value {
    plugins(conn).into_iter().find(|p| p["name"] == name).unwrap_or_else(|| panic!("no plugin {name}"))
}

#[test]
fn a_broken_index_keeps_the_last_good_copy_and_leaves_other_collections_alone() {
    let h = Harness::start(Some(json!({"plugins": {"collections": []}})));
    let (one, two) = (h.dir("one"), h.dir("two"));
    for folder in ["a", "b"] {
        std::fs::create_dir_all(one.join(folder)).unwrap();
    }
    std::fs::create_dir_all(two.join("c")).unwrap();
    write_index(&one, &index("one", &(entry("a", "a") + &entry("b", "b"))));
    write_index(&two, &index("two", &entry("c", "c")));
    let mut conn = h.conn();
    for path in [&one, &two] {
        conn.call("plugin_collection.add", json!({"path": path.to_str().unwrap()})).unwrap();
    }
    assert_eq!(plugins(&mut conn).len(), 4, "a, b, c and the built-in plugin");

    write_index(&one, "schema: 1\nname: [broken\n");
    wait_for("the broken index to show", || collection_named(&mut conn, "one").is_some_and(|c| c["problems"].as_array().is_some_and(|p| !p.is_empty())));
    let broken = collection_named(&mut conn, "one").unwrap();
    assert_eq!(broken["problems"][0]["kind"], "index");
    assert_eq!(broken["plugins"], 2, "the last good index still lists its plugins");
    assert_eq!(row(&mut conn, "one", "a")["state"], "ok");
    assert_eq!(row(&mut conn, "two", "c")["state"], "ok");

    write_index(&one, &index("one", &entry("a", "a")));
    wait_for("the fixed index to read", || collection_named(&mut conn, "one").is_some_and(|c| c["problems"].as_array().unwrap().is_empty() && c["plugins"] == 1));
    assert!(plugins(&mut conn).iter().all(|p| p["name"] != "b"), "the fixed index no longer lists b");
}

#[test]
fn a_plugin_that_shows_up_in_a_known_collection_is_new_and_disabled_and_the_switch_round_trips() {
    let h = Harness::start(Some(json!({"plugins": {"collections": []}})));
    let collection = h.dir("lab");
    for folder in ["a", "later"] {
        std::fs::create_dir_all(collection.join(folder)).unwrap();
    }
    write_index(&collection, &index("lab", &entry("a", "a")));
    let mut conn = h.conn();
    let mut events = h.conn();
    events.call("events.subscribe", json!({"topics": ["plugins"]})).unwrap();
    conn.call("plugin_collection.add", json!({"path": collection.to_str().unwrap()})).unwrap();
    let first = row(&mut conn, "lab", "a");
    assert_eq!((first["enabled"].clone(), first["new"].clone(), first["state"].clone()), (json!(true), json!(false), json!("ok")), "a collection the person adds starts enabled");

    write_index(&collection, &index("lab", &(entry("a", "a") + &entry("later", "later") + &entry("missing", "missing"))));
    loop {
        let changed = events.event_until("plugin.changed");
        assert_eq!(changed["machine"], "local");
        if plugins(&mut conn).iter().any(|p| p["name"] == "later") {
            break;
        }
    }
    let later = row(&mut conn, "lab", "later");
    assert_eq!((later["enabled"].clone(), later["new"].clone(), later["state"].clone()), (json!(false), json!(true), json!("disabled")), "{later}");

    let enabled = conn.call("plugin.enable", json!({"plugin": "later"})).unwrap();
    assert_eq!((enabled["enabled"].clone(), enabled["new"].clone(), enabled["state"].clone()), (json!(true), json!(false), json!("ok")));
    let file: Value = serde_json::from_str(&std::fs::read_to_string(h.config_file("plugins.json")).unwrap()).unwrap();
    assert_eq!(file, json!({"plugins": {"later": {"enabled": true}}}));
    let disabled = conn.call("plugin.disable", json!({"plugin": "later"})).unwrap();
    assert_eq!((disabled["enabled"].clone(), disabled["new"].clone(), disabled["state"].clone()), (json!(false), json!(false), json!("disabled")));
    let file: Value = serde_json::from_str(&std::fs::read_to_string(h.config_file("plugins.json")).unwrap()).unwrap();
    assert_eq!(file["plugins"]["later"], json!({"enabled": false}));

    let refused = conn.call("plugin.enable", json!({"plugin": "ktrlr"})).unwrap_err();
    assert!(refused["message"].as_str().unwrap().contains("always on"), "{refused}");
    assert_eq!(conn.call("plugin.enable", json!({"plugin": "nothing"})).unwrap_err()["data"]["kind"], "not_found");
    let blocked = conn.call("plugin.enable", json!({"plugin": "missing"})).unwrap_err();
    assert!(blocked["message"].as_str().unwrap().contains("blocks"), "{blocked}");
    assert!(!std::fs::read_to_string(h.config_file("plugins.json")).unwrap().contains("missing"), "a refused switch writes nothing");
}

#[test]
fn plugins_json_edits_apply_live_and_a_bad_edit_keeps_the_last_good_switches() {
    let h = Harness::start(Some(json!({"plugins": {"collections": []}})));
    let collection = h.dir("lab");
    std::fs::create_dir_all(collection.join("a")).unwrap();
    write_index(&collection, &index("lab", &entry("a", "a")));
    let mut conn = h.conn();
    conn.call("plugin_collection.add", json!({"path": collection.to_str().unwrap()})).unwrap();
    assert_eq!(row(&mut conn, "lab", "a")["enabled"], true);

    std::fs::write(h.config_file("plugins.json"), r#"{"plugins": {"a": {"enabled": false}}}"#).unwrap();
    wait_for("the hand edit to apply", || row(&mut conn, "lab", "a")["enabled"] == false);

    std::fs::write(h.config_file("plugins.json"), r#"{"plugins": {"a": {"enabled": "maybe"}}}"#).unwrap();
    wait_for("plugins.error to name the file", || std::fs::read_to_string(h.config_file("plugins.error")).is_ok_and(|text| text.contains("plugins.json")));
    assert_eq!(row(&mut conn, "lab", "a")["enabled"], false, "the last good switches stay");
    let refused = conn.call("plugin.enable", json!({"plugin": "a"})).unwrap_err();
    assert!(refused["message"].as_str().unwrap().contains("nothing changed"), "{refused}");

    // An editor that saves in place truncates first, and some delete before they write: neither resets the switches.
    std::fs::write(h.config_file("plugins.json"), "").unwrap();
    wait_for("plugins.error to say the file is empty", || std::fs::read_to_string(h.config_file("plugins.error")).is_ok_and(|text| text.contains("is empty")));
    assert_eq!(row(&mut conn, "lab", "a")["enabled"], false, "an empty file keeps the last good switches");
    std::fs::remove_file(h.config_file("plugins.json")).unwrap();
    wait_for("plugins.error to say the file is gone", || std::fs::read_to_string(h.config_file("plugins.error")).is_ok_and(|text| text.contains("is gone")));
    assert_eq!(row(&mut conn, "lab", "a")["enabled"], false, "a deleted file keeps the last good switches");

    std::fs::write(h.config_file("plugins.json"), "{}").unwrap();
    wait_for("the error to clear", || !h.config_file("plugins.error").exists());
    wait_for("the default to come back", || row(&mut conn, "lab", "a")["enabled"] == true);
}

#[test]
fn plugins_collections_in_daemon_json_reload_live_and_a_bad_entry_does_not_reject_the_file() {
    let h = Harness::start(Some(json!({"plugins": {"collections": []}})));
    let (one, two) = (h.dir("one"), h.dir("two"));
    write_index(&one, &index("one", ""));
    write_index(&two, &index("two", ""));
    let mut conn = h.conn();
    assert!(collections(&mut conn).is_empty(), "an explicit [] means no collections");
    assert!(!h.paths.config_home.join("plugins").exists(), "and no default collection is made");

    let file = h.config_file("daemon.json");
    std::fs::write(&file, json!({"plugins": {"collections": [one.to_str().unwrap()]}}).to_string()).unwrap();
    wait_for("collection one", || collection_named(&mut conn, "one").is_some());
    assert_eq!(collections(&mut conn)[0]["own"], true);

    let bad_entries = json!(["", "relative/dir", one.to_str().unwrap(), two.to_str().unwrap(), format!("{}/", two.display())]);
    std::fs::write(&file, json!({"plugins": {"collections": bad_entries}}).to_string()).unwrap();
    wait_for("collection two", || collection_named(&mut conn, "two").is_some());
    let rows = collections(&mut conn);
    let problems: Vec<Vec<&str>> = rows.iter().map(kinds).collect();
    assert_eq!(problems, [vec!["index"], vec!["index"], vec![], vec![], vec!["duplicate"]], "{rows:?}");
    assert!(!h.config_file("daemon.error").exists(), "a bad entry does not reject daemon.json");
    assert_eq!((rows[2]["own"].clone(), rows[3]["own"].clone()), (json!(false), json!(false)));

    std::fs::write(&file, r#"{"plugins": {"collections": "not a list"}}"#).unwrap();
    wait_for("daemon.error", || h.config_file("daemon.error").is_file());
    assert_eq!(collections(&mut conn).len(), 5, "the last good config stays");

    std::fs::write(&file, json!({"plugins": {"collections": []}}).to_string()).unwrap();
    wait_for("no collections", || collections(&mut conn).is_empty());
}

#[test]
fn an_index_title_edit_under_a_running_daemon_changes_the_row_title_live_and_keeps_the_id() {
    let h = Harness::start(Some(json!({"plugins": {"collections": []}})));
    let collection = h.dir("team");
    for folder in ["ktrlr-gtm", "recipinned-gtm"] {
        std::fs::create_dir_all(collection.join(folder)).unwrap();
    }
    write_index(&collection, &index("team", &(entry("ktrlr-gtm", "ktrlr-gtm") + &entry("recipinned-gtm", "recipinned-gtm"))));
    let mut conn = h.conn();
    let mut events = h.conn();
    events.call("events.subscribe", json!({"topics": ["plugins"]})).unwrap();
    conn.call("plugin_collection.add", json!({"path": collection.to_str().unwrap()})).unwrap();
    assert!(row(&mut conn, "team", "ktrlr-gtm").get("title").is_none(), "no title: the row leaves it out and shows the id");

    let titled = |name: &str, title: &str| format!("  - {{name: {name}, title: {title}, folder: {name}, description: \"{name} plugin\"}}\n");
    write_index(&collection, &index("team", &(titled("ktrlr-gtm", "GTM") + &titled("recipinned-gtm", "GTM"))));
    loop {
        events.event_until("plugin.changed");
        if row(&mut conn, "team", "ktrlr-gtm")["title"] == "GTM" {
            break;
        }
    }
    let shown: Vec<(Value, Value, Value)> = plugins(&mut conn).into_iter().filter(|p| p["collection"] == "team").map(|p| (p["name"].clone(), p["title"].clone(), p["state"].clone())).collect();
    assert_eq!(shown, [(json!("ktrlr-gtm"), json!("GTM"), json!("ok")), (json!("recipinned-gtm"), json!("GTM"), json!("ok"))], "a shared title is no problem: the ids stay apart");
    assert_eq!(conn.call("plugin.disable", json!({"plugin": "recipinned-gtm"})).unwrap()["title"], "GTM", "ops still take the id");

    write_index(&collection, &index("team", &(titled("ktrlr-gtm", "Ktrlr GTM") + &entry("recipinned-gtm", "recipinned-gtm"))));
    wait_for("the renamed and dropped titles", || {
        let (a, b) = (row(&mut conn, "team", "ktrlr-gtm"), row(&mut conn, "team", "recipinned-gtm"));
        a["title"] == "Ktrlr GTM" && b.get("title").is_none()
    });

    write_index(&collection, &index("team", &format!("  - {{name: ktrlr-gtm, title: [GTM], folder: ktrlr-gtm, description: d}}\n")));
    wait_for("the bad title to show as a problem", || row(&mut conn, "team", "ktrlr-gtm")["state"] == "problem");
    assert!(messages(&row(&mut conn, "team", "ktrlr-gtm")).contains("title must be"));
}

#[test]
fn without_plugins_collections_the_daemon_makes_a_collection_with_a_personal_plugin_and_remembers_it() {
    let h = Harness::start(None);
    let mut conn = h.conn();
    let personal = h.paths.config_home.join("plugins").join("personal");
    assert!(personal.join("personal").is_dir());
    assert_eq!(
        std::fs::read_to_string(personal.join("ktrlr-plugins.yaml")).unwrap(),
        "schema: 1\nname: personal\nplugins:\n  - name: personal\n    folder: personal\n    description: Your own workspaces and workflows.\n"
    );
    let config: Value = serde_json::from_str(&std::fs::read_to_string(h.config_file("daemon.json")).unwrap()).unwrap();
    assert_eq!(config["plugins"]["collections"], json!([personal.to_str().unwrap()]));

    let plugin = row(&mut conn, "personal", "personal");
    assert_eq!((plugin["origin"].clone(), plugin["enabled"].clone(), plugin["state"].clone(), plugin["new"].clone()), (json!("mine"), json!(true), json!("ok"), json!(false)), "{plugin}");
    assert_eq!(plugin["description"], "Your own workspaces and workflows.");
    let own = collection_named(&mut conn, "personal").unwrap();
    assert_eq!((own["own"].clone(), own["plugins"].clone(), own["path"].clone()), (json!(true), json!(1), json!(personal.to_str().unwrap())));
}

#[test]
fn an_index_the_person_already_made_in_the_default_place_is_never_overwritten() {
    let tmp = if cfg!(windows) { std::env::temp_dir() } else { "/tmp".into() };
    let dir = tempfile::Builder::new().prefix("kp").tempdir_in(tmp).unwrap();
    let personal = dir.path().join("config/plugins/personal");
    std::fs::create_dir_all(&personal).unwrap();
    std::fs::write(personal.join("ktrlr-plugins.yaml"), "schema: 1\nname: mine\n").unwrap();
    let paths = Paths::under(dir.path());
    std::fs::create_dir_all(&paths.run_dir).unwrap();
    let mut options = DaemonOptions::new(paths.clone());
    options.built_in_plugin = false;
    let daemon = Daemon::open(options).unwrap();
    assert_eq!(std::fs::read_to_string(personal.join("ktrlr-plugins.yaml")).unwrap(), "schema: 1\nname: mine\n");
    assert!(!personal.join("personal").exists());
    assert!(std::fs::read_to_string(paths.config_home.join("daemon.json")).unwrap().contains("collections"));
    daemon.stop();
}

#[test]
fn a_collection_is_added_and_removed_by_name_or_path_and_the_refusals_say_why() {
    let h = Harness::start(Some(json!({"plugins": {"collections": []}})));
    let (good, empty) = (h.dir("good"), h.dir("empty"));
    write_index(&good, &index("good", ""));
    let mut conn = h.conn();

    let added = conn.call("plugin_collection.add", json!({"path": good.to_str().unwrap()})).unwrap();
    assert_eq!((added["name"].clone(), added["own"].clone(), added["machine"].clone()), (json!("good"), json!(true), json!("local")));
    let again = conn.call("plugin_collection.add", json!({"path": format!("{}/", good.display())})).unwrap_err();
    assert!(again["message"].as_str().unwrap().contains("already"), "{again}");
    let no_index = conn.call("plugin_collection.add", json!({"path": empty.to_str().unwrap()})).unwrap_err();
    assert!(no_index["message"].as_str().unwrap().contains("ktrlr-plugins.yaml"), "{no_index}");
    assert!(no_index["data"]["hint"].as_str().unwrap().contains("default collection"), "{no_index}");
    let no_folder = conn.call("plugin_collection.add", json!({"path": h.dir("x").join("nope").to_str().unwrap()})).unwrap_err();
    assert!(no_folder["message"].as_str().unwrap().contains("not a folder"), "{no_folder}");
    let relative = conn.call("plugin_collection.add", json!({"path": "relative"})).unwrap_err();
    assert!(relative["message"].as_str().unwrap().contains("absolute"), "{relative}");
    let config: Value = serde_json::from_str(&std::fs::read_to_string(h.config_file("daemon.json")).unwrap()).unwrap();
    assert_eq!(config["plugins"]["collections"], json!([good.to_str().unwrap()]), "a refusal writes nothing");

    assert_eq!(conn.call("plugin_collection.remove", json!({"collection": "nothing"})).unwrap_err()["data"]["kind"], "not_found");
    let removed = conn.call("plugin_collection.remove", json!({"collection": "good"})).unwrap();
    assert_eq!((removed["name"].clone(), removed["path"].clone()), (json!("good"), json!(good.to_str().unwrap())));
    assert!(collections(&mut conn).is_empty());
    assert!(good.join("ktrlr-plugins.yaml").is_file(), "the folder stays");

    conn.call("plugin_collection.add", json!({"path": good.to_str().unwrap()})).unwrap();
    conn.call("plugin_collection.remove", json!({"collection": good.to_str().unwrap()})).unwrap();
    assert!(collections(&mut conn).is_empty());
}

#[test]
fn mod_roots_name_the_mods_and_layouts_of_enabled_plugins_and_a_broken_mod_is_a_problem() {
    let h = Harness::start(Some(json!({"plugins": {"collections": []}})));
    let collection = h.dir("mine");
    for (plugin, mods) in [("scratch", &["plain"][..]), ("orchestration", &["board", "approvals"][..]), ("off", &["ghost"][..])] {
        for name in mods {
            let dir = collection.join(plugin).join("mods").join(name);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("main.js"), "export default () => null").unwrap();
        }
    }
    std::fs::create_dir_all(collection.join("orchestration/layouts")).unwrap();
    std::fs::write(collection.join("orchestration/layouts/orchestrate.json"), "{}").unwrap();
    std::fs::create_dir_all(collection.join("empty")).unwrap();
    write_index(&collection, &format!("schema: 1\nname: mine\nplugins:\n{}{}{}{}", entry("scratch", "scratch"), entry("orchestration", "orchestration"), entry("off", "off"), entry("empty", "empty")));
    let mut conn = h.conn();
    conn.call("plugin_collection.add", json!({"path": collection.to_str().unwrap()})).unwrap();
    conn.call("plugin.disable", json!({"plugin": "off"})).unwrap();

    let roots = |conn: &mut Conn| conn.call("plugin.mod_roots", json!({})).unwrap();
    let out = roots(&mut conn);
    assert_eq!(out["machine"], "local");
    let path = |p: &str| json!(p.split('/').fold(collection.clone(), |folder, part| folder.join(part)).to_str().unwrap());
    assert_eq!(
        out["roots"],
        json!([
            {"plugin": "scratch", "mods": path("scratch/mods"), "layouts": null},
            {"plugin": "orchestration", "mods": path("orchestration/mods"), "layouts": path("orchestration/layouts")},
        ]),
        "a disabled plugin and one without mods or layouts have no row"
    );
    assert!(row(&mut conn, "mine", "orchestration")["problems"].as_array().unwrap().is_empty());

    std::fs::write(collection.join("orchestration/mods/board/mod.json"), "{ not json").unwrap();
    roots(&mut conn);
    let broken = row(&mut conn, "mine", "orchestration");
    let problems = broken["problems"].as_array().unwrap();
    assert_eq!(problems.len(), 1, "{broken}");
    assert_eq!((problems[0]["piece"].as_str(), broken["state"].as_str()), (Some("mod:board"), Some("problem")), "{broken}");
    assert!(problems[0]["message"].as_str().unwrap().starts_with("mod.json:"), "{broken}");
    assert_eq!(roots(&mut conn)["roots"].as_array().unwrap().len(), 2, "the plugin's other mods still load");

    std::fs::write(collection.join("orchestration/mods/board/mod.json"), "{}").unwrap();
    roots(&mut conn);
    assert!(row(&mut conn, "mine", "orchestration")["problems"].as_array().unwrap().is_empty(), "a fixed mod clears its problem");

    conn.call("plugin.disable", json!({"plugin": "orchestration"})).unwrap();
    let plugins: Vec<Value> = roots(&mut conn)["roots"].as_array().unwrap().iter().map(|r| r["plugin"].clone()).collect();
    assert_eq!(plugins, [json!("scratch")], "disabling a plugin takes its mods away");
}

fn put(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn workspace_manifest(path: &Path) {
    put(&path.join("agent-workspace.yaml"), "version: 6\nname: W\ncommand: claude\n");
}

fn moves(out: &Value, key: &str) -> Vec<(String, String, String)> {
    out[key].as_array().unwrap().iter().map(|m| (m["kind"].as_str().unwrap().to_owned(), m["from"].as_str().unwrap().to_owned(), m["to"].as_str().unwrap().to_owned())).collect()
}

fn triple(kind: &str, from: &str, to: &str) -> (String, String, String) {
    (kind.to_owned(), from.to_owned(), to.to_owned())
}

fn workflow(name: &str) -> String {
    format!("name: {name}\nnodes: []\n")
}

fn migration(conn: &mut Conn) -> Value {
    conn.call("plugin.migration", json!({})).unwrap()
}

/// This Mac's case: the root and the own workflows folder are loose, the shared index names `default: core`, and it syncs after the
/// daemon started. The migration waits for it, then runs once.
#[test]
fn a_late_index_with_a_default_takes_the_loose_pieces_and_gives_its_own_pieces_ids() {
    let tmp = if cfg!(windows) { std::env::temp_dir() } else { "/tmp".into() };
    let elsewhere = tempfile::Builder::new().prefix("kr").tempdir_in(tmp).unwrap();
    let root = elsewhere.path().join("Personal/workspaces");
    let h = Harness::start_with(Some(json!({"plugins": {"collections": []}, "agent_workspaces": {"root": root.to_str().unwrap()}})), |paths| {
        workspace_manifest(&root.join("ktrlr"));
        put(&root.join("mcps.yaml"), "version: 1\nservers:\n  tool:\n    command: npx\n");
        put(&paths.config_home.join("workflows/mealie.yaml"), &workflow("loose mealie"));
        put(&paths.config_home.join("workflows/misc.yaml"), &workflow("misc"));
        put(&paths.config_home.join("mods/plain/main.js"), "export default () => null");
        put(&paths.config_home.join("mods/menu/main.js"), "export default () => null");
        put(&paths.config_home.join("layouts/board.json"), r#"{"children": [{"mod": "plain"}, {"mod": "menu"}]}"#);
        put(&paths.config_home.join("installed.json"), r#"{"menu": {}}"#);
    });
    let mut conn = h.conn();
    let waiting = migration(&mut conn);
    assert_eq!(waiting["done"], false, "{waiting}");
    assert!(waiting["skipped"].as_array().unwrap().iter().any(|s| s["id"] == "plugin index"), "no index yet: it waits ({waiting})");
    assert!(root.join("ktrlr").is_dir(), "nothing moved before the index loaded");

    let collection = h.dir("mine");
    workspace_manifest(&collection.join("core/workspaces/notes"));
    put(&collection.join("core/workflows/mealie.yaml"), &workflow("core mealie"));
    put(&collection.join("core/plugin.yaml"), "schema: 1\n");
    write_index(&collection, &format!("schema: 1\nname: mine\ndefault: core\nplugins:\n{}", entry("core", "core")));
    conn.call("plugin_collection.add", json!({"path": collection.to_str().unwrap()})).unwrap();

    let mut out = Value::Null;
    wait_for("the migration to finish", || {
        out = migration(&mut conn);
        out["done"] == true
    });
    assert_eq!(out["target"], "core", "{out}");
    assert_eq!(moves(&out, "ids"), [triple("workspace", "notes", "core:notes")], "{out}");
    let loose = moves(&out, "loose");
    for expected in [
        triple("workspace", "ktrlr", "core:ktrlr"),
        triple("workflow", "mealie", "core:mealie-root"),
        triple("workflow", "misc", "core:misc"),
        triple("mcp", "tool", "core:tool"),
        triple("mod", "plain", "core:plain"),
        triple("layout", "board", "core:board"),
    ] {
        assert!(loose.contains(&expected), "{expected:?} in {out}");
    }
    assert!(!loose.iter().any(|(_, from, _)| from == "menu"), "a shipped mod stays: {out}");
    assert!(out["skipped"].as_array().unwrap().iter().any(|s| s["id"] == "core:mealie"), "the shadowed core workflow starts fresh: {out}");

    let core = collection.join("core");
    assert!(core.join("workspaces/ktrlr/agent-workspace.yaml").is_file() && !root.join("ktrlr").exists());
    assert!(core.join("workflows/mealie-root.yaml").is_file() && core.join("workflows/misc.yaml").is_file());
    assert!(!h.paths.config_home.join("workflows/misc.yaml").exists());
    assert!(std::fs::read_to_string(core.join("plugin.yaml")).unwrap().contains("tool:"));
    assert!(core.join("mods/plain/main.js").is_file() && h.paths.config_home.join("mods/menu").is_dir());
    let layout = std::fs::read_to_string(core.join("layouts/board.json")).unwrap();
    assert!(layout.contains("\"core:plain\"") && layout.contains("\"menu\""), "{layout}");
    let backup = PathBuf::from(out["backup"].as_str().unwrap());
    assert!(backup.join("root/ktrlr/agent-workspace.yaml").is_file() && backup.join("workflows/misc.yaml").is_file() && backup.join("daemon.json").is_file(), "{out}");
    let config = std::fs::read_to_string(h.config_file("daemon.json")).unwrap();
    assert!(!config.contains("\"root\""), "the root key is gone: {config}");
    assert!(std::fs::read_to_string(collection.join("ktrlr-plugins.yaml")).unwrap().contains("default: core"), "the shared index is never written");

    let gone = conn.call("workflow.get", json!({"workflow": "misc"})).unwrap_err();
    assert!(gone["data"]["hint"].as_str().unwrap_or_default().contains("core:misc"), "{gone}");
    assert!(conn.call("workflow.get", json!({"workflow": "core:misc"})).is_ok());
    let rows = conn.call("workspace.list", json!({})).unwrap();
    let keys: Vec<&str> = rows["workspaces"].as_array().unwrap().iter().filter_map(|w| w["key"].as_str()).collect();
    assert!(keys.contains(&"core:ktrlr") && keys.contains(&"core:notes"), "{keys:?}");

    write_index(&collection, &format!("schema: 1\nname: mine\ndefault: core\nplugins:\n{}", entry("core", "core")));
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(migration(&mut conn), out, "a done migration never runs again");
}

#[test]
fn without_a_default_the_loose_pieces_go_to_the_own_personal_plugin() {
    let h = Harness::start_with(None, |paths| {
        workspace_manifest(&paths.config_home.join("workspaces/home"));
    });
    let mut conn = h.conn();
    let mut out = Value::Null;
    wait_for("the migration to finish", || {
        out = migration(&mut conn);
        out["done"] == true
    });
    assert_eq!((out["target"].as_str(), moves(&out, "loose")), (Some("personal"), vec![triple("workspace", "home", "personal:home")]), "{out}");
    assert!(h.paths.config_home.join("plugins/personal/personal/workspaces/home/agent-workspace.yaml").is_file());
}

#[test]
fn with_nothing_to_move_the_migration_is_done_at_once_and_refuses_an_unknown_machine() {
    let h = Harness::start(None);
    let mut conn = h.conn();
    let out = migration(&mut conn);
    assert_eq!(out["done"], true, "{out}");
    for key in ["ids", "loose", "skipped"] {
        assert!(out[key].as_array().unwrap().is_empty(), "{key} in {out}");
    }
    assert!(!h.paths.data_home.join("migrations").exists(), "nothing to move: no backup");
    assert_eq!(conn.call("plugin.migration", json!({"machine": "nowhere"})).unwrap_err()["data"]["kind"], "not_found");
}

fn two_plugins(h: &Harness) -> PathBuf {
    let collection = h.dir("mine");
    for name in ["core", "extra"] {
        std::fs::create_dir_all(collection.join(name)).unwrap();
    }
    write_index(&collection, &format!("schema: 1\nname: mine\nplugins:\n{}{}", entry("core", "core"), entry("extra", "extra")));
    collection
}

fn create_workspace(conn: &mut Conn, dir: &str, plugin: Option<&str>) -> Result<Value, Value> {
    let mut input = json!({"dir": dir, "name": "Notes", "command": "claude"});
    if let Some(plugin) = plugin {
        input["plugin"] = json!(plugin);
    }
    conn.call("workspace.create", input)
}

#[test]
fn a_workspace_made_in_a_plugin_lands_in_its_folder_with_the_plugin_key_and_one_without_a_plugin_is_refused() {
    let h = Harness::start(Some(json!({"plugins": {"collections": []}})));
    let collection = two_plugins(&h);
    let mut conn = h.conn();
    conn.call("plugin_collection.add", json!({"path": collection.to_str().unwrap()})).unwrap();
    wait_for("both plugins to load", || plugins(&mut conn).len() >= 2);

    let made = create_workspace(&mut conn, "notes", Some("extra")).unwrap();
    assert_eq!(made["key"], "extra:notes", "{made}");
    assert!(collection.join("extra/workspaces/notes/agent-workspace.yaml").is_file());

    let loose = create_workspace(&mut conn, "scratch", None).unwrap_err();
    assert_eq!(loose["data"]["kind"], "invalid", "{loose}");
    let hint = loose["data"]["hint"].as_str().unwrap_or_default();
    assert!(hint.contains("core") && hint.contains("extra"), "the refusal lists the own plugins: {loose}");
    assert!(!h.paths.config_home.join("workspaces/scratch").exists());

    let again = create_workspace(&mut conn, "notes", Some("extra")).unwrap_err();
    assert_eq!(again["data"]["kind"], "invalid", "{again}");
}

#[test]
fn a_create_names_only_an_own_plugin_and_the_refusal_lists_the_own_ones() {
    let h = Harness::start(Some(json!({"plugins": {"collections": []}})));
    let collection = two_plugins(&h);
    let mut conn = h.conn();
    conn.call("plugin_collection.add", json!({"path": collection.to_str().unwrap()})).unwrap();
    wait_for("both plugins to load", || plugins(&mut conn).len() >= 2);

    for refused in [create_workspace(&mut conn, "w", Some("nowhere")).unwrap_err(), conn.call("workflow.create", json!({"title": "T", "plugin": "nowhere"})).unwrap_err()] {
        assert_eq!(refused["data"]["kind"], "invalid", "{refused}");
        let hint = refused["data"]["hint"].as_str().unwrap_or_default();
        assert!(hint.contains("core") && hint.contains("extra"), "{refused}");
    }
    assert!(!h.paths.config_home.join("workspaces/w").exists());
}

#[test]
fn a_workflow_made_in_a_plugin_is_a_file_of_its_workflows_folder_with_the_plugin_id() {
    let h = Harness::start(Some(json!({"plugins": {"collections": []}})));
    let collection = two_plugins(&h);
    let mut conn = h.conn();
    conn.call("plugin_collection.add", json!({"path": collection.to_str().unwrap()})).unwrap();
    wait_for("both plugins to load", || plugins(&mut conn).len() >= 2);

    let made = conn.call("workflow.create", json!({"title": "In extra", "plugin": "extra"})).unwrap();
    let id = made["id"].as_str().unwrap().strip_prefix("local/").unwrap();
    let stem = id.strip_prefix("extra:").unwrap_or_else(|| panic!("a plugin id: {made}"));
    assert!(collection.join(format!("extra/workflows/{stem}.yaml")).is_file(), "{made}");

    let loose = conn.call("workflow.create", json!({"title": "Loose"})).unwrap_err();
    assert_eq!(loose["data"]["kind"], "invalid", "{loose}");
    assert!(!h.paths.config_home.join("workflows").exists(), "{loose}");

    let listed = conn.call("workflow.list", json!({})).unwrap();
    let ids: Vec<&str> = listed["workflows"].as_array().unwrap().iter().filter_map(|w| w["id"].as_str()).collect();
    assert!(ids.iter().any(|listed| listed.ends_with(id)), "{ids:?}");
}

#[test]
fn a_workspace_with_a_running_chat_waits_and_a_piece_that_cannot_move_keeps_the_rest_going() {
    let h = Harness::start_with(None, |paths| {
        workspace_manifest(&paths.config_home.join("workspaces/busy"));
        workspace_manifest(&paths.config_home.join("workspaces/idle"));
        put(&paths.config_home.join("workflows/bad.yaml"), "nodes: [\n");
        std::fs::create_dir_all(&paths.data_home).unwrap();
        let mut store = sessions::SessionStore::open(&paths.data_home.join("sessions.db")).unwrap();
        let mut chat = sessions::new_session(
            "s-busy".into(),
            "busy".into(),
            paths.config_home.join("workspaces/busy").to_string_lossy().into_owned(),
            String::new(),
            false,
            Default::default(),
            sessions::Timestamp(1),
        );
        chat.kind = sessions::Kind::Chat;
        chat.workspace = Some("busy".into());
        store.save(&chat).unwrap();
    });
    let mut conn = h.conn();
    let personal = h.paths.config_home.join("plugins/personal/personal");
    wait_for("the idle workspace to move", || personal.join("workspaces/idle/agent-workspace.yaml").is_file());
    let out = migration(&mut conn);
    assert_eq!(out["done"], false, "{out}");
    let skipped: Vec<&str> = out["skipped"].as_array().unwrap().iter().filter_map(|s| s["id"].as_str()).collect();
    assert!(skipped.contains(&"busy") && skipped.contains(&"bad"), "{out}");
    assert!(h.paths.config_home.join("workspaces/busy").is_dir(), "a running chat keeps its workspace where it is");
    assert!(h.paths.config_home.join("workflows/bad.yaml").is_file(), "a workflow that does not read stays where it is");

    put(&h.paths.config_home.join("workflows/bad.yaml"), &workflow("fixed"));
    let index = h.paths.config_home.join("plugins/personal/ktrlr-plugins.yaml");
    let text = std::fs::read_to_string(&index).unwrap();
    std::fs::write(&index, text).unwrap();
    // The report lists a move while it is pending and once it is recorded, but not between the two: the pass moves the file before it
    // records the move. So wait for both the file and the record (t-n5qx7ikz).
    let mut out = Value::Null;
    wait_for("the next reload to move the fixed workflow and record it", || {
        if !personal.join("workflows/bad.yaml").is_file() {
            return false;
        }
        out = migration(&mut conn);
        moves(&out, "loose").contains(&triple("workflow", "bad", "personal:bad"))
    });
    assert_eq!(out["done"], false, "the running chat still holds its workspace: {out}");
}

#[test]
fn a_root_key_put_back_after_the_migration_is_a_config_problem_live() {
    let h = Harness::start(None);
    let mut conn = h.conn();
    wait_for("the migration to finish", || migration(&mut conn)["done"] == true);
    let config_check = |conn: &mut Conn| {
        let checks = conn.call("setup.check", json!({})).unwrap();
        checks["checks"].as_array().unwrap().iter().find(|c| c["key"] == "config").cloned().unwrap()
    };
    assert_eq!(config_check(&mut conn)["state"], "ok");

    let file = h.config_file("daemon.json");
    let mut config: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    config["agent_workspaces"] = json!({"root": "~/workspaces"});
    std::fs::write(&file, config.to_string()).unwrap();
    let mut check = Value::Null;
    wait_for("the edit to show as a config problem", || {
        check = config_check(&mut conn);
        check["state"] == "warn"
    });
    assert!(check["detail"].as_str().unwrap().contains("agent_workspaces.root") && check["detail"].as_str().unwrap().contains("delete the key"), "{check}");

    config["agent_workspaces"] = json!({});
    std::fs::write(&file, config.to_string()).unwrap();
    wait_for("the problem to clear once the key is gone", || config_check(&mut conn)["state"] == "ok");
}
