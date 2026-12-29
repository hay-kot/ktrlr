import { describe, expect, test } from "bun:test";
import { exportedFunctions, guards, opProblems, renameProblems, stripComments, touched, unstubbed } from "./prepush-guards";

describe("stripComments", () => {
  test("matches comment_only_edit_matches_gate_one in tests/api_lock.rs", () => {
    const a = '/** old */\nexport function home(): "/* literal */";\n';
    const b = '// new banner\n/** rewritten\n * multi-line */\nexport function home(): "/* literal */";\n';
    expect(stripComments(a)).toBe(stripComments(b));
    expect(stripComments(a)).not.toBe(stripComments("export function home(): string | null;\n"));
  });

  test("keeps comment markers inside strings and escaped quotes", () => {
    expect(stripComments("const a = 'it\\'s // not a comment';")).toBe("const a = 'it\\'s // not a comment';");
    expect(stripComments("const u = `http://x`; // gone")).toBe("const u = `http://x`;");
  });
});

describe("kitchen-sink stub", () => {
  const dts = "export function home(): string;\n  export function supports(op: string): boolean;\nexport const x: number;\n";

  test("reads exported functions as tests/kitchen_sink.rs does", () => {
    expect(exportedFunctions(dts)).toEqual(["home", "supports"]);
  });

  test("names the functions build_ktrlr_stub does not register", () => {
    const rust = 'fn build_ktrlr_stub(state: S) -> HostModule {\n    ("home", json!("/")),\n}\n\nfn other() { "supports" }\n';
    expect(unstubbed(dts, rust)).toEqual(["supports"]);
  });
});

describe("op lists", () => {
  const op = (name: string, properties = {}) => ({ name, layer: "core", toolset: "t", effect: "read", summary: "", guidance: "", input_schema: { properties } });
  const twoMachines = 'const PENDING: &[(&str, &str)] = &[\n    ("a.pending", "why"),\n];\nfn two_machines_task_show() {}\nfn two_machines_drive_table() {}\n';
  const multiMachine = 'const ADDRESSED: &[(&str, &str)] = &[\n    ("task.show", "its id"),\n];\nconst OPS_WITHOUT_MACHINE: &[(&str, &str)] = &[\n    (\n        "a.pending",\n        "why",\n    ),\n];\nconst RUN_ADDRESSED: &[&str] = &[\n    "run.show",\n];\n';

  test("an op in every list passes, by its name, its command or a list of verbs", () => {
    const ops = [op("task.show"), op("drive.table", { machine: {} }), op("a.pending")];
    expect(opProblems(ops, "`ktrl task\nlist|show <id>`, `ktrl drive table` and a.pending", twoMachines, multiMachine)).toEqual([]);
  });

  test("an op that a run route names passes the machine rule", () => {
    expect(opProblems([op("run.show")], "", twoMachines, multiMachine).filter(p => p.includes("takes no machine"))).toEqual([]);
  });

  test("names each list that a new op is missing from", () => {
    expect(opProblems([op("conversation.task_stop")], "`ktrl conversation send`", twoMachines, multiMachine).map(p => p.match(/(defaults\/AGENTS.md|two_machines.rs|multi_machine.rs)/)![0])).toEqual(["defaults/AGENTS.md", "two_machines.rs", "multi_machine.rs"]);
  });
});

test("a daemon rename counts by file, so a new one and a moved file both show", () => {
  const list = 'const RAW_DAEMON_RENAMES: &[(&str, usize, &str)] = &[\n    ("d/claude_trust.rs", 1, "why"),\n];\n';
  const source = "fn f() { fs::rename(a, b) }\n#[cfg(test)]\nmod tests {\n fs::rename(c, d) }\n";
  expect(renameProblems(new Map([["d/claude_trust.rs", source]]), list)).toEqual([]);
  expect(renameProblems(new Map([["d/agent_trust.rs", source]]), list)).toHaveLength(1);
});

describe("path mapping", async () => {
  const all = await guards();
  const names = (paths: string[]) => touched(all, paths).map(g => g.name);

  test("a dependency change runs the notices guard", () => {
    expect(names(["Cargo.lock"])).toEqual(["notices"]);
    expect(names(["crates/ktrl/Cargo.toml"])).toEqual(["notices"]);
  });

  test("a mod API change runs the API guard", () => {
    expect(names(["defaults/ktrlr.d.ts"])).toEqual(["mod API lock"]);
    expect(names(["tests/fixtures/kitchen-sink/main.js"])).toEqual(["mod API lock"]);
    expect(names(["api/released/ktrlr.d.ts"])).toEqual(["mod API lock"]);
  });

  test("an op change runs the op guard, and a daemon source the rename guard", () => {
    expect(names(["api/ktrl-ops.json"])).toEqual(["mod API lock", "op lists"]);
    expect(names(["defaults/AGENTS.md"])).toEqual(["op lists"]);
    expect(names(["crates/ktrlr-daemon/src/conversation/host.rs"])).toEqual(["daemon renames"]);
  });

  test("other paths run no guard", () => {
    expect(names(["src/window.rs", "site/docs/start/install.md", "defaults/ktrlr.d.ts.bak"])).toEqual([]);
  });
});

test.each(["mod API lock", "op lists", "daemon renames"])("today's tree passes the %s guard", async (name) => {
  expect(await (await guards()).find(g => g.name === name)!.check()).toEqual([]);
}, 60_000);
