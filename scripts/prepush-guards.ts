// Runs the cheap guards that a push's changed paths touch, so a push does not
// break a test outside the crates its session tested (t-3rw9sy8n). Each guard
// is the bun-side half of a cargo test and builds nothing: the full tests still
// run on main in the gate.
//
// Usage: bun scripts/prepush-guards.ts <base>..<head> [...]
//   Checks the working tree, as `mise run fmt-check` in the hook does, for the
//   guards that the files changed in those ranges touch.

import { resolve } from "node:path";
import { checkProtocol, configKeys, type Op, withOpIndex } from "./docs";
import { checkNotices, noticesInputs } from "./notices";

const root = resolve(import.meta.dir, "..");

export type Guard = {
  name: string;
  touches: (path: string) => boolean;
  check: () => Promise<string[]>;
};

// The files that tests/api_lock.rs, tests/kitchen_sink.rs and the coverage
// guard in scripts/api-lock.test.ts read. api/gpui-kit.d.ts comes from Rust
// (ktrlr_shell::type_declarations), so a change there stays with cargo.
const API_PATHS = [
  "defaults/ktrlr.d.ts",
  "defaults/ktrlr-ui/ktrlr-ui.d.ts",
  "api/",
  "tests/fixtures/kitchen-sink/",
  "tests/kitchen_sink.rs",
  "scripts/api-lock.ts",
  "scripts/api-lock.test.ts",
];

// The declarations api/ locks by hand (tests/api_lock.rs api_baseline_matches_generated).
const LOCKED_DTS: [string, string][] = [
  ["defaults/ktrlr.d.ts", "api/ktrlr.d.ts"],
  ["defaults/ktrlr-ui/ktrlr-ui.d.ts", "api/ktrlr-ui.d.ts"],
];

// The tests of scripts/api-lock.test.ts that check today's tree. The rest test
// the checker itself on fixtures and take most of its 30 s.
const API_LOCK_TESTS = "current api/ is backwards compatible|kitchen-sink fixture type-checks";

/** A port of strip_comments in tests/api_lock.rs: a comment-only edit needs no `mise run api-update`. */
export function stripComments(source: string): string {
  let out = "";
  let i = 0;
  while (i < source.length) {
    const c = source[i];
    if (c === "/" && source[i + 1] === "/") {
      while (i < source.length && source[i] !== "\n") i++;
      continue;
    }
    if (c === "/" && source[i + 1] === "*") {
      i += 2;
      while (i + 1 < source.length && !(source[i] === "*" && source[i + 1] === "/")) {
        if (source[i] === "\n") out += "\n";
        i++;
      }
      i = Math.min(i + 2, source.length);
      continue;
    }
    if (c === '"' || c === "'" || c === "`") {
      out += c;
      i++;
      while (i < source.length) {
        const ch = source[i];
        out += ch;
        i++;
        if (ch === "\\" && i < source.length) {
          out += source[i];
          i++;
          continue;
        }
        if (ch === c) break;
      }
      continue;
    }
    out += c;
    i++;
  }
  return out.split("\n").map(line => line.trimEnd()).filter(line => line.trim() !== "").join("\n");
}

/** The `export function` names of a declaration file, as declared_ktrlr_functions in tests/kitchen_sink.rs reads them. */
export function exportedFunctions(dts: string): string[] {
  return [...dts.matchAll(/^\s*export function ([A-Za-z0-9_]+)/gm)].map(m => m[1]);
}

/** The exported functions that the kitchen-sink stub never names, so tests/kitchen_sink.rs would fail. */
export function unstubbed(dts: string, kitchenSink: string): string[] {
  const start = kitchenSink.indexOf("fn build_ktrlr_stub");
  const body = kitchenSink.slice(start, kitchenSink.indexOf("\nfn ", start + 1));
  return exportedFunctions(dts).filter(name => !body.includes(`"${name}"`));
}

type CatalogOp = Op & { input_schema: { properties?: Record<string, unknown> } };

/** The first strings of the tuples in the Rust list `name`, with the number that follows each, if one does. */
export function listed(rust: string, name: string): Map<string, number> {
  const start = rust.indexOf(`const ${name}:`);
  if (start < 0) throw new Error(`no const ${name}: the Rust test moved, update scripts/prepush-guards.ts`);
  const body = rust.slice(start, rust.indexOf("\n];", start));
  return new Map([...body.matchAll(/^\s*\(?\s*"([^"]+)",(?: (\d+),)?/gm)].map(m => [m[1], Number(m[2] ?? 0)]));
}

/** The strings of a Rust `const name: &[&str] = &[...]` list. */
export function stringList(rust: string, name: string): Map<string, number> {
  const start = rust.indexOf(`const ${name}:`);
  if (start < 0) throw new Error(`no const ${name}: the Rust test moved, update scripts/prepush-guards.ts`);
  const body = rust.slice(start, rust.indexOf("];", start));
  return new Map([...body.matchAll(/"([^"]+)"/g)].map(m => [m[1], 0]));
}

/** Whether the guide names `op`, as the_guide_names_every_ktrl_op in crates/ktrl/tests/guide.rs reads it. */
export function guideNames(guide: string, op: string): boolean {
  const words = guide.split(/\s+/);
  const lists = words.flatMap((word, i) => word.endsWith("ktrl") && words[i + 2]?.includes("|")
    ? words[i + 2].split("|").map(verb => `ktrl ${words[i + 1]} ${verb.replace(/^[^\w-]+|[^\w-]+$/g, "")}`)
    : []);
  const text = [...words, ...lists].join(" ");
  const [group, verb] = op.split(".");
  return [op, ...["-", " "].flatMap(sep => [verb.replaceAll("_", "-"), verb].map(v => `ktrl ${group.replaceAll("_", sep)} ${v}`))].some(name => text.includes(name));
}

/** The places a catalog op must appear in that cargo tests of other crates check. */
export function opProblems(ops: CatalogOp[], guide: string, twoMachines: string, multiMachine: string): string[] {
  const pending = listed(twoMachines, "PENDING");
  const addressed = new Map([...listed(multiMachine, "ADDRESSED"), ...listed(multiMachine, "OPS_WITHOUT_MACHINE"), ...stringList(multiMachine, "RUN_ADDRESSED")]);
  return ops.flatMap(op => {
    const problems: string[] = [];
    if (!guideNames(guide, op.name)) problems.push(`${op.name}: name it in defaults/AGENTS.md, under "The ktrl daemon"`);
    const test = `fn two_machines_${op.name.replace(".", "_")}(`;
    if (!twoMachines.includes(test) && !pending.has(op.name)) problems.push(`${op.name}: add \`${test}\` to crates/ktrl/tests/two_machines.rs, or list it in PENDING`);
    if (!op.input_schema.properties?.machine && !addressed.has(op.name)) problems.push(`${op.name}: takes no machine; add a \`machine\` input or classify it in tests/multi_machine.rs`);
    return problems;
  });
}

const OP_PATHS = ["api/ktrl-ops.json", "defaults/AGENTS.md", "docs/ktrl-protocol.md", "crates/ktrl/tests/two_machines.rs", "tests/multi_machine.rs", "crates/ktrlr-daemon/src/config.rs"];

async function checkOps(): Promise<string[]> {
  const [catalog, guide, protocol, twoMachines, multiMachine, config] = await Promise.all(OP_PATHS.map(read));
  const ops: CatalogOp[] = JSON.parse(catalog).ops;
  const problems = [...opProblems(ops, guide, twoMachines, multiMachine), ...checkProtocol(protocol, ops, configKeys(config))];
  if (withOpIndex(protocol, ops) !== protocol) problems.push("docs/ktrl-protocol.md: the op index is stale; run `mise run docs-generate`");
  return problems;
}

const DAEMON_SRC = "crates/ktrlr-daemon/src/";

/** The files whose count of `fs::rename(` outside unit tests is not the one RAW_DAEMON_RENAMES lists. */
export function renameProblems(sources: Map<string, string>, architecture: string): string[] {
  const caps = listed(architecture, "RAW_DAEMON_RENAMES");
  return [...sources].flatMap(([file, text]) => {
    const module = text.indexOf("\nmod tests {");
    const count = (module < 0 ? text : text.slice(0, module)).split("fs::rename(").length - 1;
    const cap = caps.get(file) ?? 0;
    return count === cap ? [] : [`${file}: calls fs::rename ${count} times, listed ${cap} in RAW_DAEMON_RENAMES (tests/architecture.rs). Write files with paths::write_atomic, or list a move with its reason`];
  });
}

async function checkRenames(): Promise<string[]> {
  const files = [...new Bun.Glob(`${DAEMON_SRC}**/*.rs`).scanSync({ cwd: root })].map(file => file.replaceAll("\\", "/")).sort();
  return renameProblems(new Map(await Promise.all(files.map(async file => [file, await read(file)] as const))), await read("tests/architecture.rs"));
}

const read = (path: string) => Bun.file(resolve(root, path)).text().then(text => text.replaceAll("\r\n", "\n"));

async function checkApi(): Promise<string[]> {
  const problems: string[] = [];
  for (const [current, locked] of LOCKED_DTS) {
    if (stripComments(await read(current)) !== stripComments(await read(locked))) {
      problems.push(`${locked} is out of date with ${current}; run \`mise run api-update\``);
    }
  }
  for (const name of unstubbed(await read("defaults/ktrlr.d.ts"), await read("tests/kitchen_sink.rs"))) {
    problems.push(`ktrlr.${name} has no stub in build_ktrlr_stub (tests/kitchen_sink.rs)`);
  }
  const test = Bun.spawnSync(["bun", "test", "scripts/api-lock.test.ts", "-t", API_LOCK_TESTS], { cwd: root, stdout: "pipe", stderr: "pipe" });
  if (test.exitCode !== 0) {
    const failures = test.stderr.toString().split("\n").filter(line => /^(error:|\(fail\)|\s+- )/.test(line));
    problems.push(`scripts/api-lock.test.ts failed (the API lock or the kitchen-sink coverage guard):\n${failures.join("\n")}`);
  }
  return problems;
}

export async function guards(): Promise<Guard[]> {
  const notices = await noticesInputs();
  return [
    { name: "notices", touches: path => notices.has(path), check: checkNotices },
    { name: "mod API lock", touches: path => API_PATHS.some(p => p.endsWith("/") ? path.startsWith(p) : path === p), check: checkApi },
    { name: "op lists", touches: path => OP_PATHS.includes(path), check: checkOps },
    { name: "daemon renames", touches: path => path.startsWith(DAEMON_SRC) || path === "tests/architecture.rs", check: checkRenames },
  ];
}

/** The guards that any of `paths` touches, in declaration order. */
export function touched(all: Guard[], paths: string[]): Guard[] {
  return all.filter(guard => paths.some(guard.touches));
}

function changedPaths(ranges: string[]): string[] {
  const paths = new Set<string>();
  for (const range of ranges) {
    const diff = Bun.spawnSync(["git", "diff", "--name-only", range], { cwd: root });
    if (diff.exitCode !== 0) throw new Error(`git diff ${range}: ${diff.stderr.toString()}`);
    for (const path of diff.stdout.toString().split("\n")) if (path) paths.add(path);
  }
  return [...paths];
}

if (import.meta.main) {
  const ranges = process.argv.slice(2);
  if (!ranges.length) throw new Error("usage: bun scripts/prepush-guards.ts <base>..<head> [...]");
  let failed = false;
  for (const guard of touched(await guards(), changedPaths(ranges))) {
    const problems = await guard.check();
    if (problems.length) {
      failed = true;
      console.error(`pre-push: the ${guard.name} guard failed:`);
      for (const problem of problems) console.error(`  ${problem}`);
    }
  }
  process.exit(failed ? 1 : 0);
}
