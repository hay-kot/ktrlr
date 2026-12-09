// CHANGELOG.md rules shared by the drift test, the merge driver and the
// pre-push hook. A released version's entry is what that release shipped, so
// it stays as its `chore: release v<version>` commit wrote it, and a line
// added after a release belongs under "## [Unreleased]".
//
//   bun scripts/changelog.ts merge <base> <ours> <theirs>   git merge driver (merge.changelog.driver)
//   bun scripts/changelog.ts check [rev]                   exit 1 when a released entry drifted at rev,
//                                                          or [Unreleased] breaks the area and kind shape
//   bun scripts/changelog.ts shape <version>               exit 1 when that entry breaks it (scripts/release)
//   bun scripts/changelog.ts stable <last stable|-> <version> [stable.json]
//                                                          print the stable notes (stableNotes): every dev
//                                                          entry after <last> up to <version>, merged

import { readFileSync, writeFileSync } from "node:fs";

// Entries before this version drifted before the check came in. Their lines
// shipped in later releases, so moving them now would announce them twice.
export const CHECKED_FROM = "0.1.115";

/**
 * An entry groups its lines by the area they touch (`### Plugins`), then by kind (`#### Fixes`), so a reader sees
 * what a release changed where at a glance (AGENTS.md, "Releases"). Entries released before v0.1.176 have the kinds
 * as `###` with no area; they stay as they shipped.
 */
export const AREAS = [
  "Sessions", "Chats", "Drive", "Cloud", "Plugins", "Workflows", "Inbox", "Tasks", "Memory", "Settings",
  "Notifications", "Machines", "CLI", "Platforms", "Docs",
];
export const KINDS = ["Features", "Improvements", "Fixes"];

// The order a heading the merge driver adds takes among its siblings; the kinds rank after the areas so that an
// older flat `### Features` section still sorts the way it did.
const RANK = [...AREAS, "Features", "Fixes", "Improvements"];

/** What is wrong with the shape of an entry, [Unreleased] by default: a heading that is not a known area or kind, or a line outside one. */
export function shapeProblems(text: string, version = "Unreleased"): string[] {
  const body = blocks(text).find(block => block.version === version)?.lines ?? [];
  const problems: string[] = [];
  let area: string | null = null;
  let kind: string | null = null;
  for (const line of body) {
    if (line.startsWith("### ")) {
      area = line.slice(4).trim();
      kind = null;
      if (!AREAS.includes(area)) problems.push(`"${line}" is not an area`);
    } else if (line.startsWith("#### ")) {
      kind = line.slice(5).trim();
      if (!KINDS.includes(kind)) problems.push(`"${line}" is not a kind`);
      else if (area === null) problems.push(`"${line}" has no ### area above it`);
    } else if (line.startsWith("#")) {
      problems.push(`"${line}": only ### areas and #### kinds go under [Unreleased]`);
    } else if (line.startsWith("- ") && (area === null || kind === null)) {
      problems.push(`"${line.length > 80 ? `${line.slice(0, 80)}...` : line}" is not under a ### area and a #### kind`);
    }
  }
  return problems;
}

export const shapeMessage = (problems: string[], version = "Unreleased") =>
  [
    `CHANGELOG.md: put each [${version}] line under its area and kind, adding the headings when missing:`,
    "  ### Plugins",
    "  #### Fixes",
    "  - ...",
    `Areas: ${AREAS.join(", ")}. Kinds: ${KINDS.join(", ")}.`,
    ...problems.map(problem => `  ${problem}`),
  ].join("\n");

export function sections(text: string): Map<string, string> {
  return new Map(
    blocks(text)
      .filter(block => block.version !== null)
      .map(block => [block.version!, block.lines.join("\n").trim()]),
  );
}

export const newer = (a: string, b: string) => {
  const [x, y] = [a, b].map(v => v.split(".").map(Number));
  for (let i = 0; i < Math.max(x.length, y.length); i++) {
    if ((x[i] ?? 0) !== (y[i] ?? 0)) return (x[i] ?? 0) > (y[i] ?? 0);
  }
  return true;
};

/** The versions whose entry in `now` differs from the entry `released(version)` gives; null means unknown. */
export function drifted(now: Map<string, string>, released: (version: string) => string | null, from: string): string[] {
  return [...now.keys()]
    .filter(version => version !== "Unreleased" && newer(version, from))
    .filter(version => {
      const then = released(version);
      return then !== null && then !== now.get(version);
    });
}

export const git = (cwd: string, ...args: string[]) => {
  const run = Bun.spawnSync(["git", ...args], { cwd });
  return run.exitCode === 0 ? run.stdout.toString() : null;
};

/** The entry the release commit of `version` reachable from `rev` wrote, or null when there is none (a shallow clone). */
export function releasedEntry(cwd: string, version: string, rev = "HEAD"): string | null {
  const sha = git(cwd, "log", "-1", "--format=%H", "--fixed-strings", `--grep=chore: release v${version}`, rev)?.trim();
  const text = sha ? git(cwd, "show", `${sha}:CHANGELOG.md`) : null;
  return text === null ? null : sections(text).get(version) ?? null;
}

export const driftMessage = (versions: string[]) =>
  `CHANGELOG.md: these released entries changed after their release; move the new lines up to "## [Unreleased]": ${versions.join(", ")}`;

type Block = { head: string | null; version: string | null; lines: string[] };

function blocks(text: string): Block[] {
  const out: Block[] = [{ head: null, version: null, lines: [] }];
  for (const line of text.split("\n")) {
    const heading = /^## \[([^\]]+)\]/.exec(line);
    if (heading) out.push({ head: line, version: heading[1], lines: [] });
    else out[out.length - 1].lines.push(line);
  }
  return out;
}

const render = (all: Block[]) => all.flatMap(block => (block.head === null ? block.lines : [block.head, ...block.lines])).join("\n");

/** Where a line sits: its `###` and `####` headings, empty when it has none. */
type Place = { area: string; kind: string };
type Stray = Place & { line: string };

type Kind = { name: string; items: string[] };
type Area = { name: string; items: string[]; kinds: Kind[] };

function insertRanked<T extends { name: string }>(list: T[], item: T, order: string[]): T {
  const rank = (name: string) => {
    const at = order.indexOf(name);
    return at < 0 ? order.length : at;
  };
  const at = list.findIndex(other => rank(other.name) > rank(item.name));
  list.splice(at < 0 ? list.length : at, 0, item);
  return item;
}

function withStrays(body: string[], strays: Stray[]): string[] {
  const lead: string[] = [];
  const areas: Area[] = [];
  for (const line of body) {
    if (line.startsWith("### ")) areas.push({ name: line.slice(4).trim(), items: [], kinds: [] });
    else if (line.startsWith("#### ")) {
      if (!areas.length) areas.push({ name: "", items: [], kinds: [] });
      areas[areas.length - 1].kinds.push({ name: line.slice(5).trim(), items: [] });
    } else if (line.trim()) {
      const area = areas.at(-1);
      (area?.kinds.at(-1)?.items ?? area?.items ?? lead).push(line);
    }
  }
  for (const { area: areaName, kind: kindName, line } of strays) {
    if (!areaName && !kindName) {
      lead.push(line);
      continue;
    }
    const area = areas.find(a => a.name === areaName) ?? insertRanked(areas, { name: areaName, items: [], kinds: [] }, RANK);
    if (!kindName) {
      area.items.push(line);
      continue;
    }
    const kind = area.kinds.find(k => k.name === kindName) ?? insertRanked(area.kinds, { name: kindName, items: [] }, KINDS);
    kind.items.push(line);
  }
  const out: string[] = [];
  const chunk = (lines: string[]) => {
    if (lines.length) out.push("", ...lines);
  };
  chunk(lead);
  for (const area of areas) {
    if (area.name) chunk([`### ${area.name}`]);
    chunk(area.items);
    for (const kind of area.kinds) {
      chunk([`#### ${kind.name}`]);
      chunk(kind.items);
    }
  }
  out.push("");
  return out;
}

/**
 * Fixes a clean 3-way merge of CHANGELOG.md where one side cut a release.
 * git merges by context, so a line the other side added under [Unreleased]
 * lands in the version the release just cut. A version that only one side
 * added gets exactly the entry that side wrote, and every other line in it
 * moves to [Unreleased], under the same ### area and #### kind.
 */
export function keepNewLinesUnreleased(base: string, ours: string, theirs: string, merged: string): string {
  const before = new Set(blocks(base).map(block => block.version));
  const sides = [blocks(ours), blocks(theirs)];
  const all = blocks(merged);
  const strays: Stray[] = [];
  for (const block of all) {
    if (block.version === null || block.version === "Unreleased" || before.has(block.version)) continue;
    const cut = sides.map(side => side.find(b => b.version === block.version)).filter(b => b !== undefined);
    if (cut.length !== 1) continue;
    const released = cut[0].lines;
    const unclaimed = [...released];
    const place: Place = { area: "", kind: "" };
    for (const line of block.lines) {
      if (line.startsWith("### ")) Object.assign(place, { area: line.slice(4).trim(), kind: "" });
      else if (line.startsWith("#### ")) place.kind = line.slice(5).trim();
      const at = unclaimed.indexOf(line);
      if (at >= 0) unclaimed.splice(at, 1);
      else if (line.trim() && !line.startsWith("#")) strays.push({ ...place, line });
    }
    block.lines = [...released];
  }
  if (!strays.length) return merged;
  let unreleased = all.find(block => block.version === "Unreleased");
  if (!unreleased) {
    unreleased = { head: "## [Unreleased]", version: "Unreleased", lines: [] };
    const first = all.findIndex(block => block.version !== null);
    all.splice(first < 0 ? all.length : first, 0, unreleased);
  }
  unreleased.lines = withStrays(unreleased.lines, strays);
  return render(all);
}

function merge(base: string, ours: string, theirs: string): number {
  const texts = [base, ours, theirs].map(path => readFileSync(path, "utf8"));
  const run = Bun.spawnSync(["git", "merge-file", ours, base, theirs], { stdout: "inherit", stderr: "inherit" });
  // merge-file leaves conflict markers in `ours` and exits with the conflict count: git reports the conflict.
  if (run.exitCode !== 0) return 1;
  writeFileSync(ours, keepNewLinesUnreleased(texts[0], texts[1], texts[2], readFileSync(ours, "utf8")));
  return 0;
}

function check(rev: string): number {
  const cwd = process.cwd();
  const text = git(cwd, "show", `${rev}:CHANGELOG.md`);
  if (text === null) return 0;
  const moved = drifted(sections(text), version => releasedEntry(cwd, version, rev), CHECKED_FROM);
  if (moved.length) console.error(driftMessage(moved));
  const problems = shapeProblems(text);
  if (problems.length) console.error(shapeMessage(problems));
  return moved.length || problems.length ? 1 : 0;
}

export type KnownIssue = { task: string; title: string };

/**
 * A stable release's notes (t-2jq773p0, release channels doc section 9): every dev entry in
 * `versions` merged into one entry for `version`, by area and then kind in the AREAS and KINDS
 * order, the newest version's lines first. "Known issues" from stable.json come first. The
 * entry keeps the `## [version] - date` shape of a release's changelog.md, so the app's notes
 * parser (`update_notes::parse`) reads it as one release. A comment names the dev versions it
 * covers, for the What's New disclosure (slice 6).
 *
 * An item is its `- ` line with what belongs to it: indented lines, its `<!-- only -->` comment
 * and its media. Entries from before v0.1.176 have kinds with no area; their lines go under
 * "Other". A version with no entry adds nothing.
 */
export function stableNotes(text: string, version: string, versions: string[], date: string, known: KnownIssue[] = [], last?: string): string {
  const entries = sections(text);
  const order = [...versions].sort((a, b) => (newer(a, b) ? (a === b ? 0 : -1) : 1));
  const areas = new Map<string, Map<string, string[][]>>();
  const spotlights = new Set<string>();
  for (const v of order) {
    let area = "Other";
    let kind = "";
    let item: string[] | null = null;
    const lines = (entries.get(v) ?? "").split("\n");
    lines.forEach((line, i) => {
      const next = lines.slice(i + 1).find(l => l.trim() !== "") ?? "";
      if (line.startsWith("<!-- spotlight")) {
        spotlights.add(line.trim());
      } else if (line.startsWith("### ") && next.startsWith("#### ")) {
        area = line.slice(4).trim();
        item = null;
      } else if (line.startsWith("### ") || line.startsWith("#### ")) {
        kind = line.replace(/^#+ /, "").trim();
        if (line.startsWith("### ")) area = "Other";
        item = null;
      } else if (line.startsWith("- ")) {
        item = [line];
        const kinds = areas.get(area) ?? areas.set(area, new Map()).get(area)!;
        (kinds.get(kind) ?? kinds.set(kind, []).get(kind)!).push(item);
      } else if (item && line.trim() !== "") {
        item.push(line);
      } else if (item && line.trim() === "" && /^\s/.test(next)) {
        item.push("");
      }
    });
  }
  const rank = (list: string[]) => (name: string) => (list.includes(name) ? list.indexOf(name) : list.length);
  const byRank = (list: string[]) => (a: string, b: string) => rank(list)(a) - rank(list)(b);
  const out = [`## [${version}] - ${date}`, ""];
  out.push(`<!-- stable ${last ? `since ${last}` : "first"}: ${[...order].reverse().join(" ")} -->`, "");
  for (const spotlight of spotlights) out.push(spotlight);
  if (spotlights.size) out.push("");
  if (known.length) {
    out.push("### Known issues", "");
    for (const issue of known) out.push(`- ${issue.title} (${issue.task})`);
    out.push("");
  }
  for (const area of [...areas.keys()].sort(byRank(AREAS))) {
    out.push(`### ${area}`, "");
    const kinds = areas.get(area)!;
    for (const kind of [...kinds.keys()].sort(byRank(KINDS))) {
      out.push(`#### ${kind}`, "");
      for (const item of kinds.get(kind)!) out.push(...item);
      out.push("");
    }
  }
  return `${out.join("\n").trimEnd()}\n`;
}

/** The dev versions a stable after `last` covers, from the tags; the first stable covers itself. */
export function stableRange(tags: string[], last: string | undefined, version: string): string[] {
  if (!last) return [version];
  return tags
    .map(t => t.replace(/^v/, ""))
    .filter(v => /^\d+\.\d+\.\d+$/.test(v) && newer(version, v) && !newer(last, v));
}

if (import.meta.main) {
  const [command, ...args] = process.argv.slice(2);
  if (command === "merge" && args.length === 3) process.exit(merge(args[0], args[1], args[2]));
  if (command === "check" && args.length <= 1) process.exit(check(args[0] ?? "HEAD"));
  if (command === "shape" && args.length === 1) {
    const problems = shapeProblems(readFileSync("CHANGELOG.md", "utf8"), args[0]);
    if (problems.length) console.error(shapeMessage(problems, args[0]));
    process.exit(problems.length ? 1 : 0);
  }
  if (command === "stable" && (args.length === 2 || args.length === 3)) {
    const [last, version, manifest] = args;
    const stable = manifest ? JSON.parse(readFileSync(manifest, "utf8")) : {};
    const tags = (git(".", "tag", "--list", "v*") ?? "").split("\n").filter(Boolean);
    const date = (stable.promoted ?? new Date().toISOString()).slice(0, 10);
    process.stdout.write(stableNotes(readFileSync("CHANGELOG.md", "utf8"), version, stableRange(tags, last === "-" ? undefined : last, version), date, stable.known_issues ?? [], last === "-" ? undefined : last));
    process.exit(0);
  }
  console.error("usage: bun scripts/changelog.ts merge <base> <ours> <theirs> | check [rev] | shape <version> | stable <last stable|-> <version> [stable.json]");
  process.exit(2);
}
