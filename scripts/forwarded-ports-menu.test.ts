import { expect, test } from "bun:test";
import { shellStub } from "./shell-stub";
import { readFile } from "node:fs/promises";

type Item = { label: string; icon?: string; hint?: string; heading?: string; tip?: string; action?: () => void };

async function machineMenu(forwards: unknown[]) {
  const calls: unknown[] = [];
  const text = (await readFile(new URL("../defaults/mods/sidebar/menus.js", import.meta.url), "utf8")).replace(/^import .*;\n/gm, "").replace(/^export /gm, "");
  const daemonCall = async (op: string, args: unknown) => {
    calls.push([op, args]);
    return op === "port.list" ? { ok: true, result: { forwards } } : { ok: true, result: {} };
  };
  const bindings: Record<string, unknown> = {
    div: () => ({}), image: () => ({}), svg: () => ({}), shell: () => shellStub(), h_flex: () => ({}), v_flex: () => ({}), ScrollHandle: { new: () => ({}) },
    agents: () => [], closeOverlay() {}, shared: () => null, daemonCall, daemonMachines: () => [], keys: () => [], machines: () => [], props: () => ({}),
    run() {}, spaces: () => [], window: () => ({ platform: "linux" }), SectionLabel: {},
    coreMachines: async () => [], PALETTE: [], markFill: () => "", formatShortcut: () => "",
    canAuto: () => false, groupedSections: () => [], isAuto: () => false, moveSection() {}, moveTarget: () => null, sidebarSections: () => [], toggleAuto() {}, toggleSection() {},
  };
  const { SidebarMenu } = new Function(...Object.keys(bindings), `${text}\nreturn { SidebarMenu };`)(...Object.values(bindings));
  const pending: Promise<unknown>[] = [];
  const cx = { focus_handle: () => ({ focus() {} }), notify() {}, spawn: (task: (cx: unknown) => Promise<unknown>) => pending.push(task(cx)) };
  const menu = new SidebarMenu({ menu: "machines" }, cx);
  await Promise.all(pending);
  return { items: menu.machines() as Item[], calls };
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
