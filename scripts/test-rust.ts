#!/usr/bin/env bun
// Builds the Rust tests with cargo, then runs the test binaries several at a time instead of one after another as
// `cargo test` does: the full run spent 489 s in 102 binaries one by one, and its slowest binary alone takes 136 s.
//
//   bun scripts/test-rust.ts <cargo test arguments, such as --locked -p ktrlr> [-- <test binary arguments>]
//
// KTRLR_TEST_JOBS sets how many binaries run at once (default 3): each runs its tests on as many threads as the Mac has
// cores, and builds share the machine with other sessions (AGENTS.md, "Delivery"). The binaries run as cargo runs them, in
// their package's folder with CARGO_MANIFEST_DIR set and at lower priority, so tests inside one binary keep their threads and
// their in-process locks. The slowest binaries start first: target/test-times.json keeps the times of the last run.
import { existsSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join, relative, resolve } from "node:path";

const root = resolve(import.meta.dir, "..");
const split = process.argv.indexOf("--", 2);
const cargoArgs = process.argv.slice(2, split < 0 ? undefined : split);
const binaryArgs = split < 0 ? [] : process.argv.slice(split + 1);
const jobs = Math.max(1, Number(process.env.KTRLR_TEST_JOBS ?? 3) || 3);
const timesFile = join(root, "target/test-times.json");
const cargo = join(root, "scripts/cargo");

type Binary = { name: string; exe: string; dir: string };

// Binaries that measure CPU or time and fail under the load of their neighbours: they run one by one after the others.
const alone = ["ktrlr-daemon test idle_cpu", "ktrlr-config-watch test fsevents_restart"];

/** The test binaries in cargo's JSON messages, each with the folder of its package. */
export function testBinaries(messages: string): Binary[] {
  const found: Binary[] = [];
  for (const line of messages.split("\n")) {
    if (!line.startsWith("{")) continue;
    const message = JSON.parse(line);
    if (message.reason !== "compiler-artifact" || !message.profile?.test || !message.executable) continue;
    const dir = dirname(message.manifest_path);
    // "path+file:///repo/crates/share#ktrlr-share@0.1.0", or without the name when the folder has the package's name.
    const [url, spec] = String(message.package_id).split("#");
    const pkg = spec.includes("@") ? spec.replace(/@.*/, "") : url.replace(/.*\//, "");
    found.push({ name: `${pkg} ${message.target.kind[0]} ${message.target.name}`, exe: message.executable, dir });
  }
  return found;
}

/** `binaries` in the order to start them: the slowest of the last run first, new ones before known ones. */
export function startOrder(binaries: Binary[], lastTimes: Record<string, number>): Binary[] {
  const time = (binary: Binary) => lastTimes[binary.name] ?? Infinity;
  return [...binaries].sort((a, b) => time(b) - time(a));
}

async function main() {
  const build = Bun.spawn([cargo, "test", "--no-run", "--message-format=json-render-diagnostics", ...cargoArgs], {
    cwd: root,
    stdout: "pipe",
    stderr: "inherit",
  });
  const messages = await new Response(build.stdout).text();
  if ((await build.exited) !== 0) process.exit(1);

  const lastTimes: Record<string, number> = existsSync(timesFile) ? JSON.parse(readFileSync(timesFile, "utf8")) : {};
  const all = startOrder(testBinaries(messages), lastTimes);
  const queue = all.filter(binary => !alone.includes(binary.name));
  const last = all.filter(binary => alone.includes(binary.name));
  const times: Record<string, number> = {};
  const failed: string[] = [];
  const started = performance.now();
  console.log(`test-rust: ${all.length} test binaries, ${jobs} at a time, then ${last.length} alone`);

  async function run(binary: Binary) {
    const begin = performance.now();
    const child = Bun.spawn(["nice", "-n", "10", binary.exe, ...binaryArgs], {
      cwd: binary.dir,
      env: { ...process.env, CARGO_MANIFEST_DIR: binary.dir },
      stdout: "pipe",
      stderr: "pipe",
    });
    const [out, err, code] = await Promise.all([new Response(child.stdout).text(), new Response(child.stderr).text(), child.exited]);
    const seconds = (performance.now() - begin) / 1000;
    times[binary.name] = seconds;
    const result = out.match(/^test result: .*$/m)?.[0] ?? "no test result line";
    const where = relative(root, binary.dir) || ".";
    if (code === 0) {
      console.log(`ok   ${seconds.toFixed(1).padStart(6)} s  ${binary.name} (${where}): ${result}`);
    } else {
      failed.push(binary.name);
      console.log(`FAIL ${seconds.toFixed(1).padStart(6)} s  ${binary.name} (${where}), exit ${code}\n${out}${err}`);
    }
  }

  await Promise.all(
    Array.from({ length: jobs }, async () => {
      for (let next = queue.shift(); next; next = queue.shift()) await run(next);
    }),
  );
  for (const binary of last) await run(binary);
  writeFileSync(timesFile, JSON.stringify({ ...lastTimes, ...times }, null, 1));
  const slowest = Object.entries(times).sort((a, b) => b[1] - a[1]).slice(0, 8);
  console.log(`test-rust: ${((performance.now() - started) / 1000).toFixed(0)} s for the binaries; slowest: ${slowest.map(([n, s]) => `${n} ${s.toFixed(0)} s`).join(", ")}`);

  const doc = Bun.spawn([cargo, "test", "--doc", ...cargoArgs, ...binaryArgs.length ? ["--", ...binaryArgs] : []], { cwd: root, stdout: "inherit", stderr: "inherit" });
  if ((await doc.exited) !== 0) failed.push("doc tests");
  if (failed.length) {
    console.log(`test-rust: FAILED: ${failed.join(", ")}`);
    process.exit(1);
  }
}

if (import.meta.main) await main();
