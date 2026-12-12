// Runs the cheap guards that a push's changed paths touch, so a push does not
// break a test outside the crates its session tested (t-3rw9sy8n). Each guard
// is the bun-side half of a cargo test and builds nothing: the full tests still
// run on main in the gate.
//
// Usage: bun scripts/prepush-guards.ts <base>..<head> [...]
//   Checks the working tree, as `mise run fmt-check` in the hook does, for the
//   guards that the files changed in those ranges touch.

import { resolve } from "node:path";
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
