// Prints the docs coverage table from features.yml and lists the gaps: rows
// whose page is missing, rows marked page or verified whose file does not
// exist, and the Features entries in the changelog's [Unreleased] section,
// each of which should have a features.yml row and a page before release.
//
// Usage: bun site/coverage.mts [--gaps] [--strict]
//   --gaps    print only the gaps
//   --strict  exit 1 when a page marked page or verified does not exist

import { existsSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { syncedPages } from "./synced-pages.mts";

type Feature = { id: string; area: string; title: string; page: string; status: string; media: string; since: string };

const here = import.meta.dirname;
const root = join(here, "..");
const args = new Set(process.argv.slice(2));

// features.yml keeps one flow mapping per line, so a line parser is enough
// and the site needs no YAML dependency.
function parseFeatures(text: string): Feature[] {
  const rows: Feature[] = [];
  for (const line of text.split("\n")) {
    const m = line.match(/^\s*-\s*\{(.*)\}\s*$/);
    if (!m) continue;
    const row: Record<string, string> = {};
    for (const part of m[1].split(/,\s*(?=[a-z]+:)/)) {
      const i = part.indexOf(":");
      row[part.slice(0, i).trim()] = part.slice(i + 1).trim();
    }
    rows.push(row as Feature);
  }
  return rows;
}

const features = parseFeatures(readFileSync(join(here, "features.yml"), "utf8"));
const syncSources = Object.fromEntries(Object.entries(syncedPages).map(([src, dest]) => [dest, src]));
const pageFile = (page: string) => {
  const path = page.split("#")[0];
  const source = syncSources[path];
  return source ? join(root, source) : join(here, "docs", path);
};

const gaps: string[] = [];
let broken = 0;
for (const f of features) {
  const exists = existsSync(pageFile(f.page));
  if ((f.status === "page" || f.status === "verified") && !exists) {
    gaps.push(`${f.id}: marked ${f.status} but ${f.page} does not exist`);
    broken++;
  } else if (f.status === "missing" || f.status === "guide-only") {
    gaps.push(`${f.id}: ${f.status}, wants ${f.page}`);
  }
}

const changelog = readFileSync(join(root, "CHANGELOG.md"), "utf8");
const unreleased = changelog.split(/^## \[/m).find((s) => s.startsWith("Unreleased]")) ?? "";
let kind = "";
for (const line of unreleased.split("\n")) {
  const h = line.match(/^#### (.+)/);
  if (h) kind = h[1].trim();
  if (kind === "Features" && line.startsWith("- ")) {
    gaps.push(`unreleased feature, check its row and page: ${line.slice(2, 100)}...`);
  }
}

if (!args.has("--gaps")) {
  console.log("| Area | Feature | Page | Status | Media |\n| --- | --- | --- | --- | --- |");
  for (const f of features) console.log(`| ${f.area} | ${f.title} | ${f.page} | ${f.status} | ${f.media} |`);
  const count = (s: string) => features.filter((f) => f.status === s).length;
  console.log(`\n${features.length} features: ${count("verified")} verified, ${count("page")} page, ${count("guide-only")} guide-only, ${count("missing")} missing.\n`);
}
for (const g of gaps) console.log(`gap: ${g}`);
if (args.has("--strict") && broken > 0) process.exit(1);
