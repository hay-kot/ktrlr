use ktrlr_proto::RpcError;
use serde_json::{Value, json};

use crate::{Catalog, Effect, OpInfo, field_paths, invalid};

/// Only this version has `title` and `structuredContent`.
const STRUCTURED_VERSION: &str = "2025-06-18";

fn description(op: &OpInfo) -> String {
    match op.spec.guidance {
        "" => op.spec.summary.to_string(),
        guidance => format!("{}. {}", op.spec.summary, guidance),
    }
}

/// The ops `ktrl mcp` lists when `--tools` names none (`default`): what a session agent uses on most turns,
/// the task session protocol, driving other sessions, recall and Drive. Every other op stays one `op_search`
/// away. `the_default_tool_list_stays_small` in `ktrl` holds its byte budget.
pub const DEFAULT_OPS: &[&str] = &[
    "ask.create",
    "ask.wait",
    "task.show",
    "task.list",
    "task.next",
    "task.create",
    "task.update",
    "task.comment",
    "session.list",
    "session.show",
    "session.read",
    "session.send",
    "session.wait",
    "memory.recall",
    "drive.show",
];

/// Tools Claude Code keeps loaded while it defers the rest behind its own tool search: an agent must not
/// have to search to find out that it can ask the person, or how to reach an op that is not listed.
const ALWAYS_LOAD: &[&str] = &["ask_create", "ask_wait", OP_SEARCH];

fn always_load(tool: &mut Value) {
    if tool["name"].as_str().is_some_and(|name| ALWAYS_LOAD.contains(&name)) {
        tool["_meta"] = json!({ "anthropic/alwaysLoad": true });
    }
}

/// The `tools/list` entries for the catalog.
///
/// No tool carries an `outputSchema`: across the catalog they were about 213k
/// tokens that no agent needs to pick a tool, and MCP allows `structuredContent`
/// without one. Output shapes live in `api/ktrl-ops.json`.
pub fn tools(catalog: &Catalog, protocol_version: &str) -> Vec<Value> {
    let structured = protocol_version == STRUCTURED_VERSION;
    catalog
        .iter()
        .map(|op| {
            let mut tool = json!({
                "name": op.spec.name.replace('.', "_"),
                "description": description(op),
                "inputSchema": (op.input_schema)(),
                "annotations": { "readOnlyHint": op.spec.effect == Effect::Read },
            });
            if structured {
                tool["title"] = json!(op.spec.summary);
            }
            always_load(&mut tool);
            tool
        })
        .collect()
}

pub fn tool_op<'a>(catalog: &'a Catalog, tool: &str) -> Option<&'a OpInfo> {
    catalog.iter().find(|op| op.spec.name.replace('.', "_") == tool)
}

/// The tools every `ktrl mcp` lists beside its ops, whatever `--tools` selected: `op_search` finds an op
/// that is not listed and `op_call` calls it, so a short list still reaches the whole catalog.
pub fn meta_tools(protocol_version: &str) -> Vec<Value> {
    let structured = protocol_version == STRUCTURED_VERSION;
    let mut tools = vec![
        json!({
            "name": OP_SEARCH,
            "description": "Find a ktrl op that is not in your tool list: tasks, sessions, Drive, memories, reviews, inbox, workflows, plugins, machines. Returns the best matches with their input schema; call one with op_call.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "What you want to do, in words, or an op name such as memory.add." },
                    "toolset": { "type": "string", "description": "Only this toolset, such as memories." },
                    "limit": { "type": "integer", "minimum": 1, "maximum": SEARCH_MAX, "default": SEARCH_DEFAULT }
                },
                "required": ["query"]
            },
            "annotations": { "readOnlyHint": true },
        }),
        json!({
            "name": OP_CALL,
            "description": "Call any ktrl op by name with its input, as op_search returned it. Same result and errors as a listed tool.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "op": { "type": "string", "description": "The op, such as memory.add." },
                    "input": { "type": "object", "description": "The op's input." }
                },
                "required": ["op"]
            },
            "annotations": { "readOnlyHint": false },
        }),
    ];
    if structured {
        tools[0]["title"] = json!("Find a ktrl op");
        tools[1]["title"] = json!("Call a ktrl op");
    }
    tools.iter_mut().for_each(always_load);
    tools
}

pub const OP_SEARCH: &str = "op_search";
pub const OP_CALL: &str = "op_call";
const SEARCH_DEFAULT: usize = 5;
const SEARCH_MAX: usize = 10;

/// The op a name means, as `memory.add` or as its tool name `memory_add`.
pub fn find_op<'a>(catalog: &'a Catalog, name: &str) -> Option<&'a OpInfo> {
    let name = name.trim();
    catalog.iter().find(|op| op.spec.name == name || op.spec.name.replace('.', "_") == name)
}

/// The three op names closest to `name`, for an error that says what was meant.
pub fn nearest_ops(catalog: &Catalog, name: &str) -> Vec<&'static str> {
    let wanted = name.trim().replace('_', ".").to_lowercase();
    let mut names: Vec<(usize, &'static str)> = catalog.iter().map(|op| (edit_distance(&wanted, op.spec.name), op.spec.name)).collect();
    names.sort();
    names.into_iter().take(3).map(|(_, name)| name).collect()
}

fn edit_distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut previous = row[0];
        row[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let substituted = previous + usize::from(ca != *cb);
            previous = row[j + 1];
            row[j + 1] = substituted.min(row[j] + 1).min(previous + 1);
        }
    }
    row[b.len()]
}

/// What `op_search` answers for one op.
pub fn search_hit(op: &OpInfo) -> Value {
    json!({
        "op": op.spec.name,
        "summary": op.spec.summary,
        "effect": op.spec.effect.as_str(),
        "toolset": op.spec.toolset,
        "input_schema": (op.input_schema)(),
    })
}

/// Ranks the catalog's ops for a query in words, best first, with BM25 over each op's name, toolset, summary,
/// guidance and input field names. An exact op name (`memory.add` or `memory_add`) ranks first. Ops with no
/// query word in them are left out.
pub fn search<'a>(catalog: &'a Catalog, query: &str, toolset: Option<&str>, limit: Option<usize>) -> Result<Vec<&'a OpInfo>, RpcError> {
    if query.trim().is_empty() {
        return Err(invalid("query is empty: say what you want to do, or name an op"));
    }
    if let Some(toolset) = toolset
        && !catalog.iter().any(|op| op.spec.toolset == toolset)
    {
        let mut known: Vec<&str> = catalog.iter().map(|op| op.spec.toolset).collect();
        known.sort();
        known.dedup();
        return Err(invalid(format!("unknown toolset {toolset}; the toolsets are {}", known.join(", "))));
    }
    let limit = limit.unwrap_or(SEARCH_DEFAULT).clamp(1, SEARCH_MAX);
    let ops: Vec<&OpInfo> = catalog.iter().filter(|op| toolset.is_none_or(|t| op.spec.toolset == t)).collect();
    let docs: Vec<Vec<(String, f64)>> = ops.iter().map(|op| search_terms(op)).collect();
    let average_length = docs.iter().map(|d| d.iter().map(|(_, w)| w).sum::<f64>()).sum::<f64>() / docs.len().max(1) as f64;
    let mut words = terms(query);
    words.sort();
    words.dedup();
    let exact = query.trim();
    let containing: Vec<f64> = words.iter().map(|word| docs.iter().filter(|d| d.iter().any(|(t, _)| t == word)).count() as f64).collect();
    let mut scored: Vec<(f64, &OpInfo)> = ops
        .iter()
        .zip(&docs)
        .map(|(op, doc)| {
            let length: f64 = doc.iter().map(|(_, w)| w).sum();
            let mut score = 0.0;
            for (word, containing) in words.iter().zip(&containing) {
                let frequency: f64 = doc.iter().filter(|(t, _)| t == word).map(|(_, w)| w).sum();
                if frequency == 0.0 {
                    continue;
                }
                let idf = ((docs.len() as f64 - containing + 0.5) / (containing + 0.5) + 1.0).ln();
                const K1: f64 = 1.2;
                const B: f64 = 0.75;
                score += idf * frequency * (K1 + 1.0) / (frequency + K1 * (1.0 - B + B * length / average_length));
            }
            if op.spec.name == exact || op.spec.name.replace('.', "_") == exact {
                score = f64::INFINITY;
            }
            (score, *op)
        })
        .filter(|(score, _)| *score > 0.0)
        .collect();
    scored.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.spec.name.cmp(b.1.spec.name)));
    Ok(scored.into_iter().take(limit).map(|(_, op)| op).collect())
}

/// An op's search terms with their weights: words in the name and summary say what the op is for and count
/// more than the long guidance, which mentions many neighbouring ops in passing.
fn search_terms(op: &OpInfo) -> Vec<(String, f64)> {
    let fields: [(String, f64); 6] = [
        (op.spec.name.to_string(), 3.0),
        (op.spec.toolset.to_string(), 1.5),
        (op.spec.summary.to_string(), 2.0),
        (op.spec.guidance.to_string(), 0.5),
        (field_paths(&(op.input_schema)()).join(" "), 0.5),
        (keywords(op.spec.name).to_string(), 4.0),
    ];
    fields.iter().flat_map(|(text, weight)| terms(text).into_iter().map(move |t| (t, *weight))).collect()
}

/// Words agents use for an op that its own text does not: an agent asks "the user" for "a decision", while
/// ask.create speaks of the person and a choice. Keep this short; fix an op's summary first when you can.
fn keywords(op: &str) -> &'static str {
    match op {
        "ask.create" => "user human decision decide approval confirm permission",
        _ => "",
    }
}

const STOP_WORDS: &[&str] = &[
    "a", "an", "and", "any", "are", "as", "at", "be", "by", "can", "do", "for", "from", "has", "i", "if", "in", "into", "is", "it", "its", "me", "my", "need", "of", "on", "one", "or", "so", "that",
    "the", "their", "them", "then", "this", "to", "want", "what", "when", "which", "with", "you", "your",
];

/// Lower-case words without stop words, cut to a rough stem so `approval`, `approve` and `approved` meet.
fn terms(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_lowercase).filter(|w| !STOP_WORDS.contains(&w.as_str())).map(|w| stem(&w)).collect()
}

fn stem(word: &str) -> String {
    if let Some(stem) = word.strip_suffix("ies")
        && stem.chars().count() >= 3
    {
        return format!("{stem}y");
    }
    for suffix in ["ations", "ation", "ings", "ing", "ed", "es", "al", "s", "e"] {
        if let Some(stem) = word.strip_suffix(suffix)
            && stem.chars().count() >= 3
            && !(suffix == "s" && stem.ends_with('s'))
        {
            return stem.to_string();
        }
    }
    word.to_string()
}
