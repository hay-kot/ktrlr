import { expect, test } from "bun:test";
import { existsSync, readdirSync, readFileSync } from "node:fs";
import { join, resolve } from "node:path";

// `mise run test` and ci.yml run the script tests through package.json's `test:scripts`, a list of files. A new test file
// left off it never runs (df7ae5ce: mod-spawn.test.ts), and bun reads a listed path as a name filter, so a deleted file
// that stays listed matches nothing and passes in silence. This test holds the list to the files in scripts/.

const root = resolve(import.meta.dir, "..");

// Tests another recipe runs instead, each with where.
const runElsewhere: Record<string, string> = {
  "scripts/docs.test.ts": "mise run docs-check, which needs a built ktrlr",
};

/** The test files `script` names. */
export function listedTests(script: string): string[] {
  return script.split(/\s+/).filter((word) => word.endsWith(".test.ts"));
}

/** What is wrong with `listed` against the test files on disk, one line each. */
export function listProblems(listed: string[], onDisk: string[], elsewhere: Record<string, string>): string[] {
  const named = new Set(listed);
  const missing = onDisk.filter((file) => !named.has(file) && !(file in elsewhere)).map((file) => `${file}: add it to test:scripts in package.json, or it never runs`);
  const stale = listed.filter((file) => !onDisk.includes(file)).map((file) => `${file}: listed in test:scripts but gone; drop it from package.json`);
  return [...missing, ...stale];
}

test("a listed or missing file is found", () => {
  expect(listedTests("bun test scripts/a.test.ts  scripts/b.test.ts --timeout 9")).toEqual(["scripts/a.test.ts", "scripts/b.test.ts"]);
  expect(listProblems(["scripts/a.test.ts"], ["scripts/a.test.ts"], {})).toEqual([]);
  expect(listProblems(["scripts/a.test.ts"], ["scripts/a.test.ts", "scripts/new.test.ts"], {})).toEqual(["scripts/new.test.ts: add it to test:scripts in package.json, or it never runs"]);
  expect(listProblems(["scripts/a.test.ts"], ["scripts/a.test.ts", "scripts/docs.test.ts"], { "scripts/docs.test.ts": "docs-check" })).toEqual([]);
  expect(listProblems(["scripts/a.test.ts", "scripts/gone.test.ts"], ["scripts/a.test.ts"], {})).toEqual(["scripts/gone.test.ts: listed in test:scripts but gone; drop it from package.json"]);
});

test("test:scripts lists every script test, and only ones that exist", () => {
  const script: string = JSON.parse(readFileSync(join(root, "package.json"), "utf8")).scripts["test:scripts"];
  const onDisk = readdirSync(join(root, "scripts")).filter((file) => file.endsWith(".test.ts")).map((file) => `scripts/${file}`);
  for (const file of Object.keys(runElsewhere)) expect(existsSync(join(root, file))).toBe(true);
  expect(listProblems(listedTests(script), onDisk, runElsewhere)).toEqual([]);
});
