import { expect, setDefaultTimeout, test } from "bun:test";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { AREAS, CHECKED_FROM, drifted, driftMessage, git, keepNewLinesUnreleased, releasedEntry, sections, shapeProblems, stableNotes, stableRange } from "./changelog.ts";

// A rebase over a release commit moves a session's new line into the version
// that was just cut. The gate moved such lines back to [Unreleased] five times
// (4192cac5, b2af822e, 97aa9798, 0b2a7d72, 808391a9) before this check, and
// sessions twice after it (4f0969cb, 1d98b9b7), which is why the merge driver
// and the pre-push hook exist.

// The rebase fixtures run git and the script several times each. Under the gate's
// load one took 5.7 s and failed on bun's 5 s default.
setDefaultTimeout(60_000);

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

// [Unreleased] and new releases group lines by area and kind; 0.1.200 has the flat shape that releases before
// v0.1.176 shipped with, which stays as it is.
const BASE = `# changelog

## [Unreleased]

### Plugins

#### Features

- A

## [0.1.200] - 2026-12-01

### Features

- old
`;

const RELEASED = `# changelog

## [Unreleased]

## [0.1.201] - 2026-12-02

### Plugins

#### Features

- A

## [0.1.200] - 2026-12-01

### Features

- old
`;

// What sessions write: a line under an existing kind, a new kind in that area, and a new area.
const SESSION = BASE.replace("- A\n", "- A\n- B\n\n#### Fixes\n\n- F\n\n### Cloud\n\n#### Improvements\n\n- G\n");

const KEPT = `# changelog

## [Unreleased]

### Cloud

#### Improvements

- G

### Plugins

#### Features

- B

#### Fixes

- F

## [0.1.201] - 2026-12-02

### Plugins

#### Features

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
  const merged = RELEASED.replace("## [Unreleased]\n", "## [Unreleased]\n\n### Plugins\n\n#### Fixes\n\n- C\n").replace("- A\n", "- A\n- B\n");
  expect(keepNewLinesUnreleased(BASE, RELEASED, SESSION, merged)).toContain("## [Unreleased]\n\n### Plugins\n\n#### Features\n\n- B\n\n#### Fixes\n\n- C\n\n## [0.1.201]");
  expect(keepNewLinesUnreleased(BASE, SESSION, SESSION, SESSION)).toBe(SESSION);
});

test("[Unreleased] takes only known ### areas and #### kinds, with every line under both", () => {
  const unreleased = (body: string) => `# changelog\n\n## [Unreleased]\n\n${body}\n## [0.1.9] - x\n\n### Features\n\n- old flat line\n`;
  expect(shapeProblems(unreleased("### Plugins\n\n#### Features\n\n- a\n\n#### Fixes\n\n- b\n\n### Cloud\n\n#### Improvements\n\n- c\n"))).toEqual([]);
  expect(shapeProblems(unreleased(""))).toEqual([]);
  expect(shapeProblems(unreleased("### Features\n\n- a\n"))).toEqual(['"### Features" is not an area', '"- a" is not under a ### area and a #### kind']);
  expect(shapeProblems(unreleased("### Plugins\n\n- a\n"))).toEqual(['"- a" is not under a ### area and a #### kind']);
  expect(shapeProblems(unreleased("#### Fixes\n\n- a\n"))).toEqual(['"#### Fixes" has no ### area above it', '"- a" is not under a ### area and a #### kind']);
  expect(shapeProblems(unreleased("### Plugins\n\n#### Changes\n\n- a\n"))).toEqual(['"#### Changes" is not a kind']);
  expect(shapeProblems(unreleased("- a\n"))).toEqual(['"- a" is not under a ### area and a #### kind']);
});

test("the [Unreleased] lines in CHANGELOG.md sit under a known area and kind", () => {
  const problems = shapeProblems(readFileSync(`${root}CHANGELOG.md`, "utf8"));
  expect(problems, `areas: ${AREAS.join(", ")}`).toEqual([]);
});

const DEV = `# changelog

## [Unreleased]

### Drive

#### Fixes

- not released yet

## [0.1.212] - 2026-12-12

### Sessions

#### Fixes

- A tab no longer closes twice.

### Drive

#### Features

- Drive search finds tags.
  <!-- only macos -->
  ![search](https://example.com/search.png)

## [0.1.211] - 2026-12-11

### Drive

#### Fixes

- Folders with a space open again.

#### Features

- [CLI only] \`ktrl drive find\`.

  A second paragraph under it.

## [0.1.210] - 2026-12-10

### Drive

#### Features

- Already stable.
`;

test("stable notes merge the dev entries since the last stable by area then kind, newest first, with known issues on top", () => {
  const notes = stableNotes(DEV, "0.1.212", ["0.1.211", "0.1.212"], "2026-12-13", [{ task: "t-abc", title: "Drive search misses folders with a space." }], "0.1.210");
  expect(notes).toBe(`## [0.1.212] - 2026-12-13

<!-- stable since 0.1.210: 0.1.211 0.1.212 -->

### Known issues

- Drive search misses folders with a space. (t-abc)

### Sessions

#### Fixes

- A tab no longer closes twice.

### Drive

#### Features

- Drive search finds tags.
  <!-- only macos -->
  ![search](https://example.com/search.png)
- [CLI only] \`ktrl drive find\`.

  A second paragraph under it.

#### Fixes

- Folders with a space open again.
`);
  expect(notes, "no line from the last stable or from [Unreleased]").not.toMatch(/Already stable|not released/);
});

test("stable notes keep the shape a release's changelog.md has, so the app reads them as one release", () => {
  const notes = stableNotes(DEV, "0.1.212", ["0.1.212", "0.1.211"], "2026-12-13");
  expect(notes.startsWith("## [0.1.212] - 2026-12-13\n")).toBe(true);
  expect(notes).not.toContain("Known issues");
  expect(shapeProblems(notes.replace("## [0.1.212] - 2026-12-13", "## [Unreleased]"))).toEqual([]);
});

test("a stable covers the dev versions after the last stable; the first stable covers itself", () => {
  const tags = ["v0.1.209", "v0.1.210", "v0.1.211", "v0.1.212", "v0.1.213", "v0.2.0-rc.1"];
  expect(stableRange(tags, "0.1.210", "0.1.212")).toEqual(["0.1.211", "0.1.212"]);
  expect(stableRange(tags, undefined, "0.1.212")).toEqual(["0.1.212"]);
  expect(stableNotes(DEV, "0.1.212", ["0.1.212"], "2026-12-13")).toContain("<!-- stable first: 0.1.212 -->");
});

test("flat entries from before areas go under Other", () => {
  const flat = "## [0.1.100] - x\n\n### Fixes\n\n- old fix\n";
  expect(stableNotes(flat, "0.1.100", ["0.1.100"], "d")).toContain("### Other\n\n#### Fixes\n\n- old fix");
});
