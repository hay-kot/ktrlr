import { expect, test } from "bun:test";
import { chmodSync, existsSync, mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";

const script = resolve(import.meta.dir, "ios-device");

/** Runs the script with a fake Xcode and mise first on PATH, and gives back what it asked them for. */
function run(env: Record<string, string> = {}) {
  const bin = mkdtempSync(join(tmpdir(), "ios-device-"));
  const calls = join(bin, "calls");
  const fake = (name: string, body: string) => {
    writeFileSync(join(bin, name), `#!/bin/sh\necho "${name} $*" >> "${calls}"\n${body}\n`);
    chmodSync(join(bin, name), 0o755);
  };
  fake("mise", ":");
  fake("xcodebuild", ":");
  fake("xcrun", `[ "$2 $3" != "list devices" ] || echo '${JSON.stringify({
    result: { devices: [{ hardwareProperties: { reality: "physical", deviceType: "iPhone", udid: "PHONE" }, deviceProperties: { name: "Demo" } }] },
  })}' > "$5"`);
  const done = Bun.spawnSync(["sh", script], {
    // The real HOME: a jq from mise reads its settings there.
    env: { PATH: `${bin}:${process.env.PATH}`, HOME: process.env.HOME, KTRLR_IOS_TEAM: "TEAM", KTRLR_IOS_BUNDLE_ID: "com.example.ktrlr", ...env },
  });
  const lines = existsSync(calls) ? readFileSync(calls, "utf8").trim().split("\n") : [];
  return { code: done.exitCode, err: done.stderr.toString(), build: lines.find((l) => l.startsWith("xcodebuild")) ?? "", install: lines.find((l) => l.includes("install app")) ?? "" };
}

test("a phone gets a Release build, which has the app lock and no debug hooks", () => {
  const { code, err, build, install } = run();
  expect(err).toBe("");
  expect(code).toBe(0);
  expect(build).toContain("-configuration Release");
  expect(install).toContain("/Release-iphoneos/Ktrlr.app");
});

test("a build with push signs for the sandbox, the only push service a development profile allows", () => {
  const { build } = run({ KTRLR_IOS_PUSH: "1" });
  expect(build).toContain("KTRLR_APP_ENTITLEMENTS=Ktrlr/Ktrlr.entitlements");
  expect(build).toContain("KTRLR_APS_ENVIRONMENT=development");
});
