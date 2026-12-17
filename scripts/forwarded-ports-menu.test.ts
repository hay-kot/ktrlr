import { expect, test } from "bun:test";
import { shellStub } from "./shell-stub";
import { readFile } from "node:fs/promises";
import { modFunction } from "./mod-function";

type Item = { label: string; icon?: string; hint?: string; heading?: string; tip?: string; action?: () => unknown };

async function machineMenu(forwards: unknown[], listening: Record<string, unknown[] | null> = {}) {
  const calls: unknown[] = [];
  const opened: unknown[] = [];
  const notes: unknown[] = [];
  const text = (await readFile(new URL("../defaults/mods/sidebar/menus.js", import.meta.url), "utf8")).replace(/^import .*;\n/gm, "").replace(/^export /gm, "");
  const daemonCall = async (op: string, args: unknown) => {
    calls.push([op, args]);
    if (op === "port.list") return { ok: true, result: { forwards } };
    if (op === "port.listening") {
      const ports = listening[(args as { machine: string }).machine];
      return ports ? { ok: true, result: { machine: (args as { machine: string }).machine, ports } } : { ok: false, error: { kind: "unsupported", message: "older ktrl" } };
    }
    if (op === "port.forward") {
      const { machine, port } = args as { machine: string; port: number };
      return machine === "down" ? { ok: false, error: { kind: "unavailable", message: "ssh ended" } } : { ok: true, result: { url: `http://127.0.0.1:${port}` } };
    }
    return { ok: true, result: {} };
  };
  const bindings: Record<string, unknown> = {
    div: () => ({}), image: () => ({}), svg: () => ({}), shell: () => shellStub(), h_flex: () => ({}), v_flex: () => ({}), ScrollHandle: { new: () => ({}) },
    agents: () => [], closeOverlay() {}, shared: () => null, daemonCall, daemonMachines: () => Object.keys(listening).map(name => ({ name, link: "connected" })).concat([{ name: "asleep", link: "offline" }]), keys: () => [], machines: () => [], props: () => ({}),
    run: (name: string, args: unknown) => opened.push([name, args]), notify: (n: unknown) => notes.push(n), spaces: () => [], window: () => ({ platform: "linux" }), SectionLabel: {},
    coreMachines: async () => [], PALETTE: [], markFill: () => "", formatShortcut: () => "", agentMenu: () => [], agentsMenu: () => [],
    canAuto: () => false, groupedSections: () => [], isAuto: () => false, moveSection() {}, moveTarget: () => null, sidebarSections: () => [], toggleAuto() {}, toggleSection() {},
  };
  const { SidebarMenu } = modFunction(bindings, `${text}\nreturn { SidebarMenu };`);
  const pending: Promise<unknown>[] = [];
  const cx = { focus_handle: () => ({ focus() {} }), notify() {}, spawn: (task: (cx: unknown) => Promise<unknown>) => pending.push(task(cx)) };
  const menu = new SidebarMenu({ menu: "machines" }, cx);
  await Promise.all(pending);
  return { items: menu.machines() as Item[], calls, opened, notes };
}

test("the machine menu lists each forwarded port under its own heading, and a pick stops it", async () => {
  const { items, calls } = await machineMenu([{ machine: "box", port: 3000, local_port: 3000 }, { machine: "lab", port: 8080, local_port: 49152 }]);
  const ports = items.filter(i => i.label.includes(":"));
  expect(ports.map(i => [i.label, i.hint])).toEqual([["box:3000", "localhost:3000"], ["lab:8080", "localhost:49152"]]);
  expect(ports[0].heading).toBe("Forwarded ports");
  expect(ports[1].heading).toBeUndefined();
  ports[1].action!();
  expect(calls).toContainEqual(["port.close", { machine: "lab", port: 8080 }]);
});

test("with nothing forwarded the machine menu shows no ports heading", async () => {
  const { items } = await machineMenu([]);
  expect(items.some(i => i.heading === "Forwarded ports")).toBe(false);
});

test("ports a remote session listens on are offered under Listening, and a pick forwards and opens one", async () => {
  const web = { port: 5173, address: "127.0.0.1", pid: 7, program: "node", session: "box/s-1", session_name: "web app" };
  const helper = { port: 41000, address: "127.0.0.1", pid: 8, program: "code-server" };
  const shared = { port: 3000, address: "::", pid: 9, program: "python3", session: "box/s-2", session_name: "api" };
  const { items, calls, opened } = await machineMenu([{ machine: "box", port: 3000, local_port: 3000 }], { box: [web, helper, shared], old: null });
  const rows = items.filter(i => i.icon === "globe");
  expect(rows.map(i => [i.label, i.hint, i.heading])).toEqual([["box:5173", "web app", "Listening"]]);
  expect(calls).not.toContainEqual(["port.listening", { machine: "asleep" }]);
  await rows[0].action!();
  expect(calls).toContainEqual(["port.forward", { machine: "box", port: 5173, session: "box/s-1" }]);
  expect(opened).toContainEqual(["url.open", { url: "http://127.0.0.1:5173" }]);
});

test("a listening port whose forward fails says so", async () => {
  const web = { port: 8000, address: "0.0.0.0", pid: 7, program: "python3", session: "down/s-1", session_name: "docs" };
  const { items, opened, notes } = await machineMenu([], { down: [web] });
  await items.find(i => i.label === "down:8000")!.action!();
  expect(opened).toEqual([]);
  expect(notes).toEqual([{ title: "Couldn't open port 8000 of down", body: "ssh ended", level: "error" }]);
});
