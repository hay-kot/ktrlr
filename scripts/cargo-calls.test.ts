import { expect, test } from "bun:test";
import { readdirSync, readFileSync, statSync } from "node:fs";
import { extname, join, relative, resolve } from "node:path";

// Builds share one machine with other sessions, and builds without the job cap once locked it up (AGENTS.md, "Delivery").
// So a script runs cargo only as `scripts/cargo`, which caps jobs and lowers the priority. This test fails on any other call.

const scripts = resolve(import.meta.dir);
const self = "cargo-calls.test.ts";
// The wrapper itself runs cargo.
const wrapper = "cargo";

// Calls the rule cannot reach, each with its reason.
const allowed: Record<string, string> = {
  // The build runs inside the rust container, where the host's scripts/cargo and its caps do not exist.
  "box": "sh -c 'apt-get update",
  // A stub on PATH that catches the build scripts/package would start.
  "test_distribution.py": 'self.stub("cargo"',
};

// Where a shell (bash, sh -c, PowerShell) starts a command: the line start, after a control operator or keyword, after
// `nice -n N`, `time` or `exec`, and after `NAME=value` prefixes (not `name=$(`, which starts a command of its own).
const commandStart = String.raw`(?:^|[;&|({\x60]|\$\(|\b(?:then|do|else|exec|time)\s|\bnice\s+-n\s+-?\d+\s)\s*(?:[A-Za-z_][A-Za-z0-9_]*=(?!\$\()\S*\s+)*`;
const shellCall = new RegExp(`${commandStart}cargo\\s+[a-z]`);
// A spawn argument list: ["cargo", ...] in TypeScript or Python.
const spawnCall = /["']cargo["']\s*,/;

/** The 1-based lines of `text` that run cargo other than through `scripts/cargo`. Comment lines do not count. */
export function bareCargoCalls(text: string): number[] {
  const found: number[] = [];
  text.split("\n").forEach((line, at) => {
    const code = line.trimStart();
    if (code.startsWith("#") || code.startsWith("//")) return;
    if (shellCall.test(line) || spawnCall.test(line)) found.push(at + 1);
  });
  return found;
}

function isScript(path: string): boolean {
  if ([".sh", ".ts", ".mts", ".py", ".ps1"].includes(extname(path))) return true;
  return extname(path) === "" && readFileSync(path, "utf8").startsWith("#!");
}

function files(dir: string): string[] {
  return readdirSync(dir).flatMap(name => {
    const path = join(dir, name);
    return statSync(path).isDirectory() ? files(path) : [path];
  });
}

test("the matcher finds bare calls and passes scripts/cargo, comments and messages", () => {
  for (const bare of [
    "cargo build --release",
    "  (cd x && cargo build -q)",
    "exec cargo test --locked \\",
    "members=$(cargo metadata --no-deps)",
    "KTRLR_APP_RELEASE=1 cargo build",
    "nice -n 10 cargo test",
    "    cargo build --release --locked --target-dir target",
    'Bun.spawnSync(["cargo", "metadata"])',
    'subprocess.run(["cargo", "build"])',
  ]) {
    expect(bareCargoCalls(bare)).toEqual([1]);
  }
  for (const fine of [
    "scripts/cargo build --release",
    "  (cd x && scripts/cargo build -q)",
    "exec \"$root/scripts/cargo\" test --locked \\",
    "members=$(scripts/cargo metadata --no-deps)",
    "KTRLR_APP_RELEASE=1 scripts/cargo build",
    "    mise run cargo build --release --locked --target-dir target",
    'Bun.spawnSync(["scripts/cargo", "metadata"])',
    "# cargo clean -p leaves older hashes",
    '|| fail "needs cargo-about: cargo install cargo-about --locked"',
    "const tool = process.env.CARGO_ABOUT ?? \"cargo-about\";",
    "cache target/ and ~/.cargo keyed on Cargo.lock",
  ]) {
    expect(bareCargoCalls(fine)).toEqual([]);
  }
});

test("scripts run cargo only through scripts/cargo", () => {
  const bare: string[] = [];
  for (const path of files(scripts).filter(isScript)) {
    const name = relative(scripts, path);
    if (name === self || name === wrapper) continue;
    const text = readFileSync(path, "utf8");
    for (const line of bareCargoCalls(text)) {
      const exempt = allowed[name];
      if (exempt && text.split("\n")[line - 1].includes(exempt)) continue;
      bare.push(`scripts/${name}:${line}: ${text.split("\n")[line - 1].trim()}`);
    }
  }
  expect(bare, "run it as `scripts/cargo ...`, so the build caps apply").toEqual([]);
});

test("every allowed call is still there", () => {
  for (const [name, marker] of Object.entries(allowed)) {
    const text = readFileSync(join(scripts, name), "utf8");
    const lines = bareCargoCalls(text).map(line => text.split("\n")[line - 1]);
    expect(lines.some(line => line.includes(marker)), `scripts/${name} no longer needs its exception`).toBe(true);
  }
});
