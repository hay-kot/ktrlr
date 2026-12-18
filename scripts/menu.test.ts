import { expect, test } from "bun:test";
import { shellStub } from "./shell-stub";
import { readFile } from "node:fs/promises";
import { loadUi } from "./ktrlr-ui";
import { modFunction } from "./mod-function";

type Action = { id: string; label: string; icon: string; group: string; command: string; args: Record<string, unknown>; checked: boolean; disabled: string | null };
type Pane = { pane: string; tab: string; terminal: string | null; view?: string; space?: string; agent_actions?: Action[] | null };
type Item = [string, string, Record<string, unknown>, boolean, string | false, string?];
type Entry = Item | { heading: string } | { submenu: string; icon: string; items: Item[] };

// The menu mod evaluated with stand-ins for what it imports: its items(), rows() and Menu class.
async function loadMenu(over: Record<string, unknown> = {}) {
  const source = (await readFile(new URL("../defaults/mods/menu/main.js", import.meta.url), "utf8"))
    .replace(/^import .*;\n/gm, "").replace("export default class Menu extends View", "class Menu extends View");
  const ui = await loadUi();
  const bindings: Record<string, unknown> = {
    View: class {}, div: () => ({}), svg: () => ({}), shell: () => shellStub(), v_flex: () => ({}), h_flex: () => ({}), ScrollHandle: { new: () => ({ scroll_to_item() {} }) },
    run() {}, props: () => ({}), closeOverlay() {}, theme: () => ({}), keys: () => [], window: () => null, SectionLabel: { new: () => ({}) },
    terminals: () => [{ address: "t1", labels: {} }], spaces: () => [{ id: "s-1", tabs: [{ id: "tab1" }, { id: "tab2" }] }],
    panes: () => [], viewKinds: () => [], setShared() {}, shared: () => null, pages: () => [], views: () => ({}),
    formatShortcut: ui.formatShortcut, agentMenu: ui.agentMenu, ...over,
  };
  return modFunction(bindings, `${source}\nreturn { items, rows, Menu };`);
}

// The menu mod's items for a pane ("pane") or a tab ("tab") target.
async function menuItems(kind: "pane" | "tab", id: string, panes: Pane[], over: Record<string, unknown> = {}) {
  const target = kind === "pane"
    ? { tab: "pane", target: { pane: id, terminal: panes.find((p) => p.pane === id)?.terminal ?? undefined } }
    : { tab: "tab", target: { id, space: "s-1" } };
  const { items } = await loadMenu({ panes: () => panes, props: () => target, ...over });
  return items(target) as Entry[];
}

const label = (e: Entry) => (Array.isArray(e) ? e[0] : "heading" in e ? `# ${e.heading}` : `> ${e.submenu}`);

// What the app's agent_actions gives an agent pane (src/agent_actions.rs): the menus group it the same way (agentMenu).
const act = (id: string, labelText: string, group: string, command: string, extra: Partial<Action> = {}): Action =>
  ({ id, label: labelText, icon: "x", group, command, args: { session: "s-1", agent: "claude", pane: "p1" }, checked: false, disabled: null, ...extra });
const actions: Action[] = [
  act("view", "Conversation View", "conversation", "conversation.switch"),
  act("switch", "Switch agent...", "agent", "session.switch"),
  act("interrupt", "Interrupt", "agent", "agent.interrupt", { disabled: "The agent isn't working" }),
  act("notify-default", "Notify by default", "notify", "agent.notify"),
  act("notify-mute", "Mute", "notify", "agent.notify", { checked: true }),
];
const agent: Pane = { pane: "p1", tab: "tab1", terminal: "t1", agent_actions: actions };
const shell: Pane = { pane: "p3", tab: "tab2", terminal: "t3", agent_actions: null };

test("an agent pane's menu: the agent's actions under Agent with its notify modes folded, then the pane's under Pane, then Close", async () => {
  const items = await menuItems("pane", "p1", [agent], { viewKinds: () => [{ kind: "diff", title: "Diff" }] });
  expect(items.map(label)).toEqual([
    "Edit...", "# Agent", "Conversation View", "Switch agent...", "Interrupt", "> Notify",
    "# Pane", "Split right", "Split down", "> Split right with", "Zoom", "Pin", "Send right-clicks to pane", "Close pane",
  ]);
  const notify = items.find((e) => !Array.isArray(e) && "submenu" in e && e.submenu === "Notify") as { items: Item[] };
  expect(notify.items.map((i) => [i[0], i[1], i[3]])).toEqual([["Notify by default", "agent.notify", false], ["Mute", "agent.notify", true]]);
  const interrupt = items.find((e) => Array.isArray(e) && e[0] === "Interrupt") as Item;
  expect(interrupt[4]).toBe("The agent isn't working");
  const split = items.find((e) => !Array.isArray(e) && "submenu" in e && e.submenu === "Split right with") as { items: Item[] };
  expect(split.items).toEqual([["Diff", "pane.split", { direction: "right", pane: "p1", view: "diff" }]]);
});

test("a tab that is one agent's pane groups the same agent actions as the pane (#8: the sidebar row of a lone agent)", async () => {
  const agentPart = (list: Entry[]) => list.slice(list.findIndex((e) => label(e) === "# Agent"), list.findIndex((e) => label(e) === "> Notify") + 1);
  const tab = await menuItems("tab", "tab1", [agent]);
  expect(agentPart(tab)).toEqual(agentPart(await menuItems("pane", "p1", [agent])));
  expect(tab.map(label)).toContain("# Tab");
});

test("a pane or tab with no agent has no Agent group, and a split tab names no single agent", async () => {
  expect((await menuItems("pane", "p3", [shell])).map(label)).not.toContain("# Agent");
  expect((await menuItems("tab", "tab1", [agent, { ...shell, tab: "tab1" }])).map(label)).not.toContain("# Agent");
});

test("a submenu opens its items under its row and the keys pass over headings", async () => {
  const target = { tab: "pane", target: { pane: "p1", terminal: "t1" } };
  const ran: unknown[] = [];
  const { Menu } = await loadMenu({ panes: () => [agent], props: () => target, run: (...a: unknown[]) => ran.push(a) });
  const menu = new Menu();
  menu.init({}, { focus_handle: () => ({ focus() {} }) });
  const shown = () => menu.shown().map((r: any) => (r.heading ? `# ${r.heading}` : r.submenu ? `> ${r.submenu.submenu}` : `${r.parent ? "  " : ""}${r.it[0]}`));
  const at = (text: string) => shown().indexOf(text);
  expect(menu.step(menu.shown(), at("Edit..."), 1)).toBe(at("Conversation View"));
  menu.at = at("> Notify");
  menu.side(true);
  expect(shown().slice(at("> Notify"), at("> Notify") + 3)).toEqual(["> Notify", "  Notify by default", "  Mute"]);
  menu.at = at("  Mute");
  menu.choose(menu.at);
  expect(ran).toEqual([["agent.notify", { session: "s-1", agent: "claude", pane: "p1" }]]);
  menu.side(false);
  expect(shown()).not.toContain("  Mute");
  expect(menu.at).toBe(at("> Notify"));
  menu.choose(menu.at);
  expect(shown()).toContain("  Mute");
});

test("a key hint shows only on the item that does what the key does", async () => {
  const source = (await readFile(new URL("../defaults/mods/menu/main.js", import.meta.url), "utf8"))
    .replace(/^import .*;\n/gm, "").replace("export default class Menu extends View", "class Menu extends View");
  const keys = [
    { section: "global", action: "pane.split:right", keys: "cmd-d" },
    { section: "global", action: "tab.close", keys: "cmd-w" },
  ];
  const bindings: Record<string, unknown> = {
    View: class {}, div: () => ({}), svg: () => ({}), shell: () => shellStub(), v_flex: () => ({}), h_flex: () => ({}), ScrollHandle: { new: () => ({}) },
    run() {}, props: () => ({}), closeOverlay() {}, theme: () => ({}), keys: () => keys, window: () => ({ platform: "macos" }),
    terminals: () => [], spaces: () => [], panes: () => [], viewKinds: () => [], setShared() {}, shared: () => null, pages: () => [], views: () => ({}),
    features: () => [], formatShortcut: (await loadUi()).formatShortcut,
  };
  const { shortcut } = modFunction(bindings, `${source}\nreturn { shortcut };`);
  const cmdD = shortcut("pane.split", { direction: "right", pane: "p1" });
  expect(cmdD).not.toBe("");
  expect(shortcut("pane.split", { direction: "right", pane: "p1", view: "diff" })).toBe("");
  expect(shortcut("pane.split", { direction: "down", pane: "p1" })).toBe("");
  expect(shortcut("tab.close", { id: "tab1" })).not.toBe("");
});

// t-x1cunfd1: the tab menu's browser actions, faded in place when they have nothing to act on.
test("a tab menu offers Duplicate, Close other tabs, Close tabs to the right and Reopen closed tab", async () => {
  const source = (await readFile(new URL("../defaults/mods/menu/main.js", import.meta.url), "utf8"))
    .replace(/^import .*;\n/gm, "").replace("export default class Menu extends View", "class Menu extends View");
  const tabMenu = async (id: string, tabs: string[], closed: number) => {
    const bindings: Record<string, unknown> = {
      View: class {}, div: () => ({}), svg: () => ({}), shell: () => shellStub(), v_flex: () => ({}), h_flex: () => ({}), ScrollHandle: { new: () => ({}) },
      run() {}, props: () => ({}), closeOverlay() {}, theme: () => ({}), keys: () => [], window: () => null,
      terminals: () => [], spaces: () => [{ id: "s-1", tabs: tabs.map((t) => ({ id: t })) }], panes: () => [], viewKinds: () => [], setShared() {},
      shared: (k: string) => (k === "tabs.closed" ? closed : null), pages: () => [], views: () => ({}), formatShortcut: (await loadUi()).formatShortcut, agentMenu: (await loadUi()).agentMenu,
    };
    const { items } = modFunction(bindings, `${source}\nreturn { items };`);
    const list = items({ tab: "tab", target: { id, space: "s-1" } }) as [string, string, Record<string, unknown>, boolean, string | false][];
    return Object.fromEntries(list.filter(Array.isArray).map((i) => [i[0], { command: i[1], args: i[2], disabled: i[4] || false }]));
  };
  const middle = await tabMenu("b", ["a", "b", "c"], 2);
  expect(middle["Duplicate tab"]).toEqual({ command: "tab.duplicate", args: { id: "b" }, disabled: false });
  expect(middle["Close other tabs"]).toEqual({ command: "tab.close_others", args: { id: "b" }, disabled: false });
  expect(middle["Close tabs to the right"]).toEqual({ command: "tab.close_right", args: { id: "b" }, disabled: false });
  expect(middle["Reopen closed tab"].disabled).toBe(false);
  const alone = await tabMenu("a", ["a"], 0);
  expect(alone["Close other tabs"].disabled).toBe("It is the only tab");
  expect(alone["Close tabs to the right"].disabled).toBe("No tabs to its right");
  expect(alone["Reopen closed tab"].disabled).toBe("Nothing was closed");
});

test("a terminal's selection offers Quote in conversation only while a conversation is open beside it (t-aduul6pd)", async () => {
  const term: Pane = { pane: "p3", tab: "tab2", terminal: "t3", space: "s-1", agent_actions: null };
  const conversation: Pane = { pane: "p4", tab: "tab2", terminal: null, view: "conversation", space: "s-1" };
  const elsewhere: Pane = { ...conversation, pane: "p5", space: "s-2" };
  const selected = { terminals: () => [{ address: "t3", labels: {}, selection: { start: { row: 0, col: 0 }, end: { row: 0, col: 4 } } }] };
  const unselected = { terminals: () => [{ address: "t3", labels: {}, selection: null }] };
  const quote = (items: Entry[]) => items.find((e) => Array.isArray(e) && e[1] === "terminal.quote");
  expect(quote(await menuItems("pane", "p3", [term, conversation], selected))).toEqual(["Quote in conversation", "terminal.quote", { terminal: "t3" }]);
  expect(quote(await menuItems("pane", "p3", [term, conversation], unselected))).toBeUndefined();
  expect(quote(await menuItems("pane", "p3", [term, elsewhere], selected))).toBeUndefined();
});
