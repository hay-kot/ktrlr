// Writes the llms.txt section list in zensical.toml from the nav and each
// page's `description` front matter, so llms.txt lists the pages in reading
// order with one line each, and a new page shows up there once it is in the
// nav. sync.mts runs it before every build; commit the result when it changes.
//
// Only the tabs in `tabs` go in: the reference pages are too large for
// llms-full.txt (the agent guide alone is 400k), so llms.txt links them
// from its description instead.

import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";

const here = import.meta.dirname;
const tabs = ["Get started", "Agents", "Putting it together", "Guides", "Concepts"];
const begin = "# BEGIN llms.txt sections: written by site/llms.mts from the nav and page descriptions.";
const end = "# END llms.txt sections";

function description(page: string): string {
  const text = readFileSync(join(here, "docs", page), "utf8");
  const front = text.match(/^---\n([\s\S]*?)\n---/);
  const line = front?.[1].match(/^description:\s*(.+)$/m);
  if (!line) throw new Error(`${page} has no description in its front matter`);
  return line[1].trim().replace(/^["']|["']$/g, "");
}

// The nav keeps one entry per line: a tab opens with `  { "Tab" = [` at two
// spaces, and pages are `"path.md"` or `{ "Title" = "path.md" }` inside it.
export function navPages(toml: string): Map<string, string[]> {
  const nav = toml.match(/^nav = \[\n([\s\S]*?)^\]/m);
  if (!nav) throw new Error("zensical.toml has no nav");
  const out = new Map<string, string[]>();
  let tab: string | null = null;
  for (const line of nav[1].split("\n")) {
    const opens = line.match(/^ {2}\{ "([^"]+)" = \[/);
    if (opens) {
      tab = opens[1];
      out.set(tab, []);
      continue;
    }
    if (/^ {2}\{ "[^"]+" = "/.test(line)) {
      tab = null;
      continue;
    }
    const page = line.match(/"([^"]+\.md)"\s*\}?,?\s*$/);
    // Synced reference pages (docs/) can sit in a guide group; they stay out.
    if (tab && page && !page[1].startsWith("docs/")) out.get(tab)!.push(page[1]);
  }
  return out;
}

export function writeLlmsSections(tomlPath = join(here, "zensical.toml")): boolean {
  const toml = readFileSync(tomlPath, "utf8");
  const pages = navPages(toml);
  const quote = (s: string) => JSON.stringify(s);
  const lines = [begin, "[project.plugins.llmstxt.sections]"];
  for (const tab of tabs) {
    const list = pages.get(tab);
    if (!list?.length) continue;
    lines.push(`${quote(tab)} = [`);
    for (const page of list) lines.push(`  { ${quote(page)} = ${quote(description(page))} },`);
    lines.push("]");
  }
  lines.push(end);
  const block = lines.join("\n");
  const start = toml.indexOf(begin);
  const stop = toml.indexOf(end);
  if (start < 0 || stop < 0) throw new Error(`zensical.toml needs the "${begin}" and "${end}" lines at its end`);
  const next = toml.slice(0, start) + block + toml.slice(stop + end.length);
  if (next === toml) return false;
  writeFileSync(tomlPath, next);
  return true;
}
