// Checks docs pages for what can be checked mechanically: style (dashes,
// emojis, banned words, sentence length), front matter, image alt text, relative links, and
// every `ktrl` command and flag in a code block against `ktrl ... --help`.
//
// Usage: bun .claude/skills/docs-verify/scripts/lint.mts <page.md>...
// It asks this checkout's target/debug/ktrl when built, else the ktrl on PATH.
// Exits 1 when a page has a problem. It does not prove a claim true: run the
// commands (scripts/sandbox) and read the code for that.

import { execFileSync } from "node:child_process";
import { existsSync, readFileSync } from "node:fs";
import { dirname, join } from "node:path";

const banned = [
  "delve", "seamless", "seamlessly", "powerful", "robust", "crucial", "paramount", "truly", "essentially",
  "leverage", "utilize", "simply", "easily", "effortless", "effortlessly", "blazing", "navigate", "landscape",
  "tapestry", "testament", "beacon", "furthermore", "moreover", "ultimately", "in conclusion",
];
const helpCache = new Map<string, string | null>();

// Pages document the checkout's code, which can be ahead of the installed
// ktrl: prefer this checkout's build when there is one. KTRL_BIN overrides.
const checkout = join(import.meta.dirname, "..", "..", "..", "..");
const ktrl = process.env.KTRL_BIN ?? (existsSync(join(checkout, "target/debug/ktrl")) ? join(checkout, "target/debug/ktrl") : "ktrl");

// ktrl's help lists subcommands under "Commands:"; the deepest path whose help
// exists is the command, and the rest of the words are arguments.
function help(path: string[]): string | null {
  const key = path.join(" ");
  if (!helpCache.has(key)) {
    try {
      helpCache.set(key, execFileSync(ktrl, [...path, "--help"], { encoding: "utf8", stdio: ["ignore", "pipe", "pipe"] }));
    } catch {
      helpCache.set(key, null);
    }
  }
  return helpCache.get(key)!;
}

function subcommands(text: string): Set<string> {
  const out = new Set<string>();
  const block = text.split(/^Commands:\s*$/m)[1];
  if (!block) return out;
  for (const line of block.split("\n")) {
    if (/^\S/.test(line)) break;
    const m = line.match(/^\s+([a-z][a-z0-9_-]*)/);
    if (m) out.add(m[1]);
  }
  return out;
}

function checkKtrl(line: string): string[] {
  const words = line.trim().split(/\s+/);
  if (words[0] !== "ktrl") return [];
  const path: string[] = [];
  let text = help([]);
  if (!text) return ["ktrl --help failed: is ktrl on PATH?"];
  for (const w of words.slice(1)) {
    if (w.startsWith("-") || w.startsWith("<") || w.startsWith('"') || w.startsWith("'")) break;
    const subs = subcommands(text!);
    if (subs.size === 0) break;
    if (!subs.has(w)) return [`\`${["ktrl", ...path, w].join(" ")}\`: no such command (has: ${[...subs].join(", ")})`];
    path.push(w);
    text = help(path);
    if (!text) return [`\`ktrl ${path.join(" ")} --help\` failed`];
  }
  const problems: string[] = [];
  for (const flag of line.match(/(?<=\s)--[a-z][a-z0-9-]*/g) ?? []) {
    if (flag === "--help") continue;
    if (!new RegExp(`${flag}\\b`).test(text!)) problems.push(`\`ktrl ${path.join(" ")}\` has no ${flag}`);
  }
  return problems;
}

// Simplified Technical English limits (docs-style): a step, which is a
// numbered list item, is a procedure; every other sentence is a description.
const PROCEDURE_WORDS = 20;
const DESCRIPTION_WORDS = 25;

function longSentences(line: string): string[] {
  const trimmed = line.trim();
  if (!trimmed || /^(#|\||<|!!!|\?\?\?|!\[|---|[a-z_]+:\s)/.test(trimmed)) return [];
  const procedure = /^\d+\.\s/.test(trimmed);
  const text = trimmed
    .replace(/^(\d+\.|[-*])\s+/, "")
    .replace(/`[^`]*`/g, "CODE")
    .replace(/!?\[([^\]]*)\]\([^)]*\)/g, "$1")
    .replace(/<[^>]+>/g, "");
  // A full stop ends a sentence only before a capital or the line's end, so
  // "e.g. the" and "v0.1.2" stay inside one.
  const limit = procedure ? PROCEDURE_WORDS : DESCRIPTION_WORDS;
  const out: string[] = [];
  for (const sentence of text.split(/(?<=[.!?:])\s+(?=[A-Z])/)) {
    const words = sentence.split(/\s+/).filter(w => /\w/.test(w)).length;
    if (words > limit) out.push(`${words}-word ${procedure ? "step" : "sentence"} (max ${limit}): "${sentence.slice(0, 60)}..."`);
  }
  return out;
}

let failed = false;
for (const file of process.argv.slice(2)) {
  const text = readFileSync(file, "utf8");
  const problems: string[] = [];
  const lines = text.split("\n");
  if (!/^---\n[\s\S]*?\btitle:[\s\S]*?\bdescription:[\s\S]*?\n---/.test(text)) problems.push("front matter needs title and description");
  // YAML reads an unquoted ": " in a value as a nested mapping, and the site build fails.
  for (const m of text.match(/^---\n([\s\S]*?)\n---/)?.[1].matchAll(/^(\w+):\s+([^"'\n].*)$/gm) ?? []) {
    if (/:\s/.test(m[2])) problems.push(`front matter ${m[1]}: quote a value that holds ": "`);
  }

  let fence: string | null = null;
  const body = text.match(/^---\n[\s\S]*?\n---\n/)?.[0].split("\n").length ?? 1;
  let lang = "";
  lines.forEach((line, i) => {
    const at = `${file}:${i + 1}`;
    const f = line.match(/^\s*(```+|~~~+)\s*(\S*)/);
    if (f) {
      if (fence === null) {
        fence = f[1];
        lang = f[2];
      } else if (line.trim().startsWith(fence)) fence = null;
      return;
    }
    if (fence !== null) {
      if (lang === "sh" || lang === "bash" || lang === "shell") {
        // A line can hold several commands: `$(ktrl drive path)`, pipes, `&&`.
        for (const part of line.split(/\$\(|\)|\||&&|;/)) {
          for (const p of checkKtrl(part)) problems.push(`${at}: ${p}`);
        }
        if (/^\s*\$ /.test(line)) problems.push(`${at}: no \`$\` prompt in a command block`);
      }
      return;
    }
    if (i >= body - 1 && !/^\s{4}/.test(line)) for (const p of longSentences(line)) problems.push(`${at}: ${p}`);
    if (/[–—]/.test(line)) problems.push(`${at}: en or em dash; use a hyphen or --`);
    if (/\p{Extended_Pictographic}/u.test(line)) problems.push(`${at}: emoji`);
    const prose = line.replace(/`[^`]*`/g, "").replace(/\]\([^)]*\)/g, "]");
    for (const w of banned) {
      if (new RegExp(`\\b${w}\\b`, "i").test(prose)) problems.push(`${at}: avoid "${w}"`);
    }
    if (/\[(here|this|this page|click here)\]\(/i.test(line)) problems.push(`${at}: link text says "here"; name the target`);
    for (const m of line.matchAll(/!\[([^\]]*)\]\(([^)\s]+)/g)) {
      if (m[1].trim().length < 10) problems.push(`${at}: image needs alt text that says what it shows`);
    }
    for (const m of line.replace(/`[^`]*`/g, "").matchAll(/(?<!!)\[[^\]]*\]\(([^)\s#]+)(#[^)\s]*)?\)/g)) {
      const target = m[1];
      if (/^[a-z][a-z0-9+.-]*:/i.test(target)) continue;
      if (target.includes("assets/shots/")) continue;
      if (!existsSync(join(dirname(file), target))) problems.push(`${at}: link target ${target} does not exist`);
    }
  });

  if (problems.length) {
    failed = true;
    console.log(`${file}:`);
    for (const p of problems) console.log(`  ${p}`);
  } else {
    console.log(`${file}: ok`);
  }
}
process.exit(failed ? 1 : 0);
