use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use rquickjs::function::{Opt, Rest};
use rquickjs::{CatchResultExt, Context, Ctx, Exception, Function, Object, Runtime, Value};
use serde_json::Value as Json;

use crate::{MAX_KV_KEY_BYTES, MAX_KV_VALUE_BYTES, MEMORY_LIMIT_BYTES, route};

const MAX_LOG_LINES: usize = 200;
const MAX_LOG_CHARS: usize = 2000;
const MAX_KEYS: usize = 1000;
const MAX_TTL_SECONDS: f64 = 100.0 * 365.0 * 86_400.0;

/// One script node: the body of `function (msg, node, state, kv) { ... }`.
#[derive(Debug, Clone)]
pub struct ScriptSpec {
    pub node: String,
    pub code: String,
    pub outputs: usize,
    pub timeout: Duration,
}

/// Where `kv` reads from. The runtime stages writes itself and hands them back in `CallOutput::writes`, so a backend only reads.
pub trait KvBackend {
    /// The JSON text stored under `key` for `node`, if it is set and has not expired.
    fn get(&mut self, node: &str, key: &str) -> Option<String>;
    /// The keys of `node` that start with `prefix`, sorted, not expired.
    fn keys(&mut self, node: &str, prefix: &str) -> Vec<String>;
}

/// The backend as a script's `kv` holds it: shared with the closures the script calls, so it owns what it reads from.
pub type Kv = Rc<RefCell<dyn KvBackend>>;

/// What a preview reads `kv` through: the real store underneath, and the writes of the calls so far on top, in memory. Nothing
/// reaches the store.
pub struct OverlayKv {
    base: Kv,
    writes: BTreeMap<(String, String), Option<String>>,
}

impl OverlayKv {
    /// The overlay itself, to apply writes to, and the same overlay as the `Kv` a call reads.
    pub fn over(base: Kv) -> (Rc<RefCell<OverlayKv>>, Kv) {
        let overlay = Rc::new(RefCell::new(OverlayKv { base, writes: BTreeMap::new() }));
        let kv: Kv = overlay.clone();
        (overlay, kv)
    }

    pub fn apply(&mut self, writes: &[KvWrite]) {
        for write in writes {
            self.writes.insert((write.node.clone(), write.key.clone()), write.value.clone());
        }
    }
}

impl KvBackend for OverlayKv {
    fn get(&mut self, node: &str, key: &str) -> Option<String> {
        match self.writes.get(&(node.to_owned(), key.to_owned())) {
            Some(value) => value.clone(),
            None => self.base.borrow_mut().get(node, key),
        }
    }

    fn keys(&mut self, node: &str, prefix: &str) -> Vec<String> {
        let mut keys: std::collections::BTreeSet<String> = self.base.borrow_mut().keys(node, prefix).into_iter().collect();
        for ((n, key), value) in &self.writes {
            if n == node && key.starts_with(prefix) {
                if value.is_some() {
                    keys.insert(key.clone());
                } else {
                    keys.remove(key);
                }
            }
        }
        keys.into_iter().collect()
    }
}

/// A `kv.set` (value `Some`) or `kv.delete` (value `None`) that the call staged. The caller commits these only when `error` is `None`.
#[derive(Debug, Clone, PartialEq)]
pub struct KvWrite {
    pub node: String,
    pub key: String,
    pub value: Option<String>,
    pub ttl: Option<Duration>,
}

#[derive(Debug, Default, Clone, PartialEq)]
pub struct CallOutput {
    /// One list of messages per output port. Empty when the call failed.
    pub ports: Vec<Vec<Json>>,
    pub logs: Vec<String>,
    pub writes: Vec<KvWrite>,
    pub error: Option<String>,
}

/// The compiled script nodes of one workflow and the JavaScript state they keep between calls. Drop it and make a new one to reset `state`.
/// It is bound to the thread that made it.
pub struct ScriptRuntime {
    _runtime: Runtime,
    context: Context,
    specs: BTreeMap<String, ScriptSpec>,
    workflow: String,
    clock: Instant,
    deadline_nanos: Arc<AtomicU64>,
    timed_out: Arc<AtomicBool>,
}

const NO_DEADLINE: u64 = u64::MAX;

impl ScriptRuntime {
    /// Compiles every script. The error names the first node whose code does not parse.
    pub fn new(workflow: &str, specs: Vec<ScriptSpec>) -> Result<Self, String> {
        let runtime = Runtime::new().map_err(|e| e.to_string())?;
        runtime.set_memory_limit(MEMORY_LIMIT_BYTES);
        let clock = Instant::now();
        let deadline_nanos = Arc::new(AtomicU64::new(NO_DEADLINE));
        let timed_out = Arc::new(AtomicBool::new(false));
        {
            let (deadline, flag) = (deadline_nanos.clone(), timed_out.clone());
            runtime.set_interrupt_handler(Some(Box::new(move || {
                let limit = deadline.load(Ordering::Relaxed);
                let late = limit != NO_DEADLINE && clock.elapsed().as_nanos() as u64 >= limit;
                if late {
                    flag.store(true, Ordering::Relaxed);
                }
                late
            })));
        }
        let context = Context::full(&runtime).map_err(|e| e.to_string())?;
        context
            .with(|ctx| -> Result<(), String> {
                let nodes = Object::new(ctx.clone()).map_err(|e| e.to_string())?;
                for spec in &specs {
                    let source = format!("(function (msg, node, state, kv) {{\n{}\n}})", spec.code);
                    let function: Function = ctx.eval(source).catch(&ctx).map_err(|e| format!("node {:?}: {}", spec.node, describe(&e.to_string())))?;
                    let entry = Object::new(ctx.clone()).map_err(|e| e.to_string())?;
                    entry.set("fn", function).map_err(|e| e.to_string())?;
                    entry.set("state", Object::new(ctx.clone()).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
                    nodes.set(spec.node.as_str(), entry).map_err(|e| e.to_string())?;
                }
                ctx.globals().set("__nodes", nodes).map_err(|e| e.to_string())?;
                Ok(())
            })?;
        Ok(Self { _runtime: runtime, context, specs: specs.into_iter().map(|spec| (spec.node.clone(), spec)).collect(), workflow: workflow.to_owned(), clock, deadline_nanos, timed_out })
    }

    pub fn outputs(&self, node: &str) -> Option<usize> {
        self.specs.get(node).map(|spec| spec.outputs)
    }

    /// Runs `node` on `msg`. Nothing the script does outside the returned `CallOutput` outlives the call, except what it puts in `state`.
    pub fn call(&self, node: &str, msg: &Json, kv: &Kv) -> CallOutput {
        let Some(spec) = self.specs.get(node) else {
            return CallOutput { error: Some(format!("no script node {node:?}")), ..CallOutput::default() };
        };
        let logs = Rc::new(RefCell::new(Vec::<String>::new()));
        let staged = Rc::new(RefCell::new(Staged::default()));
        self.timed_out.store(false, Ordering::Relaxed);
        let limit = (self.clock.elapsed() + spec.timeout).as_nanos() as u64;
        self.deadline_nanos.store(limit, Ordering::Relaxed);
        let outcome = self.context.with(|ctx| self.invoke(&ctx, spec, msg, &kv, &staged, &logs));
        self.deadline_nanos.store(NO_DEADLINE, Ordering::Relaxed);
        let timed_out = self.timed_out.load(Ordering::Relaxed);
        let logs = logs.borrow().clone();
        match outcome {
            Ok(returned) => match route(returned, spec.outputs) {
                Ok(ports) => CallOutput { ports, logs, writes: staged.take().into_writes(node), error: None },
                Err(error) => CallOutput { logs, error: Some(error), ..CallOutput::default() },
            },
            Err(_) if timed_out => CallOutput { logs, error: Some(format!("timed out after {} ms", spec.timeout.as_millis())), ..CallOutput::default() },
            Err(error) => CallOutput { logs, error: Some(describe(&error)), ..CallOutput::default() },
        }
    }

    fn invoke<'js>(&self, ctx: &Ctx<'js>, spec: &ScriptSpec, msg: &Json, kv: &Kv, staged: &Rc<RefCell<Staged>>, logs: &Rc<RefCell<Vec<String>>>) -> Result<Json, String> {
        let run = || -> rquickjs::Result<Json> {
            let globals = ctx.globals();
            let nodes: Object = globals.get("__nodes")?;
            let entry: Object = nodes.get(spec.node.as_str())?;
            let function: Function = entry.get("fn")?;
            let state: Value = entry.get("state")?;
            let message = ctx.json_parse(msg.to_string())?;
            let node_info = Object::new(ctx.clone())?;
            node_info.set("id", spec.node.as_str())?;
            node_info.set("workflow", self.workflow.as_str())?;

            let console = console_object(ctx, logs)?;
            globals.set("console", console)?;
            let kv_object = kv_object(ctx, spec.node.clone(), kv, staged)?;

            let returned: Value = function.call((message, node_info, state, kv_object))?;
            if returned.is_undefined() || returned.is_null() {
                return Ok(Json::Null);
            }
            let Some(text) = ctx.json_stringify(returned)? else { return Ok(Json::Null) };
            let text = text.to_string()?;
            serde_json::from_str(&text).map_err(|e| Exception::throw_type(ctx, &format!("the result is not JSON: {e}")))
        };
        run().catch(ctx).map_err(|e| e.to_string())
    }
}

/// `kv` writes of one call, in order, with the last write to a key winning.
#[derive(Default)]
struct Staged {
    entries: BTreeMap<String, (Option<String>, Option<Duration>)>,
}

impl Staged {
    fn into_writes(self, node: &str) -> Vec<KvWrite> {
        self.entries.into_iter().map(|(key, (value, ttl))| KvWrite { node: node.to_owned(), key, value, ttl }).collect()
    }
}

fn console_object<'js>(ctx: &Ctx<'js>, logs: &Rc<RefCell<Vec<String>>>) -> rquickjs::Result<Object<'js>> {
    let console = Object::new(ctx.clone())?;
    for level in ["log", "info", "warn", "error", "debug"] {
        let logs = logs.clone();
        let prefix = if matches!(level, "warn" | "error") { format!("{level}: ") } else { String::new() };
        console.set(
            level,
            Function::new(ctx.clone(), move |ctx: Ctx<'js>, args: Rest<Value<'js>>| -> rquickjs::Result<()> {
                let mut logs = logs.borrow_mut();
                if logs.len() >= MAX_LOG_LINES {
                    return Ok(());
                }
                let parts: Vec<String> = args.0.into_iter().map(|value| display(&ctx, value)).collect();
                let mut line = format!("{prefix}{}", parts.join(" "));
                if line.len() > MAX_LOG_CHARS {
                    let mut cut = MAX_LOG_CHARS;
                    while !line.is_char_boundary(cut) {
                        cut -= 1;
                    }
                    line.truncate(cut);
                    line.push_str("...");
                }
                logs.push(line);
                Ok(())
            }),
        )?;
    }
    Ok(console)
}

fn display<'js>(ctx: &Ctx<'js>, value: Value<'js>) -> String {
    if let Some(text) = value.as_string().and_then(|text| text.to_string().ok()) {
        return text;
    }
    if value.is_undefined() {
        return "undefined".into();
    }
    match ctx.json_stringify(value) {
        Ok(Some(text)) => text.to_string().unwrap_or_default(),
        _ => "[unprintable]".into(),
    }
}

fn kv_object<'js>(ctx: &Ctx<'js>, node: String, backend: &Kv, staged: &Rc<RefCell<Staged>>) -> rquickjs::Result<Object<'js>> {
    let backend = backend.clone();
    let kv = Object::new(ctx.clone())?;

    let lookup = {
        let (node, staged, backend) = (node.clone(), staged.clone(), backend.clone());
        move |key: &str| -> Option<String> {
            if let Some((value, _)) = staged.borrow().entries.get(key) {
                return value.clone();
            }
            backend.borrow_mut().get(&node, key)
        }
    };

    let get = lookup.clone();
    kv.set(
        "get",
        Function::new(ctx.clone(), move |ctx: Ctx<'js>, key: String| -> rquickjs::Result<Value<'js>> {
            check_key(&ctx, &key)?;
            match get(&key) {
                Some(text) => ctx.json_parse(text),
                None => Ok(Value::new_undefined(ctx)),
            }
        }),
    )?;
    let has = lookup;
    kv.set(
        "has",
        Function::new(ctx.clone(), move |ctx: Ctx<'js>, key: String| -> rquickjs::Result<bool> {
            check_key(&ctx, &key)?;
            Ok(has(&key).is_some())
        }),
    )?;
    let set_staged = staged.clone();
    kv.set(
        "set",
        Function::new(ctx.clone(), move |ctx: Ctx<'js>, key: String, value: Value<'js>, options: Opt<Value<'js>>| -> rquickjs::Result<()> {
            check_key(&ctx, &key)?;
            let ttl = read_ttl(&ctx, options.0)?;
            let text = ctx.json_stringify(value)?.map(|text| text.to_string()).transpose()?;
            let Some(text) = text else { return Err(Exception::throw_type(&ctx, "kv.set: the value is not JSON (undefined and functions have none)")) };
            if text.len() > MAX_KV_VALUE_BYTES {
                return Err(Exception::throw_range(&ctx, &format!("kv.set: the value is {} bytes as JSON, over the {MAX_KV_VALUE_BYTES} byte limit", text.len())));
            }
            set_staged.borrow_mut().entries.insert(key, (Some(text), ttl));
            Ok(())
        }),
    )?;
    let delete_staged = staged.clone();
    kv.set(
        "delete",
        Function::new(ctx.clone(), move |ctx: Ctx<'js>, key: String| -> rquickjs::Result<()> {
            check_key(&ctx, &key)?;
            delete_staged.borrow_mut().entries.insert(key, (None, None));
            Ok(())
        }),
    )?;
    let (keys_staged, keys_backend) = (staged.clone(), backend);
    kv.set(
        "keys",
        Function::new(ctx.clone(), move |ctx: Ctx<'js>, prefix: Opt<String>| -> rquickjs::Result<Vec<String>> {
            let prefix = prefix.0.unwrap_or_default();
            let mut keys: std::collections::BTreeSet<String> = keys_backend.borrow_mut().keys(&node, &prefix).into_iter().collect();
            for (key, (value, _)) in &keys_staged.borrow().entries {
                if key.starts_with(&prefix) {
                    if value.is_some() {
                        keys.insert(key.clone());
                    } else {
                        keys.remove(key);
                    }
                }
            }
            if keys.len() > MAX_KEYS {
                return Err(Exception::throw_range(&ctx, &format!("kv.keys: more than {MAX_KEYS} keys, use a longer prefix")));
            }
            Ok(keys.into_iter().collect())
        }),
    )?;
    Ok(kv)
}

fn check_key(ctx: &Ctx<'_>, key: &str) -> rquickjs::Result<()> {
    if key.is_empty() || key.len() > MAX_KV_KEY_BYTES {
        return Err(Exception::throw_range(ctx, &format!("kv: a key is 1 to {MAX_KV_KEY_BYTES} bytes")));
    }
    Ok(())
}

/// `{ttl}` in whole seconds; missing, null or 0 means no expiry.
fn read_ttl<'js>(ctx: &Ctx<'js>, options: Option<Value<'js>>) -> rquickjs::Result<Option<Duration>> {
    let Some(options) = options.filter(|value| !value.is_undefined() && !value.is_null()) else { return Ok(None) };
    let bad = || Exception::throw_type(ctx, "kv.set: ttl is a non-negative whole number of seconds");
    let object = options.into_object().ok_or_else(bad)?;
    let ttl: Value = object.get("ttl")?;
    if ttl.is_undefined() || ttl.is_null() {
        return Ok(None);
    }
    let seconds = ttl.as_number().ok_or_else(bad)?;
    if !seconds.is_finite() || seconds < 0.0 || seconds.fract() != 0.0 || seconds > MAX_TTL_SECONDS {
        return Err(bad());
    }
    Ok((seconds > 0.0).then(|| Duration::from_secs(seconds as u64)))
}

/// The first line of an engine error, with the position it names and without the engine's stack of internal frames.
fn describe(error: &str) -> String {
    let error = error.trim();
    let error = error.strip_prefix("Error: ").unwrap_or(error);
    error.lines().take(3).collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use serde_json::json;

    use super::*;

    #[derive(Default)]
    struct Memory(HashMap<(String, String), String>);

    impl KvBackend for Memory {
        fn get(&mut self, node: &str, key: &str) -> Option<String> {
            self.0.get(&(node.to_owned(), key.to_owned())).cloned()
        }
        fn keys(&mut self, node: &str, prefix: &str) -> Vec<String> {
            let mut keys: Vec<String> = self.0.keys().filter(|(n, k)| n == node && k.starts_with(prefix)).map(|(_, k)| k.clone()).collect();
            keys.sort();
            keys
        }
    }

    fn memory() -> (Rc<RefCell<Memory>>, Kv) {
        let memory = Rc::new(RefCell::new(Memory::default()));
        let kv: Kv = memory.clone();
        (memory, kv)
    }

    fn spec(code: &str, outputs: usize) -> ScriptSpec {
        ScriptSpec { node: "n".into(), code: code.into(), outputs, timeout: Duration::from_secs(5) }
    }

    fn run(code: &str, outputs: usize, msg: Json) -> CallOutput {
        ScriptRuntime::new("s", vec![spec(code, outputs)]).unwrap().call("n", &msg, &memory().1)
    }

    #[test]
    fn the_return_contract_picks_ports() {
        assert_eq!(run("return null;", 1, json!({})).ports, vec![Vec::<Json>::new()]);
        assert_eq!(run("", 1, json!({})).ports, vec![Vec::<Json>::new()], "no return drops");
        assert_eq!(run("msg.x = 1; return msg;", 2, json!({"id": "a"})).ports, vec![vec![json!({"id": "a", "x": 1})], vec![]]);
        let split = run("return msg.repo === 'a/b' ? [msg, null] : [null, [msg, msg]];", 2, json!({"repo": "c/d"}));
        assert_eq!(split.ports, vec![vec![], vec![json!({"repo": "c/d"}), json!({"repo": "c/d"})]]);
        let bad = run("return 5;", 1, json!({}));
        assert!(bad.error.unwrap().contains("a number") && bad.ports.is_empty());
    }

    #[test]
    fn a_throw_a_syntax_error_and_a_bad_port_count_are_errors() {
        assert!(run("throw new Error('boom');", 1, json!({})).error.unwrap().contains("boom"));
        let error = ScriptRuntime::new("s", vec![spec("return (;", 1)]).err().unwrap();
        assert!(error.contains("node \"n\""), "{error}");
        assert!(run("return [{}, {}, {}];", 2, json!({})).error.unwrap().contains("3 ports"));
    }

    #[test]
    fn state_lives_until_the_runtime_is_made_again() {
        let runtime = ScriptRuntime::new("s", vec![spec("state.n = (state.n || 0) + 1; return {n: state.n};", 1)]).unwrap();
        let (_, kv) = memory();
        assert_eq!(runtime.call("n", &json!({}), &kv).ports[0][0], json!({"n": 1}));
        assert_eq!(runtime.call("n", &json!({}), &kv).ports[0][0], json!({"n": 2}));
        let fresh = ScriptRuntime::new("s", vec![spec("state.n = (state.n || 0) + 1; return {n: state.n};", 1)]).unwrap();
        assert_eq!(fresh.call("n", &json!({}), &kv).ports[0][0], json!({"n": 1}));
    }

    #[test]
    fn node_info_and_console_reach_the_script() {
        let out = run("console.log('hi', {a: 1}, 2); console.warn('careful'); return {id: node.id, workflow: node.workflow};", 1, json!({}));
        assert_eq!(out.ports[0][0], json!({"id": "n", "workflow": "s"}));
        assert_eq!(out.logs, vec!["hi {\"a\":1} 2", "warn: careful"]);
        let failing = run("console.log('before'); throw new Error('x');", 1, json!({}));
        assert_eq!(failing.logs, vec!["before"], "logs survive an error");
    }

    #[test]
    fn kv_writes_are_staged_and_read_back_inside_the_call() {
        let runtime = ScriptRuntime::new(
            "s",
            vec![spec(
                "if (kv.has('seen')) { return null; } kv.set('seen', {a: [1]}, {ttl: 60}); kv.set('gone', 1); kv.delete('gone'); \
                 console.log(JSON.stringify(kv.get('seen')), kv.has('gone'), kv.keys('s').join(',')); return msg;",
                1,
            )],
        )
        .unwrap();
        let (store, kv) = memory();
        let out = runtime.call("n", &json!({"id": "1"}), &kv);
        assert_eq!(out.error, None);
        assert_eq!(out.logs, vec!["{\"a\":[1]} false seen"]);
        assert_eq!(
            out.writes,
            vec![
                KvWrite { node: "n".into(), key: "gone".into(), value: None, ttl: None },
                KvWrite { node: "n".into(), key: "seen".into(), value: Some("{\"a\":[1]}".into()), ttl: Some(Duration::from_secs(60)) },
            ]
        );
        assert!(store.borrow().0.is_empty(), "the runtime commits nothing itself");
        store.borrow_mut().0.insert(("n".into(), "seen".into()), "1".into());
        assert_eq!(runtime.call("n", &json!({}), &kv).ports, vec![Vec::<Json>::new()]);
    }

    #[test]
    fn an_overlay_shows_applied_writes_over_the_base_and_leaves_the_base_alone() {
        let (base, base_kv) = memory();
        base.borrow_mut().0.insert(("n".into(), "old".into()), "1".into());
        base.borrow_mut().0.insert(("n".into(), "drop".into()), "2".into());
        let (overlay, kv) = OverlayKv::over(base_kv);
        let runtime = ScriptRuntime::new("s", vec![spec("if (!kv.has('new')) { kv.set('new', 3); } kv.delete('drop'); return {keys: kv.keys('')};", 1)]).unwrap();
        let first = runtime.call("n", &json!({}), &kv);
        assert_eq!(first.ports[0][0], json!({"keys": ["new", "old"]}));
        overlay.borrow_mut().apply(&first.writes);
        let second = runtime.call("n", &json!({}), &kv);
        assert!(second.writes.iter().all(|w| w.key != "new"), "the second call sees the first call's write");
        assert_eq!(base.borrow().0.len(), 2, "the base is untouched");
    }

    #[test]
    fn kv_refuses_what_is_too_big_or_malformed() {
        let long_key = "k".repeat(MAX_KV_KEY_BYTES + 1);
        assert!(run(&format!("kv.set('{long_key}', 1);"), 1, json!({})).error.unwrap().contains("key"));
        assert!(run("kv.set('a', 'x'.repeat(5000));", 1, json!({})).error.unwrap().contains("limit"));
        assert!(run("kv.set('a', undefined);", 1, json!({})).error.unwrap().contains("not JSON"));
        assert!(run("kv.set('a', 1, {ttl: -1});", 1, json!({})).error.unwrap().contains("ttl"));
        assert!(run("kv.set('a', 1, {ttl: 1.5});", 1, json!({})).error.unwrap().contains("ttl"));
        assert!(run("kv.set('', 1);", 1, json!({})).error.is_some());
        let ok = run("kv.set('a', 1, {ttl: 0}); kv.set('b', 2, null);", 1, json!({}));
        assert_eq!(ok.writes.iter().map(|w| w.ttl).collect::<Vec<_>>(), vec![None, None]);
    }

    #[test]
    fn a_runaway_loop_times_out_and_the_runtime_stays_usable() {
        let mut slow = spec("while (true) {}", 1);
        slow.timeout = Duration::from_millis(150);
        let mut fast = spec("return msg;", 1);
        fast.node = "fast".into();
        let runtime = ScriptRuntime::new("s", vec![slow, fast]).unwrap();
        let started = Instant::now();
        let out = runtime.call("n", &json!({}), &memory().1);
        assert!(out.error.unwrap().contains("timed out after 150 ms"));
        assert!(started.elapsed() < Duration::from_secs(3));
        assert_eq!(runtime.call("fast", &json!({"a": 1}), &memory().1).ports[0][0], json!({"a": 1}));
    }

    #[test]
    fn a_script_that_eats_memory_fails_instead_of_the_process() {
        let out = run("const keep = []; while (true) { keep.push('x'.repeat(100000) + keep.length); }", 1, json!({}));
        assert!(out.error.is_some(), "{out:?}");
    }
}
