import { describe, expect, test } from "bun:test";
import { createHash } from "node:crypto";
import { readFileSync, writeFileSync } from "node:fs";
import { basename, join } from "node:path";
import { compareVersions, covered, type Io, lockChanges, type Manifest, parseArgs, promote, regressionsIn, report, type Task, withdrawal } from "./promote";

const sha = (text: string) => createHash("sha256").update(text).digest("hex");

function task(id: string, tags: string[], status = "open"): Task {
  return { id: `local/${id}`, title: `title of ${id}`, status, tags };
}

test("versions compare by number, and only release versions parse", () => {
  expect(compareVersions("0.1.10", "0.1.9")).toBeGreaterThan(0);
  expect(compareVersions("0.2.0", "0.1.99")).toBeGreaterThan(0);
  expect(compareVersions("0.1.5", "0.1.5")).toBe(0);
  expect(() => compareVersions("0.1.5-rc.1", "0.1.5")).toThrow();
});

test("a regression affects a version from its affects: up to before its fixed-in:", () => {
  const tasks = [
    task("t-open", ["regression", "affects:0.1.200"]),
    task("t-later", ["regression", "affects:0.1.210"]),
    task("t-fixed", ["regression", "affects:0.1.190", "fixed-in:0.1.205"], "done"),
    task("t-fixed-after", ["regression", "affects:0.1.190", "fixed-in:0.1.209"], "done"),
    task("t-unknown", ["regression"]),
    task("t-cancelled", ["regression", "affects:0.1.200"], "cancelled"),
    task("t-done-no-fix", ["regression", "affects:0.1.200"], "done"),
    task("t-plain", ["affects:0.1.200"]),
  ];
  expect(regressionsIn(tasks, "0.1.207").map((t) => t.id)).toEqual(["local/t-open", "local/t-fixed-after", "local/t-unknown"]);
});

test("the lock changes list added, changed and removed registry crates and skip workspace crates", () => {
  const lock = (pkgs: [string, string, boolean][]) => pkgs.map(([name, version, registry]) => `[[package]]\nname = "${name}"\nversion = "${version}"\n${registry ? 'source = "registry+https://github.com/rust-lang/crates.io-index"\n' : ""}`).join("\n");
  const before = lock([["serde", "1.0.1", true], ["old", "0.1.0", true], ["ktrlr", "0.1.200", false]]);
  const after = lock([["serde", "1.0.2", true], ["new", "2.0.0", true], ["ktrlr", "0.1.207", false]]);
  expect(lockChanges(before, after)).toEqual(["+ new 2.0.0", "- old 0.1.0", "~ serde 1.0.1 -> 1.0.2"]);
});

test("a stable covers the dev releases after the last stable, up to it", () => {
  expect(covered(["v0.1.198", "v0.1.199", "v0.1.200", "v0.1.201", "v0.1.2-rc.1", "channels"], "0.1.198", "0.1.200")).toEqual(["0.1.199", "0.1.200"]);
  expect(covered(["v0.1.1", "v0.1.2"], undefined, "0.1.2")).toEqual(["0.1.1", "0.1.2"]);
});

test("the arguments read a promotion and a withdrawal", () => {
  expect(parseArgs(["v0.1.207", "--dry-run", "--known", "t-a", "--known", "t-b"])).toMatchObject({ version: "0.1.207", dryRun: true, known: ["t-a", "t-b"] });
  expect(parseArgs(["--withdraw", "0.1.207", "sessions lose terminals", "--yes"])).toMatchObject({ version: "0.1.207", withdraw: "sessions lose terminals", yes: true });
  for (const bad of [[], ["0.1.207", "0.1.208"], ["--withdraw", "0.1.207"], ["0.1.207-rc.1"], ["0.1.207", "--force"]]) expect(() => parseArgs(bad)).toThrow();
});

test("the report says the age, the regressions, the core pin and the crate changes", () => {
  const text = report({
    version: "0.1.207",
    last: "0.1.198",
    publishedAt: "2026-12-06T10:00:00Z",
    now: new Date("2026-12-09T12:00:00Z"),
    covered: ["0.1.199", "0.1.207"],
    regressions: [task("t-r", ["regression", "affects:0.1.205"])],
    lock: ["~ serde 1.0.1 -> 1.0.2"],
    core: ["0.1.22", "0.1.23"],
    known: [],
  });
  expect(text).toContain("on dev:        3 days");
  expect(text).toContain("dev releases:  2 (0.1.199 .. 0.1.207)");
  expect(text).toContain("local/t-r title of t-r [affects:0.1.205]");
  expect(text).toContain("0.1.22 -> 0.1.23");
  expect(text).toContain("~ serde 1.0.1 -> 1.0.2");
});

// ---- the whole run against a fake gh, git and ktrl ----

type Release = { publishedAt: string; assets: Record<string, string>; title?: string };

function world(versions: string[]) {
  const releases: Record<string, Release> = { channels: { publishedAt: "", assets: {} } };
  for (const v of versions) {
    const files: Record<string, string> = {
      "ktrlr-macos-aarch64.tar.gz": `mac ${v}`,
      "ktrlr-linux-x86_64.tar.gz": `lx ${v}`,
      "ktrlr-linux-aarch64.tar.gz": `la ${v}`,
      "ktrl-linux-x86_64": `kx ${v}`,
      "ktrl-linux-aarch64": `ka ${v}`,
    };
    const entry = (name: string) => ({ url: `https://example.com/download/v${v}/${name}`, sha256: sha(files[name]) });
    const latest: Manifest = {
      version: v,
      targets: { "macos-aarch64": entry("ktrlr-macos-aarch64.tar.gz"), "linux-x86_64": entry("ktrlr-linux-x86_64.tar.gz"), "linux-aarch64": entry("ktrlr-linux-aarch64.tar.gz") },
      ktrl: { "linux-x86_64": entry("ktrl-linux-x86_64"), "linux-aarch64": entry("ktrl-linux-aarch64") },
    };
    releases[`v${v}`] = { publishedAt: "2026-12-06T10:00:00Z", assets: { ...files, "latest.json": JSON.stringify(latest) } };
  }
  const changelog = ["# Changelog", "", ...[...versions].reverse().flatMap((v) => [`## [${v}] - 2026-12-06`, "", "### Drive", "", "#### Fixes", "", `- Fixed in ${v}.`, ""])].join("\n");
  const calls: string[] = [];
  const tasks: Task[] = [task("t-known", ["regression", "affects:0.1.200"])];
  const io: Io = {
    now: () => new Date("2026-12-09T12:00:00Z"),
    confirm: () => true,
    log: () => {},
    script: "channel-publish",
    run: (cmd) => {
      calls.push(cmd.join(" "));
      const [tool, a, b, tag] = cmd;
      const flag = (name: string) => cmd[cmd.indexOf(name) + 1];
      if (tool === "gh" && a === "release" && b === "download") {
        const file = releases[tag]?.assets[flag("-p")];
        if (file === undefined) return { code: 1, out: "no asset" };
        writeFileSync(join(flag("-D"), flag("-p")), file);
        return { code: 0, out: "" };
      }
      if (tool === "gh" && b === "view") return releases[tag] ? { code: 0, out: JSON.stringify({ publishedAt: releases[tag].publishedAt }) } : { code: 1, out: "not found" };
      if (tool === "gh" && b === "upload") {
        releases[tag].assets[basename(cmd[4])] = readFileSync(cmd[4], "utf8");
        return { code: 0, out: "" };
      }
      if (tool === "gh" && b === "edit") {
        releases[tag].title = flag("--title");
        return { code: 0, out: "" };
      }
      if (tool === "channel-publish") {
        const manifest = JSON.parse(readFileSync(b, "utf8"));
        releases.channels.assets["stable.json"] = JSON.stringify({ ...manifest, channel: a });
        return { code: 0, out: "" };
      }
      if (tool === "git" && a === "fetch") return { code: 0, out: "" };
      if (tool === "git" && a === "tag") return { code: 0, out: versions.map((v) => `v${v}`).join("\n") };
      if (tool === "git" && a === "show") return b.endsWith("core-pin") ? { code: 0, out: "0.1.23\n" } : b.endsWith("CHANGELOG.md") ? { code: 0, out: changelog } : { code: 0, out: "" };
      if (tool === "ktrl" && b === "list") return { code: 0, out: JSON.stringify({ tasks }) };
      if (tool === "ktrl" && b === "show") return { code: 0, out: JSON.stringify({ task: tasks.find((t) => t.id.endsWith(tag)) }) };
      return { code: 2, out: `unexpected ${cmd.join(" ")}` };
    },
  };
  const stable = () => {
    const text = releases.channels.assets["stable.json"];
    return text ? JSON.parse(text) : undefined;
  };
  const history = () => JSON.parse(releases.channels.assets["stable-history.json"] ?? "[]");
  return { releases, calls, io, stable, history };
}

const options = (version: string, more: Partial<ReturnType<typeof parseArgs>> = {}) => ({ version, dryRun: false, yes: true, known: [], repo: "owner/repo", ...more });

describe("promote", () => {
  test("a dry run checks the assets and writes nothing", () => {
    const w = world(["0.1.200"]);
    const manifest = promote(options("0.1.200", { dryRun: true }), w.io);
    expect(manifest.version).toBe("0.1.200");
    expect(w.stable()).toBeUndefined();
    expect(w.calls.filter((c) => / (upload|edit) /.test(c) || c.startsWith("channel-publish"))).toEqual([]);
    expect(w.calls.filter((c) => c.includes(" download v0.1.200 ")).length).toBe(6);
  });

  test("a promotion writes stable.json, the history and the release title", () => {
    const w = world(["0.1.200"]);
    promote(options("0.1.200", { known: ["t-known"] }), w.io);
    const stable = w.stable();
    expect(stable).toMatchObject({ version: "0.1.200", channel: "stable", released: "2026-12-06T10:00:00Z", promoted: "2026-12-09T12:00:00.000Z", withdrawn: [] });
    expect(stable.known_issues).toEqual([{ task: "t-known", title: "title of t-known" }]);
    expect(w.history().map((h: any) => h.version)).toEqual(["0.1.200"]);
    expect(w.releases["v0.1.200"].title).toBe("ktrlr 0.1.200 (stable)");
  });

  test("a promotion uploads the stable notes: the dev entries since the last stable, merged, with known issues", () => {
    const w = world(["0.1.198", "0.1.199", "0.1.200"]);
    promote(options("0.1.198"), w.io);
    expect(w.releases.channels.assets["stable-0.1.198.md"], "the first stable covers itself").toContain("<!-- stable first: 0.1.198 -->");
    promote(options("0.1.200", { known: ["t-known"] }), w.io);
    const notes = w.releases.channels.assets["stable-0.1.200.md"];
    expect(notes.startsWith("## [0.1.200] - 2026-12-09\n")).toBe(true);
    expect(notes).toContain("<!-- stable since 0.1.198: 0.1.199 0.1.200 -->");
    expect(notes).toContain("### Known issues\n\n- title of t-known (t-known)");
    expect(notes).toContain("- Fixed in 0.1.200.\n- Fixed in 0.1.199.");
    expect(notes).not.toContain("Fixed in 0.1.198");
  });

  test("a dry run shows the stable notes and uploads nothing", () => {
    const w = world(["0.1.200"]);
    const logged: string[] = [];
    w.io.log = (line) => logged.push(line);
    promote(options("0.1.200", { dryRun: true }), w.io);
    expect(logged.join("\n")).toContain("stable-0.1.200.md would be:\n## [0.1.200]");
    expect(w.releases.channels.assets["stable-0.1.200.md"]).toBeUndefined();
  });

  test("stable never moves back, and the same version is refused", () => {
    const w = world(["0.1.200", "0.1.201"]);
    promote(options("0.1.201"), w.io);
    expect(() => promote(options("0.1.200"), w.io)).toThrow("never moves back");
    expect(() => promote(options("0.1.201"), w.io)).toThrow("already stable");
    expect(w.stable().version).toBe("0.1.201");
  });

  test("an asset that does not match latest.json stops the promotion", () => {
    const w = world(["0.1.200"]);
    w.releases["v0.1.200"].assets["ktrl-linux-aarch64"] = "tampered";
    expect(() => promote(options("0.1.200"), w.io)).toThrow("ktrl-linux-aarch64: sha256");
    expect(w.stable()).toBeUndefined();
  });

  test("a release still waiting for its Linux builds is refused", () => {
    const w = world(["0.1.200"]);
    const latest = JSON.parse(w.releases["v0.1.200"].assets["latest.json"]);
    delete latest.targets["linux-x86_64"];
    delete latest.ktrl;
    w.releases["v0.1.200"].assets["latest.json"] = JSON.stringify(latest);
    expect(() => promote(options("0.1.200"), w.io)).toThrow("lacks targets.linux-x86_64, ktrl.linux-x86_64, ktrl.linux-aarch64");
  });

  test("saying no writes nothing", () => {
    const w = world(["0.1.200"]);
    w.io.confirm = () => false;
    expect(() => promote(options("0.1.200", { yes: false }), w.io)).toThrow("nothing written");
    expect(w.stable()).toBeUndefined();
  });

  test("a withdrawal points stable back at the last good stable and lists the version", () => {
    const w = world(["0.1.198", "0.1.200", "0.1.201"]);
    promote(options("0.1.198"), w.io);
    promote(options("0.1.200"), w.io);
    promote(options("0.1.201"), w.io);
    promote(options("0.1.201", { withdraw: "remote sessions lose their terminal" }), w.io);
    expect(w.stable().version).toBe("0.1.200");
    expect(w.stable().withdrawn).toEqual([{ version: "0.1.201", reason: "remote sessions lose their terminal", at: "2026-12-09T12:00:00.000Z" }]);
    expect(w.releases["v0.1.201"].title).toBe("ktrlr 0.1.201 (withdrawn)");
    // Withdrawing 0.1.200 too skips back past both, and the list keeps both.
    promote(options("0.1.200", { withdraw: "also bad" }), w.io);
    expect(w.stable().version).toBe("0.1.198");
    expect(w.stable().withdrawn.map((x: any) => x.version)).toEqual(["0.1.201", "0.1.200"]);
    expect(() => promote(options("0.1.201"), w.io)).toThrow("was withdrawn");
  });
});

test("a withdrawal needs a stable before it", () => {
  const entry = (version: string) => ({ version, promoted: "", manifest: { version, targets: {} } });
  expect(() => withdrawal([entry("0.1.200")], undefined, "0.1.200", "bad", "now")).toThrow("no earlier stable");
  expect(() => withdrawal([entry("0.1.200")], undefined, "0.1.199", "bad", "now")).toThrow("never stable");
});
