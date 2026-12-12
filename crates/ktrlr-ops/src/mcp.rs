use serde_json::{Value, json};

use crate::{Catalog, Effect, OpInfo};

/// Only this version has `title` and `structuredContent`.
const STRUCTURED_VERSION: &str = "2025-06-18";

fn description(op: &OpInfo) -> String {
    match op.spec.guidance {
        "" => op.spec.summary.to_string(),
        guidance => format!("{}. {}", op.spec.summary, guidance),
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
            tool
        })
        .collect()
}

pub fn tool_op<'a>(catalog: &'a Catalog, tool: &str) -> Option<&'a OpInfo> {
    catalog.iter().find(|op| op.spec.name.replace('.', "_") == tool)
}
