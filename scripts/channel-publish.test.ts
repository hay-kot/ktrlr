import { afterEach, beforeEach, expect, test } from "bun:test";
import { chmodSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const script = join(import.meta.dir, "channel-publish");

// A gh that keeps one release's assets in a folder: enough of `release view`,
// `create`, `download` and `upload` for scripts/channel-publish.
const fakeGh = `#!/usr/bin/env bash
set -euo pipefail
echo "$*" >> "$FAKE_GH/calls"
assets="$FAKE_GH/assets"
case "$1 $2" in
  "release view") [[ -d $assets ]] ;;
  "release create") mkdir -p "$assets" ;;
  "release download")
    shift 2; pattern=""; dir=""
    while [[ $# -gt 0 ]]; do case $1 in -p) pattern=$2; shift 2 ;; -D) dir=$2; shift 2 ;; *) shift ;; esac; done
    [[ -f $assets/$pattern ]] || { echo "no asset" >&2; exit 1; }
    mkdir -p "$dir"; cp "$assets/$pattern" "$dir/" ;;
  "release upload") cp "$4" "$assets/" ;;
  *) echo "unexpected: $*" >&2; exit 2 ;;
esac
`;

let root = "";

beforeEach(() => {
  root = mkdtempSync(join(tmpdir(), "channel-publish-"));
  mkdirSync(join(root, "bin"));
  writeFileSync(join(root, "bin", "gh"), fakeGh);
  chmodSync(join(root, "bin", "gh"), 0o755);
});

afterEach(() => rmSync(root, { recursive: true, force: true }));

function manifest(version: string, extra: Record<string, unknown> = {}): string {
  const path = join(root, `latest-${version}.json`);
  const target = { url: `https://example.com/v${version}/ktrlr-macos-aarch64.tar.gz`, sha256: "ab" };
  writeFileSync(path, JSON.stringify({ version, targets: { "macos-aarch64": target }, released: "2026-12-09T20:00:00Z", ...extra }));
  return path;
}

function publish(channel: string, path: string) {
  const run = Bun.spawnSync([script, channel, path], {
    env: { ...process.env, PATH: `${join(root, "bin")}:${process.env.PATH}`, FAKE_GH: root, REPO: "owner/repo" },
  });
  return { code: run.exitCode, out: run.stdout.toString() + run.stderr.toString() };
}

function published(channel: string): any {
  const path = join(root, "assets", `${channel}.json`);
  return existsSync(path) ? JSON.parse(readFileSync(path, "utf8")) : undefined;
}

test("the first publish makes the channels release and writes the manifest with its channel", () => {
  const result = publish("dev", manifest("0.1.210", { ktrl: { "linux-x86_64": { url: "u", sha256: "s" } } }));
  expect(result.code).toBe(0);
  expect(readFileSync(join(root, "calls"), "utf8")).toContain("release create channels -R owner/repo --prerelease --latest=false");
  const dev = published("dev");
  expect(dev.channel).toBe("dev");
  expect(dev.version).toBe("0.1.210");
  expect(dev.ktrl["linux-x86_64"].sha256).toBe("s");
  expect(dev.released).toBe("2026-12-09T20:00:00Z");
  const text = readFileSync(join(root, "assets", "dev.json"), "utf8");
  expect(text.startsWith('{"version":"0.1.210","targets":{')).toBe(true);
});

test("a newer release moves the channel forward", () => {
  publish("dev", manifest("0.1.9"));
  expect(publish("dev", manifest("0.1.10")).code).toBe(0);
  expect(published("dev").version).toBe("0.1.10");
});

test("an older release never moves the channel back", () => {
  publish("dev", manifest("0.1.211"));
  const result = publish("dev", manifest("0.1.210"));
  expect(result.code).toBe(0);
  expect(result.out).toContain("dev stays on 0.1.211");
  expect(published("dev").version).toBe("0.1.211");
});

test("the same release is written again, so a rerun that added assets reaches the channel", () => {
  publish("dev", manifest("0.1.210"));
  publish("dev", manifest("0.1.210", { ktrl: { "linux-aarch64": { url: "u", sha256: "s" } } }));
  expect(published("dev").ktrl["linux-aarch64"].sha256).toBe("s");
});

test("channels are independent files", () => {
  publish("dev", manifest("0.1.214"));
  publish("stable", manifest("0.1.210"));
  expect(published("dev").version).toBe("0.1.214");
  expect(published("stable").channel).toBe("stable");
  expect(published("stable").version).toBe("0.1.210");
});

test("bad input publishes nothing", () => {
  const noTargets = join(root, "empty.json");
  writeFileSync(noTargets, JSON.stringify({ version: "0.1.210", targets: {} }));
  for (const [channel, path] of [
    ["beta", manifest("0.1.210")],
    ["dev", noTargets],
    ["dev", manifest("0.1.210-rc.1")],
    ["dev", join(root, "missing.json")],
  ]) {
    expect(publish(channel, path).code).not.toBe(0);
  }
  expect(published("dev")).toBeUndefined();
});
