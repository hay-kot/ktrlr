//! Mechanical checks for the multi-machine rule (AGENTS.md, "Where code
//! goes"; `.claude/skills/multi-machine/SKILL.md`). Each check has a list of
//! known exceptions. A home-only entry says why the thing belongs to one
//! machine; a violation entry names the hc item that fixes it. A new op,
//! table, git call or file that touches the disk fails here until it either
//! follows the rule or is classified in these lists.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

fn root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

fn read(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn files(dir: &Path, ext: &str, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() {
            files(&path, ext, out);
        } else if path.extension().is_some_and(|e| e == ext) {
            out.push(path);
        }
    }
}

fn relative(path: &Path) -> String {
    path.strip_prefix(root()).unwrap().to_string_lossy().replace('\\', "/")
}

/// The source without its unit tests: test fixtures may use the disk and git freely.
fn without_tests(path: &Path) -> Option<String> {
    let name = path.file_name()?.to_string_lossy();
    if name.ends_with("_tests.rs") || name == "tests.rs" {
        return None;
    }
    let mut text = read(path);
    // Only an inline test module is cut; `#[cfg(test)] mod x;` declares one elsewhere.
    let mut from = 0;
    while let Some(at) = text[from..].find("#[cfg(test)]\nmod ").map(|at| at + from) {
        let line_end = text[at + 13..].find('\n').map_or(text.len(), |end| at + 13 + end);
        if text[at..line_end].trim_end().ends_with('{') {
            text.truncate(at);
            break;
        }
        from = line_end;
    }
    Some(text)
}

// ---- 1. Every op names its machine -------------------------------------------

/// Ops whose target address already carries the machine (`box/t7`).
const ADDRESSED: &[(&str, &str)] = &[
    ("memory.copy", "the id carries the machine it copies from (`box/mem-1a2b3c4d`), and `to` names the machine it copies to"),
    ("memory.delete", "the id carries the machine (`box/mem-1a2b3c4d`); the hub routes it"),
    ("memory.edit", "the id carries the machine (`box/mem-1a2b3c4d`); the hub routes it"),
    ("memory.feedback", "the id carries the machine (`box/mem-1a2b3c4d`); the hub routes it"),
    ("memory.approve", "the id carries the machine (`box/mem-1a2b3c4d`); the hub routes it"),
    ("memory.restore", "the id carries the machine (`box/mem-1a2b3c4d`); the hub routes it"),
    ("memory.retire", "the id carries the machine (`box/mem-1a2b3c4d`); the hub routes it"),
    ("memory.revisions", "the id carries the machine (`box/mem-1a2b3c4d`); the hub routes it"),
    ("memory.uses", "the id carries the machine (`box/mem-1a2b3c4d`); the hub routes it"),
    ("memory.show", "the id carries the machine (`box/mem-1a2b3c4d`); the hub routes it"),
    ("session.delete", "the id carries the machine (`box/s-1a2b`); the hub routes it"),
    ("conversation.show", "the session id carries the machine (`box/s-1a2b`); the hub routes it"),
    ("conversation.switch", "the session id carries the machine (`box/s-1a2b`); the hub routes it"),
    ("conversation.send", "the session id carries the machine (`box/s-1a2b`); the hub routes it"),
    ("conversation.shell", "the session id carries the machine (`box/s-1a2b`); the hub routes it, and the command runs there"),
    ("conversation.answer", "the session id carries the machine (`box/s-1a2b`); the hub routes it"),
    ("conversation.dismiss", "the session id carries the machine (`box/s-1a2b`); the hub routes it"),
    ("conversation.interrupt", "the session id carries the machine (`box/s-1a2b`); the hub routes it"),
    ("conversation.queue", "the session id carries the machine (`box/s-1a2b`); the hub routes it, and the queue is kept there"),
    ("conversation.queue_move", "the session id carries the machine (`box/s-1a2b`); the hub routes it"),
    ("conversation.queue_remove", "the session id carries the machine (`box/s-1a2b`); the hub routes it"),
    ("conversation.queue_send", "the session id carries the machine (`box/s-1a2b`); the hub routes it"),
    ("conversation.mode", "the session id carries the machine (`box/s-1a2b`); the hub routes it"),
    ("conversation.model", "the session id carries the machine (`box/s-1a2b`); the hub routes it"),
    ("conversation.attach", "the session id carries the machine (`box/s-1a2b`); the hub routes it"),
    ("conversation.files", "the session id carries the machine (`box/s-1a2b`); the hub routes it, and the paths are that machine's"),
    ("conversation.history", "the session id carries the machine (`box/s-1a2b`); the hub routes it, and the agent records and folders are that machine's"),
    ("conversation.image", "the session id carries the machine (`box/s-1a2b`); the hub routes it"),
    ("conversation.task_output", "the session id carries the machine (`box/s-1a2b`); the hub routes it, and the output file is read there"),
    ("conversation.task_stop", "the session id carries the machine (`box/s-1a2b`); the hub routes it to the agent running there"),
    ("conversation.subagent_stop", "the session id carries the machine (`box/s-1a2b`); the hub routes it to the agent running there"),
    ("conversation.subagent_show", "the session id carries the machine (`box/s-1a2b`); the hub routes it, and the subagent's session file is read there"),
    ("conversation.close", "the session id carries the machine (`box/s-1a2b`); the hub routes it"),
    ("conversation.new", "the session id carries the machine (`box/s-1a2b`); the hub routes it"),
    ("conversation.adopt", "acts on the token-verified caller's own session, on the daemon the caller is connected to"),
    ("session.open", "the id carries the machine (`box/s-1a2b`); the hub routes it"),
    ("session.read", "the id carries the machine (`box/s-1a2b`); the hub routes it"),
    ("session.recycle", "the id carries the machine (`box/s-1a2b`); the hub routes it"),
    ("session.risk", "the id carries the machine (`box/s-1a2b`); the hub routes it"),
    ("session.send", "the id carries the machine (`box/s-1a2b`); the hub routes it"),
    ("session.show", "the id carries the machine (`box/s-1a2b`); the hub routes it"),
    ("session.start", "the id carries the machine (`box/s-1a2b`); the hub routes it"),
    ("session.stop", "the id carries the machine (`box/s-1a2b`); the hub routes it"),
    ("session.switch", "the id carries the machine (`box/s-1a2b`); the hub routes it"),
    ("session.update", "the id carries the machine (`box/s-1a2b`); the hub routes it"),
    ("tag.edit", "the item id carries the machine (`box/s-1a2b`); the hub routes it"),
    ("tag.set", "the item id carries the machine (`box/s-1a2b`); the hub routes it"),
    ("session.wait", "each id carries the machine (`box/s-1a2b`); the hub watches every machine's sessions itself"),
    ("drive.show", "the session id carries the machine (`box/s-1a2b`); the hub routes it"),
    ("drive.path", "the project id or the session id carries the machine; the hub routes it"),
    ("drive.init", "the session id carries the machine (`box/s-1a2b`); without one, cwd is a folder of the daemon ktrl talks to"),
    ("diff.changes", "the session id carries the machine (`box/s-1a2b`); the hub routes it"),
    ("diff.files", "the session id carries the machine (`box/s-1a2b`); the hub routes it"),
    ("diff.context", "the session id carries the machine (`box/s-1a2b`); the hub routes it"),
    ("diff.branches", "the session id carries the machine (`box/s-1a2b`); the hub routes it"),
    ("diff.locate", "the session id carries the machine (`box/s-1a2b`); the hub routes it"),
    ("branch.list", "the session id carries the machine (`box/s-1a2b`); the hub routes it"),
    ("branch.switch", "the session id carries the machine (`box/s-1a2b`); the hub routes it"),
    ("branch.push", "the session id carries the machine (`box/s-1a2b`); the hub routes it"),
    ("session.ship", "the session id carries the machine (`box/s-1a2b`); the hub routes it, and the settings are that machine's"),
    ("pr.draft", "the session id carries the machine (`box/s-1a2b`); the hub routes it, and the draft stays on that machine"),
    ("pr.open", "the session id carries the machine (`box/s-1a2b`); the hub routes it, and gh runs there with that machine's login"),
    ("branch.sync", "the session id carries the machine (`box/s-1a2b`); the hub routes it"),
    ("review.put", "the session id carries the machine (`box/s-1a2b`), and a put without one is the caller's own on the daemon it called; the hub routes it"),
    ("review.state", "the session id carries the machine (`box/s-1a2b`); the hub routes it"),
    ("review.clear", "the session id carries the machine (`box/s-1a2b`); the hub routes it"),
    ("review.clear_description", "the session id carries the machine (`box/s-1a2b`); the hub routes it"),
    ("review.seen", "the session id carries the machine (`box/s-1a2b`); the hub routes it"),
    ("review.dismiss", "the session id carries the machine (`box/s-1a2b`); the hub routes it"),
    ("review.viewed", "the session id carries the machine (`box/s-1a2b`); the hub routes it"),
    ("review.comment", "the session id carries the machine (`box/s-1a2b`); the hub routes it"),
    ("review.uncomment", "the session id carries the machine (`box/s-1a2b`); the hub routes it"),
    ("review.reply", "the session id and the comment id carry the machine (`box/s-1a2b`, `box/rc-1a2b3c4d`); the hub routes it and the reply lands in that machine's store"),
    ("review.send", "the session id carries the machine (`box/s-1a2b`); the hub routes it, and `to` must be on the same machine"),
    ("review.publish", "the session id carries the machine (`box/s-1a2b`) and so do the comment ids; the hub routes it, and gh runs there with that machine's login"),
    ("drive.list", "the project id carries the machine (`box/drive/hay-kot/ktrlr`); the hub routes it"),
    ("drive.read", "the project id carries the machine (`box/drive/hay-kot/ktrlr`); the hub routes it"),
    ("drive.file", "the project id carries the machine (`box/drive/hay-kot/ktrlr`); the hub routes it"),
    ("drive.table", "the project id carries the machine (`box/drive/hay-kot/ktrlr`); the hub routes it, and the window is read on that machine"),
    ("drive.upload", "the project id carries the machine (`box/drive/hay-kot/ktrlr`); the hub routes it"),
    ("drive.mkdir", "the project id carries the machine (`box/drive/hay-kot/ktrlr`); the hub routes it"),
    ("drive.move", "the project id carries the machine (`box/drive/hay-kot/ktrlr`); the hub routes it"),
    ("drive.comments", "the project id carries the machine (`box/drive/hay-kot/ktrlr`); the hub routes it"),
    ("drive.comment", "the project id carries the machine (`box/drive/hay-kot/ktrlr`); the hub routes it"),
    ("drive.uncomment", "the project id carries the machine (`box/drive/hay-kot/ktrlr`); the hub routes it"),
    ("drive.discard_comments", "the project id carries the machine (`box/drive/hay-kot/ktrlr`); the hub routes it"),
    ("drive.comments_sent", "the project id carries the machine (`box/drive/hay-kot/ktrlr`); the hub routes it"),
    ("drive.send_comments", "the project id and the session id each carry their machine; the daemon asked runs the steps on each"),
    ("drive.delete", "the project id carries the machine (`box/drive/hay-kot/ktrlr`); the hub routes it"),
    ("drive.resolve", "the project id carries the machine (`box/drive/hay-kot/ktrlr`); the hub routes it"),
    ("cloud.push", "the project id carries the machine (`box/drive/hay-kot/ktrlr`); the hub reads the document there and pushes it itself (Ktrlr Cloud decision 6)"),
    ("cloud.share", "the project id carries the machine (`box/drive/hay-kot/ktrlr`); the hub pushes the document from there and makes its link itself (Ktrlr Cloud decision 6)"),
    ("cloud.unshare", "the project id carries the machine (`box/drive/hay-kot/ktrlr`); the hub finds what it pushed from there and revokes the link itself (Ktrlr Cloud decision 6)"),
    ("cloud.delete", "the project id carries the machine (`box/drive/hay-kot/ktrlr`); the hub finds what it pushed from there and deletes the cloud copy itself (Ktrlr Cloud decision 6)"),
    (
        "cloud.pull_comments",
        "the project id carries the machine (`box/drive/hay-kot/ktrlr`), and without one the hub pulls every document it pushed from every machine; it reads the server itself and stores the threads on each document's machine with drive.cloud_threads (Ktrlr Cloud decision 6)",
    ),
    ("cloud.reply", "the project id carries the machine (`box/drive/hay-kot/ktrlr`); the hub posts to the server itself, then stores the threads on that machine (Ktrlr Cloud decision 6)"),
    ("cloud.resolve", "the project id carries the machine (`box/drive/hay-kot/ktrlr`); the hub resolves on the server itself, then stores the threads on that machine (Ktrlr Cloud decision 6)"),
    ("drive.cloud_threads", "the project id carries the machine (`box/drive/hay-kot/ktrlr`); the hub routes it"),
    ("schedule.pause", "the workspace id carries the machine (`box/workspace/homelab`); the hub routes it"),
    ("schedule.resume", "the workspace id carries the machine (`box/workspace/homelab`); the hub routes it"),
    ("schedule.run", "the workspace id carries the machine (`box/workspace/homelab`); the hub routes it"),
    ("workspace.delete", "the id carries the machine (`box/workspace/homelab`); the hub routes it"),
    ("workspace.show", "the id carries the machine (`box/workspace/homelab`); the hub routes it"),
    ("workspace.update", "the id carries the machine (`box/workspace/homelab`); the hub routes it"),
    ("ask.answer", "the id carries the machine (`box/ask-1a2b3c4d`); the hub routes it"),
    ("ask.reply", "the id carries the machine (`box/ask-1a2b3c4d`); the hub routes it"),
    ("ask.cancel", "the id carries the machine (`box/ask-1a2b3c4d`); the hub routes it"),
    ("ask.wait", "the id carries the machine (`box/ask-1a2b3c4d`); the hub routes it"),
    ("ask.withdraw", "the id carries the machine (`box/ask-1a2b3c4d`); the hub routes it"),
    ("share.create", "the session id carries the machine (`box/s-1a2b`); the share lives on that machine and the hub routes it"),
    ("share.show", "the id carries the machine (`box/sh-1a2b3c4d`); the hub routes it"),
    ("share.allow", "the id carries the machine (`box/sh-1a2b3c4d`); the hub routes it"),
    ("share.deny", "the id carries the machine (`box/sh-1a2b3c4d`); the hub routes it"),
    ("share.invite", "the id carries the machine (`box/sh-1a2b3c4d`); the hub routes it"),
    ("share.remove", "the id carries the machine (`box/sh-1a2b3c4d`); the hub routes it"),
    ("share.role", "the id carries the machine (`box/sh-1a2b3c4d`); the hub routes it"),
    ("share.parts", "the id carries the machine (`box/sh-1a2b3c4d`); the hub routes it"),
    ("share.diff_show", "the id carries the machine (`box/sh-1a2b3c4d`); the hub routes it"),
    ("share.uninvite", "the id carries the machine (`box/sh-1a2b3c4d`); the hub routes it"),
    ("share.link", "the id carries the machine (`box/sh-1a2b3c4d`); the hub routes it"),
    ("share.typing", "the id carries the machine (`box/sh-1a2b3c4d`); the hub routes it"),
    ("share.chat", "the id carries the machine (`box/sh-1a2b3c4d`); the hub routes it"),
    ("share.threads", "the id carries the machine (`box/sh-1a2b3c4d`); the hub routes it"),
    ("share.comment", "the id carries the machine (`box/sh-1a2b3c4d`); the hub routes it"),
    ("share.send_threads", "the id carries the machine (`box/sh-1a2b3c4d`); the hub routes it"),
    ("share.reply", "the thread's id carries the machine (`box/k3f9`); the hub routes it"),
    ("share.resolve", "the thread's id carries the machine (`box/k3f9`); the hub routes it"),
    ("share.edit_comment", "the thread's id carries the machine (`box/k3f9`); the hub routes it"),
    ("share.delete_comment", "the thread's id carries the machine (`box/k3f9`); the hub routes it"),
    ("share.extend", "the id carries the machine (`box/sh-1a2b3c4d`); the hub routes it"),
    ("share.stop", "the id carries the machine (`box/sh-1a2b3c4d`); the hub routes it"),
    ("share.approve", "the id carries the machine (`box/sh-1a2b3c4d`); the hub routes it"),
    ("share.reject", "the id carries the machine (`box/sh-1a2b3c4d`); the hub routes it"),
    ("share.propose", "the id carries the machine (`box/sj-1a2b3c4d`); the hub routes it"),
    ("share.withdraw", "the id carries the machine (`box/sj-1a2b3c4d`); the hub routes it"),
    ("share.joined_typing", "the id carries the machine (`box/sj-1a2b3c4d`); the hub routes it"),
    ("share.joined_chat", "the id carries the machine (`box/sj-1a2b3c4d`); the hub routes it"),
    ("share.joined_stop", "the id carries the machine (`box/sj-1a2b3c4d`); the hub routes it"),
    ("share.level", "the id carries the machine (`box/sh-1a2b3c4d`); the hub routes it"),
    ("share.answer", "the id carries the machine (`box/sj-1a2b3c4d`); the hub routes it"),
    ("share.joined", "the id carries the machine (`box/sj-1a2b3c4d`); the hub routes it"),
    ("share.joined_image", "the id carries the machine (`box/sj-1a2b3c4d`); the hub routes it"),
    ("share.joined_documents", "the id carries the machine (`box/sj-1a2b3c4d`); the hub routes it"),
    ("share.joined_threads", "the id carries the machine (`box/sj-1a2b3c4d`); the hub routes it"),
    ("share.joined_thread", "the id carries the machine (`box/sj-1a2b3c4d`); the hub routes it"),
    ("share.joined_document", "the id carries the machine (`box/sj-1a2b3c4d`); the hub routes it"),
    ("share.joined_diff", "the id carries the machine (`box/sj-1a2b3c4d`); the hub routes it"),
    ("share.joined_diff_files", "the id carries the machine (`box/sj-1a2b3c4d`); the hub routes it"),
    ("share.joined_tasks", "the id carries the machine (`box/sj-1a2b3c4d`); the hub routes it"),
    ("share.leave", "the id carries the machine (`box/sj-1a2b3c4d`); the hub routes it"),
    ("task.archive", "the id carries the machine (`box/t-1a2b`); the hub routes it"),
    ("task.comment", "the id carries the machine (`box/t-1a2b`); the hub routes it"),
    ("task.delete", "the id carries the machine (`box/t-1a2b`); the hub routes it"),
    ("task.restore", "the id carries the machine (`box/t-1a2b`); the hub routes it"),
    ("task.show", "the id carries the machine (`box/t-1a2b`); the hub routes it"),
    ("task.update", "the id carries the machine (`box/t-1a2b`); the hub routes it"),
    ("debug.terminal_cpu", "the terminal address carries the machine; the hub routes it"),
    ("terminal.keys", "the terminal address carries the machine; core routes it"),
    ("terminal.list", "lists every machine's terminals with their address"),
    ("terminal.read", "the terminal address carries the machine; core routes it"),
    ("terminal.send", "the terminal address carries the machine; core routes it"),
];

// Keep this classification tied to the hub's route table. The two_machines_run_* fixtures exercise forwarding.
const RUN_ADDRESSED: &[&str] = &["run.show", "run.logs", "run.cancel", "run.retry"];

#[test]
fn run_addressed_ops_match_the_run_route_table() {
    let source = include_str!("../crates/ktrlr-daemon/src/machines/route.rs");
    let (_, tail) = source.split_once("const BY_RUN: &[&str] = &[").expect("run route table");
    let (table, _) = tail.split_once("];").expect("end of run route table");
    let routed: BTreeSet<_> = table.split('"').skip(1).step_by(2).collect();
    assert_eq!(routed, RUN_ADDRESSED.iter().copied().collect());
}

/// Ops that take neither a machine nor a qualified target yet.
const OPS_WITHOUT_MACHINE: &[(&str, &str)] = &[
    ("machine.add", "machine-free: it adds a machine to the hub's list, so there is no machine yet to name"),
    ("machine.list", "machine-free: it lists every machine of the hub"),
    ("input.active", "machine-free: it is about where the person sits, not about a machine's data; the daemon passes it to every machine it links to"),
    ("session.end", "acts on the token-verified caller's own session, on the daemon the caller is connected to"),
    ("session.revive", "acts on the caller's own session, on the daemon the caller is connected to: herdr-core asks it from the lost terminal"),
    ("cloud.login", "home-only: the hub keeps the Ktrlr Cloud token and makes every call to the server, so linked machines need no credentials (Ktrlr Cloud decision 6)"),
    ("cloud.logout", "home-only: removes the hub's own Ktrlr Cloud token (Ktrlr Cloud decision 6)"),
];

#[test]
fn every_op_takes_a_machine_or_a_machine_qualified_target() {
    let catalog: serde_json::Value = serde_json::from_str(&read(&root().join("api/ktrl-ops.json"))).unwrap();
    let known: BTreeMap<&str, &str> = ADDRESSED.iter().chain(OPS_WITHOUT_MACHINE).copied().chain(RUN_ADDRESSED.iter().map(|&op| (op, "the run id carries the machine; the hub routes it"))).collect();
    let mut problems = Vec::new();
    let mut names = Vec::new();
    for op in catalog["ops"].as_array().unwrap() {
        let name = op["name"].as_str().unwrap();
        names.push(name.to_owned());
        let takes_machine = op["input_schema"]["properties"].get("machine").is_some();
        match (takes_machine, known.contains_key(name)) {
            (true, true) => problems.push(format!("{name} takes a machine now: remove it from the exception list")),
            (false, false) => problems.push(format!(
                "{name} takes no machine. Add a `machine` input (default local), make its target id machine-qualified, \
                 or classify it in tests/multi_machine.rs with a reason"
            )),
            _ => {}
        }
    }
    for name in known.keys() {
        if !names.iter().any(|n| n == name) {
            problems.push(format!("{name} is listed but no longer in the catalog"));
        }
    }
    assert!(problems.is_empty(), "\n{}", problems.join("\n"));
}

// ---- 2. Every record names its machine ---------------------------------------

/// Tables whose rows belong to a parent row and so to its machine.
const CHILD_TABLES: &[(&str, &str)] = &[
    ("api_tokens", "Ktrlr Cloud API tokens of an account"),
    ("web_sessions", "Ktrlr Cloud browser sessions of an account"),
    ("item_events", "what happened to an inbox item"),
    ("item_images", "the picture of an inbox item"),
    ("log_lines", "lines of a run"),
    ("memberships", "the inboxes an inbox item is in"),
    ("memory_cites", "lines of code a memory rests on"),
    ("memory_feedback", "verdicts on a memory"),
    ("memory_links", "a memory's links to other records"),
    ("memory_paths", "a memory's path globs"),
    ("memory_revisions", "the history of a memory's changes"),
    ("memory_tags", "a memory's tags"),
    ("memory_use_totals", "how often calls returned a memory"),
    ("memory_uses", "the calls that returned a memory"),
    ("node_kv", "what a script node of a workflow remembers between calls"),
    ("review_comments", "comments of a review"),
    ("review_posts", "which comments of a review went to which pull request"),
    ("session_agents", "the agents of a session or chat"),
    ("shares", "Ktrlr Cloud read links of a document"),
    ("steps", "steps of a run"),
    ("task_blockers", "links between two task items"),
    ("task_comments", "comments on a task item"),
    ("threads", "Ktrlr Cloud comment threads on a document; the document names its source machine"),
    ("comments", "Ktrlr Cloud comments in a thread"),
    ("shares", "Ktrlr Cloud read links, at most one per document; the document names its source machine"),
];

const TABLES_WITHOUT_MACHINE: &[(&str, &str)] = &[
    ("files", "the full-text index of the daemon's own Drive (drive-index.db): derived from its folders, never read by another machine; hits name their machine at the op"),
    ("terms", "the glossary terms of the daemon's own Drive (drive-index.db): derived from its folders, never read by another machine; terms name their machine at the op"),
    ("term_errors", "why entries of the daemon's own Drive glossaries were left out (drive-index.db): derived like terms; errors name their machine at the op"),
    ("meta", "the schema and root of that same index file"),
    (
        "workflow_scopes",
        "which of this daemon's own workflows keys its script items as another (inbox.db): workflow files are this machine's, never read by another; the items it keys name their machine",
    ),
    ("accounts", "Ktrlr Cloud's people who sign in to the web app (cloud.db): server records, not a machine's; what they share names its source machine"),
    ("sign_in_codes", "Ktrlr Cloud's pending sign-in codes, keyed by email: server records, not a machine's"),
    ("sign_in_attempts", "Ktrlr Cloud's wrong sign-in code tries, keyed by email and client: server records, not a machine's"),
    ("mail_outbox", "Ktrlr Cloud's queued sign-in mail: server records, not a machine's"),
    ("blobs", "Ktrlr Cloud's document content by SHA-256: shared by documents, each of which names its source machine"),
];

/// The newest definition of every table in the store crates. A migration's
/// `<name>_next` replaces `<name>`.
fn tables() -> BTreeMap<String, String> {
    let mut sources = Vec::new();
    files(&root().join("crates"), "rs", &mut sources);
    sources.sort();
    let mut tables = BTreeMap::new();
    for source in sources {
        let text = read(&source);
        let mut rest = text.as_str();
        while let Some(at) = rest.find("CREATE TABLE ") {
            rest = &rest[at + "CREATE TABLE ".len()..];
            let name = rest.split(|c: char| !(c.is_alphanumeric() || c == '_')).next().unwrap();
            let body = &rest[..rest.find(");").unwrap_or(rest.len())];
            tables.insert(name.trim_end_matches("_next").to_owned(), body.to_owned());
        }
        let mut rest = text.as_str();
        while let Some(at) = rest.find("ALTER TABLE ") {
            rest = &rest[at + "ALTER TABLE ".len()..];
            let name = rest.split(|c: char| !(c.is_alphanumeric() || c == '_')).next().unwrap();
            let statement = &rest[..rest.find(';').unwrap_or(rest.len())];
            if let Some(column) = statement.split_once(" ADD COLUMN ").map(|(_, c)| c) {
                if let Some(body) = tables.get_mut(name) {
                    body.push_str(",\n");
                    body.push_str(column);
                }
            }
        }
    }
    tables
}

#[test]
fn every_persisted_record_has_a_machine() {
    let children: BTreeMap<_, _> = CHILD_TABLES.iter().copied().collect();
    let without: BTreeMap<_, _> = TABLES_WITHOUT_MACHINE.iter().copied().collect();
    let tables = tables();
    assert!(tables.contains_key("sessions") && tables.contains_key("runs"), "found no store tables: {tables:?}");
    let mut problems = Vec::new();
    for (name, body) in &tables {
        let has_machine = body.split([',', '(', '\n']).any(|column| column.trim().starts_with("machine "));
        if children.contains_key(name.as_str()) {
            continue;
        }
        match (has_machine, without.contains_key(name.as_str())) {
            (true, true) => problems.push(format!("{name} has a machine column now: remove it from the exception list")),
            (false, false) => problems.push(format!(
                "table {name} has no `machine` column. Every record names its machine; \
                 a table whose rows belong to a parent row goes in CHILD_TABLES"
            )),
            _ => {}
        }
    }
    assert!(problems.is_empty(), "\n{}", problems.join("\n"));
}

// ---- 3. The app reaches domain data only through the daemon ------------------

/// Files that run git, with how many calls each may have.
const GIT_CALLS: &[(&str, usize, &str)] =
    &[("src/files.rs", 2, "home-only: watchFolder watches a folder on this computer"), ("src/folder_git.rs", 3, "home-only on Windows: the ktrl daemon does not run there yet; hc-0cr43ytj")];

fn git_calls(text: &str) -> usize {
    ["Command::new(\"git\")", "command(\"git\"", "\"git\", args", "exec(\"git\""].iter().map(|pattern| text.matches(pattern).count()).sum()
}

#[test]
fn the_app_and_shipped_mods_run_git_only_where_listed() {
    let mut sources = Vec::new();
    files(&root().join("src"), "rs", &mut sources);
    files(&root().join("defaults"), "js", &mut sources);
    let allowed: BTreeMap<&str, (usize, &str)> = GIT_CALLS.iter().map(|(f, n, why)| (*f, (*n, *why))).collect();
    let mut problems = Vec::new();
    let mut counted = BTreeMap::new();
    for source in sources {
        let Some(text) = without_tests(&source) else { continue };
        let name = relative(&source);
        let calls = git_calls(&text);
        counted.insert(name.clone(), calls);
        let limit = allowed.get(name.as_str()).map_or(0, |(n, _)| *n);
        if calls > limit {
            problems.push(format!(
                "{name} runs git {calls} times ({limit} allowed). Domain git (status, branch, diff, worktrees) is a \
                 daemon op on the session's machine, not a call from the app or a mod"
            ));
        }
    }
    // An allowance above the real count would let a removed call come back unnoticed.
    for (name, (limit, _)) in &allowed {
        let calls = counted.get(*name).copied().unwrap_or(0);
        if calls < *limit {
            problems.push(format!("{name} runs git {calls} times but GIT_CALLS allows {limit}: lower it, or drop the entry at 0"));
        }
    }
    assert!(problems.is_empty(), "\n{}", problems.join("\n"));
}

/// App files that may use std::fs or spawn processes, and why.
const DISK_AND_PROCESS: &[(&str, &str)] = &[
    ("src/app_log.rs", "home-only: the app's own log, app.log in this computer's data home"),
    ("src/diagnostics.rs", "home-only: reads app.log and writes the diagnostics report to a file the person names, or to the working directory"),
    ("src/ui_watch.rs", "home-only: runs the macOS sample tool on this app and keeps its report in the app's data home"),
    ("src/bench.rs", "app state: bench log"),
    ("src/control.rs", "app state: the app's control socket"),
    ("src/core_bin.rs", "home-only: installs the local core binary"),
    ("src/core_bin/cli_link.rs", "home-only: links the local hc"),
    ("src/daily_count.rs", "app state: the installed app's own daily active count and the day it last sent, about this install, not domain data"),
    ("src/desktop_notify.rs", "home-only: notifications on the computer the user sits at"),
    ("src/features.rs", "app state: features.json"),
    ("src/files.rs", "home-only: watchFolder for mods, this computer only"),
    ("src/folder_git.rs", "home-only on Windows: the ktrl daemon does not run there yet; hc-0cr43ytj"),
    ("src/keys.rs", "app state: keys.json"),
    ("src/launch_log.rs", "app state: launch timing log"),
    ("src/links.rs", "home-only: opens links on this computer; guarded for remote terminals"),
    ("src/drive_view/export.rs", "home-only: writes the Markdown bytes the daemon sent to a file the person chose in the save dialog on this computer"),
    ("src/drive_view/browser.rs", "home-only: writes a temp copy of a document the daemon sent and opens it in this computer's browser"),
    (
        "src/conversation_attachments.rs",
        "home-only: reads the files a person picked, dropped or pasted on this computer and saves a pasted image in the app's own folder; each file is written on the session's machine through conversation.attach",
    ),
    ("src/conversation_draft.rs", "home-only: the unsent text and file paths of each conversation's composer, typed on this computer"),
    ("src/drive_view/drag.rs", "home-only: a Drive row dragged out to the file manager here; another machine's document comes as a copy that drive.file sent, written in the app's own folder"),
    ("src/drive_view/upload.rs", "home-only: reads the files a person dropped or pasted on this computer; each is written through drive.mkdir and drive.upload on the project's machine"),
    ("src/macos_check.rs", "home-only: the app's launchd job"),
    ("src/mod_files.rs", "app state: mods' own storage"),
    ("src/mods.rs", "app state: installs shipped mods; exec routes by `on` through core"),
    ("src/mods/spawned.rs", "home-only: spawn runs mods' long programs on this computer; remote work goes through exec's `on`"),
    ("src/persist.rs", "app state: atomic writes for app files"),
    ("src/place.rs", "app state: window placement"),
    ("src/renames.rs", "home-only: rewrites the app home's own layouts and layout clicks after a rename, with a backup beside them"),
    ("src/process_cwd.rs", "home-only: cwd of a local terminal's process"),
    ("src/programs.rs", "app state: programs.json"),
    ("src/swift_gen.rs", "test-only: checks (and under KTRLR_UPDATE_SWIFT rewrites) the generated Swift tables in this checkout's ios/"),
    ("src/record.rs", "home-only: records this window"),
    ("src/remote_shell.rs", "home-only: scratch shells for tests of remote terminals"),
    ("src/settings.rs", "app state: settings, themes, fonts"),
    ("src/sound.rs", "app state: sound files"),
    ("src/spawn.rs", "helper for the listed callers"),
    ("src/terminal.rs", "home-only: drop and paste staging on this computer"),
    ("src/terminal/drag_paths.rs", "home-only: packs a dropped folder on this computer for hc put"),
    ("src/update.rs", "app state: self-update of the app bundle"),
    ("src/update_notes.rs", "app state: notes cache"),
    ("src/window.rs", "app state: layouts"),
    ("src/window/catalog.rs", "app state: which of the app's layouts and mods are links into other folders"),
    ("src/window/layout_files.rs", "app state: layout files and the clicks on them, read and written off the UI thread"),
    ("src/window/layout_facts.rs", "app state: layout files, parsed once per version"),
    ("src/window/movable.rs", "app state: movable window state"),
    ("src/wsl.rs", "home-only: the Windows host"),
];

#[test]
fn the_app_touches_the_disk_and_processes_only_in_classified_files() {
    let mut sources = Vec::new();
    files(&root().join("src"), "rs", &mut sources);
    let allowed: BTreeMap<&str, &str> = DISK_AND_PROCESS.iter().copied().collect();
    let mut problems = Vec::new();
    let mut seen = Vec::new();
    for source in sources {
        let Some(text) = without_tests(&source) else { continue };
        let name = relative(&source);
        let touches = ["std::fs", "fs::", "process::Command", "Command::new", "spawn::command"].iter().any(|p| text.contains(p));
        if !touches {
            continue;
        }
        seen.push(name.clone());
        if !allowed.contains_key(name.as_str()) {
            problems.push(format!(
                "{name} uses the disk or spawns a process. Domain data (sessions, tasks, repos, diffs, Drive, domain \
                 config) goes through daemon ops. If this is app state or home-only, classify it in DISK_AND_PROCESS"
            ));
        }
    }
    for name in allowed.keys() {
        if !seen.iter().any(|s| s == name) {
            problems.push(format!("{name} no longer uses the disk: remove it from DISK_AND_PROCESS"));
        }
    }
    assert!(problems.is_empty(), "\n{}", problems.join("\n"));
}
