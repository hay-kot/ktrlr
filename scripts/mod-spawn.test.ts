import { test, expect } from "bun:test";
import { readdir, readFile } from "node:fs/promises";
import { join } from "node:path";

// A click's or a render's cx is good only for that call: once a spawned body awaits, the host reports a stale-context error for it
// (api/gpui-kit.d.ts, Context). A body that names `cx` must take the one cx.spawn hands it. Plugin switches in Settings looked like
// they did not take because their bodies kept the click's cx, and the reload after the write never ran (t-z3mez8z4).
const root = new URL("../defaults/", import.meta.url).pathname;

async function scripts(dir: string): Promise<string[]> {
  const out: string[] = [];
  for (const entry of await readdir(dir, { withFileTypes: true })) {
    const path = join(dir, entry.name);
    if (entry.isDirectory()) out.push(...(await scripts(path)));
    else if (entry.name.endsWith(".js")) out.push(path);
  }
  return out;
}

/** The lines of each `cx.spawn(async () => {` body, up to the line that closes it at the same indent. */
function bodies(text: string): { line: number; body: string }[] {
  const lines = text.split("\n");
  const found: { line: number; body: string }[] = [];
  lines.forEach((line, at) => {
    if (!line.includes("cx.spawn(async () =>")) return;
    const indent = line.length - line.trimStart().length;
    let end = at + 1;
    while (end < lines.length && !(lines[end].startsWith(" ".repeat(indent) + "}") && lines[end].length - lines[end].trimStart().length === indent)) end++;
    found.push({ line: at + 1, body: lines.slice(at + 1, end).join("\n") });
  });
  return found;
}

test("a spawned body in a shipped mod uses the cx it is handed, never the caller's", async () => {
  const problems: string[] = [];
  for (const file of await scripts(root)) {
    for (const { line, body } of bodies(await readFile(file, "utf8"))) {
      if (/\bcx\b/.test(body)) problems.push(`${file.slice(root.length)}:${line}: write cx.spawn(async (cx) => ...)`);
    }
  }
  expect(problems).toEqual([]);
});

test("shipped mods use the shell timer instead of browser timer globals", async () => {
  const problems: string[] = [];
  for (const file of await scripts(root)) {
    (await readFile(file, "utf8")).split("\n").forEach((line, at) => {
      if (/\bset(?:Timeout|Interval)\s*\(/.test(line)) problems.push(`${file.slice(root.length)}:${at + 1}: use cx.timer.after(...)`);
    });
  }
  expect(problems).toEqual([]);
});

test("the check finds a body that keeps the caller's cx", () => {
  const kept = "  go(cx) {\n    cx.spawn(async () => {\n      await x();\n      cx.notify();\n    });\n  }\n";
  const fine = "  go(cx) {\n    cx.spawn(async () => {\n      await x();\n    });\n  }\n";
  expect(bodies(kept).filter(({ body }) => /\bcx\b/.test(body))).toHaveLength(1);
  expect(bodies(fine).filter(({ body }) => /\bcx\b/.test(body))).toHaveLength(0);
});
