import { expect, test } from "bun:test";
import { readFileSync } from "node:fs";

// A released version's CHANGELOG entry is what that release shipped, so it
// stays as its `chore: release v<version>` commit wrote it. A line added after
// a release belongs under "## [Unreleased]". A rebase over a release commit
// moves a session's new line into the version that was just cut, and the gate
// moved such lines back to [Unreleased] five times (4192cac5, b2af822e,
// 97aa9798, 0b2a7d72, 808391a9).

const root = new URL("..", import.meta.url).pathname;

// Entries before this version drifted before the check came in. Their lines
// shipped in later releases, so moving them now would announce them twice.
const CHECKED_FROM = "0.1.115";

export function sections(text: string): Map<string, string> {
  const out = new Map<string, string[]>();
  let current: string[] | null = null;
  for (const line of text.split("\n")) {
    const heading = /^## \[([^\]]+)\]/.exec(line);
    if (heading) {
      current = [];
      out.set(heading[1], current);
    } else if (current) {
      current.push(line);
    }
  }
  return new Map([...out].map(([version, lines]) => [version, lines.join("\n").trim()]));
}

const newer = (a: string, b: string) => {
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

const git = (...args: string[]) => {
  const run = Bun.spawnSync(["git", ...args], { cwd: root });
  return run.exitCode === 0 ? run.stdout.toString() : null;
};

test("released CHANGELOG entries stay as their release commit wrote them", () => {
  const now = sections(readFileSync(`${root}CHANGELOG.md`, "utf8"));
  let checked = 0;
  const released = (version: string) => {
    // A shallow checkout (CI) has no release commits: those versions go unchecked.
    const sha = git("log", "-1", "--format=%H", "--fixed-strings", `--grep=chore: release v${version}`)?.trim();
    const text = sha ? git("show", `${sha}:CHANGELOG.md`) : null;
    const entry = text === null ? null : sections(text).get(version) ?? null;
    if (entry !== null) checked++;
    return entry;
  };
  const moved = drifted(now, released, CHECKED_FROM);
  expect(moved, `these entries changed after their release; move the new lines up to "## [Unreleased]": ${moved.join(", ")}`).toEqual([]);
  if (git("rev-parse", "--is-shallow-repository")?.trim() === "false") {
    expect(checked, "a full clone finds the release commits").toBeGreaterThan(0);
  }
});

test("an entry counts as drifted only when it differs from its release, from the first checked version", () => {
  const now = sections("## [Unreleased]\n\n- new\n\n## [0.2.0] - x\n\n- a\n- late\n\n## [0.1.9] - x\n\n- old\n\n## [0.1.10] - x\n\n- b\n");
  const then: Record<string, string | null> = { "0.2.0": "- a", "0.1.9": "- older", "0.1.10": null };
  expect(drifted(now, v => then[v] ?? null, "0.1.10")).toEqual(["0.2.0"]);
});
