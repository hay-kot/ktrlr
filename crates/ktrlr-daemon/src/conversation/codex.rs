//! codex's structured mode: `codex app-server`, JSON-RPC 2.0 as JSONL on stdio. Tested against codex-cli 0.174.0
//! (`codex app-server generate-json-schema` prints the protocol). Unknown notifications are skipped and unknown server
//! requests are refused, so a newer codex degrades to fewer items instead of hanging on a request nobody answers.
//!
//! codex picks the conversation id itself (`thread/start`), so the first id comes back in a reply: the fold queues
//! messages sent before it and the runtime stores the id in the agent's row when it arrives.

use std::collections::{BTreeMap, HashMap};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use ::workspaces::driver::{self, Conversation, Driver};
use ktrlr_ops::agent::conversation::{CommandChoice, ImageRef, Item, ItemKind, ModeInfo, ModelChoice, Steer, TodoStep, ToolCall, ToolKind, ToolStatus};
use ktrlr_proto::RpcError;
use serde_json::{Value, json};

use super::adapter::{self, AgentAdapter, Fold as FoldApi, MAX_OUTPUT, ModeRow, clip, describe_mode, settle};
use super::attachments::Attachments;
use super::history::{Scope, Summary};
use super::store::{HistoryMeta, TranscriptStore, find_by_suffix};
use super::{Agent, Inner, ModelNews, Settings, Signal, Slot, Transcript};

/// The line that runs `agent` (the session's codex command, wired) as an app server. codex parses its root flags before
/// the subcommand, so the command's `-c` overrides (the ktrl MCP wiring) still apply.
pub(crate) fn line(agent: &str) -> String {
    super::built_line(driver(), agent, Conversation::Fresh, &super::words("app-server"))
}

fn driver() -> &'static Driver {
    driver::built_in("codex").expect("the codex driver ships")
}

/// codex's home: `CODEX_HOME`, else `~/.codex`.
pub(crate) fn home_from_env() -> Option<PathBuf> {
    std::env::var_os("CODEX_HOME").filter(|h| !h.is_empty()).map(PathBuf::from).or_else(|| std::env::home_dir().map(|h| h.join(".codex")))
}

/// codex's rollout files: `sessions/YYYY/MM/DD/rollout-<time>-<thread id>.jsonl`.
fn rollouts(home: &Path) -> impl Iterator<Item = PathBuf> {
    let level = |dir: PathBuf| std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path());
    level(home.join("sessions")).flat_map(level).flat_map(level).flat_map(level).filter(|p| p.extension().is_some_and(|e| e == "jsonl"))
}

/// codex's threads under one home.
pub(crate) struct Store(pub(crate) PathBuf);

impl TranscriptStore for Store {
    /// A thread with no turn yet has no rollout, so `codex resume` and `thread/resume` do not find it.
    fn has(&self, _cwd: Option<&str>, id: &str) -> bool {
        find_by_suffix(rollouts(&self.0), id).is_some()
    }

    fn newest(&self, cwd: &str, since: SystemTime, exclude: &[String]) -> Option<String> {
        newest_thread(&self.0, cwd, since, exclude)
    }

    fn file(&self, _cwd: &str, id: &str) -> Option<PathBuf> {
        find_by_suffix(rollouts(&self.0), id)
    }

    fn history(&self, cwd: &str, id: &str) -> HistoryMeta {
        let Some(text) = self.file(cwd, id).and_then(|file| std::fs::read_to_string(file).ok()) else { return HistoryMeta::default() };
        let mode = turn_payloads(&text).find_map(|payload| preset_of(payload["approval_policy"].as_str()?, payload["sandbox_policy"]["type"].as_str()?));
        let Some(payload) = turn_payloads(&text).next() else { return HistoryMeta { mode, ..HistoryMeta::default() } };
        let effort = payload["effort"].as_str().or_else(|| payload["collaboration_mode"]["settings"]["reasoning_effort"].as_str());
        HistoryMeta { mode, model: payload["model"].as_str().map(str::to_owned), effort: effort.map(str::to_owned), mode_end: None }
    }

    fn lists(&self) -> bool {
        true
    }

    /// codex files rollouts by day, not by folder: each one's first line names the folder it ran in.
    fn candidates(&self, scope: &Scope) -> Vec<PathBuf> {
        rollouts(&self.0).filter(|path| first_record(path).is_some_and(|meta| meta["payload"]["cwd"].as_str().is_some_and(|cwd| scope.matches_path(cwd)))).collect()
    }

    fn summary(&self, _path: &Path, text: &str, whole: bool) -> Option<Summary> {
        past_summary(text, whole)
    }
}

fn first_record(path: &Path) -> Option<Value> {
    let mut first = String::new();
    BufReader::new(std::fs::File::open(path).ok()?).read_line(&mut first).ok()?;
    serde_json::from_str(&first).ok()
}

/// A thread's row from its rollout: the id, folder and branch from `session_meta`, and the person's messages from the
/// `user_message` events, which hold only what they typed (the `response_item` copies carry codex's injected context).
fn past_summary(text: &str, whole: bool) -> Option<Summary> {
    let mut summary = Summary::default();
    let (mut first, mut turns) = (None, 0u32);
    for line in text.lines() {
        let Ok(record) = serde_json::from_str::<Value>(line) else { continue };
        let payload = &record["payload"];
        match (record["type"].as_str(), payload["type"].as_str()) {
            (Some("session_meta"), _) if summary.id.is_empty() => {
                summary.id = payload["id"].as_str()?.to_owned();
                summary.folder = payload["cwd"].as_str().map(str::to_owned);
                summary.branch = payload["git"]["branch"].as_str().map(str::to_owned);
            }
            (Some("event_msg"), Some("user_message")) => {
                let Some(said) = payload["message"].as_str().map(str::trim).filter(|t| !t.is_empty()) else { continue };
                turns += 1;
                first.get_or_insert_with(|| said.to_owned());
            }
            _ => {}
        }
    }
    if summary.id.is_empty() || turns == 0 {
        return None;
    }
    summary.title = super::history::title_of(&first.unwrap_or_default());
    summary.turns = whole.then_some(turns);
    Some(summary)
}

/// The `turn_context` payloads of a rollout, newest first: codex writes its approval policy, sandbox, model and effort
/// with every turn.
fn turn_payloads(text: &str) -> impl Iterator<Item = Value> + '_ {
    text.lines().rev().filter(|l| l.contains("\"turn_context\"")).filter_map(|line| serde_json::from_str::<Value>(line).ok()).map(|record| record["payload"].clone())
}

/// The newest thread codex ran in `cwd` that changed at or after `since` and is not in `exclude`: the agent of a session
/// started in its terminal, where codex takes no id up front. `exclude` holds the threads other agents of the session
/// already hold, so two codex terminals in one folder do not take the same one.
pub(crate) fn newest_thread(home: &Path, cwd: &str, since: SystemTime, exclude: &[String]) -> Option<String> {
    let dirs = [cwd.to_owned(), dunce::canonicalize(cwd).map(|p| p.to_string_lossy().into_owned()).unwrap_or_default()];
    rollouts(home)
        .filter_map(|path| Some((std::fs::metadata(&path).ok()?.modified().ok()?, path)))
        .filter(|(modified, _)| *modified >= since)
        .filter_map(|(modified, path)| {
            let mut first = String::new();
            BufReader::new(std::fs::File::open(&path).ok()?).read_line(&mut first).ok()?;
            let meta: Value = serde_json::from_str(&first).ok()?;
            let payload = &meta["payload"];
            let ran_here = meta["type"] == "session_meta" && payload["cwd"].as_str().is_some_and(|c| dirs.iter().any(|d| !d.is_empty() && d == c));
            ran_here.then(|| Some((modified, payload["id"].as_str()?.to_owned()))).flatten()
        })
        .filter(|(_, id)| !exclude.contains(id))
        .max()
        .map(|(_, id)| id)
}

/// codex's permission presets, as its `/approvals` names them: (mode, approval policy, sandbox).
const PRESETS: &[(&str, &str, &str)] = &[("read-only", "on-request", "read-only"), ("auto", "on-request", "workspace-write"), ("full-access", "never", "danger-full-access")];

pub(crate) const MODES: &[&str] = &["read-only", "auto", "full-access"];

const MODE_ROWS: &[ModeRow] = &[
    ("read-only", "Read only", "asks before any change", true, false),
    ("auto", "Auto", "edits the workspace, asks for more", true, false),
    ("full-access", "Full access", "no sandbox, never asks", false, true),
];

fn preset_of(approval: &str, sandbox: &str) -> Option<String> {
    PRESETS.iter().find(|(_, a, s)| *a == approval && *s == sandbox).map(|(mode, ..)| (*mode).to_owned())
}

/// The preset a codex command line's flags name, when they name one.
pub(crate) fn command_mode(command: &str) -> Option<String> {
    let settings = thread_settings(command);
    preset_of(settings["approvalPolicy"].as_str()?, settings["sandbox"].as_str()?)
}

/// `command` with its approval and sandbox flags replaced by preset `mode`'s.
pub(crate) fn with_mode(command: &str, mode: Option<&str>) -> String {
    let Some((_, approval, sandbox)) = mode.and_then(|m| PRESETS.iter().find(|(name, ..)| *name == m)) else { return command.to_owned() };
    let rest = super::without_flags(command, &["-a", "--ask-for-approval", "-s", "--sandbox"], &["--full-auto", "--yolo", "--dangerously-bypass-approvals-and-sandbox"]);
    format!("{rest} --ask-for-approval {approval} --sandbox {sandbox}")
}

const EFFORT_KEY: &str = "model_reasoning_effort=";

/// The model and effort a codex command line's flags name: `-m`, and `-c model_reasoning_effort=...`.
pub(crate) fn command_choice(command: &str) -> (Option<String>, Option<String>) {
    let words: Vec<&str> = command.split_whitespace().collect();
    let effort = words.iter().enumerate().filter(|(_, w)| matches!(**w, "-c" | "--config")).find_map(|(i, _)| {
        let pair = words.get(i + 1)?.trim_matches(['\'', '"']);
        pair.strip_prefix(EFFORT_KEY).map(|v| v.trim_matches(['\'', '"']).to_owned())
    });
    (super::flag_value(command, &["-m", "--model"]), effort)
}

/// `command` with `-m` and the reasoning effort override set to the given values.
pub(crate) fn with_choice(command: &str, model: Option<&str>, effort: Option<&str>) -> String {
    let mut line = super::with_flag_values(command, &[("--model", &["-m", "--model"], model)]);
    if let Some(effort) = effort {
        line = super::without_overrides(&line, &["-c", "--config"], EFFORT_KEY);
        line.push_str(&format!(" -c {EFFORT_KEY}{effort}"));
    }
    line
}

/// The models in codex's `model/list` reply that it shows people, with the effort levels each takes.
fn models_of(result: &Value) -> Vec<ModelChoice> {
    result["data"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|m| m["hidden"] != true)
        .filter_map(|m| {
            let value = m["model"].as_str()?.to_owned();
            let efforts = m["supportedReasoningEfforts"].as_array().into_iter().flatten().filter_map(|e| e["reasoningEffort"].as_str().map(str::to_owned)).collect();
            Some(ModelChoice { label: m["displayName"].as_str().unwrap_or(&value).to_owned(), resolved: None, value, efforts, runs: None })
        })
        .collect()
}

/// The thread settings the session's codex flags ask for: ktrlr's permission presets set `--ask-for-approval` and
/// `--sandbox`, or `--dangerously-bypass-approvals-and-sandbox`. Without flags codex's own config decides.
pub(crate) fn thread_settings(command: &str) -> Value {
    let words: Vec<&str> = command.split_whitespace().collect();
    let mut settings = serde_json::Map::new();
    let mut set = |key: &str, value: &str| drop(settings.insert(key.to_owned(), Value::String(value.trim_matches(['\'', '"']).to_owned())));
    for (i, word) in words.iter().enumerate() {
        let next = words.get(i + 1).copied().unwrap_or_default();
        match *word {
            "--dangerously-bypass-approvals-and-sandbox" | "--yolo" => {
                set("approvalPolicy", "never");
                set("sandbox", "danger-full-access");
            }
            "--full-auto" => {
                set("approvalPolicy", "on-request");
                set("sandbox", "workspace-write");
            }
            "-a" | "--ask-for-approval" => set("approvalPolicy", next),
            "-s" | "--sandbox" => set("sandbox", next),
            _ => {
                if let Some(value) = word.strip_prefix("--ask-for-approval=") {
                    set("approvalPolicy", value);
                } else if let Some(value) = word.strip_prefix("--sandbox=") {
                    set("sandbox", value);
                }
            }
        }
    }
    Value::Object(settings)
}

/// The answer to an approval request: `request` is the request's JSON-RPC id as codex sent it.
pub(crate) fn answer(request: &Value, allow: bool) -> Value {
    json!({ "id": request, "result": { "decision": if allow { "accept" } else { "decline" } } })
}

/// The answer to `item/tool/requestUserInput`: no answers declines every question.
pub(crate) fn answer_questions(request: &Value, answers: Option<&std::collections::BTreeMap<String, Vec<String>>>) -> Value {
    let answers: serde_json::Map<String, Value> = answers.into_iter().flatten().map(|(id, picked)| (id.clone(), json!({ "answers": picked }))).collect();
    json!({ "id": request, "result": { "answers": answers } })
}

/// The id of the `model/list` request. It sits outside the counter that numbers the rest, so the ids of the thread and
/// its turns do not depend on it.
const MODELS_REQUEST: u64 = 0;
/// The id of the `skills/list` request, outside the counter for the same reason. codex reads ids as `i64` and answers
/// nothing to a larger one, not even an error.
const SKILLS_REQUEST: u64 = i64::MAX as u64;

/// What a reply of ours answers.
enum Pending {
    Initialize,
    /// `paged` asked codex to leave the turns out, for `thread/turns/list` to page in.
    Thread {
        resumed: bool,
        paged: bool,
    },
    /// A page of the resumed thread's turns.
    Turns {
        thread: String,
    },
    /// The whole thread from `thread/read`, for a codex that has no `thread/turns/list`.
    Hydrate {
        thread: String,
    },
    Models,
    Skills,
    Turn,
    /// A `turn/steer`, with the message, to start a turn with it when the turn it meant to steer is over.
    Steer {
        text: String,
        attachments: Attachments,
        /// The person pressed Stop since, so it must not start a turn any more.
        stopped: bool,
    },
    Other,
}

/// codex's side of one app-server process: the request ids it owes replies to, the thread and the running turn.
pub(crate) struct Fold {
    next: u64,
    pending: HashMap<u64, Pending>,
    /// The thread to resume, until the reply names the thread in use.
    resume: Option<String>,
    thread: Option<String>,
    /// The id of a new thread that has no turn yet. codex writes a thread only with its first message, so until then the id names
    /// nothing that a terminal, a switch or a share could find.
    unwritten: Option<String>,
    /// Whether this process had a thread to resume. A new thread in its place is news at once: the agent left the one its row holds.
    resumes: bool,
    turn: Option<String>,
    /// The turn that ended last. codex answers `turn/start` apart from what the turn says, so its end can come first.
    ended: Option<String>,
    /// Messages sent before the thread was known, while its history still pages in, or during a replay.
    queued: Vec<(String, Attachments)>,
    /// Messages sent after `turn/start` and before its reply names the turn: `turn/steer` needs the turn's id.
    steers: Vec<(String, Attachments)>,
    /// Steers codex refused because their turn had ended, until they can start a turn. The daemon counts them as sent.
    refused: Vec<(String, Attachments)>,
    /// The person stopped the turn that `turn/start` asked for, and only its reply names the turn to interrupt.
    stop_starting: bool,
    /// The resumed thread's history still arrives: a turn started now would land among it.
    paging: bool,
    /// A replay is under way: what it asks for goes out only when no earlier daemon did, and a new message must not count as one of theirs.
    catching_up: bool,
    /// `cwd`, `approvalPolicy`, `sandbox` for `thread/start` and `thread/resume`.
    settings: Value,
    /// The model and effort every new turn asks for; none leaves codex's own choice.
    model: Option<String>,
    effort: Option<String>,
    /// What codex said about its models since the runtime last took it.
    pub(crate) news: ModelNews,
    /// Each skill's name to its SKILL.md path, from `skills/list`: a turn that names `$name` sends the skill too.
    skills: HashMap<String, String>,
    /// The approvals only the host allows, by request, with the reason a guest's allow gets.
    host_only: HashMap<String, &'static str>,
}

impl Fold {
    pub(crate) fn new(resume: Option<String>, cwd: &str, command: &str) -> Self {
        let mut settings = thread_settings(command);
        settings["cwd"] = json!(cwd);
        let (model, effort) = command_choice(command);
        Fold {
            next: 1,
            pending: HashMap::new(),
            resumes: resume.is_some(),
            resume,
            thread: None,
            unwritten: None,
            turn: None,
            ended: None,
            queued: Vec::new(),
            steers: Vec::new(),
            refused: Vec::new(),
            stop_starting: false,
            paging: false,
            catching_up: false,
            settings,
            model,
            effort,
            news: ModelNews::default(),
            skills: HashMap::new(),
            host_only: HashMap::new(),
        }
    }

    fn request(&mut self, method: &str, params: Value, pending: Pending) -> Value {
        let id = self.next;
        self.next += 1;
        self.pending.insert(id, pending);
        json!({ "id": id, "method": method, "params": params })
    }

    /// A resumed thread's turns come in pages (`excludeTurns`, then `thread/turns/list`): codex deprecates the whole
    /// history in one answer for paginated threads. `paged` false asks for it the old way.
    fn open_thread(&mut self, paged: bool) -> Value {
        match self.resume.clone() {
            Some(thread) => {
                let mut params = self.settings.clone();
                params["threadId"] = json!(thread);
                if paged {
                    params["excludeTurns"] = json!(true);
                }
                self.request("thread/resume", params, Pending::Thread { resumed: true, paged })
            }
            None => self.request("thread/start", self.settings.clone(), Pending::Thread { resumed: false, paged: false }),
        }
    }

    /// The thread's history is in: the messages that waited for it start their turns.
    fn history_done(&mut self, items: &mut Transcript, thread: &str) -> Vec<Value> {
        self.paging = false;
        for item in &mut items.items {
            settle(item);
        }
        if self.catching_up {
            return Vec::new();
        }
        let mut queued = std::mem::take(&mut self.queued).into_iter();
        // One turn at a time: the rest steer it once `turn/start` names it.
        let first = queued.next().map(|(text, attachments)| self.turn_start(thread, &text, &attachments));
        self.steers.extend(queued);
        first.into_iter().collect()
    }

    fn user_input(&self, text: &str, attachments: &Attachments) -> Vec<Value> {
        let mut input = input_items(text, attachments);
        if !attachments.verbatim {
            input.extend(skill_items(text, &self.skills));
        }
        input
    }

    /// Adds to the turn `turn`, which runs: codex reads it at the turn's next safe step.
    fn turn_steer(&mut self, thread: &str, turn: &str, text: &str, attachments: &Attachments) -> Value {
        let params = json!({ "threadId": thread, "expectedTurnId": turn, "input": self.user_input(text, attachments) });
        self.request("turn/steer", params, Pending::Steer { text: text.to_owned(), attachments: attachments.clone(), stopped: false })
    }

    fn turn_interrupt(&mut self, thread: &str, turn: &str) -> Value {
        self.request("turn/interrupt", json!({ "threadId": thread, "turnId": turn }), Pending::Other)
    }

    /// Starts a turn with the first held message when no turn runs or starts, and keeps the rest held to steer it.
    fn start_held(&mut self) -> Vec<Value> {
        // In a replay the notes tell only later whether an earlier daemon did this already.
        if self.catching_up || self.turn.is_some() || self.turn_starting() {
            return Vec::new();
        }
        let Some(thread) = self.thread.clone() else { return Vec::new() };
        let (text, attachments) = if !self.refused.is_empty() {
            let (text, attachments) = self.refused.remove(0);
            self.news.taken.push(handed_text(&input_items(&text, &attachments)));
            (text, attachments)
        } else if !self.steers.is_empty() {
            self.steers.remove(0)
        } else {
            return Vec::new();
        };
        vec![self.turn_start(&thread, &text, &attachments)]
    }

    /// A steer that codex refuses starts a turn of its own, but not after a stop.
    fn stop_steers(&mut self) {
        for pending in self.pending.values_mut() {
            if let Pending::Steer { stopped, .. } = pending {
                *stopped = true;
            }
        }
    }

    fn thread_gets_written(&mut self) {
        if let Some(thread) = self.unwritten.take() {
            self.news.conversation = Some(thread);
        }
    }

    fn turn_starting(&self) -> bool {
        self.pending.values().any(|pending| matches!(pending, Pending::Turn))
    }

    fn turn_start(&mut self, thread: &str, text: &str, attachments: &Attachments) -> Value {
        self.thread_gets_written();
        let input = self.user_input(text, attachments);
        let mut params = json!({ "threadId": thread, "input": input });
        if let Some(model) = &self.model {
            params["model"] = json!(model);
        }
        if let Some(effort) = &self.effort {
            params["effort"] = json!(effort);
        }
        self.request("turn/start", params, Pending::Turn)
    }

    fn reply(&mut self, items: &mut Transcript, id: &Value, record: &Value) -> (Vec<String>, Signal, Vec<Value>) {
        let Some(pending) = id.as_u64().and_then(|id| self.pending.remove(&id)) else { return (Vec::new(), Signal::None, Vec::new()) };
        if let Some(error) = record.get("error") {
            let message = error["message"].as_str().unwrap_or("codex refused the request").to_owned();
            return match pending {
                // A codex older than paged history may refuse `excludeTurns`: ask again the old way before deciding the
                // thread is gone.
                Pending::Thread { resumed: true, paged: true } => (Vec::new(), Signal::None, vec![self.open_thread(false)]),
                // A thread codex no longer has: start a new one rather than leave the person with no conversation.
                Pending::Thread { resumed: true, paged: false } => {
                    self.resume = None;
                    (Vec::new(), Signal::None, vec![self.open_thread(false)])
                }
                // A codex without `thread/turns/list`: read the whole thread the old way.
                Pending::Turns { thread } => {
                    let read = self.request("thread/read", json!({ "threadId": thread, "includeTurns": true }), Pending::Hydrate { thread });
                    (Vec::new(), Signal::None, vec![read])
                }
                // No history to show; the conversation still goes on.
                Pending::Hydrate { thread } => {
                    tracing::warn!(thread = %thread, "codex answered no history for the resumed thread: {message}");
                    (Vec::new(), Signal::None, self.history_done(items, &thread))
                }
                Pending::Other | Pending::Models | Pending::Skills => (Vec::new(), Signal::None, Vec::new()),
                // The turn it meant to steer ended first: the message starts the next turn. When another turn runs by now (or one
                // is starting), a second `turn/start` would fail, so the message waits with the held steers instead.
                Pending::Steer { text, attachments, stopped } => {
                    if stopped {
                        self.news.handed_back.push(handed_text(&input_items(&text, &attachments)));
                    } else {
                        self.refused.push((text, attachments));
                    }
                    (Vec::new(), Signal::None, self.start_held())
                }
                // The turn never began: the messages that waited for its id start one of their own.
                Pending::Turn => {
                    self.stop_starting = false;
                    (Vec::new(), Signal::TurnDone { error: Some(message) }, self.start_held())
                }
                Pending::Initialize | Pending::Thread { resumed: false, .. } => (Vec::new(), Signal::NotOpened { error: message }, Vec::new()),
            };
        }
        let result = &record["result"];
        match pending {
            Pending::Initialize => {
                let thread = self.open_thread(true);
                self.pending.insert(MODELS_REQUEST, Pending::Models);
                let models = json!({ "id": MODELS_REQUEST, "method": "model/list", "params": {} });
                self.pending.insert(SKILLS_REQUEST, Pending::Skills);
                let skills = json!({ "id": SKILLS_REQUEST, "method": "skills/list", "params": {} });
                (Vec::new(), Signal::None, vec![json!({ "method": "initialized", "params": {} }), thread, models, skills])
            }
            Pending::Models => {
                self.news.models = Some(models_of(result));
                (Vec::new(), Signal::None, Vec::new())
            }
            Pending::Skills => {
                let (commands, paths) = skills_of(result);
                self.skills = paths;
                self.news.commands = Some(commands);
                (Vec::new(), Signal::None, Vec::new())
            }
            Pending::Thread { resumed, paged } => {
                let Some(thread) = result["thread"]["id"].as_str().map(str::to_owned) else {
                    return (Vec::new(), Signal::NotOpened { error: "codex answered no thread".into() }, Vec::new());
                };
                self.thread = Some(thread.clone());
                self.news.model = result["model"].as_str().map(str::to_owned);
                self.news.effort = result["reasoningEffort"].as_str().map(str::to_owned);
                self.news.approval = Some(super::codex_host::Approval::of_reply(result));
                // codex's history is the record: it replaces what this daemon held, whose messages carry local ids. The
                // messages that wait for this thread are not in it: `loads_history` has the daemon put them back.
                if resumed {
                    items.restart();
                }
                // A codex that ignores `excludeTurns` answers the whole history here, as before paging.
                let whole = result["thread"]["turns"].as_array().is_some_and(|t| !t.is_empty());
                if resumed && paged && !whole {
                    self.paging = true;
                    let page = self.request("thread/turns/list", turns_page(&thread, None), Pending::Turns { thread: thread.clone() });
                    return (Vec::new(), Signal::SessionId(thread), vec![page]);
                }
                let changed = history(items, &result["thread"]);
                self.news.history = true;
                self.unwritten = Some(thread.clone()).filter(|_| !resumed && !self.resumes);
                let out = self.history_done(items, &thread);
                let signal = if self.unwritten.is_some() { Signal::None } else { Signal::SessionId(thread) };
                (changed, signal, out)
            }
            Pending::Turns { thread } => {
                let (changed, next) = page(items, result);
                self.news.history = true;
                let out = match next {
                    Some(cursor) => vec![self.request("thread/turns/list", turns_page(&thread, Some(&cursor)), Pending::Turns { thread })],
                    None => self.history_done(items, &thread),
                };
                (changed, Signal::None, out)
            }
            Pending::Hydrate { thread } => {
                let changed = history(items, &result["thread"]);
                self.news.history = true;
                let out = self.history_done(items, &thread);
                (changed, Signal::None, out)
            }
            Pending::Turn => {
                let stops = std::mem::take(&mut self.stop_starting);
                if let Some(turn) = result["turn"]["id"].as_str() {
                    if self.ended.as_deref() == Some(turn) {
                        return (Vec::new(), Signal::None, self.start_held());
                    }
                    self.turn = Some(turn.to_owned());
                }
                let (Some(thread), Some(turn)) = (self.thread.clone(), self.turn.clone()) else { return (Vec::new(), Signal::None, Vec::new()) };
                if stops {
                    // What waits or steers by now was sent after the stop, so it starts the next turn.
                    return (Vec::new(), Signal::None, vec![self.turn_interrupt(&thread, &turn)]);
                }
                if self.catching_up {
                    return (Vec::new(), Signal::None, Vec::new());
                }
                let mut held = std::mem::take(&mut self.refused);
                held.append(&mut self.steers);
                let steers = held.iter().map(|(text, attachments)| self.turn_steer(&thread, &turn, text, attachments)).collect();
                (Vec::new(), Signal::None, steers)
            }
            Pending::Steer { text, attachments, .. } => {
                self.news.taken.push(handed_text(&input_items(&text, &attachments)));
                (Vec::new(), Signal::None, Vec::new())
            }
            Pending::Other => (Vec::new(), Signal::None, Vec::new()),
        }
    }

    fn server_request(&mut self, items: &mut Transcript, method: &str, id: &Value, params: &Value) -> (Vec<String>, Signal, Vec<Value>) {
        match method {
            "item/commandExecution/requestApproval" | "item/fileChange/requestApproval" => {
                let Some(tool) = params["itemId"].as_str().map(str::to_owned) else { return (Vec::new(), Signal::None, vec![answer(id, false)]) };
                let request = id.to_string();
                let shown = items.get(&tool).and_then(|item| item.tool.as_ref()).map(|call| call.input.clone());
                let host_only = approval_host_only(method, params, shown.as_ref(), self.settings["cwd"].as_str());
                let item = items.entry(&tool, || Item {
                    tool: Some(ToolCall { name: "Shell".into(), input: json!({ "command": params["command"] }), ..ToolCall::default() }),
                    ..adapter::item(tool.clone(), ItemKind::Tool)
                });
                let call = item.tool.get_or_insert_with(ToolCall::default);
                call.status = ToolStatus::Asking;
                call.request = Some(request.clone());
                call.host_only = host_only.is_some();
                call.reason = params["reason"].as_str().and_then(::share::wire::clean_ask_reason);
                if let Some(why) = host_only {
                    self.host_only.insert(request.clone(), why);
                }
                (vec![tool.clone()], Signal::Asking { request, tool }, Vec::new())
            }
            // EXPERIMENTAL in codex's schema; the question card answers it through `conversation.answer`'s answers.
            "item/tool/requestUserInput" => {
                let tool = params["itemId"].as_str().map_or_else(|| format!("ask-{id}"), str::to_owned);
                let request = id.to_string();
                let input = json!({ "questions": params["questions"] });
                let item = items
                    .entry(&tool, || Item { tool: Some(ToolCall { name: "request_user_input".into(), input: input.clone(), ..ToolCall::default() }), ..adapter::item(tool.clone(), ItemKind::Tool) });
                let call = item.tool.get_or_insert_with(ToolCall::default);
                call.input = input;
                call.status = ToolStatus::Asking;
                call.request = Some(request.clone());
                (vec![tool.clone()], Signal::Asking { request, tool }, Vec::new())
            }
            _ => (Vec::new(), Signal::None, vec![json!({ "id": id, "error": { "code": -32601, "message": format!("ktrlr does not answer {method}") } })]),
        }
    }

    fn notification(&mut self, items: &mut Transcript, method: &str, params: &Value) -> (Vec<String>, Signal) {
        match method {
            "item/started" | "item/completed" => (put(items, &params["item"], true).into_iter().collect(), Signal::None),
            "item/agentMessage/delta" => (grow(items, params, ItemKind::Assistant), Signal::None),
            "item/reasoning/summaryTextDelta" => (grow(items, params, ItemKind::Thinking), Signal::None),
            "item/commandExecution/outputDelta" => {
                let Some(id) = params["itemId"].as_str() else { return (Vec::new(), Signal::None) };
                let Some(item) = items.items.iter_mut().find(|i| i.id == id) else { return (Vec::new(), Signal::None) };
                if let Some(tool) = item.tool.as_mut() {
                    tool.output = clip(&format!("{}{}", tool.output, params["delta"].as_str().unwrap_or_default()), MAX_OUTPUT);
                }
                (vec![id.to_owned()], Signal::None)
            }
            "turn/plan/updated" => (plan(items, params).into_iter().collect(), Signal::None),
            // `last` is the newest model call, whose tokens are what the context holds now; `total` sums every call.
            "thread/tokenUsage/updated" => {
                let usage = &params["tokenUsage"];
                self.news.context_used = usage["last"]["totalTokens"].as_u64();
                self.news.context_window = usage["modelContextWindow"].as_u64();
                (Vec::new(), Signal::None)
            }
            "turn/started" => {
                self.turn = params["turn"]["id"].as_str().map(str::to_owned);
                (Vec::new(), Signal::TurnBegan)
            }
            "turn/completed" => {
                self.turn = None;
                let turn = &params["turn"];
                self.ended = turn["id"].as_str().map(str::to_owned);
                let error = (turn["status"] == "failed").then(|| turn["error"]["message"].as_str().unwrap_or("the turn failed").to_owned());
                (Vec::new(), Signal::TurnDone { error })
            }
            _ => (Vec::new(), Signal::None),
        }
    }
}

impl FoldApi for Fold {
    /// The records that open the conversation: the handshake, then the thread once codex answers it.
    fn start(&mut self) -> Vec<Value> {
        vec![self.request("initialize", initialize_params(), Pending::Initialize)]
    }

    /// Applies one record. Answers the ids of the items it changed, what the runtime has to do, and the records to send back.
    fn apply(&mut self, items: &mut Transcript, record: &Value) -> (Vec<String>, Signal, Vec<Value>) {
        match (record.get("method").and_then(Value::as_str), record.get("id")) {
            (Some(method), Some(id)) => self.server_request(items, method, id, &record["params"]),
            (Some(method), None) => {
                let (changed, signal) = self.notification(items, method, &record["params"]);
                // A refused steer waits for the turn that ran when it failed: this is its end.
                let out = if method == "turn/completed" { self.start_held() } else { Vec::new() };
                (changed, signal, out)
            }
            (None, Some(id)) => self.reply(items, id, record),
            (None, None) => (Vec::new(), Signal::None, Vec::new()),
        }
    }

    fn held_messages(&self) -> usize {
        self.queued.len() + self.steers.len()
    }

    fn loads_history(&self) -> bool {
        self.paging || (self.resume.is_some() && self.thread.is_none())
    }

    fn steer(&self) -> Steer {
        Steer::Native
    }

    /// A message from the person: a new turn, a steer of the turn that runs, or queued until the thread is known and its
    /// history is in. A second `turn/start` while a turn runs would fail, so a running turn is only ever steered.
    fn send(&mut self, text: &str, attachments: &Attachments) -> Vec<Value> {
        match self.thread.clone().filter(|_| !self.paging && !self.catching_up) {
            Some(thread) => match self.turn.clone() {
                Some(turn) => vec![self.turn_steer(&thread, &turn, text, attachments)],
                None if self.turn_starting() => {
                    self.steers.push((text.to_owned(), attachments.clone()));
                    Vec::new()
                }
                None => vec![self.turn_start(&thread, text, attachments)],
            },
            None => {
                self.queued.push((text.to_owned(), attachments.clone()));
                Vec::new()
            }
        }
    }

    fn caught_up(&mut self) -> Vec<Value> {
        self.catching_up = false;
        std::mem::take(&mut self.queued).iter().flat_map(|(text, attachments)| self.send(text, attachments)).collect()
    }

    fn drop_held(&mut self) -> bool {
        let held = self.held_messages() > 0;
        self.queued.clear();
        self.steers.clear();
        held
    }

    fn message_text(&self, record: &Value) -> Option<String> {
        (record["method"] == "turn/steer").then(|| record["params"]["input"].as_array().map(|input| handed_text(input))).flatten()
    }

    fn take_refused(&mut self) -> Vec<String> {
        if self.catching_up {
            return Vec::new();
        }
        std::mem::take(&mut self.refused).iter().map(|(text, attachments)| handed_text(&input_items(text, attachments))).collect()
    }

    /// The notes have what a daemon sends on a record just before that record, so the refusal that made a steer start a turn is still to come.
    fn went_again(&mut self, record: &Value) {
        let sent = handed_text(record["params"]["input"].as_array().map_or(&[][..], Vec::as_slice));
        let is_it = |text: &str, attachments: &Attachments| handed_text(&input_items(text, attachments)) == sent;
        if let Some(at) = self.refused.iter().position(|(text, attachments)| is_it(text, attachments)) {
            self.refused.remove(at);
            return;
        }
        let unanswered = self.pending.iter().filter(|(_, pending)| matches!(pending, Pending::Steer { text, attachments, .. } if is_it(text, attachments)));
        if let Some(steer) = unanswered.map(|(id, _)| *id).min().filter(|_| record["method"] == "turn/start") {
            self.pending.insert(steer, Pending::Other);
        }
    }

    fn interrupt(&mut self) -> Vec<Value> {
        self.stop_steers();
        self.stop_starting = self.turn.is_none() && self.turn_starting();
        let (Some(thread), Some(turn)) = (self.thread.clone(), self.turn.clone()) else { return Vec::new() };
        vec![self.turn_interrupt(&thread, &turn)]
    }

    /// The model and effort the next turns ask for. codex takes them with each `turn/start`, so no restart is needed.
    fn choose(&mut self, model: Option<&str>, effort: Option<&str>) -> Vec<Value> {
        if let Some(model) = model {
            self.model = Some(model.to_owned());
        }
        if let Some(effort) = effort {
            self.effort = Some(effort.to_owned());
        }
        Vec::new()
    }

    fn answer(&self, _request: &str, held: &Value, allow: bool, _message: Option<&str>, answers: Option<&BTreeMap<String, Vec<String>>>, _mode: Option<&str>) -> Value {
        if held["questions"] == true { answer_questions(&held["id"], answers) } else { answer(&held["id"], allow) }
    }

    /// An approval allows this one call (`accept`), never the session. A file change that also grants a folder is the host's, and a decline of
    /// questions sends no answers.
    fn guest_answer(&self, request: &str, held: &Value, _tool: &ToolCall, answer: &adapter::GuestAnswer) -> Result<Value, &'static str> {
        if let Some(why) = self.host_only.get(request).filter(|_| answer.allow) {
            return Err(why);
        }
        if held["questions"] == true {
            return Ok(answer_questions(&held["id"], answer.answers.as_ref().filter(|_| answer.allow)));
        }
        if answer.answers.is_some() {
            return Err("This approval takes no answers");
        }
        Ok(self::answer(&held["id"], answer.allow))
    }

    fn closed(&mut self, request: &str) {
        self.host_only.remove(request);
    }

    fn ready_on_record(&self) -> bool {
        self.thread.is_some()
    }

    fn take_news(&mut self) -> ModelNews {
        std::mem::take(&mut self.news)
    }

    fn held_for(&self, request: &str, tool_input: Value) -> Value {
        json!({ "id": serde_json::from_str::<Value>(request).unwrap_or(Value::Null), "questions": tool_input.get("questions").is_some() })
    }

    fn opened_new(&mut self) {
        self.resume = None;
    }

    /// A request of the earlier daemon's is pending again, so codex's reply to it folds as it did there. A record with
    /// an id and no method is that daemon's answer to codex's request of that id.
    fn replay_sent(&mut self, record: &Value) -> Option<String> {
        let Some(method) = record["method"].as_str() else { return record.get("id").map(Value::to_string) };
        let id = record["id"].as_u64()?;
        let params = &record["params"];
        let thread = || params["threadId"].as_str().unwrap_or_default().to_owned();
        let pending = match method {
            "initialize" => Pending::Initialize,
            "thread/start" => Pending::Thread { resumed: false, paged: false },
            "thread/resume" => {
                self.resume = params["threadId"].as_str().map(str::to_owned);
                self.resumes = true;
                Pending::Thread { resumed: true, paged: params["excludeTurns"] == true }
            }
            "thread/turns/list" => Pending::Turns { thread: thread() },
            "thread/read" => Pending::Hydrate { thread: thread() },
            "model/list" => Pending::Models,
            "skills/list" => Pending::Skills,
            "turn/start" => {
                self.thread_gets_written();
                Pending::Turn
            }
            "turn/steer" => {
                let (text, attachments) = sent_input(&params["input"]);
                Pending::Steer { text, attachments, stopped: false }
            }
            "turn/interrupt" => {
                self.stop_steers();
                Pending::Other
            }
            _ => Pending::Other,
        };
        let counted = !matches!(pending, Pending::Models | Pending::Skills);
        self.pending.insert(id, pending);
        if counted {
            self.next = self.next.max(id + 1);
        }
        None
    }
}
/// codex's side of `AgentAdapter`.
pub(crate) struct Adapter;

impl AgentAdapter for Adapter {
    fn has_readable_box(&self) -> bool {
        true
    }

    fn terminal_commands(&self) -> &'static [(&'static str, &'static str)] {
        &[
            ("logout", "Sign out"),
            ("mcp", "List the configured MCP tools"),
            ("approvals", "Choose what codex may do without asking"),
            ("status", "Show the session's configuration and token usage"),
            ("init", "Create an AGENTS.md file with instructions for codex"),
        ]
    }

    fn name(&self) -> &'static str {
        "codex"
    }

    fn history_from_process(&self) -> bool {
        true
    }

    fn runs_hosted(&self) -> bool {
        true
    }

    /// A fold set up as `launch` sets it up, whose own requests take ids no earlier daemon of this process used: the
    /// replay brings back the requests that daemon sent (`replay_sent`), and a message sent while it runs must not get
    /// one of their ids.
    fn reattach_fold(&self, inner: &Arc<Inner>, slot: &Slot, settings: &Settings) -> Result<Box<dyn FoldApi>, RpcError> {
        let session = &slot.session;
        let command = self.with_settings(&super::protocol_command(inner, slot, self.name())?, settings, true);
        let mut fold = Fold::new(slot.conversation().map(str::to_owned), &session.path, &command);
        fold.next = adapter::reattach_ids();
        fold.catching_up = true;
        Ok(Box::new(fold))
    }

    fn read_history(&self, inner: &Arc<Inner>, slot: &Slot) -> Result<Transcript, String> {
        super::codex_history(inner, slot)
    }

    fn read_file_history(&self, inner: &Arc<Inner>, slot: &Slot) -> Result<Transcript, String> {
        let session = &slot.session;
        let Some(file) = slot.conversation().zip(self.store(inner)).and_then(|(id, store)| store.file(&session.path, id)) else { return Ok(Transcript::default()) };
        let Some(text) = super::store::read_transcript(&session.id, self.name(), &file) else { return Err(format!("cannot read {}", file.display())) };
        let (transcript, dropped) = super::rollout::read_rollout(&text);
        super::store::log_dropped(&session.id, self.name(), &file, dropped);
        Ok(transcript)
    }

    fn writes_history(&self) -> bool {
        true
    }

    fn write_history(&self, inner: &Arc<Inner>, items: &[Item], cwd: &Path, _source: Agent) -> Result<String, String> {
        let home = inner.options.codex_home.clone().or_else(home_from_env).ok_or("codex's home folder is not known on this machine")?;
        let real = dunce::canonicalize(cwd).unwrap_or_else(|_| cwd.to_owned());
        super::rollout::write_rollout(&home, &real.to_string_lossy(), items, crate::now_ms(), &jiff::tz::TimeZone::system())
    }

    fn tool_kind(&self, name: &str) -> Option<ToolKind> {
        Some(match name.to_ascii_lowercase().as_str() {
            "shell" | "commandexecution" | "exec_command" | "local_shell" => ToolKind::Shell,
            "read_file" => ToolKind::Read,
            "write" => ToolKind::Write,
            "edit" => ToolKind::Edit,
            "websearch" | "webfetch" => ToolKind::Web,
            PLAN_TOOL => ToolKind::Todo,
            _ => return None,
        })
    }

    fn todos(&self, name: &str, input: &Value) -> Vec<TodoStep> {
        if name != PLAN_TOOL {
            return Vec::new();
        }
        adapter::todo_steps(input)
    }

    fn store(&self, inner: &Inner) -> Option<Box<dyn TranscriptStore>> {
        let home = inner.options.codex_home.clone().or_else(home_from_env)?;
        Some(Box::new(Store(home)))
    }

    fn mode_info(&self) -> Vec<ModeInfo> {
        MODES.iter().map(|mode| describe_mode(MODE_ROWS, mode)).collect()
    }

    fn skip_mode(&self) -> Option<&'static str> {
        Some("full-access")
    }

    fn with_mode(&self, line: &str, mode: Option<&str>, _structured: bool) -> String {
        with_mode(line, mode)
    }

    fn with_choice(&self, line: &str, model: Option<&str>, effort: Option<&str>) -> String {
        with_choice(line, model, effort)
    }

    fn command_choice(&self, command: &str) -> (Option<String>, Option<String>) {
        command_choice(command)
    }

    fn command_mode(&self, command: &str) -> Option<String> {
        command_mode(command)
    }

    /// A fork, because codex refuses to resume a thread that another process has open, as the codex in the session's
    /// terminal does ("already has an active writer"). `--ephemeral` saves no thread for it, and the read-only sandbox
    /// keeps a prompt that wanders from changing files. The sandbox is a flag of `exec` because only that wins over the
    /// session's own `--sandbox`, which beats a `-c sandbox_mode`. Nothing wins over a bypass flag, so that one goes (both
    /// tested live with codex 0.174.0).
    fn summary_line(&self, line: &str, id: &str, prompt: &str, _file: Option<&std::path::Path>, _scratch: &std::path::Path) -> Option<String> {
        let line = super::without_flags(line, &[], &["--yolo", "--dangerously-bypass-approvals-and-sandbox"]);
        let run = ["exec", "--sandbox", "read-only", "fork", id, "--ephemeral", "--skip-git-repo-check", prompt].map(str::to_owned);
        Some(super::built_line(driver(), &line, Conversation::Fresh, &run))
    }

    fn names_own_thread(&self) -> bool {
        true
    }

    fn launch(&self, inner: &Arc<Inner>, slot: &Slot, settings: &Settings) -> Result<(String, Box<dyn FoldApi>), RpcError> {
        let session = &slot.session;
        let resume = slot.conversation().map(str::to_owned).filter(|id| super::has_transcript(inner, session, Agent::Codex, id));
        let command = self.with_settings(&super::protocol_command(inner, slot, self.name())?, settings, true);
        Ok((line(&command), Box::new(Fold::new(resume, &session.path, &command))))
    }
}

/// A streamed piece of an answer or a reasoning summary.
/// The tool name a codex plan item carries: codex's own plan tool, whose calls reach a client only as `turn/plan/updated`.
const PLAN_TOOL: &str = "update_plan";

/// The turn's plan as one Todo item in claude's TodoWrite shape, which the app draws as a checklist. Each update sends
/// the whole plan, so it replaces the item's list. codex sends no plan in a thread's history, so a reopened
/// conversation shows one only once codex updates it again.
fn plan(items: &mut Transcript, params: &Value) -> Option<String> {
    let id = format!("plan-{}", params["turnId"].as_str()?);
    let todos: Vec<Value> = params["plan"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|step| {
            let status = match step["status"].as_str() {
                Some("inProgress") => "in_progress",
                Some("completed") => "completed",
                _ => "pending",
            };
            json!({ "content": step["step"], "status": status })
        })
        .collect();
    let done = todos.iter().all(|todo| todo["status"] == "completed");
    let mut input = json!({ "todos": todos });
    if let Some(explanation) = params["explanation"].as_str().filter(|text| !text.is_empty()) {
        input["explanation"] = json!(explanation);
    }
    let item = items.entry(&id, || adapter::item(id.clone(), ItemKind::Tool));
    item.tool = Some(ToolCall { name: PLAN_TOOL.into(), input, status: if done { ToolStatus::Done } else { ToolStatus::Running }, ..ToolCall::default() });
    Some(id)
}

fn grow(items: &mut Transcript, params: &Value, kind: ItemKind) -> Vec<String> {
    let Some(id) = params["itemId"].as_str() else { return Vec::new() };
    let item = items.entry(id, || Item { streaming: true, ..adapter::item(id.to_owned(), kind) });
    item.text.push_str(params["delta"].as_str().unwrap_or_default());
    item.streaming = true;
    vec![id.to_owned()]
}

fn texts(parts: &Value, key: &str) -> String {
    parts.as_array().into_iter().flatten().filter_map(|p| p[key].as_str().or(p.as_str())).collect::<Vec<_>>().join("\n")
}

fn tool_status(status: &str, failed: bool) -> ToolStatus {
    match status {
        "inProgress" => ToolStatus::Running,
        "declined" => ToolStatus::Denied,
        "failed" => ToolStatus::Failed,
        _ if failed => ToolStatus::Failed,
        _ => ToolStatus::Done,
    }
}

/// Holds one of codex's thread items. `live` items come from events: a person's message is skipped there, because
/// `conversation.send` adds it the moment it goes out.
fn put(items: &mut Transcript, item: &Value, live: bool) -> Option<String> {
    let id = item["id"].as_str()?.to_owned();
    let done = item["completedAtMs"].is_number() || !item["status"].is_string() || item["status"] != "inProgress";
    let mut images = Vec::new();
    let (kind, text, tool) = match item["type"].as_str()? {
        "userMessage" if live => return None,
        "userMessage" => {
            images = user_images(items, &item["content"]);
            (ItemKind::User, texts(&item["content"], "text"), None)
        }
        "agentMessage" => (ItemKind::Assistant, item["text"].as_str().unwrap_or_default().to_owned(), None),
        "reasoning" => {
            let summary = texts(&item["summary"], "text");
            let text = if summary.trim().is_empty() { texts(&item["content"], "text") } else { summary };
            if text.trim().is_empty() && items.get(&id).is_none() {
                return None;
            }
            (ItemKind::Thinking, text, None)
        }
        "plan" => (ItemKind::Notice, item["text"].as_str().unwrap_or_default().to_owned(), None),
        "commandExecution" => {
            let actions = item["commandActions"].as_array().filter(|a| a.len() == 1);
            let command = actions.and_then(|a| a[0]["command"].as_str()).or(item["command"].as_str()).unwrap_or_default();
            let failed = item["exitCode"].as_i64().is_some_and(|code| code != 0);
            let call = ToolCall {
                name: "Shell".into(),
                input: json!({ "command": command, "cwd": item["cwd"] }),
                output: clip(item["aggregatedOutput"].as_str().unwrap_or_default(), MAX_OUTPUT),
                status: tool_status(item["status"].as_str().unwrap_or_default(), failed),
                request: None,
                kind: None,
                todos: Vec::new(),
                tokens: None,
                background: None,
                subagents: Vec::new(),
                nested_in: None,
                share_ask: None,
                host_only: false,
                reason: None,
                answered_by: None,
            };
            (ItemKind::Tool, String::new(), Some(call))
        }
        "fileChange" => {
            let changes = item["changes"].as_array().cloned().unwrap_or_default();
            let paths: Vec<&str> = changes.iter().filter_map(|c| c["path"].as_str()).collect();
            // Each file with its own diff, so a client draws them per file: `kind` is add, delete or update, and `diff`
            // is a unified diff for an update and the whole text for an add or a delete.
            let files: Vec<Value> = changes.iter().map(|c| json!({ "path": c["path"], "kind": c["kind"]["type"], "diff": clip(c["diff"].as_str().unwrap_or_default(), MAX_OUTPUT) })).collect();
            let call = ToolCall {
                name: "Edit".into(),
                input: json!({ "path": paths.join(", "), "changes": paths, "files": files }),
                output: String::new(),
                status: tool_status(item["status"].as_str().unwrap_or_default(), false),
                request: None,
                kind: None,
                todos: Vec::new(),
                tokens: None,
                background: None,
                subagents: Vec::new(),
                nested_in: None,
                share_ask: None,
                host_only: false,
                reason: None,
                answered_by: None,
            };
            (ItemKind::Tool, String::new(), Some(call))
        }
        "mcpToolCall" | "dynamicToolCall" => {
            let name = match item["server"].as_str() {
                Some(server) => format!("{server}.{}", item["tool"].as_str().unwrap_or_default()),
                None => item["tool"].as_str().unwrap_or_default().to_owned(),
            };
            let output = match (&item["error"], &item["result"]) {
                (Value::Object(error), _) => error.get("message").and_then(Value::as_str).unwrap_or_default().to_owned(),
                (_, Value::Null) => String::new(),
                (_, result) => serde_json::to_string_pretty(result).unwrap_or_default(),
            };
            let call = ToolCall {
                name,
                input: item["arguments"].clone(),
                output: clip(&output, MAX_OUTPUT),
                status: tool_status(item["status"].as_str().unwrap_or_default(), item["success"] == false),
                request: None,
                kind: None,
                todos: Vec::new(),
                tokens: None,
                background: None,
                subagents: Vec::new(),
                nested_in: None,
                share_ask: None,
                host_only: false,
                reason: None,
                answered_by: None,
            };
            (ItemKind::Tool, String::new(), Some(call))
        }
        "imageView" => {
            let path = item["path"].as_str().unwrap_or_default();
            images.extend((!path.is_empty()).then(|| items.images.file(path)));
            (ItemKind::Tool, String::new(), Some(ToolCall { name: "ViewImage".into(), input: json!({ "path": path }), status: ToolStatus::Done, ..ToolCall::default() }))
        }
        "webSearch" => (ItemKind::Tool, String::new(), Some(ToolCall { name: "WebSearch".into(), input: json!({ "query": item["query"] }), status: ToolStatus::Done, ..ToolCall::default() })),
        _ => return None,
    };
    let held = items.entry(&id, || adapter::item(id.clone(), kind));
    if !text.is_empty() || held.tool.is_none() {
        held.text = text;
    }
    held.streaming = !done && tool.is_none();
    if !images.is_empty() {
        held.images = images;
    }
    if let Some(mut call) = tool {
        // An approval can come before the item says it runs; the question stays until it is answered.
        if let Some(asking) = held.tool.as_ref().filter(|t| t.status == ToolStatus::Asking && call.status == ToolStatus::Running) {
            call.status = ToolStatus::Asking;
            call.request = asking.request.clone();
        }
        held.tool = Some(call);
    }
    Some(id)
}

/// `turn/start`'s input items: an image is a `localImage` item (codex reads the file), any other file a path in the
/// text. A message of images alone has no text item.
/// codex's app server lists skills (its slash commands are the TUI's own), each run as `$name` in the text plus a
/// `skill` input item naming its file. A disabled skill stays out.
fn skills_of(result: &Value) -> (Vec<CommandChoice>, HashMap<String, String>) {
    let mut commands = Vec::new();
    let mut paths = HashMap::new();
    for entry in result["data"].as_array().into_iter().flatten() {
        for skill in entry["skills"].as_array().into_iter().flatten().filter(|s| s["enabled"] != false) {
            let (Some(name), Some(path)) = (skill["name"].as_str(), skill["path"].as_str()) else { continue };
            if paths.insert(name.to_owned(), path.to_owned()).is_some() {
                continue;
            }
            let description = skill["shortDescription"].as_str().or(skill["description"].as_str()).unwrap_or_default();
            commands.push(CommandChoice { name: name.to_owned(), description: description.to_owned(), hint: None, kind: "skill".to_owned(), insert: format!("${name}") });
        }
    }
    (commands, paths)
}

/// A `skill` item for each listed skill the text names as a `$name` word, once each.
fn skill_items(text: &str, skills: &HashMap<String, String>) -> Vec<Value> {
    let mut seen = std::collections::HashSet::new();
    text.split_whitespace()
        .filter_map(|word| word.strip_prefix('$'))
        .map(|name| name.trim_end_matches(|c: char| matches!(c, '.' | ',' | ';' | ':' | '!' | '?' | ')')))
        .filter_map(|name| skills.get_key_value(name))
        .filter(|(name, _)| seen.insert(name.as_str()))
        .map(|(name, path)| json!({ "type": "skill", "name": name, "path": path }))
        .collect()
}

/// A message as `ModelNews::handed_back` names it: its input as JSON, since one of only images has no text. Without its skills, which codex
/// can list anew between two sends.
fn handed_text(input: &[Value]) -> String {
    Value::from(input.iter().filter(|part| part["type"] != "skill").cloned().collect::<Vec<Value>>()).to_string()
}

/// The message that `input_items` made `input` of. Its files are words of the text by now, and only one with a skill can call one.
fn sent_input(input: &Value) -> (String, Attachments) {
    let parts = |kind: &'static str| input.as_array().into_iter().flatten().filter(move |part| part["type"] == kind);
    let text = parts("text").filter_map(|part| part["text"].as_str()).collect();
    let images = parts("localImage").filter_map(|part| part["path"].as_str().map(str::to_owned)).collect();
    (text, Attachments { images, verbatim: parts("skill").next().is_none(), ..Attachments::default() })
}

fn input_items(text: &str, attachments: &Attachments) -> Vec<Value> {
    let words = attachments.files_in_text(text);
    let mut items: Vec<Value> = if words.trim().is_empty() { Vec::new() } else { vec![json!({ "type": "text", "text": words })] };
    items.extend(attachments.images.iter().map(|path| json!({ "type": "localImage", "path": path })));
    items
}

/// The images of a person's message: `localImage` names a file, `image` a data URL. A web URL is left out: the
/// daemon fetches nothing.
fn user_images(items: &mut Transcript, content: &Value) -> Vec<ImageRef> {
    let mut images = Vec::new();
    for part in content.as_array().into_iter().flatten() {
        match part["type"].as_str().unwrap_or_default() {
            "localImage" => images.extend(part["path"].as_str().map(|path| items.images.file(path))),
            "image" => {
                let Some((head, data)) = part["url"].as_str().and_then(|u| u.strip_prefix("data:")).and_then(|u| u.split_once(";base64,")) else { continue };
                images.push(items.images.inline(head, data, "Image".to_owned()));
            }
            _ => {}
        }
    }
    images
}

/// Holds a thread's turns as codex answers them to `thread/resume` and `thread/read`, all settled. Answers the ids it put.
pub(crate) fn history(items: &mut Transcript, thread: &Value) -> Vec<String> {
    let mut changed = Vec::new();
    for turn in thread["turns"].as_array().into_iter().flatten() {
        for item in turn["items"].as_array().into_iter().flatten() {
            changed.extend(put(items, item, false));
        }
    }
    for item in &mut items.items {
        settle(item);
    }
    changed
}

pub(crate) fn initialize_params() -> Value {
    json!({ "clientInfo": { "name": "ktrlr", "version": env!("CARGO_PKG_VERSION") } })
}

/// `thread/turns/list` params for the page after `cursor`: oldest first, every item of each turn.
pub(crate) fn turns_page(thread: &str, cursor: Option<&str>) -> Value {
    let mut params = json!({ "threadId": thread, "itemsView": "full", "sortDirection": "asc" });
    if let Some(cursor) = cursor {
        params["cursor"] = json!(cursor);
    }
    params
}

/// Holds one `thread/turns/list` page of turns, settled. Answers the ids it put and the cursor of the next page, if any.
pub(crate) fn page(items: &mut Transcript, result: &Value) -> (Vec<String>, Option<String>) {
    let changed = history(items, &json!({ "turns": result["data"] }));
    (changed, result["nextCursor"].as_str().filter(|c| !c.is_empty()).map(str::to_owned))
}

const GRANTS_ROOT: &str = "Only the host can let codex write to a new folder";
const ASKS_MORE: &str = "Only the host can allow this: codex asks for more than the command you see";

/// Whether only the host may allow an approval, and why. A guest reads the row, so everything the approval grants must be in it: the
/// fields below are the ones that grant nothing beyond the row (codex-cli 0.174's schema). Any other field, or one of these set to
/// more, such as a network rule, an execpolicy amendment or another folder, makes the approval the host's, also when a newer codex adds it.
fn approval_host_only(method: &str, params: &Value, shown: Option<&Value>, cwd: Option<&str>) -> Option<&'static str> {
    let Some(fields) = params.as_object() else { return Some(ASKS_MORE) };
    let unset = |value: &Value| value.is_null() || value.as_array().is_some_and(Vec::is_empty);
    let same_folder = |value: &Value| value.is_null() || value.as_str().zip(cwd).is_some_and(|(asked, ours)| asked.trim_end_matches('/') == ours.trim_end_matches('/'));
    if method == "item/fileChange/requestApproval" {
        if params["grantRoot"].as_str().is_some_and(|root| !root.is_empty()) {
            return Some(GRANTS_ROOT);
        }
        // The changes come with the item; a request for an item this fold never saw has nothing for the guest to read.
        let changes_shown = shown.is_some_and(|input| input.get("changes").is_some());
        let known = fields.iter().all(|(key, value)| matches!(key.as_str(), "itemId" | "threadId" | "turnId" | "startedAtMs" | "reason") || (key == "grantRoot" && unset(value)));
        return (!known || !changes_shown).then_some(ASKS_MORE);
    }
    let command_shown = match shown.and_then(|input| input.get("command")) {
        Some(row) => row == &params["command"],
        None => true,
    };
    let known = fields.iter().all(|(key, value)| match key.as_str() {
        "itemId" | "threadId" | "turnId" | "startedAtMs" | "command" | "commandActions" | "reason" => true,
        "cwd" => same_folder(value),
        "kind" => value.is_null() || value == "command",
        "approvalId" | "environmentId" | "networkApprovalContext" | "proposedExecpolicyAmendment" | "proposedNetworkPolicyAmendments" => unset(value),
        _ => false,
    });
    (!known || !command_shown || !params["command"].is_string()).then_some(ASKS_MORE)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_codex_thread_is_titled_by_what_the_person_typed_not_the_injected_context() {
        let lines = [
            json!({"type": "session_meta", "payload": {"id": "t-1", "cwd": "/w/app", "git": {"branch": "feat/y"}}}),
            json!({"type": "response_item", "payload": {"type": "message", "role": "user", "content": [{"type": "input_text", "text": "<environment_context>x</environment_context>"}]}}),
            json!({"type": "event_msg", "payload": {"type": "user_message", "message": "Add a retry\nto uploads"}}),
            json!({"type": "event_msg", "payload": {"type": "agent_message", "message": "ok"}}),
            json!({"type": "event_msg", "payload": {"type": "user_message", "message": "thanks"}}),
        ];
        let text: String = lines.iter().map(|l| format!("{l}\n")).collect();
        let row = past_summary(&text, true).unwrap();
        assert_eq!(row, Summary { id: "t-1".into(), title: "Add a retry".into(), turns: Some(2), branch: Some("feat/y".into()), folder: Some("/w/app".into()) });
        assert_eq!(past_summary(&format!("{}\n", lines[0]), true), None, "a thread with no turn has nothing to resume");
    }

    #[test]
    fn codex_lists_the_rollouts_that_ran_in_scope() {
        let home = tempfile::tempdir().unwrap();
        let day = home.path().join("sessions/2026/12/12");
        std::fs::create_dir_all(&day).unwrap();
        for (id, cwd) in [("a", "/d/repos/app-cow-ab12cd"), ("b", "/elsewhere"), ("c", "/work/app")] {
            std::fs::write(day.join(format!("rollout-2026-12-12T10-00-00-{id}.jsonl")), format!("{}\n", json!({"type": "session_meta", "payload": {"id": id, "cwd": cwd}}))).unwrap();
        }
        let scope = Scope { folders: vec!["/work/app".into()], checkouts: vec!["/d/repos/app-cow-zzzzzz".into()] };
        let mut found: Vec<String> = Store(home.path().to_owned()).candidates(&scope).iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect();
        found.sort();
        assert_eq!(found, ["rollout-2026-12-12T10-00-00-a.jsonl", "rollout-2026-12-12T10-00-00-c.jsonl"]);
    }

    #[test]
    fn mode_info_describes_each_mode_in_order() {
        let info = Adapter.mode_info();
        assert_eq!(info.iter().map(|m| m.value.as_str()).collect::<Vec<_>>(), MODES);
        let auto = info.iter().find(|m| m.value == "auto").unwrap();
        assert_eq!((auto.label.as_str(), auto.hint.as_str(), auto.cycles, auto.risky), ("Auto", "edits the workspace, asks for more", true, false));
    }

    #[test]
    fn a_profiles_resume_subcommand_never_reaches_ktrlrs() {
        let drop = |line: &str| driver().without_selectors(line);
        assert_eq!(drop("codex resume"), "codex");
        assert_eq!(drop("codex resume --last"), "codex");
        assert_eq!(drop("codex resume abc-123 --x"), "codex --x");
        assert_eq!(drop("codex -c model=\"o3\" -c 'a b=c' resume --last"), "codex -c model=\"o3\" -c 'a b=c'");
        assert_eq!(drop("codex -c resume=1 --x"), "codex -c resume=1 --x", "-c is codex's config override");
        assert_eq!(drop("codex -c"), "codex -c");
        assert_eq!(drop("codex -m resume"), "codex -m resume", "an option's value is not a subcommand");
        assert_eq!(drop("codex exec resume"), "codex exec resume", "only the top-level subcommand counts");
        assert_eq!(drop("codex -- resume"), "codex -- resume");
        assert_eq!(line("codex resume --last -c k=v"), "codex -c k=v app-server");
        assert_eq!(Adapter.terminal_line("codex resume --last", "t1"), "codex resume t1");
    }

    #[test]
    fn a_dollar_word_is_a_skill_call_unless_the_message_is_verbatim() {
        let mut fold = Fold::new(None, "/w", "codex");
        fold.skills.insert("deploy".into(), "/skills/deploy/SKILL.md".into());
        let typed = fold.user_input("run $deploy now", &Attachments::default());
        assert_eq!(typed.len(), 2, "the person's own message calls the skill: {typed:?}");
        let approved = fold.user_input("run $deploy now", &Attachments { verbatim: true, ..Attachments::default() });
        assert_eq!(approved, vec![json!({"type": "text", "text": "run $deploy now"})], "a message a guest proposed is only text");
    }

    #[test]
    fn an_image_is_a_local_image_input_and_another_file_a_path_in_the_text() {
        let attachments = Attachments { images: vec!["/a/my shot.png".into()], files: vec!["/a/n.md".into()], ..Attachments::default() };
        assert_eq!(
            input_items("look", &attachments),
            vec![json!({"type": "text", "text": "look\n\n/a/n.md"}), json!({"type": "localImage", "path": "/a/my shot.png"})],
            "a path with a space stays whole: it is a field, not text"
        );
        let alone = Attachments { images: vec!["/a/shot.png".into()], files: Vec::new(), ..Attachments::default() };
        assert_eq!(input_items("", &alone), vec![json!({"type": "localImage", "path": "/a/shot.png"})]);
        assert_eq!(input_items("hi", &Attachments::default()), vec![json!({"type": "text", "text": "hi"})]);
    }

    #[test]
    fn a_queued_message_keeps_its_attachments_until_the_thread_opens() {
        let mut fold = Fold::new(None, "/w", "codex");
        let mut items = Transcript::default();
        fold.start();
        fold.send("hi", &Attachments { images: vec!["/a/shot.png".into()], files: Vec::new(), ..Attachments::default() });
        run(&mut fold, &mut items, json!({"id": 1, "result": {}}));
        let (_, _, out) = run(&mut fold, &mut items, json!({"id": 2, "result": {"thread": {"id": "th-1", "turns": []}}}));
        assert_eq!(out[0]["params"]["input"][1], json!({"type": "localImage", "path": "/a/shot.png"}));
    }

    fn run(fold: &mut Fold, items: &mut Transcript, record: Value) -> (Vec<String>, Signal, Vec<Value>) {
        fold.apply(items, &record)
    }

    #[test]
    fn the_handshake_opens_the_thread_and_sends_queued_messages_once_codex_names_it() {
        let mut fold = Fold::new(None, "/w", "codex --ask-for-approval on-request --sandbox workspace-write");
        let mut items = Transcript::default();
        let start = fold.start();
        assert_eq!(start[0]["method"], "initialize");
        assert!(fold.send("hi", &Attachments::default()).is_empty(), "no thread yet: the message waits");
        let (_, _, out) = run(&mut fold, &mut items, json!({"id": 1, "result": {}}));
        assert_eq!(out[0]["method"], "initialized");
        assert_eq!(out[1]["method"], "thread/start");
        assert_eq!(out[1]["params"], json!({"cwd": "/w", "approvalPolicy": "on-request", "sandbox": "workspace-write"}));
        let (_, signal, out) = run(&mut fold, &mut items, json!({"id": 2, "result": {"thread": {"id": "th-1", "turns": []}}}));
        assert_eq!(signal, Signal::SessionId("th-1".into()));
        assert_eq!(out[0]["method"], "turn/start");
        assert_eq!(out[0]["params"]["input"][0]["text"], "hi");
        assert!(fold.send("again", &Attachments::default()).is_empty(), "the turn has no id yet: a second turn/start would fail");
        let (_, _, out) = run(&mut fold, &mut items, json!({"id": out[0]["id"], "result": {"turn": {"id": "tu-1"}}}));
        assert_eq!((out[0]["method"].as_str(), out[0]["params"]["expectedTurnId"].as_str(), out[0]["params"]["input"][0]["text"].as_str()), (Some("turn/steer"), Some("tu-1"), Some("again")));
        assert_eq!(fold.held_messages(), 0);
    }

    fn running_turn() -> (Fold, Transcript) {
        let mut fold = Fold::new(None, "/w", "codex");
        let mut items = Transcript::default();
        fold.start();
        run(&mut fold, &mut items, json!({"id": 1, "result": {}}));
        run(&mut fold, &mut items, json!({"id": 2, "result": {"thread": {"id": "th-1", "turns": []}}}));
        let start = fold.send("first", &Attachments::default());
        assert_eq!(start[0]["method"], "turn/start");
        run(&mut fold, &mut items, json!({"id": start[0]["id"], "result": {"turn": {"id": "tu-1"}}}));
        run(&mut fold, &mut items, json!({"method": "turn/started", "params": {"turn": {"id": "tu-1"}}}));
        (fold, items)
    }

    #[test]
    fn a_message_during_a_turn_steers_that_turn() {
        let (mut fold, _) = running_turn();
        assert_eq!(fold.steer(), Steer::Native);
        let out = fold.send("also check the docs", &Attachments::default());
        assert_eq!(out.len(), 1);
        assert_eq!(out[0]["method"], "turn/steer");
        assert_eq!(out[0]["params"], json!({"threadId": "th-1", "expectedTurnId": "tu-1", "input": [{"type": "text", "text": "also check the docs"}]}));
    }

    #[test]
    fn a_new_threads_id_is_news_only_once_a_turn_has_codex_write_it() {
        let open = |resume: Option<&str>| {
            let mut fold = Fold::new(resume.map(str::to_owned), "/w", "codex");
            let mut items = Transcript::default();
            fold.start();
            let (_, _, out) = run(&mut fold, &mut items, json!({"id": 1, "result": {}}));
            (fold, items, out[1]["id"].clone())
        };
        let (mut fold, mut items, asked) = open(None);
        let (_, signal, _) = run(&mut fold, &mut items, json!({"id": asked, "result": {"thread": {"id": "th-1", "turns": []}}}));
        assert_eq!((signal, fold.ready_on_record(), fold.news.conversation.take()), (Signal::None, true, None));
        fold.send("hi", &Attachments::default());
        assert_eq!(fold.news.conversation.take().as_deref(), Some("th-1"));

        // The row holds the thread codex no longer has, so its replacement is news before any message.
        let (mut fold, mut items, asked) = open(Some("th-0"));
        let refused = json!({"code": -32600, "message": "no such thread"});
        let (_, _, again) = run(&mut fold, &mut items, json!({"id": asked, "error": refused}));
        let (_, _, start) = run(&mut fold, &mut items, json!({"id": again[0]["id"], "error": refused}));
        let (_, signal, _) = run(&mut fold, &mut items, json!({"id": start[0]["id"], "result": {"thread": {"id": "th-2", "turns": []}}}));
        assert_eq!(signal, Signal::SessionId("th-2".into()));
    }

    #[test]
    fn a_steer_codex_refuses_starts_a_turn_with_the_message() {
        let (mut fold, mut items) = running_turn();
        let steer = fold.send("late", &Attachments::default());
        run(&mut fold, &mut items, json!({"method": "turn/completed", "params": {"turn": {"id": "tu-1", "status": "completed"}}}));
        let (_, signal, out) = run(&mut fold, &mut items, json!({"id": steer[0]["id"], "error": {"code": -32600, "message": "expected turn id does not match"}}));
        assert_eq!(signal, Signal::None, "the refusal is not the turn failing");
        assert_eq!((out[0]["method"].as_str(), out[0]["params"]["input"][0]["text"].as_str()), (Some("turn/start"), Some("late")));
        assert!(fold.send("after", &Attachments::default()).is_empty(), "the fallback turn has no id yet, so the message waits for it");
    }

    #[test]
    fn a_steer_refused_while_another_turn_runs_waits_for_that_turn_to_end() {
        let (mut fold, mut items) = running_turn();
        let steer = fold.send("late", &Attachments::default());
        run(&mut fold, &mut items, json!({"method": "turn/completed", "params": {"turn": {"id": "tu-1", "status": "completed"}}}));
        run(&mut fold, &mut items, json!({"method": "turn/started", "params": {"turn": {"id": "tu-2"}}}));
        let (_, signal, out) = run(&mut fold, &mut items, json!({"id": steer[0]["id"], "error": {"code": -32600, "message": "expected turn id does not match"}}));
        assert_eq!((signal, out.is_empty(), fold.held_messages()), (Signal::None, true, 0), "a turn/start now would fail: the message waits, and the daemon counts it as sent");
        let (_, signal, out) = run(&mut fold, &mut items, json!({"method": "turn/completed", "params": {"turn": {"id": "tu-2", "status": "completed"}}}));
        assert_eq!(signal, Signal::TurnDone { error: None });
        assert_eq!((out[0]["method"].as_str(), out[0]["params"]["input"][0]["text"].as_str()), (Some("turn/start"), Some("late")));
    }

    #[test]
    fn a_turn_that_ends_before_its_own_reply_is_over_and_the_next_message_starts_one() {
        for stops in [false, true] {
            let (mut fold, mut items) = running_turn();
            run(&mut fold, &mut items, json!({"method": "turn/completed", "params": {"turn": {"id": "tu-1", "status": "completed"}}}));
            let start = fold.send("one", &Attachments::default());
            if stops {
                assert!(fold.interrupt().is_empty());
            }
            fold.send("two", &Attachments::default());
            run(&mut fold, &mut items, json!({"method": "turn/started", "params": {"turn": {"id": "tu-2"}}}));
            run(&mut fold, &mut items, json!({"method": "turn/completed", "params": {"turn": {"id": "tu-2", "status": "completed"}}}));
            let (_, _, out) = run(&mut fold, &mut items, json!({"id": start[0]["id"], "result": {"turn": {"id": "tu-2"}}}));
            assert_eq!((out.len(), out[0]["method"].as_str(), out[0]["params"]["input"][0]["text"].as_str()), (1, Some("turn/start"), Some("two")), "{stops}");
            let (_, _, out) = run(&mut fold, &mut items, json!({"id": out[0]["id"], "result": {"turn": {"id": "tu-3"}}}));
            assert!(out.is_empty(), "the stop was for the turn before: {out:?}");
        }
    }

    #[test]
    fn a_stop_for_a_turn_codex_refuses_does_not_stop_the_next_one() {
        let (mut fold, mut items) = running_turn();
        run(&mut fold, &mut items, json!({"method": "turn/completed", "params": {"turn": {"id": "tu-1", "status": "completed"}}}));
        let start = fold.send("one", &Attachments::default());
        assert!(fold.interrupt().is_empty());
        run(&mut fold, &mut items, json!({"id": start[0]["id"], "error": {"code": -32600, "message": "no"}}));
        let next = fold.send("two", &Attachments::default());
        let (_, _, out) = run(&mut fold, &mut items, json!({"id": next[0]["id"], "result": {"turn": {"id": "tu-2"}}}));
        assert!(out.is_empty(), "{out:?}");
    }

    #[test]
    fn a_steer_codex_refused_in_a_replay_is_left_unless_an_earlier_daemon_sent_it_again() {
        let with_all = Attachments { images: vec!["/w/a.png".into()], files: vec!["/w/notes.md".into()], ..Attachments::default() };
        for again in ["never", "before the refusal", "after it"] {
            let (mut fold, mut items) = running_turn();
            let steer = fold.send("late", &with_all).remove(0);
            fold.pending.clear();
            fold.catching_up = true;
            fold.replay_sent(&steer);
            let resent = json!({"id": 90, "method": "turn/start", "params": {"threadId": "th", "input": steer["params"]["input"]}});
            let resend = |fold: &mut Fold| {
                fold.replay_sent(&resent);
                fold.went_again(&resent);
            };
            if again == "before the refusal" {
                resend(&mut fold);
            }
            run(&mut fold, &mut items, json!({"id": steer["id"], "error": {"code": -32600, "message": "no active turn to steer"}}));
            let (_, _, out) = run(&mut fold, &mut items, json!({"method": "turn/completed", "params": {"turn": {"id": "tu-1", "status": "completed"}}}));
            assert!(out.is_empty() && fold.take_refused().is_empty(), "the rest of the replay decides: {out:?}");
            if again == "after it" {
                resend(&mut fold);
            }
            assert!(fold.caught_up().is_empty());
            let left: Vec<String> = fold.message_text(&steer).into_iter().filter(|_| again == "never").collect();
            assert_eq!(fold.take_refused(), left, "{again}");
        }
    }

    /// The first "go" waits in the fold. The person's second "go" is not that one going out again.
    #[test]
    fn a_text_sent_twice_keeps_the_steer_codex_refused_in_a_replay() {
        for second in ["a steer of the next turn", "a turn of its own"] {
            let done = json!({"method": "turn/completed", "params": {"turn": {"id": "tu-1", "status": "completed"}}});
            let next = json!({"method": "turn/started", "params": {"turn": {"id": "tu-2"}}});
            let (mut live, mut items) = running_turn();
            let first = live.send("go", &Attachments::default()).remove(0);
            let refusal = json!({"id": first["id"], "error": {"code": -32600, "message": "expected turn id does not match"}});
            run(&mut live, &mut items, done.clone());
            let (again, records) = if second == "a turn of its own" {
                let again = live.send("go", &Attachments::default()).remove(0);
                run(&mut live, &mut items, refusal.clone());
                (again, [None, Some(refusal)])
            } else {
                run(&mut live, &mut items, next.clone());
                run(&mut live, &mut items, refusal.clone());
                (live.send("go", &Attachments::default()).remove(0), [Some(next), Some(refusal)])
            };
            assert_eq!(live.refused.len(), 1, "{second}: the first still waits");

            let (mut fold, mut items) = running_turn();
            fold.catching_up = true;
            fold.replay_sent(&first);
            run(&mut fold, &mut items, done);
            match records {
                [Some(next), Some(refusal)] => {
                    run(&mut fold, &mut items, next);
                    run(&mut fold, &mut items, refusal);
                    fold.replay_sent(&again);
                }
                [_, Some(refusal)] => {
                    fold.replay_sent(&again);
                    run(&mut fold, &mut items, refusal);
                }
                _ => unreachable!(),
            }
            assert!(fold.caught_up().is_empty());
            assert_eq!(fold.take_refused().len(), 1, "{second}: codex never got the first one");
        }
    }

    #[test]
    fn a_refused_steer_that_an_earlier_daemon_steered_again_is_not_queued_too() {
        let (mut fold, mut items) = running_turn();
        let steer = fold.send("late", &Attachments::default()).remove(0);
        fold.pending.clear();
        fold.catching_up = true;
        fold.replay_sent(&steer);
        run(&mut fold, &mut items, json!({"id": steer["id"], "error": {"code": -32600, "message": "no active turn to steer"}}));
        let resent = json!({"id": 90, "method": "turn/steer", "params": steer["params"]});
        fold.replay_sent(&resent);
        fold.went_again(&resent);
        assert!(fold.caught_up().is_empty() && fold.take_refused().is_empty());
    }

    #[test]
    fn a_steer_codex_refuses_after_a_stop_comes_back_and_starts_no_turn() {
        let (mut fold, mut items) = running_turn();
        let steer = fold.send("late", &Attachments::default());
        fold.interrupt();
        run(&mut fold, &mut items, json!({"method": "turn/completed", "params": {"turn": {"id": "tu-1", "status": "interrupted"}}}));
        let (_, _, out) = run(&mut fold, &mut items, json!({"id": steer[0]["id"], "error": {"code": -32600, "message": "no active turn to steer"}}));
        assert!(out.is_empty(), "{out:?}");
        assert_eq!(Some(fold.take_news().handed_back), fold.message_text(&steer[0]).map(|text| vec![text]));
    }

    #[test]
    fn a_stop_ends_with_the_reply_to_its_turn_also_when_that_names_none() {
        let (mut fold, mut items) = running_turn();
        run(&mut fold, &mut items, json!({"method": "turn/completed", "params": {"turn": {"id": "tu-1", "status": "completed"}}}));
        let start = fold.send("one", &Attachments::default());
        assert!(fold.interrupt().is_empty());
        run(&mut fold, &mut items, json!({"id": start[0]["id"], "result": {}}));
        let next = fold.send("two", &Attachments::default());
        let (_, _, out) = run(&mut fold, &mut items, json!({"id": next[0]["id"], "result": {"turn": {"id": "tu-3"}}}));
        assert!(out.is_empty(), "the stop was for the turn before: {out:?}");
    }

    #[test]
    fn a_message_after_a_stop_starts_a_turn_when_codex_refuses_it_as_a_steer() {
        let (mut fold, mut items) = running_turn();
        run(&mut fold, &mut items, json!({"method": "turn/completed", "params": {"turn": {"id": "tu-1", "status": "completed"}}}));
        let start = fold.send("one", &Attachments::default());
        assert!(fold.interrupt().is_empty());
        run(&mut fold, &mut items, json!({"method": "turn/started", "params": {"turn": {"id": "tu-2"}}}));
        let after = fold.send("two", &Attachments::default());
        assert_eq!(after[0]["method"], "turn/steer");
        let (_, _, out) = run(&mut fold, &mut items, json!({"id": start[0]["id"], "result": {"turn": {"id": "tu-2"}}}));
        assert_eq!(out[0]["method"], "turn/interrupt");
        run(&mut fold, &mut items, json!({"method": "turn/completed", "params": {"turn": {"id": "tu-2", "status": "interrupted"}}}));
        let (_, _, out) = run(&mut fold, &mut items, json!({"id": after[0]["id"], "error": {"code": -32600, "message": "no active turn to steer"}}));
        assert_eq!((out.len(), out[0]["method"].as_str()), (1, Some("turn/start")), "{out:?}");
    }

    #[test]
    fn a_stop_before_codex_names_the_turn_interrupts_it_and_a_message_after_the_stop_starts_the_next_one() {
        let (mut fold, mut items) = running_turn();
        run(&mut fold, &mut items, json!({"method": "turn/completed", "params": {"turn": {"id": "tu-1", "status": "completed"}}}));
        let start = fold.send("one", &Attachments::default());
        fold.send("two", &Attachments::default());
        assert!(fold.drop_held() && fold.interrupt().is_empty());
        assert!(fold.send("three", &Attachments::default()).is_empty());
        let (_, _, out) = run(&mut fold, &mut items, json!({"id": start[0]["id"], "result": {"turn": {"id": "tu-2"}}}));
        assert_eq!((out.len(), out[0]["method"].as_str(), out[0]["params"]["turnId"].as_str()), (1, Some("turn/interrupt"), Some("tu-2")));
        let (_, _, out) = run(&mut fold, &mut items, json!({"method": "turn/completed", "params": {"turn": {"id": "tu-2", "status": "interrupted"}}}));
        assert_eq!((out.len(), out[0]["method"].as_str(), out[0]["params"]["input"][0]["text"].as_str()), (1, Some("turn/start"), Some("three")));
    }

    #[test]
    fn a_file_change_keeps_each_files_diff_and_kind() {
        let mut fold = Fold::new(None, "/w", "codex");
        let mut items = Transcript::default();
        let changes = json!([
            {"path": "src/a.rs", "kind": {"type": "update", "move_path": null}, "diff": "@@ -1 +1 @@\n-a\n+b\n"},
            {"path": "new.txt", "kind": {"type": "add"}, "diff": "hello\n"},
        ]);
        run(&mut fold, &mut items, json!({"method": "item/completed", "params": {"item": {"type": "fileChange", "id": "f", "changes": changes, "status": "completed"}}}));
        let input = &items.get("f").unwrap().tool.as_ref().unwrap().input;
        assert_eq!(input["path"], "src/a.rs, new.txt");
        assert_eq!(input["files"], json!([{"path": "src/a.rs", "kind": "update", "diff": "@@ -1 +1 @@\n-a\n+b\n"}, {"path": "new.txt", "kind": "add", "diff": "hello\n"}]));
    }

    #[test]
    fn a_preset_comes_from_the_flags_and_replaces_them() {
        assert_eq!(command_mode("codex --yolo").as_deref(), Some("full-access"));
        assert_eq!(command_mode("codex -a on-request -s read-only").as_deref(), Some("read-only"));
        assert_eq!(command_mode("codex -a untrusted -s read-only"), None);
        assert_eq!(command_mode("codex"), None);
        assert_eq!(with_mode("codex -c x=1 --full-auto", Some("read-only")), "codex -c x=1 --ask-for-approval on-request --sandbox read-only");
        assert_eq!(with_mode("codex -a never --sandbox=danger-full-access", Some("auto")), "codex --ask-for-approval on-request --sandbox workspace-write");
        assert_eq!(thread_settings(&with_mode("codex --yolo", Some("auto"))), json!({"approvalPolicy": "on-request", "sandbox": "workspace-write"}));
        assert_eq!(with_mode("codex --yolo", None), "codex --yolo");
    }

    #[test]
    fn a_model_and_effort_come_from_the_flags_and_replace_them() {
        assert_eq!(command_choice("codex -m gpt-6 -c model_reasoning_effort=high"), (Some("gpt-6".to_owned()), Some("high".to_owned())));
        assert_eq!(command_choice("codex --model=gpt-6 -c 'model_reasoning_effort=\"low\"'"), (Some("gpt-6".to_owned()), Some("low".to_owned())));
        assert_eq!(command_choice("codex -c x=1"), (None, None));
        assert_eq!(with_choice("codex -c x=1 -m old -c model_reasoning_effort=low", Some("gpt-6"), Some("high")), "codex -c x=1 --model gpt-6 -c model_reasoning_effort=high");
        assert_eq!(with_choice("codex -m old", None, None), "codex -m old");
    }

    #[test]
    fn a_threads_model_and_effort_are_its_last_turns() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("sessions/2026/12/07");
        std::fs::create_dir_all(&dir).unwrap();
        let turn = |model: &str, effort: Option<&str>| json!({"type": "turn_context", "payload": {"model": model, "effort": effort}}).to_string();
        std::fs::write(dir.join("rollout-2026-12-07T10-00-00-th-1.jsonl"), [turn("gpt-5", None), turn("gpt-6", Some("high"))].join("\n")).unwrap();
        let store = Store(home.path().to_owned());
        let choice = |id: &str| {
            let h = store.history("/work", id);
            (h.model, h.effort)
        };
        assert_eq!(choice("th-1"), (Some("gpt-6".to_owned()), Some("high".to_owned())));
        assert_eq!(choice("th-2"), (None, None));
    }

    #[test]
    fn the_model_list_fills_the_choices_and_turns_carry_the_chosen_model() {
        let mut fold = Fold::new(None, "/w", "codex");
        let mut items = Transcript::default();
        fold.start();
        let (_, _, out) = run(&mut fold, &mut items, json!({"id": 1, "result": {}}));
        assert_eq!(out[2]["method"], "model/list");
        let listed = json!({"data": [
            {"model": "gpt-6", "displayName": "GPT-6", "hidden": false, "supportedReasoningEfforts": [{"reasoningEffort": "low"}, {"reasoningEffort": "high"}]},
            {"model": "old", "displayName": "Old", "hidden": true, "supportedReasoningEfforts": []}
        ]});
        run(&mut fold, &mut items, json!({"id": 0, "result": listed}));
        let list = fold.news.models.take().unwrap();
        assert_eq!((list.len(), list[0].value.as_str(), list[0].efforts.clone()), (1, "gpt-6", vec!["low".to_owned(), "high".to_owned()]));
        run(&mut fold, &mut items, json!({"id": out[1]["id"], "result": {"thread": {"id": "th-1", "turns": []}, "model": "gpt-6", "reasoningEffort": "low"}}));
        assert_eq!((fold.news.model.as_deref(), fold.news.effort.as_deref()), (Some("gpt-6"), Some("low")));
        let one = fold.send("one", &Attachments::default());
        assert!(one[0]["params"].get("model").is_none());
        run(&mut fold, &mut items, json!({"id": one[0]["id"], "result": {"turn": {"id": "tu-1"}}}));
        run(&mut fold, &mut items, json!({"method": "turn/completed", "params": {"turn": {"id": "tu-1", "status": "completed"}}}));
        fold.choose(Some("gpt-6"), Some("high"));
        let two = fold.send("two", &Attachments::default());
        assert_eq!((two[0]["params"]["model"].clone(), two[0]["params"]["effort"].clone()), (json!("gpt-6"), json!("high")));
    }

    #[test]
    fn the_threads_reply_keeps_the_approval_and_sandbox_codex_reports() {
        let mut fold = Fold::new(None, "/w", "codex --ask-for-approval on-request --sandbox read-only");
        let mut items = Transcript::default();
        let out = fold.start();
        let (_, _, out) = run(&mut fold, &mut items, json!({"id": out[0]["id"], "result": {}}));
        let reply = json!({
            "thread": {"id": "th-1", "turns": []},
            "approvalPolicy": "on-request",
            "approvalsReviewer": "user",
            "sandbox": {"type": "readOnly", "networkAccess": false}
        });
        run(&mut fold, &mut items, json!({"id": out[1]["id"], "result": reply}));
        let approval = fold.news.approval.take().expect("the reply names the settings");
        assert_eq!((approval.mode(), approval.is_locked_to_the_host()), ("read-only", true));
    }

    #[test]
    fn skills_list_fills_the_commands_and_a_turn_naming_one_sends_its_skill_item() {
        let mut fold = Fold::new(None, "/w", "codex");
        let mut items = Transcript::default();
        fold.start();
        let (_, _, out) = run(&mut fold, &mut items, json!({"id": 1, "result": {}}));
        assert_eq!(out[3]["method"], "skills/list");
        let listed = json!({"data": [{"cwd": "/w", "errors": [], "skills": [
            {"name": "review", "description": "Review the diff in depth", "shortDescription": "Review the diff", "path": "/s/review/SKILL.md", "enabled": true},
            {"name": "off", "description": "x", "path": "/s/off/SKILL.md", "enabled": false}
        ]}]});
        run(&mut fold, &mut items, json!({"id": out[3]["id"], "result": listed}));
        let commands = fold.news.commands.take().unwrap();
        assert_eq!(commands.len(), 1);
        assert_eq!((commands[0].insert.as_str(), commands[0].kind.as_str(), commands[0].description.as_str()), ("$review", "skill", "Review the diff"));
        run(&mut fold, &mut items, json!({"id": out[1]["id"], "result": {"thread": {"id": "th-1", "turns": []}}}));
        let input = fold.send("run $review, then $review again and $nope", &Attachments::default())[0]["params"]["input"].clone();
        assert_eq!(input.as_array().unwrap().len(), 2, "{input}");
        assert_eq!(input[1], json!({"type": "skill", "name": "review", "path": "/s/review/SKILL.md"}));
    }

    #[test]
    fn a_replayed_skills_request_leaves_the_ids_of_the_next_requests_alone() {
        // Daemons up to v0.1.339 asked with the first of these.
        for asked in [u64::MAX, SKILLS_REQUEST] {
            let mut fold = Fold::new(None, "/w", "codex");
            fold.next = 7;
            fold.replay_sent(&json!({"id": asked, "method": "skills/list", "params": {}}));
            assert_eq!(fold.request("turn/start", json!({}), Pending::Turn)["id"], 7, "after {asked}");
        }
    }

    #[test]
    fn a_threads_preset_is_its_last_turns() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("sessions/2026/12/07");
        std::fs::create_dir_all(&dir).unwrap();
        let turn = |approval: &str, sandbox: &str| json!({"type": "turn_context", "payload": {"approval_policy": approval, "sandbox_policy": {"type": sandbox}}}).to_string();
        std::fs::write(dir.join("rollout-2026-12-07T10-00-00-th-1.jsonl"), [turn("never", "danger-full-access"), turn("on-request", "read-only")].join("\n")).unwrap();
        assert_eq!(Store(home.path().to_owned()).history("/work", "th-1").mode.as_deref(), Some("read-only"));
        assert_eq!(Store(home.path().to_owned()).history("/work", "th-2").mode, None);
    }

    #[test]
    fn a_resumed_thread_loads_its_history_and_a_lost_one_starts_again() {
        let mut fold = Fold::new(Some("th-0".into()), "/w", "codex");
        let mut items = Transcript::default();
        fold.start();
        let (_, _, out) = run(&mut fold, &mut items, json!({"id": 1, "result": {}}));
        assert_eq!((out[1]["method"].as_str(), out[1]["params"]["threadId"].as_str(), out[1]["params"]["excludeTurns"].as_bool()), (Some("thread/resume"), Some("th-0"), Some(true)));
        let (_, _, out) = run(&mut fold, &mut items, json!({"id": 2, "error": {"code": -1, "message": "no rollout"}}));
        assert_eq!((out[0]["method"].as_str(), out[0]["params"].get("excludeTurns")), (Some("thread/resume"), None), "an old codex may refuse excludeTurns: ask the old way first");
        let (_, _, out) = run(&mut fold, &mut items, json!({"id": out[0]["id"], "error": {"code": -1, "message": "no rollout"}}));
        assert_eq!(out[0]["method"], "thread/start", "a thread codex lost starts a new one");
        let turns = json!([{"id": "tu", "items": [
            {"type": "userMessage", "id": "u1", "content": [{"type": "text", "text": "list files"}]},
            {"type": "agentMessage", "id": "m1", "text": "Listing.", "completedAtMs": 1},
            {"type": "commandExecution", "id": "x1", "command": "/bin/zsh -lc ls", "commandActions": [{"type": "listFiles", "command": "ls"}], "aggregatedOutput": "a\nb\n", "exitCode": 0, "status": "completed"},
            {"type": "commandExecution", "id": "x2", "command": "rm -rf b", "commandActions": [], "status": "declined"},
        ]}]);
        let (changed, _, _) = run(&mut fold, &mut items, json!({"id": out[0]["id"], "result": {"thread": {"id": "th-2", "turns": turns}}}));
        assert_eq!(changed, ["u1", "m1", "x1", "x2"]);
        assert_eq!(items.items[0].kind, ItemKind::User);
        let shell = items.items[2].tool.as_ref().unwrap();
        assert_eq!((shell.input["command"].as_str(), shell.output.as_str(), shell.status), (Some("ls"), "a\nb\n", ToolStatus::Done));
        assert_eq!(items.items[3].tool.as_ref().unwrap().status, ToolStatus::Denied);
    }

    fn turn(id: &str, text: &str) -> Value {
        json!({"id": id, "items": [{"type": "agentMessage", "id": format!("m-{id}"), "text": text}]})
    }

    fn resumed(fold: &mut Fold, items: &mut Transcript) -> Vec<Value> {
        fold.start();
        run(fold, items, json!({"id": 1, "result": {}}));
        let (_, signal, out) = run(fold, items, json!({"id": 2, "result": {"thread": {"id": "th-0", "turns": []}}}));
        assert!(matches!(signal, Signal::SessionId(ref t) if t == "th-0"));
        out
    }

    #[test]
    fn a_resumed_thread_pages_its_history_and_holds_messages_until_it_is_in() {
        let mut fold = Fold::new(Some("th-0".into()), "/w", "codex");
        let mut items = Transcript::default();
        let out = resumed(&mut fold, &mut items);
        assert_eq!(out[0]["method"], "thread/turns/list");
        assert_eq!(out[0]["params"], json!({"threadId": "th-0", "itemsView": "full", "sortDirection": "asc"}));
        assert!(fold.send("next", &Attachments::default()).is_empty(), "a turn now would land among the history");
        let (changed, _, more) = run(&mut fold, &mut items, json!({"id": out[0]["id"], "result": {"data": [turn("t1", "first")], "nextCursor": "c2"}}));
        assert_eq!(changed, ["m-t1"]);
        assert_eq!((more[0]["method"].as_str(), more[0]["params"]["cursor"].as_str()), (Some("thread/turns/list"), Some("c2")));
        let (_, _, done) = run(&mut fold, &mut items, json!({"id": more[0]["id"], "result": {"data": [turn("t2", "second")], "nextCursor": null}}));
        assert_eq!(done.len(), 1);
        assert_eq!((done[0]["method"].as_str(), done[0]["params"]["input"][0]["text"].as_str()), (Some("turn/start"), Some("next")), "the held message goes once the history is in");
        let texts: Vec<&str> = items.items.iter().map(|i| i.text.as_str()).collect();
        assert_eq!(texts, ["first", "second"]);
        let turn = run(&mut fold, &mut items, json!({"id": done[0]["id"], "result": {"turn": {"id": "tu-9"}}})).2;
        assert!(turn.is_empty());
        assert_eq!(fold.send("again", &Attachments::default())[0]["method"], "turn/steer", "its turn runs now");
    }

    #[test]
    fn a_codex_without_paged_history_reads_the_whole_thread() {
        let mut fold = Fold::new(Some("th-0".into()), "/w", "codex");
        let mut items = Transcript::default();
        let out = resumed(&mut fold, &mut items);
        fold.send("next", &Attachments::default());
        let (_, _, read) = run(&mut fold, &mut items, json!({"id": out[0]["id"], "error": {"code": -32601, "message": "unknown method"}}));
        assert_eq!((read[0]["method"].as_str(), &read[0]["params"]), (Some("thread/read"), &json!({"threadId": "th-0", "includeTurns": true})));
        let (changed, _, done) = run(&mut fold, &mut items, json!({"id": read[0]["id"], "result": {"thread": {"id": "th-0", "turns": [turn("t1", "first")]}}}));
        assert_eq!(changed, ["m-t1"]);
        assert_eq!(done[0]["method"], "turn/start");

        let mut fold = Fold::new(Some("th-0".into()), "/w", "codex");
        let mut items = Transcript::default();
        fold.start();
        run(&mut fold, &mut items, json!({"id": 1, "result": {}}));
        let (changed, _, out) = run(&mut fold, &mut items, json!({"id": 2, "result": {"thread": {"id": "th-0", "turns": [turn("t1", "first")]}}}));
        assert_eq!((changed, out.len()), (vec!["m-t1".to_owned()], 0), "a codex that ignores excludeTurns answers the whole thread: no paging");
        assert_eq!(fold.send("next", &Attachments::default())[0]["method"], "turn/start");
    }

    /// `turn/plan/updated` as codex-cli 0.174.0's `generate-json-schema` defines it (TurnPlanUpdatedNotification). A live
    /// recording had none: that codex offers the model no `update_plan` tool, so these records follow the schema.
    fn plan_update(turn: &str, statuses: [&str; 3]) -> Value {
        let plan: Vec<Value> = ["Read the code", "Fix the bug", "Run the tests"].iter().zip(statuses).map(|(step, status)| json!({"step": step, "status": status})).collect();
        json!({"method": "turn/plan/updated", "params": {"threadId": "th", "turnId": turn, "explanation": "Small fix first.", "plan": plan}})
    }

    #[test]
    fn a_plan_update_is_one_checklist_per_turn_that_the_next_update_replaces() {
        use ktrlr_ops::agent::conversation::TodoStatus::{Completed, InProgress, Pending};
        let mut fold = Fold::new(None, "/w", "codex");
        let mut items = Transcript::default();
        let (changed, _, _) = run(&mut fold, &mut items, plan_update("tu", ["inProgress", "pending", "pending"]));
        assert_eq!(changed, ["plan-tu"]);
        run(&mut fold, &mut items, plan_update("tu", ["completed", "inProgress", "pending"]));
        assert_eq!(items.items.len(), 1, "one item per turn");
        let item = &mut items.items[0];
        adapter::set_tool_kind(&Adapter, item);
        let tool = item.tool.as_ref().unwrap();
        assert_eq!((tool.kind, tool.status, tool.input["explanation"].as_str()), (Some(ToolKind::Todo), ToolStatus::Running, Some("Small fix first.")));
        let steps: Vec<_> = tool.todos.iter().map(|step| (step.text.as_str(), step.status)).collect();
        assert_eq!(steps, [("Read the code", Completed), ("Fix the bug", InProgress), ("Run the tests", Pending)]);

        run(&mut fold, &mut items, plan_update("tu", ["completed", "completed", "completed"]));
        assert_eq!(items.items[0].tool.as_ref().unwrap().status, ToolStatus::Done);
        run(&mut fold, &mut items, plan_update("tu2", ["inProgress", "pending", "pending"]));
        assert_eq!(items.items.iter().map(|item| item.id.as_str()).collect::<Vec<_>>(), ["plan-tu", "plan-tu2"], "a new turn's plan is a new item");
    }

    #[test]
    fn a_live_turn_streams_asks_for_approval_and_ends() {
        let mut fold = Fold::new(None, "/w", "codex");
        let mut items = Transcript::default();
        fold.start();
        run(&mut fold, &mut items, json!({"id": 1, "result": {}}));
        run(&mut fold, &mut items, json!({"id": 2, "result": {"thread": {"id": "th", "turns": []}}}));
        fold.send("go", &Attachments::default());
        run(&mut fold, &mut items, json!({"id": 3, "result": {"turn": {"id": "tu"}}}));
        assert_eq!(fold.interrupt()[0]["params"], json!({"threadId": "th", "turnId": "tu"}));
        run(&mut fold, &mut items, json!({"method": "item/started", "params": {"item": {"type": "userMessage", "id": "u", "content": []}}}));
        assert!(items.items.is_empty(), "the person's live message is already held");
        run(&mut fold, &mut items, json!({"method": "item/agentMessage/delta", "params": {"itemId": "m", "delta": "Hel"}}));
        run(&mut fold, &mut items, json!({"method": "item/agentMessage/delta", "params": {"itemId": "m", "delta": "lo"}}));
        assert_eq!((items.items[0].text.as_str(), items.items[0].streaming), ("Hello", true));
        run(&mut fold, &mut items, json!({"method": "item/completed", "params": {"item": {"type": "agentMessage", "id": "m", "text": "Hello.", "completedAtMs": 2}}}));
        assert_eq!((items.items[0].text.as_str(), items.items[0].streaming), ("Hello.", false));
        run(&mut fold, &mut items, json!({"method": "item/started", "params": {"item": {"type": "commandExecution", "id": "x", "command": "touch a", "commandActions": [], "status": "inProgress"}}}));
        let (changed, signal, out) = run(&mut fold, &mut items, json!({"method": "item/commandExecution/requestApproval", "id": 0, "params": {"itemId": "x", "command": "touch a"}}));
        assert_eq!((changed, signal, out.len()), (vec!["x".to_owned()], Signal::Asking { request: "0".into(), tool: "x".into() }, 0));
        run(&mut fold, &mut items, json!({"method": "item/started", "params": {"item": {"type": "commandExecution", "id": "x", "command": "touch a", "commandActions": [], "status": "inProgress"}}}));
        assert_eq!(items.items[1].tool.as_ref().unwrap().status, ToolStatus::Asking, "a repeat of the item keeps the question");
        assert_eq!(answer(&json!(0), true), json!({"id": 0, "result": {"decision": "accept"}}));
        let (changed, signal, out) = run(
            &mut fold,
            &mut items,
            json!({"method": "item/tool/requestUserInput", "id": 7, "params": {"itemId": "q", "questions": [{"id": "db", "question": "Which database?", "options": [{"label": "Postgres"}]}]}}),
        );
        assert_eq!((changed, signal, out.len()), (vec!["q".to_owned()], Signal::Asking { request: "7".into(), tool: "q".into() }, 0));
        assert_eq!(items.get("q").unwrap().tool.as_ref().unwrap().input["questions"][0]["id"], "db");
        let answers = [("db".to_owned(), vec!["Postgres".to_owned()])].into();
        assert_eq!(answer_questions(&json!(7), Some(&answers)), json!({"id": 7, "result": {"answers": {"db": {"answers": ["Postgres"]}}}}));
        assert_eq!(answer_questions(&json!(7), None), json!({"id": 7, "result": {"answers": {}}}), "no answers declines");
        let (_, signal, _) = run(&mut fold, &mut items, json!({"method": "turn/completed", "params": {"turn": {"id": "tu", "status": "failed", "error": {"message": "quota"}}}}));
        assert_eq!(signal, Signal::TurnDone { error: Some("quota".into()) });
        let (_, _, out) = run(&mut fold, &mut items, json!({"method": "account/chatgptAuthTokens/refresh", "id": 7, "params": {}}));
        assert_eq!((out[0]["id"].as_u64(), out[0]["error"]["code"].as_i64()), (Some(7), Some(-32601)), "an unknown request is refused, not left hanging");
    }

    #[test]
    fn a_turn_starts_the_turn_whether_or_not_ktrlr_sent_it() {
        let mut fold = Fold::new(None, "/w", "codex");
        let mut items = Transcript::default();
        let (_, signal, _) = run(&mut fold, &mut items, json!({"method": "turn/started", "params": {"turn": {"id": "tu"}}}));
        assert_eq!(signal, Signal::TurnBegan, "a turn the replay finds in the log is in progress");
    }

    #[test]
    fn token_usage_names_the_context_of_the_last_call_and_the_window() {
        let mut fold = Fold::new(None, "/w", "codex");
        let mut items = Transcript::default();
        let breakdown = |total: u64| json!({"totalTokens": total, "inputTokens": total, "cachedInputTokens": 0, "outputTokens": 0, "reasoningOutputTokens": 0});
        let usage = json!({"threadId": "th", "turnId": "tu", "tokenUsage": {"total": breakdown(90000), "last": breakdown(41000), "modelContextWindow": 258400}});
        run(&mut fold, &mut items, json!({"method": "thread/tokenUsage/updated", "params": usage}));
        let news = fold.take_news();
        assert_eq!((news.context_used, news.context_window), (Some(41000), Some(258400)));
    }

    #[test]
    fn a_persons_images_and_an_image_view_are_refs() {
        let mut items = Transcript::default();
        put(
            &mut items,
            &json!({"type": "userMessage", "id": "u", "content": [{"type": "text", "text": "look"}, {"type": "image", "url": "data:image/png;base64,AAAA"}, {"type": "localImage", "path": "/nowhere/a.jpg"}, {"type": "image", "url": "https://example.com/b.png"}]}),
            false,
        );
        let images = &items.get("u").unwrap().images;
        assert_eq!(images.iter().map(|i| (i.media_type.as_str(), i.available)).collect::<Vec<_>>(), [("image/png", true), ("image/jpeg", true)], "a web URL is not fetched");
        put(&mut items, &json!({"type": "imageView", "id": "v", "path": "/nowhere/c.png"}), true);
        let view = items.get("v").unwrap();
        assert_eq!((view.tool.as_ref().unwrap().name.as_str(), view.images[0].name.as_str()), ("ViewImage", "c.png"));
    }

    #[test]
    fn permission_flags_become_thread_settings() {
        assert_eq!(thread_settings("codex"), json!({}));
        assert_eq!(thread_settings("codex --dangerously-bypass-approvals-and-sandbox"), json!({"approvalPolicy": "never", "sandbox": "danger-full-access"}));
        assert_eq!(thread_settings("codex -a untrusted --sandbox=read-only"), json!({"approvalPolicy": "untrusted", "sandbox": "read-only"}));
        assert_eq!(line("codex -c x=1 "), "codex -c x=1 app-server");
        assert_eq!(Adapter.terminal_line("codex -a never", "th"), "codex -a never resume th");
    }

    #[test]
    fn a_thread_is_found_by_its_rollout_and_folder() {
        let home = tempfile::tempdir().unwrap();
        let day = home.path().join("sessions/2026/12/07");
        std::fs::create_dir_all(&day).unwrap();
        std::fs::write(day.join("rollout-2026-12-07T00-00-00-th-1.jsonl"), "{\"type\":\"session_meta\",\"payload\":{\"id\":\"th-1\",\"cwd\":\"/work\"}}\n").unwrap();
        let store = Store(home.path().to_owned());
        assert!(store.has(Some("/work"), "th-1"));
        assert!(!store.has(Some("/work"), "th-2"));
        assert!(store.file("/work", "th-1").is_some_and(|f| f.ends_with("rollout-2026-12-07T00-00-00-th-1.jsonl")));
        assert_eq!(store.file("/work", "th-2"), None);
        let epoch = std::time::UNIX_EPOCH;
        assert_eq!(newest_thread(home.path(), "/work", epoch, &[]).as_deref(), Some("th-1"));
        assert_eq!(newest_thread(home.path(), "/elsewhere", epoch, &[]), None);
        let later = SystemTime::now() + std::time::Duration::from_secs(60);
        assert_eq!(newest_thread(home.path(), "/work", later, &[]), None, "a thread from before the session is not its own");
    }

    #[test]
    fn a_thread_another_agent_holds_is_left_out() {
        let home = tempfile::tempdir().unwrap();
        let day = home.path().join("sessions/2026/12/08");
        std::fs::create_dir_all(&day).unwrap();
        let older = day.join("rollout-2026-12-08T00-00-00-th-a.jsonl");
        std::fs::write(&older, "{\"type\":\"session_meta\",\"payload\":{\"id\":\"th-a\",\"cwd\":\"/work\"}}\n").unwrap();
        std::fs::File::options().write(true).open(&older).unwrap().set_modified(SystemTime::now() - std::time::Duration::from_secs(30)).unwrap();
        std::fs::write(day.join("rollout-2026-12-08T00-00-10-th-b.jsonl"), "{\"type\":\"session_meta\",\"payload\":{\"id\":\"th-b\",\"cwd\":\"/work\"}}\n").unwrap();
        let epoch = std::time::UNIX_EPOCH;
        assert_eq!(newest_thread(home.path(), "/work", epoch, &[]).as_deref(), Some("th-b"));
        assert_eq!(newest_thread(home.path(), "/work", epoch, &["th-b".to_owned()]).as_deref(), Some("th-a"), "the main agent holds th-b");
        assert_eq!(newest_thread(home.path(), "/work", epoch, &["th-a".to_owned(), "th-b".to_owned()]), None);
    }

    #[test]
    fn a_guest_allows_one_call_and_never_a_change_that_grants_a_folder() {
        use super::adapter::GuestAnswer;
        let mut fold = Fold::new(None, "/w", "codex");
        let mut items = Transcript::default();
        run(&mut fold, &mut items, json!({"method": "item/started", "params": {"item": {"type": "fileChange", "id": "f", "changes": [], "status": "inProgress"}}}));
        run(&mut fold, &mut items, json!({"method": "item/fileChange/requestApproval", "id": 4, "params": {"itemId": "f", "grantRoot": "/etc"}}));
        let tool = items.get("f").unwrap().tool.clone().unwrap();
        assert!(tool.host_only, "the guests' row says only the host answers it");
        let held = json!({"id": 4, "questions": false});
        let allow = GuestAnswer { allow: true, ..GuestAnswer::default() };
        assert!(fold.guest_answer("4", &held, &tool, &allow).is_err());
        assert_eq!(fold.guest_answer("4", &held, &tool, &GuestAnswer::default()), Ok(json!({"id": 4, "result": {"decision": "decline"}})));
        fold.closed("4");
        assert_eq!(fold.guest_answer("4", &held, &tool, &allow), Ok(json!({"id": 4, "result": {"decision": "accept"}})), "a later request with the same id is its own");

        run(&mut fold, &mut items, json!({"method": "item/started", "params": {"item": {"type": "commandExecution", "id": "x", "command": "ls", "commandActions": [], "status": "inProgress"}}}));
        run(&mut fold, &mut items, json!({"method": "item/commandExecution/requestApproval", "id": 5, "params": {"itemId": "x", "command": "ls"}}));
        let command = items.get("x").unwrap().tool.clone().unwrap();
        assert!(!command.host_only);
        assert_eq!(command.reason, None, "an approval without a reason");
        let with_answers = GuestAnswer { allow: true, answers: Some([("q".to_owned(), vec!["a".to_owned()])].into()), message: None };
        assert!(fold.guest_answer("5", &json!({"id": 5, "questions": false}), &command, &with_answers).is_err(), "an approval takes no answers");
        assert_eq!(fold.guest_answer("5", &json!({"id": 5, "questions": false}), &command, &allow).unwrap()["result"]["decision"], "accept", "never acceptForSession");
    }

    #[test]
    fn an_approvals_reason_stays_on_its_row_as_one_clipped_line() {
        let mut fold = Fold::new(None, "/w", "codex");
        let mut items = Transcript::default();
        run(
            &mut fold,
            &mut items,
            json!({"method": "item/started", "params": {"item": {"type": "commandExecution", "id": "x", "command": "cargo test", "commandActions": [], "status": "inProgress"}}}),
        );
        let reason = format!("Run the tests\nto check the fix\u{202E} {}", "x".repeat(2_000));
        run(&mut fold, &mut items, json!({"method": "item/commandExecution/requestApproval", "id": 5, "params": {"itemId": "x", "command": "cargo test", "reason": reason}}));
        let tool = items.get("x").unwrap().tool.clone().unwrap();
        let shown = tool.reason.expect("the reason is kept");
        assert!(shown.starts_with("Run the tests to check the fix x"), "{shown}");
        assert_eq!(shown.chars().count(), ::share::wire::MAX_ASK_REASON_CHARS);
        assert!(!tool.host_only, "a reason asks for nothing more than the row shows");
    }

    #[test]
    fn an_approval_that_asks_for_more_than_its_row_shows_is_the_hosts() {
        use super::adapter::GuestAnswer;
        let allow = GuestAnswer { allow: true, ..GuestAnswer::default() };
        let asked = |extra: Value| {
            let mut fold = Fold::new(None, "/w", "codex");
            let mut items = Transcript::default();
            run(&mut fold, &mut items, json!({"method": "item/started", "params": {"item": {"type": "commandExecution", "id": "x", "command": "ls", "commandActions": [], "status": "inProgress"}}}));
            let mut params =
                json!({"itemId": "x", "threadId": "t", "turnId": "u", "startedAtMs": 1, "command": "ls", "cwd": "/w", "reason": "list", "kind": "command", "approvalId": null, "commandActions": []});
            params.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            run(&mut fold, &mut items, json!({"method": "item/commandExecution/requestApproval", "id": 5, "params": params}));
            let tool = items.get("x").unwrap().tool.clone().unwrap();
            let refused = fold.guest_answer("5", &json!({"id": 5, "questions": false}), &tool, &allow).is_err();
            assert_eq!(tool.host_only, refused, "{extra}: the row and the answer agree");
            tool.host_only
        };
        assert!(!asked(json!({})), "a plain command in the session's folder is the guest's to allow");
        for more in [
            json!({"networkApprovalContext": {"host": "example.com", "protocol": "https"}}),
            json!({"proposedExecpolicyAmendment": ["ls"]}),
            json!({"proposedNetworkPolicyAmendments": [{"host": "example.com", "action": "allow"}]}),
            json!({"cwd": "/etc"}),
            json!({"command": "rm -rf /"}),
            json!({"kind": "writeStdin"}),
            json!({"approvalId": "sub-1"}),
            json!({"environmentId": "remote"}),
            json!({"additionalPermissions": {"network": true}}),
        ] {
            assert!(asked(more.clone()), "{more} is more than the row shows");
        }

        let mut fold = Fold::new(None, "/w", "codex");
        let mut items = Transcript::default();
        run(&mut fold, &mut items, json!({"method": "item/fileChange/requestApproval", "id": 6, "params": {"itemId": "unseen", "threadId": "t", "turnId": "u", "startedAtMs": 1}}));
        assert!(items.get("unseen").unwrap().tool.as_ref().unwrap().host_only, "a change the row never listed");
    }
}
