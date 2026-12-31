//! The stand-ins the integration tests put in a scratch folder in place of `hc`, `ssh`, `gh`, `env`,
//! `false`, a hostile relay, a scripted remote daemon and a `--via` command. The harness (`tests/common`) copies this one binary into the folder under
//! each name; the file stem of this executable's own path picks the behavior. The tests need no shell, Python or `env`,
//! so they can run where those do not exist.
//!
//! The fakes read and write files beside the executable, which is how a test steers them.

use std::collections::{HashMap, HashSet};
use std::io::{self, BufRead, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, exit};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

fn main() {
    let exe = std::env::current_exe().expect("the path of this executable");
    let name = exe.file_stem().and_then(|s| s.to_str()).unwrap_or_default().to_owned();
    let dir = exe.parent().expect("a folder holding this executable").to_path_buf();
    let args: Vec<String> = std::env::args().skip(1).collect();
    match name.as_str() {
        "hc" => hc(&dir, &args),
        "ssh" => ssh(&dir, &args),
        "gh" => gh(&dir, &args),
        "run-env" => run_env(&args),
        "hostile-relay" => hostile_relay(&args),
        "fake-daemon" => fake_daemon(&args),
        "fake-via" => fake_via(&dir, &args),
        "false" => exit(1),
        other => {
            eprintln!("ktrl-test-fake: no behavior for the name {other:?}");
            exit(2);
        }
    }
}

fn append(path: &Path, text: &str) {
    let mut file = std::fs::OpenOptions::new().create(true).append(true).open(path).expect("open a log");
    file.write_all(text.as_bytes()).expect("write a log");
}

/// Prints the file to `to`; false when it cannot be read, as `cat` fails.
fn cat(path: &Path, to: &mut (impl Write + ?Sized)) -> bool {
    match std::fs::read(path) {
        Ok(bytes) => {
            let _ = to.write_all(&bytes);
            let _ = to.flush();
            true
        }
        Err(error) => {
            eprintln!("cat: {}: {error}", path.display());
            false
        }
    }
}

fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) | Some(Value::Bool(false)) => false,
        Some(Value::Number(n)) => n.as_f64() != Some(0.0),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
        Some(Value::Bool(true)) => true,
    }
}

// hc

fn hc(dir: &Path, args: &[String]) {
    if args.first().map(String::as_str) == Some("connect") {
        return fake_core(dir);
    }
    append(&dir.join("hc-calls.log"), &format!("{}\n", args.join(" ")));
    let verb = args.first().map_or("", String::as_str);
    let noun = args.get(1).map_or("", String::as_str);
    match (verb, noun) {
        ("machine", "ls") => exit(if cat(&dir.join("machines.json"), &mut io::stdout()) { 0 } else { 1 }),
        ("machine", "add" | "rm" | "update" | "rename") => {
            let failure = dir.join(format!("fail-{noun}.json"));
            if failure.exists() {
                cat(&failure, &mut io::stderr());
                exit(1);
            }
            let after = dir.join(format!("after-{noun}.json"));
            if after.exists() {
                std::fs::copy(after, dir.join("machines.json")).expect("replace machines.json");
            }
            println!("{{}}");
        }
        ("read" | "send" | "keys" | "get" | "wait" | "interrupt" | "kill" | "rm" | "label" | "keep" | "put", _) => {
            while dir.join("hc-holds").exists() {
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            for (file, to) in [("hc-stdout.txt", &mut io::stdout() as &mut dyn Write), ("hc-stderr.txt", &mut io::stderr() as &mut dyn Write)] {
                if dir.join(file).exists() {
                    cat(&dir.join(file), to);
                }
            }
            if let Ok(code) = std::fs::read_to_string(dir.join("hc-code.txt")) {
                exit(code.trim().parse().unwrap_or(2));
            }
        }
        _ => {
            eprintln!("fake hc: {}", args.join(" "));
            exit(2);
        }
    }
}

fn write_reply(reply: &Value) {
    let body = reply.to_string().into_bytes();
    let mut frame = Vec::with_capacity(9 + body.len());
    frame.extend_from_slice(&0u32.to_le_bytes());
    frame.push(0);
    frame.extend_from_slice(&(body.len() as u32).to_le_bytes());
    frame.extend_from_slice(&body);
    let mut out = io::stdout().lock();
    out.write_all(&frame).unwrap();
    out.flush().unwrap();
}

/// Starts the terminal `t-late` and answers when `run-holds` is gone. The other calls are answered meanwhile, as the real core does.
fn run_later(dir: PathBuf, request: Value) {
    append(&dir.join("runs.log"), &format!("{}\n", request["params"]));
    std::thread::spawn(move || {
        while dir.join("run-holds").exists() {
            std::thread::sleep(Duration::from_millis(10));
        }
        hold(&dir, "t-late", &request);
        write_reply(&json!({"jsonrpc": "2.0", "id": request["id"], "result": {"address": "t-late"}}));
    });
}

fn held_terminals(dir: &Path) -> Vec<Value> {
    std::fs::read_to_string(dir.join("terminals.json")).map_or_else(|_| Vec::new(), |text| serde_json::from_str(&text).expect("terminals.json holds a list"))
}

/// Each connection is a fake of its own, so the file is replaced whole: another one can read it at any time.
fn write_terminals(dir: &Path, held: &[Value]) {
    let next = dir.join(format!("terminals.json.{}", std::process::id()));
    std::fs::write(&next, json!(held).to_string()).unwrap();
    std::fs::rename(next, dir.join("terminals.json")).unwrap();
}

fn hold(dir: &Path, address: &str, run: &Value) {
    let mut held = held_terminals(dir);
    held.push(json!({"address": address, "state": "live", "labels": run["params"]["labels"]}));
    write_terminals(dir, &held);
}

fn fake_core(dir: &Path) {
    let mut input = io::stdin().lock();
    let mut hello = Vec::new();
    let _ = input.read_until(b'\n', &mut hello);
    io::stdout().write_all(b"{\"jsonrpc\":\"2.0\",\"id\":0,\"result\":{\"version\":\"fake\"}}\n").unwrap();
    io::stdout().flush().unwrap();
    loop {
        let mut header = [0u8; 9];
        if input.read_exact(&mut header).is_err() {
            break;
        }
        let channel = u32::from_le_bytes(header[0..4].try_into().unwrap());
        let kind = header[4];
        let size = u32::from_le_bytes(header[5..9].try_into().unwrap());
        let mut payload = vec![0u8; size as usize];
        if input.read_exact(&mut payload).is_err() {
            break;
        }
        if channel != 0 || kind != 0 {
            continue;
        }
        let request: Value = serde_json::from_slice(&payload).expect("a JSON request");
        if request["method"] == "terminal.run" && dir.join("run-holds").exists() {
            run_later(dir.to_path_buf(), request);
            continue;
        }
        write_reply(&core_reply(dir, &request));
    }
}

fn core_reply(dir: &Path, request: &Value) -> Value {
    let id = &request["id"];
    match request["method"].as_str() {
        Some("terminal.list") => {
            let mut held = held_terminals(dir);
            if let Some(wanted) = request["params"]["labels"].as_object() {
                held.retain(|terminal| wanted.iter().all(|(key, value)| &terminal["labels"][key] == value));
            }
            json!({"jsonrpc": "2.0", "id": id, "result": {"terminals": held}})
        }
        Some("terminal.run") if dir.join("allow-run").exists() => {
            append(&dir.join("runs.log"), &format!("{}\n", request["params"]));
            let runs = std::fs::read_to_string(dir.join("runs.log")).unwrap().lines().count();
            let address = format!("t{runs}");
            hold(dir, &address, request);
            json!({"jsonrpc": "2.0", "id": id, "result": {"address": address}})
        }
        Some("terminal.kill") if held_terminals(dir).iter().any(|terminal| terminal["address"] == request["params"]["terminal"]) => {
            let address = &request["params"]["terminal"];
            let mut held = held_terminals(dir);
            held.retain(|terminal| terminal["address"] != *address);
            write_terminals(dir, &held);
            append(&dir.join("kills.log"), &format!("{}\n", address.as_str().unwrap()));
            json!({"jsonrpc": "2.0", "id": id, "result": {}})
        }
        _ => json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32000, "message": "the fake core holds no terminals"}}),
    }
}

// ssh

fn ssh(dir: &Path, args: &[String]) {
    append(&dir.join("ssh-calls.log"), &format!("{}\n", args.join(" ")));
    append(&dir.join("ssh-pids.log"), &format!("{}\n", std::process::id()));
    let host = args.last().map_or("", String::as_str);
    if host.contains("refuse") {
        eprintln!("{host}: Permission denied (publickey).");
        exit(255);
    }
    let spec = args.iter().position(|a| a == "-L").and_then(|at| args.get(at + 1)).expect("a -L argument");
    let parts: Vec<&str> = spec.split(':').collect();
    let [_, local, _, port] = parts[..] else { panic!("-L wants <bind>:<local>:<host>:<port>, got {spec}") };
    let port: u16 = port.parse().expect("a port");
    let listener = TcpListener::bind(("127.0.0.1", local.parse::<u16>().expect("a local port"))).expect("bind the local port");
    for client in listener.incoming().flatten() {
        std::thread::spawn(move || relay(client, port));
    }
}

fn relay(client: TcpStream, port: u16) {
    let Ok(upstream) = TcpStream::connect(("127.0.0.1", port)) else { return };
    let (Ok(client_copy), Ok(upstream_copy)) = (client.try_clone(), upstream.try_clone()) else { return };
    std::thread::spawn(move || pipe(client_copy, upstream_copy));
    pipe(upstream, client);
}

fn pipe(mut from: TcpStream, mut to: TcpStream) {
    let mut buf = [0u8; 65536];
    while let Ok(read) = from.read(&mut buf) {
        if read == 0 || to.write_all(&buf[..read]).is_err() {
            break;
        }
    }
    let _ = from.shutdown(Shutdown::Both);
    let _ = to.shutdown(Shutdown::Both);
}

// gh

fn gh(dir: &Path, args: &[String]) {
    let joined = args.join(" ");
    append(&dir.join("gh-args.log"), &format!("{joined}\n"));
    let mut out = io::stdout();
    if joined.contains("issueOrPullRequest") {
        println!("{{\"data\":{{}}}}");
        return;
    }
    if joined.contains("latestReviews") {
        let detail = dir.join("gh-detail.json");
        exit(if cat(&detail, &mut out) { 0 } else { 1 });
    }
    exit(if cat(&dir.join("gh-answer.json"), &mut out) { 0 } else { 1 });
}

// run-env

/// `env -u NAME ... KEY=VAL ... program args...` without `env`.
fn run_env(args: &[String]) {
    let mut rest = args.iter();
    let mut removed = Vec::new();
    let mut set = Vec::new();
    let program = loop {
        let Some(arg) = rest.next() else {
            eprintln!("run-env: no program");
            exit(125)
        };
        if arg == "-u" {
            removed.push(rest.next().expect("a name after -u"));
        } else if let Some((key, value)) = arg.split_once('=') {
            set.push((key, value));
        } else {
            break arg;
        }
    };
    let mut command = Command::new(program);
    command.args(rest);
    for name in removed {
        command.env_remove(name);
    }
    command.envs(set);
    run_in_place(&mut command);
}

/// Replaces this process on Unix, so the pid and the stdio stay the ones the caller holds.
#[cfg(unix)]
fn run_in_place(command: &mut Command) -> ! {
    use std::os::unix::process::CommandExt;
    let error = command.exec();
    eprintln!("run-env: {:?}: {error}", command.get_program());
    exit(127);
}

#[cfg(not(unix))]
fn run_in_place(command: &mut Command) -> ! {
    match command.status() {
        Ok(status) => exit(status.code().unwrap_or(1)),
        Err(error) => {
            eprintln!("run-env: {:?}: {error}", command.get_program());
            exit(127);
        }
    }
}

// hostile-relay

/// The control file, read again at each use so a test can change it while the relay runs.
fn mode(control: &Path) -> Value {
    std::fs::read_to_string(control).ok().and_then(|text| serde_json::from_str(&text).ok()).filter(Value::is_object).unwrap_or_else(|| json!({}))
}

fn hostile_relay(args: &[String]) {
    let control = PathBuf::from(args.first().expect("a control file"));
    let m = mode(&control);
    if truthy(m.get("exit")) {
        exit(1);
    }
    let mut out = io::stdout();
    if let Some(banner) = m.get("banner").filter(|b| truthy(Some(b))).and_then(Value::as_str) {
        out.write_all(banner.as_bytes()).unwrap();
        out.flush().unwrap();
    }
    let mut child = Command::new(&args[1]).args(&args[2..]).stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).spawn().expect("start the relayed command");
    let child_in = child.stdin.take().unwrap();
    let child_out = child.stdout.take().unwrap();
    let frozen = Arc::new(AtomicBool::new(false));
    let methods: Arc<Mutex<HashMap<String, Option<String>>>> = Arc::default();
    {
        let (control, frozen, methods) = (control.clone(), frozen.clone(), methods.clone());
        std::thread::spawn(move || up(&control, child_in, &frozen, &methods));
    }
    down(&control, io::BufReader::new(child_out), &mut out, &frozen, &methods);
    let _ = out.flush();
    // On Windows the child inherited this relay's stdout, so the hub sees the link close only once both are gone.
    let _ = child.kill();
    exit(0);
}

/// Hub to remote: tracks the method of each request by id, and freezes on `freeze_on`.
fn up(control: &Path, mut child_in: std::process::ChildStdin, frozen: &AtomicBool, methods: &Mutex<HashMap<String, Option<String>>>) {
    let mut input = io::stdin().lock();
    let mut line = Vec::new();
    loop {
        line.clear();
        if !matches!(input.read_until(b'\n', &mut line), Ok(read) if read > 0) {
            break;
        }
        if frozen.load(Ordering::SeqCst) {
            continue;
        }
        let request: Value = serde_json::from_slice(&line).unwrap_or_else(|_| json!({}));
        let method = request.get("method").and_then(Value::as_str).filter(|m| !m.is_empty());
        if method.is_some() && method == mode(control).get("freeze_on").and_then(Value::as_str) {
            frozen.store(true, Ordering::SeqCst);
            let mut marker = control.as_os_str().to_owned();
            marker.push(".frozen");
            std::fs::File::create(marker).unwrap();
            continue;
        }
        if let Some(id) = request.get("id") {
            methods.lock().unwrap().insert(id.to_string(), method.map(str::to_owned));
        }
        if child_in.write_all(&line).and_then(|()| child_in.flush()).is_err() {
            break;
        }
    }
}

/// Remote to hub: applies `delay_ms`, `generation`, `drop_reply_to` and `close_on` to each reply.
fn down(control: &Path, child_out: impl BufRead, out: &mut io::Stdout, frozen: &AtomicBool, methods: &Mutex<HashMap<String, Option<String>>>) {
    let mut dropped = HashSet::new();
    let mut child_out = child_out;
    let mut line = Vec::new();
    loop {
        line.clear();
        if !matches!(child_out.read_until(b'\n', &mut line), Ok(read) if read > 0) {
            return;
        }
        if frozen.load(Ordering::SeqCst) {
            continue;
        }
        let m = mode(control);
        if truthy(m.get("delay_ms")) {
            // A test that calls behave() mid-delay must not wait out the whole sleep.
            let end = Instant::now() + Duration::from_secs_f64(m["delay_ms"].as_f64().unwrap_or(0.0).max(0.0) / 1000.0);
            while Instant::now() < end && truthy(mode(control).get("delay_ms")) {
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        let mut reply: Value = serde_json::from_slice(&line).unwrap_or_else(|_| json!({}));
        let method = match (reply.get("id"), reply.get("method")) {
            (Some(id), None) => methods.lock().unwrap().remove(&id.to_string()).flatten(),
            _ => None,
        };
        if method.as_deref() == Some("hello") && m.get("generation").is_some_and(|g| !g.is_null()) {
            if let Some(result) = reply.get_mut("result").and_then(Value::as_object_mut) {
                result.insert("generation".into(), m["generation"].clone());
                line = format!("{reply}\n").into_bytes();
            }
        }
        if method.is_some() && method.as_deref() == m.get("drop_reply_to").and_then(Value::as_str) && dropped.insert("drop") {
            continue;
        }
        if method.is_some() && method.as_deref() == m.get("close_on").and_then(Value::as_str) {
            let _ = out.write_all(&line[..line.len() / 2]);
            let _ = out.flush();
            return;
        }
        if out.write_all(&line).and_then(|()| out.flush()).is_err() {
            return;
        }
        if method.as_deref() == Some("events.subscribe")
            && let Some(count) = m.get("flood").and_then(Value::as_u64)
        {
            flood(control, count, out);
        }
    }
}

/// Sends `count` events of 1 MiB as fast as the hub takes them, then leaves the `.flooded` marker.
fn flood(control: &Path, count: u64, out: &mut io::Stdout) {
    let padding = "x".repeat(1 << 20);
    for n in 1..=count {
        let task = json!({"id": "t-flood", "machine": "local", "type": "task", "status": "open", "title": n.to_string(), "desc": padding, "epic_id": "", "blocker_ids": []});
        let event = json!({"jsonrpc": "2.0", "method": "event", "params": {"seq": n, "machine": "local", "type": "task.updated", "data": task}});
        if writeln!(out, "{event}").and_then(|()| out.flush()).is_err() {
            return;
        }
    }
    let mut marker = control.as_os_str().to_owned();
    marker.push(".flooded");
    std::fs::File::create(marker).unwrap();
}

// fake-daemon

/// A daemon that answers `hello` and `events.subscribe` (always as ids 1 and 2) and nothing else, and sends no
/// heartbeat. Arguments: the file holding its machine id, read at each start; a file printed before anything else,
/// as a noisy login shell does; the protocol generation it claims.
fn fake_daemon(args: &[String]) {
    let [id_file, banner_file, generation] = args else { panic!("fake-daemon <id file> <banner file> <generation>") };
    let id = std::fs::read_to_string(id_file).expect("the machine id file");
    let id = id.trim_end_matches('\n');
    let generation: u64 = generation.parse().expect("a generation");
    let mut out = io::stdout().lock();
    if let Ok(banner) = std::fs::read(banner_file) {
        out.write_all(&banner).unwrap();
        out.flush().unwrap();
    }
    for line in io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        let reply = if line.contains("\"hello\"") {
            json!({"jsonrpc": "2.0", "id": 1, "result": {"generation": generation, "version": "9.9.9", "machine_id": id, "methods": [], "features": []}})
        } else if line.contains("events.subscribe") {
            json!({"jsonrpc": "2.0", "id": 2, "result": {"seq": 0, "snapshot": {"machine": "local"}}})
        } else {
            continue;
        };
        if writeln!(out, "{reply}").and_then(|()| out.flush()).is_err() {
            break;
        }
    }
}

// fake-via

/// A `hc machine add --via` command: it logs its first and last argument as `first|last` to `via.log` beside it,
/// then runs the argv in `via.json` beside it in its place, as the remote end.
fn fake_via(dir: &Path, args: &[String]) {
    let first = args.first().map_or("", String::as_str);
    let last = args.last().map_or("", String::as_str);
    append(&dir.join("via.log"), &format!("{first}|{last}\n"));
    let argv: Vec<String> = serde_json::from_str(&std::fs::read_to_string(dir.join("via.json")).expect("via.json")).expect("via.json holds an argv");
    let mut command = Command::new(&argv[0]);
    command.args(&argv[1..]);
    run_in_place(&mut command);
}
