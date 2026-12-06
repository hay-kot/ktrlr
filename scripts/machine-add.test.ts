import { expect, test } from "bun:test";
import { mkdir, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { shellStub } from "./shell-stub";

const source = await readFile(new URL("../defaults/mods/machine-add/main.js", import.meta.url), "utf8");

// `result`: what `machine.add` answers. `{ ok: true }` starts a run that `finish` ends.
function setup(result: any) {
  const calls: [string, any][] = [];
  const hcCalls: string[][] = [];
  const overlays: unknown[] = [];
  const machines: any[] = [];
  const probes: unknown[] = [];
  const commands: [string, any][] = [];
  const timers: ((cx: any) => void)[] = [];
  let run: any = { run: { id: "r-1", status: "running" }, steps: [{ idx: 0, title: "Add to herdr-core", status: "running" }] };
  let task: Promise<void>;
  const tasks: Promise<void>[] = [];
  const values = {
    shell: () => shellStub(),
    View: class {}, div() {}, svg() {}, TextView: {}, v_flex() {}, h_flex() {},
    InputState: { new: () => ({ on() {}, focus() {}, set_value() {} }) }, Input: {},
    home: () => "/home/test", readTextFile: async () => null,
    theme() {}, props: () => ({}), closeOverlay() {},
    openOverlay: (...args: unknown[]) => overlays.push(args),
    run: (name: string, args: any) => commands.push([name, args]),
    daemonMachines: () => machines,
    daemonCall: async (method: string, input: any) => {
      calls.push([method, input]);
      if (method === "machine.add") {
        if (result.ok) machines.push({ name: input.target, target: input.target, link: "connecting" });
        return result;
      }
      if (method === "run.show") return { ok: true, result: run };
      return { ok: true, result: { machines } };
    },
    exec: async (_cmd: string, _args: string[], options: any) => {
      probes.push(options.on);
      return { stdout: "Darwin\n/remote/herdr-core\n" };
    },
    hc: async (args: string[]) => {
      hcCalls.push(args);
      return { code: 0, stdout: JSON.stringify({ machines: [] }) };
    },
  };
  const MachineAdd = new Function(...Object.keys(values), source.replace(/^import .*;\n/gm, "").replace("export default class MachineAdd", "return class MachineAdd"))(...Object.values(values));
  const view = new MachineAdd();
  const cx = {
    notify() {}, focus_handle() {}, spawn(fn: any) { task = fn(cx); tasks.push(task); },
    timer: { after() {}, every(_ms: number, fn: any) { timers.push(fn); } },
  };
  view.init({}, cx);
  return {
    view, calls, hcCalls, overlays, machines, probes, commands,
    async add(target = "my-host") {
      await task;
      view.typed = target;
      view.add(` ${target} `, cx);
      await task;
    },
    setRun(next: any) { run = next; },
    async poll() { tasks.length = 0; timers.forEach((fn) => fn(cx)); await Promise.all(tasks); },
  };
}

const started = { ok: true, result: { name: "my-host", run_id: "r-1" } };
const refused = (reason: string | null, message = "needs attention", kind = "unavailable") => ({ ok: false, error: { kind, message, hint: "", reason } });
const ended = (status: string, error?: string) => ({ run: { id: "r-1", status, error }, steps: [{ idx: 0, title: "Add to herdr-core", status }] });

for (const reason of ["hc_missing", "incompatible", "login_needed", "auth_failed", "host_key"]) {
  test(`${reason} gives terminal instructions without starting a terminal`, async () => {
    const s = setup(refused(reason));
    await s.add();
    expect(s.view.state["my-host"]).toContain("Couldn't add my-host here");
    expect(s.view.state["my-host"]).toContain("`hc machine add my-host`");
    expect(s.view.state["my-host"]).toContain("`hc machine --help`");
    expect(s.view.isAdded("my-host")).toBe(false);
    expect(s.calls[0]).toEqual(["machine.add", { target: "my-host" }]);
    expect(s.overlays).toEqual([]);
  });
}

for (const message of ["Enter password", "Enter passphrase", "new host key", "Permission denied", "needs a login"]) {
  test(`${message} also gives instructions`, async () => {
    const s = setup(refused("other", message));
    await s.add();
    expect(s.view.state["my-host"]).toContain("`hc machine add my-host`");
  });
}

for (const [target, quoted] of [
  ["ssh://user@[::1]:2222", "'ssh://user@[::1]:2222'"],
  ["host';echo $HOME", "'host'\\'';echo $HOME'"],
]) {
  test(`instructions quote ${target} as one shell argument`, async () => {
    const s = setup(refused("host_key"));
    await s.add(target);
    expect(s.view.state[target]).toContain(`\`hc machine add ${quoted}\``);
    expect(s.calls.find(([method]) => method === "machine.add")?.[1].target).toBe(target);
    const shell = Bun.spawnSync(["sh", "-c", `printf '%s' ${quoted}`]);
    expect(shell.exitCode).toBe(0);
    expect(shell.stdout.toString()).toBe(target);
  });
}

test("the add shows its run's step and settles on its end", async () => {
  const s = setup(started);
  await s.add();
  expect(s.view.state["my-host"]).toBe("adding");
  expect(s.view.runIds["my-host"]).toBe("r-1");
  await s.poll();
  expect(s.view.runs["my-host"].step).toBe("Add to herdr-core");
  s.setRun({ run: { id: "r-1", status: "running" }, steps: [{ idx: 0, status: "succeeded", title: "Add to herdr-core" }, { idx: 1, status: "running", title: "Install ktrl" }] });
  await s.poll();
  expect(s.view.runs["my-host"].step).toBe("Install ktrl");
  s.setRun(ended("succeeded"));
  await s.poll();
  expect(s.view.runs["my-host"]).toBeUndefined();
  expect(s.view.state["my-host"]).toBeUndefined();
  expect(s.view.typed).toBe("");
  expect(s.probes).toEqual(["my-host"]);
  expect(s.hcCalls.every((args) => args[0] === "machine" && args[1] === "ls")).toBe(true);
  expect(s.overlays).toEqual([]);
});

test("a run that fails on a login gives the same instructions", async () => {
  const s = setup(started);
  await s.add();
  s.machines[0].link = "needs_login";
  s.setRun(ended("failed", "hc: Permission denied (publickey)"));
  await s.poll();
  expect(s.view.pending.has("my-host")).toBe(true);
  expect(s.view.state["my-host"]).toContain("`hc machine add my-host`");
});

test("a link that needs a login after the run failed gives the same instructions", async () => {
  const s = setup(started);
  await s.add();
  s.machines[0].link = "host_key";
  s.setRun(ended("failed", "my-host is host_key: link refused"));
  await s.poll();
  expect(s.view.pending.has("my-host")).toBe(true);
  s.machines[0].link = "connected";
  await s.poll();
  expect(s.view.pending.has("my-host")).toBe(false);
});

test("pending guidance clears when another terminal adds the host and checks Mac permissions", async () => {
  const s = setup(refused("host_key"));
  await s.add();
  await s.poll();
  expect(s.view.pending.has("my-host")).toBe(true);
  expect(s.view.state["my-host"]).toContain("hc machine add my-host");
  expect(s.probes).toEqual([]);
  s.machines.push({ target: "my-host", name: "remote", link: "connected" });
  await s.poll();
  expect(s.view.isAdded("my-host")).toBe(true);
  expect(s.view.state["my-host"]).toBeUndefined();
  expect(s.view.pending.size).toBe(0);
  expect(s.view.typed).toBe("");
  expect(s.view.macs["my-host"]).toEqual({ name: "remote", core: "/remote/herdr-core" });
  expect(s.probes).toEqual(["remote"]);
  expect(s.calls.filter(([method]) => method === "machine.list").length).toBeGreaterThan(0);
});

test("other failures keep their message and do not poll", async () => {
  const s = setup(refused("offline", "connection refused"));
  await s.add();
  expect(s.view.state["my-host"]).toBe("connection refused");
  const count = s.calls.length;
  await s.poll();
  expect(s.calls.length).toBe(count);
});

// The ssh config reading with real files and a real sh, started the way Ktrlr
// starts programs, so a Windows home (C:\Users\...) behaves as it does there.
async function hostsUnder(prefix: string) {
  const home = await mkdtemp(join(tmpdir(), prefix));
  try {
    await mkdir(join(home, ".ssh", "config.d"), { recursive: true });
    const config = "Include config.d/*\nHost direct\n";
    await writeFile(join(home, ".ssh", "config"), config);
    await writeFile(join(home, ".ssh", "config.d", "a-work"), "Host work\n  HostName 10.0.0.1\n");
    await writeFile(join(home, ".ssh", "config.d", "b-lab"), "Host lab\n");
    const values = {
      shell: () => shellStub(),
      View: class {}, div() {}, svg() {}, TextView: {}, v_flex() {}, h_flex() {}, InputState: {}, Input: {},
      hc() {}, run() {}, daemonMachines: () => [], daemonCall() {}, theme() {}, props: () => ({}), closeOverlay() {}, openOverlay() {},
      home: () => home,
      readTextFile: (file: string) => readFile(file, "utf8"),
      exec: async (program: string, args: string[]) => {
        const p = Bun.spawnSync([program, ...args]);
        return { code: p.exitCode, stdout: p.stdout.toString(), stderr: p.stderr.toString() };
      },
    };
    const body = source.replace(/^import .*;\r?\n/gm, "").replace("export default class MachineAdd", "class MachineAdd");
    const parseConfig = new Function(...Object.keys(values), `${body}; return parseConfig;`)(...Object.values(values));
    return (await parseConfig(config)).map((h: any) => [h.alias, h.hostname]);
  } finally {
    await rm(home, { recursive: true, force: true });
  }
}

test("every file a wildcard Include matches is listed", async () => {
  expect(await hostsUnder("ktrlr-ssh-")).toEqual([["work", "10.0.0.1"], ["lab", null], ["direct", null]]);
});

test("a wildcard Include is listed under a home with a space", async () => {
  expect(await hostsUnder("ktrlr ssh ")).toEqual([["work", "10.0.0.1"], ["lab", null], ["direct", null]]);
});
