// Promotes a dev release to the stable channel, or withdraws a stable one (t-nularfv5,
// .hive/design-docs/2026-12-09-release-channels.html, sections 3, 5 and 10).
//
//   mise run promote <version> [--dry-run] [--yes] [--known <task id>]...
//   mise run promote --withdraw <version> "<reason>" [--dry-run] [--yes]
//
// Promotion is manual and Hayden's call (approval #199): the report informs and blocks nothing.
// It builds nothing: stable points at the same release, the same bytes dev got. It refuses a
// version that is not newer than the current stable (no downgrade, #199) and a release whose
// assets do not match its latest.json. --dry-run reads and checks everything and writes nothing.
// Manifests are unsigned for now (#199). It also uploads stable-<version>.md, the dev notes the
// stable covers merged into one entry (`changelog.ts stable`, section 9).
//
// Environment: REPO (owner/name, default hay-kot/ktrlr).

import { createHash } from "node:crypto";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { basename, join } from "node:path";
import { stableNotes, stableRange } from "./changelog.ts";

export type Manifest = Record<string, any> & { version: string; targets: Record<string, { url: string; sha256: string }> };
export type HistoryEntry = { version: string; promoted: string; manifest: Manifest };
export type Withdrawn = { version: string; reason: string; at: string };
export type Task = { id: string; title: string; status: string; tags: string[] };

/** Needed in every release's latest.json before it can be stable: each install path has its target. */
export const REQUIRED = { targets: ["macos-aarch64", "linux-x86_64", "linux-aarch64"], ktrl: ["linux-x86_64", "linux-aarch64"] };

export function parseVersion(v: string): number[] {
  if (!/^\d+\.\d+\.\d+$/.test(v)) throw new Error(`${v} is not a release version (x.y.z)`);
  return v.split(".").map(Number);
}

export function compareVersions(a: string, b: string): number {
  const [x, y] = [parseVersion(a), parseVersion(b)];
  for (let i = 0; i < 3; i++) if (x[i] !== y[i]) return x[i] - y[i];
  return 0;
}

/** The registry crates in a Cargo.lock, name to version. Workspace crates have no source and are left out. */
export function lockPackages(text: string): Map<string, string> {
  const packages = new Map<string, string>();
  for (const block of text.split("[[package]]").slice(1)) {
    const name = block.match(/^name = "([^"]+)"/m)?.[1];
    const version = block.match(/^version = "([^"]+)"/m)?.[1];
    if (name && version && /^source = /m.test(block)) {
      const key = packages.has(name) ? `${name}@${version}` : name;
      packages.set(key, version);
    }
  }
  return packages;
}

export function lockChanges(before: string, after: string): string[] {
  const [old, now] = [lockPackages(before), lockPackages(after)];
  const lines: string[] = [];
  for (const [name, version] of now) {
    const was = old.get(name);
    if (was === undefined) lines.push(`+ ${name} ${version}`);
    else if (was !== version) lines.push(`~ ${name} ${was} -> ${version}`);
  }
  for (const [name, version] of old) if (!now.has(name)) lines.push(`- ${name} ${version}`);
  return lines.sort((a, b) => a.slice(2).localeCompare(b.slice(2)));
}

function tagValue(task: Task, key: string): string | undefined {
  const tag = task.tags.find((t) => t.toLowerCase().startsWith(`${key}:`));
  return tag?.slice(key.length + 1);
}

/**
 * The regressions that affect `version`: tagged `regression` and `affects:<v>` with v at or below it,
 * and not fixed in a version at or below it (`fixed-in:<v>`). A cancelled task is not a regression.
 * One with no `affects:` is listed too: nobody knows where it started.
 */
export function regressionsIn(tasks: Task[], version: string): Task[] {
  return tasks.filter((task) => {
    if (task.status === "cancelled" || !task.tags.some((t) => t.toLowerCase() === "regression")) return false;
    const affects = tagValue(task, "affects");
    const fixed = tagValue(task, "fixed-in");
    if (affects && compareVersions(affects, version) > 0) return false;
    if (fixed && compareVersions(fixed, version) <= 0) return false;
    if (!fixed && task.status === "done") return false;
    return true;
  });
}

/** The dev releases a stable covers: after `last` (none for the first stable), up to and with `version`. */
export function covered(tags: string[], last: string | undefined, version: string): string[] {
  return tags
    .map((t) => t.replace(/^v/, ""))
    .filter((v) => /^\d+\.\d+\.\d+$/.test(v))
    .filter((v) => compareVersions(v, version) <= 0 && (!last || compareVersions(v, last) > 0))
    .sort(compareVersions);
}

/** The assets a manifest names, by file name, with their sha256. */
export function namedAssets(manifest: Manifest): Map<string, string> {
  const assets = new Map<string, string>();
  for (const group of [manifest.targets, manifest.ktrl ?? {}]) {
    for (const entry of Object.values(group) as { url: string; sha256: string }[]) assets.set(basename(entry.url), entry.sha256);
  }
  return assets;
}

export function missingTargets(manifest: Manifest): string[] {
  return [
    ...REQUIRED.targets.filter((t) => !manifest.targets?.[t]?.sha256).map((t) => `targets.${t}`),
    ...REQUIRED.ktrl.filter((t) => !manifest.ktrl?.[t]?.sha256).map((t) => `ktrl.${t}`),
  ];
}

/** stable.json for `latest`: its fields, when it was promoted, the known issues and the withdrawn versions. */
export function stableManifest(latest: Manifest, released: string, promoted: string, known: Task[], withdrawn: Withdrawn[]): Manifest {
  return {
    ...latest,
    released: latest.released ?? released,
    promoted,
    known_issues: known.map((task) => ({ task: task.id.replace(/^local\//, ""), title: task.title })),
    withdrawn,
  };
}

/**
 * Withdrawing `version`: stable.json goes back to the newest earlier stable that is not withdrawn,
 * with the withdrawn list. Installs never move back (#199); this only stops new installs and
 * updates from taking it, and tells the installs on it why.
 */
export function withdrawal(history: HistoryEntry[], current: Manifest | undefined, version: string, reason: string, at: string): Manifest {
  if (!history.some((entry) => entry.version === version)) throw new Error(`${version} was never stable`);
  const withdrawn = [...(current?.withdrawn ?? []).filter((w: Withdrawn) => w.version !== version), { version, reason, at }];
  const gone = new Set(withdrawn.map((w) => w.version));
  const back = history
    .filter((entry) => compareVersions(entry.version, version) < 0 && !gone.has(entry.version))
    .sort((a, b) => compareVersions(b.version, a.version))[0];
  if (!back) throw new Error(`no earlier stable to point back to; fix forward and promote a newer version`);
  return { ...back.manifest, channel: "stable", withdrawn };
}

export type Report = {
  version: string;
  last?: string;
  publishedAt: string;
  now: Date;
  covered: string[];
  regressions: Task[];
  lock: string[] | undefined;
  core: [string, string] | undefined;
  known: Task[];
};

export function report(r: Report): string {
  const hours = Math.floor((r.now.getTime() - Date.parse(r.publishedAt)) / 3_600_000);
  const age = hours >= 48 ? `${Math.floor(hours / 24)} days` : `${hours} hours`;
  const lines = [
    `Promote ${r.version} to stable`,
    `  on dev:        ${age} (released ${r.publishedAt})`,
    `  last stable:   ${r.last ?? "none, this is the first stable"}`,
    `  dev releases:  ${r.covered.length}${r.covered.length ? ` (${r.covered[0]} .. ${r.covered.at(-1)})` : ""}`,
    `  regressions:   ${r.regressions.length ? "" : "none open that affect it"}`,
    ...r.regressions.map((t) => `    ${t.id} ${t.title} [${t.tags.filter((g) => /^(affects|fixed-in):/i.test(g)).join(" ") || "no affects: tag"}]`),
    `  known issues:  ${r.known.length ? r.known.map((t) => t.id).join(", ") : "none (add with --known <task id>)"}`,
    `  herdr-core:    ${!r.core ? "no baseline" : r.core[0] === r.core[1] ? `${r.core[1]} (unchanged)` : `${r.core[0]} -> ${r.core[1]}`}`,
    `  dependencies:  ${r.lock === undefined ? "no baseline (first stable)" : r.lock.length ? `${r.lock.length} crate changes` : "no crate changes"}`,
    ...(r.lock ?? []).map((line) => `    ${line}`),
  ];
  return lines.join("\n");
}

// ---- running it ----

export type Runner = (cmd: string[]) => { code: number; out: string };

const spawn: Runner = (cmd) => {
  const run = Bun.spawnSync(cmd, { stdout: "pipe", stderr: "pipe" });
  return { code: run.exitCode ?? 1, out: run.stdout.toString() + (run.exitCode ? run.stderr.toString() : "") };
};

export type Options = { version: string; dryRun: boolean; yes: boolean; known: string[]; withdraw?: string; repo: string };

export function parseArgs(args: string[]): Options {
  const options: Options = { version: "", dryRun: false, yes: false, known: [], repo: process.env.REPO || "hay-kot/ktrlr" };
  const positional: string[] = [];
  let withdraw = false;
  for (let i = 0; i < args.length; i++) {
    const arg = args[i];
    if (arg === "--dry-run") options.dryRun = true;
    else if (arg === "--yes") options.yes = true;
    else if (arg === "--known") options.known.push(args[++i] ?? "");
    else if (arg === "--withdraw") withdraw = true;
    else if (arg.startsWith("-")) throw new Error(`unknown option ${arg}`);
    else positional.push(arg);
  }
  if (withdraw) {
    if (positional.length !== 2 || !positional[1].trim()) throw new Error(`usage: mise run promote --withdraw <version> "<reason>"`);
    if (options.known.length) throw new Error("--known is for a promotion");
    options.withdraw = positional[1].trim();
  } else if (positional.length !== 1) {
    throw new Error("usage: mise run promote <version> [--dry-run] [--yes] [--known <task id>]...");
  }
  options.version = positional[0].replace(/^v/, "");
  parseVersion(options.version);
  return options;
}

export type Io = { run: Runner; now: () => Date; confirm: (question: string) => boolean; log: (line: string) => void; script: string };

function must(io: Io, cmd: string[], what: string): string {
  const result = io.run(cmd);
  if (result.code !== 0) throw new Error(`${what} failed: ${result.out.trim()}`);
  return result.out;
}

function download(io: Io, repo: string, tag: string, name: string, dir: string): string | undefined {
  const result = io.run(["gh", "release", "download", tag, "-R", repo, "-p", name, "-D", dir, "--clobber"]);
  return result.code === 0 ? readFileSync(join(dir, name), "utf8") : undefined;
}

function regressionTasks(io: Io): Task[] {
  return JSON.parse(must(io, ["ktrl", "task", "list", "--tag", "regression", "--status", "all"], "ktrl task list")).tasks;
}

/** Runs a promotion or a withdrawal. Returns the manifest it wrote (or would write on a dry run). */
export function promote(options: Options, io: Io): Manifest {
  const { repo, version } = options;
  const work = mkdtempSync(join(tmpdir(), "promote-"));
  try {
    const current = download(io, repo, "channels", "stable.json", work);
    const stable: Manifest | undefined = current ? JSON.parse(current) : undefined;
    const historyText = download(io, repo, "channels", "stable-history.json", work);
    const history: HistoryEntry[] = historyText ? JSON.parse(historyText) : [];

    if (options.withdraw !== undefined) {
      const manifest = withdrawal(history, stable, version, options.withdraw, io.now().toISOString());
      io.log(`Withdraw ${version}: "${options.withdraw}". stable.json goes back to ${manifest.version}; installs on ${version} stay and show the reason.`);
      if (options.dryRun) return manifest;
      if (!options.yes && !io.confirm(`Withdraw ${version}?`)) throw new Error("stopped: nothing written");
      const file = join(work, "stable.json");
      writeFileSync(file, JSON.stringify(manifest));
      must(io, ["gh", "release", "upload", "channels", file, "--clobber", "-R", repo], "upload stable.json");
      must(io, ["gh", "release", "edit", `v${version}`, "-R", repo, "--title", `ktrlr ${version} (withdrawn)`], "retitle the release");
      io.log(`stable -> ${manifest.version}; ${version} withdrawn`);
      return manifest;
    }

    if (stable && compareVersions(version, stable.version) <= 0) {
      throw new Error(compareVersions(version, stable.version) === 0 ? `${version} is already stable` : `${version} is older than stable ${stable.version}; a channel never moves back`);
    }
    const pulled = (stable?.withdrawn ?? []).find((w: Withdrawn) => w.version === version);
    if (pulled) throw new Error(`${version} was withdrawn ("${pulled.reason}"); promote a newer version`);
    const tag = `v${version}`;
    const view = JSON.parse(must(io, ["gh", "release", "view", tag, "-R", repo, "--json", "publishedAt"], `gh release view ${tag}`));
    const latestText = download(io, repo, tag, "latest.json", work);
    if (!latestText) throw new Error(`${tag} has no latest.json`);
    const latest: Manifest = JSON.parse(latestText);
    if (latest.version !== version) throw new Error(`${tag}'s latest.json names ${latest.version}`);
    const missing = missingTargets(latest);
    if (missing.length) throw new Error(`${tag}'s latest.json lacks ${missing.join(", ")}: wait for release-platforms or rerun it`);

    for (const [name, sha] of namedAssets(latest)) {
      if (io.run(["gh", "release", "download", tag, "-R", repo, "-p", name, "-D", work, "--clobber"]).code !== 0) throw new Error(`${tag} has no asset ${name}`);
      const actual = createHash("sha256").update(readFileSync(join(work, name))).digest("hex");
      if (actual !== sha) throw new Error(`${name}: sha256 ${actual} is not ${sha} in latest.json`);
      rmSync(join(work, name));
    }

    io.run(["git", "fetch", "--quiet", "--tags", "origin"]);
    const tags = must(io, ["git", "tag", "--list", "v*"], "git tag").split("\n").filter(Boolean);
    const last = stable?.version;
    const show = (ref: string, path: string) => {
      const result = io.run(["git", "show", `${ref}:${path}`]);
      return result.code === 0 ? result.out : undefined;
    };
    const lockNow = show(tag, "Cargo.lock");
    const lockThen = last ? show(`v${last}`, "Cargo.lock") : undefined;
    const coreNow = show(tag, "distribution/core-pin")?.trim();
    const coreThen = last ? show(`v${last}`, "distribution/core-pin")?.trim() : undefined;
    const tasks = regressionTasks(io);
    const known = options.known.map((id) => JSON.parse(must(io, ["ktrl", "task", "show", id], `ktrl task show ${id}`)).task as Task);
    io.log(
      report({
        version,
        last,
        publishedAt: view.publishedAt,
        now: io.now(),
        covered: covered(tags, last, version),
        regressions: regressionsIn(tasks, version),
        lock: lockNow && lockThen ? lockChanges(lockThen, lockNow) : undefined,
        core: coreNow && coreThen ? [coreThen, coreNow] : coreNow ? [coreNow, coreNow] : undefined,
        known,
      }),
    );
    const promoted = io.now().toISOString();
    const manifest = stableManifest(latest, view.publishedAt, promoted, known, stable?.withdrawn ?? []);
    // The notes come from the tag's CHANGELOG.md: every dev entry the stable covers is in it.
    const changelog = show(tag, "CHANGELOG.md");
    if (!changelog) throw new Error(`${tag} has no CHANGELOG.md`);
    const notes = stableNotes(changelog, version, stableRange(tags, last, version), promoted.slice(0, 10), manifest.known_issues, last);
    if (options.dryRun) {
      io.log(`dry run: assets checked, nothing written. stable.json would be:\n${JSON.stringify({ ...manifest, channel: "stable" })}`);
      io.log(`stable-${version}.md would be:\n${notes}`);
      return manifest;
    }
    if (!options.yes && !io.confirm(`Promote ${version} to stable?`)) throw new Error("stopped: nothing written");

    const file = join(work, "promoted.json");
    writeFileSync(file, JSON.stringify(manifest));
    must(io, [io.script, "stable", file], "scripts/channel-publish stable");
    const notesFile = join(work, `stable-${version}.md`);
    writeFileSync(notesFile, notes);
    must(io, ["gh", "release", "upload", "channels", notesFile, "--clobber", "-R", repo], `upload stable-${version}.md`);
    const historyFile = join(work, "stable-history.json");
    writeFileSync(historyFile, JSON.stringify([...history, { version, promoted, manifest: { ...manifest, channel: "stable" } }]));
    must(io, ["gh", "release", "upload", "channels", historyFile, "--clobber", "-R", repo], "upload stable-history.json");
    must(io, ["gh", "release", "edit", tag, "-R", repo, "--title", `ktrlr ${version} (stable)`], "retitle the release");
    io.log(`stable -> ${version}`);
    return manifest;
  } finally {
    rmSync(work, { recursive: true, force: true });
  }
}

if (import.meta.main) {
  try {
    const options = parseArgs(process.argv.slice(2));
    promote(options, {
      run: spawn,
      now: () => new Date(),
      confirm: (question) => {
        if (!process.stdin.isTTY) throw new Error(`${question} needs an answer: run it in a terminal or pass --yes`);
        return (prompt(`${question} [y/N]`) ?? "").trim().toLowerCase() === "y";
      },
      log: (line) => console.log(line),
      script: join(import.meta.dir, "channel-publish"),
    });
  } catch (error) {
    console.error(`promote: ${(error as Error).message}`);
    process.exit(1);
  }
}
