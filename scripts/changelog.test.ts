import { expect, test } from "bun:test";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { CHECKED_FROM, drifted, driftMessage, git, keepNewLinesUnreleased, releasedEntry, sections } from "./changelog.ts";

// A rebase over a release commit moves a session's new line into the version
// that was just cut. The gate moved such lines back to [Unreleased] five times
// (4192cac5, b2af822e, 97aa9798, 0b2a7d72, 808391a9) before this check, and
// sessions twice after it (4f0969cb, 1d98b9b7), which is why the merge driver
// and the pre-push hook exist.

const root = new URL("..", import.meta.url).pathname;
const script = join(root, "scripts/changelog.ts");

test("released CHANGELOG entries stay as their release commit wrote them", () => {
  const now = sections(readFileSync(`${root}CHANGELOG.md`, "utf8"));
  let checked = 0;
  const released = (version: string) => {
    // A shallow checkout (CI) has no release commits: those versions go unchecked.
    const entry = releasedEntry(root, version);
    if (entry !== null) checked++;
    return entry;
  };
  const moved = drifted(now, released, CHECKED_FROM);
  expect(moved, driftMessage(moved)).toEqual([]);
  if (git(root, "rev-parse", "--is-shallow-repository")?.trim() === "false") {
    expect(checked, "a full clone finds the release commits").toBeGreaterThan(0);
  }
});

test("an entry counts as drifted only when it differs from its release, from the first checked version", () => {
  const now = sections("## [Unreleased]\n\n- new\n\n## [0.2.0] - x\n\n- a\n- late\n\n## [0.1.9] - x\n\n- old\n\n## [0.1.10] - x\n\n- b\n");
  const then: Record<string, string | null> = { "0.2.0": "- a", "0.1.9": "- older", "0.1.10": null };
  expect(drifted(now, v => then[v] ?? null, "0.1.10")).toEqual(["0.2.0"]);
});

const BASE = `# changelog

## [Unreleased]

### Features

- A

## [0.1.200] - 2026-12-01

### Features

- old
`;

const RELEASED = `# changelog

## [Unreleased]

## [0.1.201] - 2026-12-02

### Features

- A

## [0.1.200] - 2026-12-01

### Features

- old
`;

// What sessions write: a line under an existing subsection and a new subsection.
const SESSION = BASE.replace("- A\n", "- A\n- B\n\n### Fixes\n\n- F\n");

const KEPT = `# changelog

## [Unreleased]

### Features

- B

### Fixes

- F

## [0.1.201] - 2026-12-02

### Features

- A

## [0.1.200] - 2026-12-01

### Features

- old
`;

function fixture() {
  const dir = mkdtempSync(join(tmpdir(), "ktrlr-changelog-"));
  const sh = (...args: string[]) => {
    const run = Bun.spawnSync(["git", "-c", "commit.gpgsign=false", "-c", "user.name=Test", "-c", "user.email=test@example.com", ...args], { cwd: dir });
    return { ok: run.exitCode === 0, out: run.stdout.toString() + run.stderr.toString() };
  };
  const commit = (text: string, message: string) => {
    writeFileSync(join(dir, "CHANGELOG.md"), text);
    sh("add", "-A");
    expect(sh("commit", "-qm", message).ok).toBe(true);
  };
  sh("init", "-q", "-b", "main");
  writeFileSync(join(dir, ".gitattributes"), "CHANGELOG.md merge=changelog\n");
  commit(BASE, "start");
  sh("checkout", "-qb", "session");
  commit(SESSION, "feat: b");
  sh("checkout", "-q", "main");
  commit(RELEASED, "chore: release v0.1.201");
  sh("checkout", "-q", "session");
  const check = () => Bun.spawnSync(["bun", script, "check", "HEAD"], { cwd: dir, stderr: "pipe" });
  return { dir, sh, check, changelog: () => readFileSync(join(dir, "CHANGELOG.md"), "utf8") };
}

test("without the merge driver a rebase over a release moves new lines into the release, and check fails", () => {
  const repo = fixture();
  try {
    expect(repo.sh("rebase", "-q", "main").ok).toBe(true);
    expect(sections(repo.changelog()).get("0.1.201")).toContain("- B");
    const check = repo.check();
    expect(check.exitCode).toBe(1);
    expect(check.stderr.toString()).toContain("0.1.201");
  } finally {
    rmSync(repo.dir, { recursive: true, force: true });
  }
});

test("with the merge driver a rebase over a release keeps new lines under [Unreleased]", () => {
  const repo = fixture();
  try {
    repo.sh("config", "merge.changelog.driver", `bun ${script} merge %O %A %B`);
    const rebase = repo.sh("rebase", "-q", "main");
    expect(rebase.ok, rebase.out).toBe(true);
    expect(repo.changelog()).toBe(KEPT);
    expect(repo.check().exitCode).toBe(0);
  } finally {
    rmSync(repo.dir, { recursive: true, force: true });
  }
});

test("the driver puts strays after lines already under [Unreleased] and leaves a merge with no new version alone", () => {
  const merged = RELEASED.replace("## [Unreleased]\n", "## [Unreleased]\n\n### Fixes\n\n- C\n").replace("- A\n", "- A\n- B\n");
  expect(keepNewLinesUnreleased(BASE, RELEASED, SESSION, merged)).toContain("## [Unreleased]\n\n### Features\n\n- B\n\n### Fixes\n\n- C\n\n## [0.1.201]");
  expect(keepNewLinesUnreleased(BASE, SESSION, SESSION, SESSION)).toBe(SESSION);
});
