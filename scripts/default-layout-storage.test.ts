import { expect, test } from "bun:test";
import { readFile } from "node:fs/promises";

async function load(mod: string, file: string, name: string, bindings = {}) {
  const url = new URL("../defaults/mods/" + mod + "/" + file, import.meta.url);
  const source = (await readFile(url, "utf8")).replace(/^import .*;\n/gm, "").replace(/^export (default )?/gm, "");
  return new Function(...Object.keys(bindings), source + "\nreturn " + name)(...Object.values(bindings));
}

async function harness() {
  const data = new Map<string, string>();
  const actions: unknown[] = [];
  const after = new Map<number, ((context: unknown) => void)[]>();
  const globals = {
    View: class {}, checking: () => false, ScrollHandle: { new: () => ({}) },
    localStorage: {
      getItem: (key: string) => data.get(key),
      setItem: (key: string, value: string) => data.set(key, value),
    },
    run: (...args: unknown[]) => actions.push(args),
    agents: () => [],
  };
  const cx = {
    notify() {},
    timer: {
      every() {},
      after(ms: number, fn: (context: unknown) => void) { after.set(ms, [...(after.get(ms) ?? []), fn]); },
    },
  };
  const AgentList = await load("sheet-side", "agents.js", "AgentList", globals);
  const Tabs = await load("sheet-tabs", "main.js", "Tabs", globals);
  return {
    data, actions, cx,
    agents: () => new AgentList(cx, true),
    tabs() { const view = new Tabs(); view.init(); return view; },
    expire(ms: number) { const callbacks = after.get(ms) ?? []; after.delete(ms); for (const call of callbacks) call(cx); },
  };
}

test("the sidebar formats shortcut chords and secondary modifiers like the key guide", async () => {
  const formatShortcut = await load("sheet-side", "menus.js", "formatShortcut");
  const chord = "secondary-shift-PageDown ctrl--";
  expect(formatShortcut(chord, false)).toBe("Ctrl ⇧ Page Down, Ctrl -");
  expect(formatShortcut(chord, true)).toBe("⇧⌘Page Down, ⌃-");
});

test("the first space uses layout clicks over a previously saved panel", async () => {
  const h = await harness();
  h.data.set("panels", '{"s1":"files","s2":"changes"}');
  h.tabs().syncPanel({ id: "s1" }, { hidden: true }, {}, ["files", "changes"], h.cx);
  expect(h.actions).toEqual([]);
  expect(JSON.parse(h.data.get("panels")!)).toEqual({ s1: null, s2: "changes" });
});

test("a reset that interrupts panel restoration records the final closed state", async () => {
  const h = await harness();
  h.data.set("panels", '{"s2":"files"}');
  const tabs = h.tabs();
  tabs.syncPanel({ id: "s1" }, { hidden: true }, {}, ["files"], h.cx);
  tabs.syncPanel({ id: "s2" }, { hidden: true }, {}, ["files"], h.cx);
  expect(h.actions.at(-1)).toEqual(["layout.show", { id: "panel" }]);
  tabs.syncPanel({ id: "s2" }, { hidden: true }, {}, ["files"], h.cx);
  h.expire(1000);
  tabs.syncPanel({ id: "s2" }, { hidden: true }, {}, ["files"], h.cx);
  expect(JSON.parse(h.data.get("panels")!)).toEqual({ s1: null, s2: null });
});

test("closing a panel that is unavailable in this layout preserves its saved choice", async () => {
  const h = await harness();
  h.data.set("panels", '{"s2":"prs"}');
  const tabs = h.tabs();
  tabs.syncPanel({ id: "s1" }, { hidden: false }, { active: "files" }, ["files"], h.cx);
  tabs.syncPanel({ id: "s2" }, { hidden: false }, { active: "files" }, ["files"], h.cx);
  expect(h.actions).toEqual([["layout.hide", { id: "panel" }]]);
  tabs.syncPanel({ id: "s2" }, { hidden: true }, {}, ["files"], h.cx);
  expect(JSON.parse(h.data.get("panels")!)).toEqual({ s1: "files", s2: "prs" });
});

test("a pin click asks the app to pin and the row flips at once", async () => {
  const h = await harness();
  const list = h.agents();
  list.togglePin({ address: "cloud/t1", pinned: false }, h.cx);
  expect(h.actions).toEqual([["terminal.pin", { terminal: "cloud/t1", pinned: true }]]);
  expect(list.pendingPins.get("cloud/t1")).toEqual({ pinned: true });
});

test("a second click follows the state the row shows, not the one the daemon last sent", async () => {
  const h = await harness();
  const list = h.agents();
  const agent = { address: "cloud/t1", pinned: false };
  list.togglePin(agent, h.cx);
  list.togglePin(agent, h.cx);
  expect(h.actions).toEqual([
    ["terminal.pin", { terminal: "cloud/t1", pinned: true }],
    ["terminal.pin", { terminal: "cloud/t1", pinned: false }],
  ]);
});

test("feedback ends when the request expires, and a click then follows the agent's own state", async () => {
  const h = await harness();
  const list = h.agents();
  const agent = { address: "cloud/t1", pinned: true };
  list.togglePin(agent, h.cx);
  h.expire(4000);
  expect(list.pendingPins.size).toBe(0);
  list.togglePin(agent, h.cx);
  expect(h.actions.map(([, args]) => (args as { pinned: boolean }).pinned)).toEqual([false, false]);
});
