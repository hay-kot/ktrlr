import { expect, setDefaultTimeout, test } from "bun:test";
import { chmodSync, existsSync, mkdtempSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";

// The watchdog runs as root, so its tests run it with fake pgrep, top, ps and killall first on PATH: nothing is restarted.
// Each test spawns the watchdog and its fakes a dozen times over; at load 15 that alone outlasts bun's 5 s default.
// There is no condition to wait on, only process starts, so the budget is what moves.
setDefaultTimeout(60_000);

const script = resolve(import.meta.dir, "dev/fseventsd-watchdog/watchdog.sh");

type Fakes = { pid?: string; mem: string; rssKb: string };

function run(fakes: Fakes, limitMb?: string) {
  const bin = mkdtempSync(join(tmpdir(), "fseventsd-watchdog-"));
  const killed = join(bin, "killed");
  const fake = (name: string, body: string) => {
    writeFileSync(join(bin, name), `#!/bin/sh\n${body}\n`);
    chmodSync(join(bin, name), 0o755);
  };
  fake("pgrep", fakes.pid ? `echo ${fakes.pid}` : "exit 1");
  fake("top", `printf 'MEM\\n${fakes.mem}\\n'`);
  fake("ps", `echo " ${fakes.rssKb}"`);
  fake("killall", `echo "$@" > "${killed}"`);
  const env: Record<string, string> = { PATH: `${bin}:/usr/bin:/bin` };
  if (limitMb !== undefined) env.FSEVENTSD_LIMIT_MB = limitMb;
  const done = Bun.spawnSync(["sh", script], { env });
  return { code: done.exitCode, out: done.stdout.toString(), restarted: existsSync(killed) };
}

test("leaves fseventsd alone at or under the limit", () => {
  expect(run({ pid: "349", mem: "4096M", rssKb: "1000" }).restarted).toBe(false);
  expect(run({ pid: "349", mem: "900M", rssKb: "1000" }, "1000").restarted).toBe(false);
});

test("restarts it past the limit, read from top's footprint", () => {
  const over = run({ pid: "349", mem: "16G", rssKb: "1000" });
  expect(over.restarted).toBe(true);
  expect(over.out).toContain("uses 16384 MB (limit 4096 MB)");
  expect(run({ pid: "349", mem: "4097M", rssKb: "0" }).restarted).toBe(true);
});

test("counts resident memory when it is the larger number", () => {
  expect(run({ pid: "349", mem: "100M", rssKb: String(5000 * 1024) }).restarted).toBe(true);
});

test("takes the limit from FSEVENTSD_LIMIT_MB", () => {
  expect(run({ pid: "349", mem: "2048M", rssKb: "0" }, "1024").restarted).toBe(true);
  expect(run({ pid: "349", mem: "16G", rssKb: "0" }, "20000").restarted).toBe(false);
});

test("refuses a limit that is not a number, and restarts nothing", () => {
  const bad = run({ pid: "349", mem: "16G", rssKb: "0" }, "4G");
  expect(bad.code).toBe(2);
  expect(bad.restarted).toBe(false);
});

test("does nothing when fseventsd is not running", () => {
  const none = run({ mem: "16G", rssKb: "0" });
  expect(none.code).toBe(0);
  expect(none.restarted).toBe(false);
});
