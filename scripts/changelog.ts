// CHANGELOG.md rules shared by the drift test, the merge driver and the
// pre-push hook. A released version's entry is what that release shipped, so
// it stays as its `chore: release v<version>` commit wrote it, and a line
// added after a release belongs under "## [Unreleased]".
//
//   bun scripts/changelog.ts merge <base> <ours> <theirs>   git merge driver (merge.changelog.driver)
//   bun scripts/changelog.ts check [rev]                   exit 1 when a released entry drifted at rev

import { readFileSync, writeFileSync } from "node:fs";

// Entries before this version drifted before the check came in. Their lines
// shipped in later releases, so moving them now would announce them twice.
export const CHECKED_FROM = "0.1.115";

const SUBSECTIONS = ["Features", "Fixes", "Improvements"];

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

type Stray = { subsection: string; line: string };

function withStrays(body: string[], strays: Stray[]): string[] {
  const lead: string[] = [];
  const subs: { name: string; items: string[] }[] = [];
  for (const line of body) {
    if (line.startsWith("### ")) subs.push({ name: line.slice(4).trim(), items: [] });
    else if (line.trim()) (subs.length ? subs[subs.length - 1].items : lead).push(line);
  }
  for (const { subsection, line } of strays) {
    if (!subsection) {
      lead.push(line);
      continue;
    }
    let sub = subs.find(s => s.name === subsection);
    if (!sub) {
      sub = { name: subsection, items: [] };
      const rank = (name: string) => {
        const at = SUBSECTIONS.indexOf(name);
        return at < 0 ? SUBSECTIONS.length : at;
      };
      const at = subs.findIndex(s => rank(s.name) > rank(subsection));
      subs.splice(at < 0 ? subs.length : at, 0, sub);
    }
    sub.items.push(line);
  }
  const out: string[] = [];
  const chunk = (lines: string[]) => {
    if (lines.length) out.push("", ...lines);
  };
  chunk(lead);
  for (const sub of subs) {
    chunk([`### ${sub.name}`]);
    chunk(sub.items);
  }
  out.push("");
  return out;
}

/**
 * Fixes a clean 3-way merge of CHANGELOG.md where one side cut a release.
 * git merges by context, so a line the other side added under [Unreleased]
 * lands in the version the release just cut. A version that only one side
 * added gets exactly the entry that side wrote, and every other line in it
 * moves to [Unreleased], under the same ### subsection.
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
    let subsection = "";
    for (const line of block.lines) {
      if (line.startsWith("### ")) subsection = line.slice(4).trim();
      const at = unclaimed.indexOf(line);
      if (at >= 0) unclaimed.splice(at, 1);
      else if (line.trim() && !line.startsWith("### ")) strays.push({ subsection, line });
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
  if (!moved.length) return 0;
  console.error(driftMessage(moved));
  return 1;
}

if (import.meta.main) {
  const [command, ...args] = process.argv.slice(2);
  if (command === "merge" && args.length === 3) process.exit(merge(args[0], args[1], args[2]));
  if (command === "check" && args.length <= 1) process.exit(check(args[0] ?? "HEAD"));
  console.error("usage: bun scripts/changelog.ts merge <base> <ours> <theirs> | check [rev]");
  process.exit(2);
}
