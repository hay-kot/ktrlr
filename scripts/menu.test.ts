import { expect, test } from "bun:test";
import { shellStub } from "./shell-stub";
import { readFile } from "node:fs/promises";
import { loadUi } from "./ktrlr-ui";

type Action = { id: string; label: string; icon: string; group: string; command: string; args: Record<string, unknown>; checked: boolean; disabled: string | null };
type Pane = { pane: string; tab: string; terminal: string | null; view?: string; agent_actions?: Action[] | null };

// The menu mod's items for a pane ("pane") or a tab ("tab") target.
async function menuItems(kind: "pane" | "tab", id: string, panes: Pane[]) {
  const source = (await readFile(new URL("../defaults/mods/menu/main.js", import.meta.url), "utf8"))
    .replace(/^import .*;\n/gm, "").replace("export default class Menu extends View", "class Menu extends View");
  const target = kind === "pane"
    ? { tab: "pane", target: { pane: id, terminal: panes.find((p) => p.pane === id)?.terminal ?? undefined } }
    : { tab: "tab", target: { id, space: "s-1" } };
  const bindings: Record<string, unknown> = {
    View: class {}, div: () => ({}), svg: () => ({}), shell: () => shellStub(), v_flex: () => ({}), h_flex: () => ({}),
    run() {}, props: () => target, closeOverlay() {}, theme: () => ({}), keys: () => [], window: () => null,
    terminals: () => [{ address: "t1", labels: {} }], spaces: () => [{ id: "s-1", tabs: [{ id: "tab1" }, { id: "tab2" }] }],
    panes: () => panes, viewKinds: () => [], setShared() {}, shared: () => null, pages: () => [], views: () => ({}),
    formatShortcut: (await loadUi()).formatShortcut,
  };
  const { items } = new Function(...Object.keys(bindings), `${source}\nreturn { items };`)(...Object.values(bindings));
  return items(target) as [string, string, Record<string, unknown>, boolean, string | false, string?, string?][];
}

// What the app's agent_actions gives an agent pane (src/agent_actions.rs): the menus show it as it comes.
const actions: Action[] = [
  { id: "view", label: "Conversation View", icon: "message-square", group: "conversation", command: "conversation.switch", args: { session: "s-1", agent: "claude", pane: "p1", view: "conversation" }, checked: false, disabled: null },
  { id: "switch", label: "Switch agent...", icon: "arrow-left-right", group: "agent", command: "session.switch", args: { session: "s-1", agent: "claude", pane: "p1" }, checked: false, disabled: null },
  { id: "interrupt", label: "Interrupt", icon: "square", group: "agent", command: "agent.interrupt", args: { session: "s-1", agent: "claude", pane: "p1" }, checked: false, disabled: "The agent isn't working" },
  { id: "notify-mute", label: "Mute", icon: "ban", group: "notify", command: "agent.notify", args: { session: "s-1", agent: "claude", mode: "mute" }, checked: true, disabled: null },
];
const agent: Pane = { pane: "p1", tab: "tab1", terminal: "t1", agent_actions: actions };
const shell: Pane = { pane: "p3", tab: "tab2", terminal: "t3", agent_actions: null };

const asItem = (a: Action) => [a.label, a.command, a.args, a.checked, a.disabled || false, a.icon, a.group];

test("an agent pane's menu lists its agent's actions as the app gives them, faded and checked ones included", async () => {
  const items = await menuItems("pane", "p1", [agent]);
  for (const a of actions) expect(items).toContainEqual(asItem(a));
  const at = items.findIndex((i) => i[0] === "Conversation View");
  expect(items.slice(at, at + actions.length).map((i) => i[0])).toEqual(actions.map((a) => a.label));
});

test("a tab that is one agent's pane offers the same actions as the pane (#8: the sidebar row of a lone agent)", async () => {
  const tab = await menuItems("tab", "tab1", [agent]);
  const pane = await menuItems("pane", "p1", [agent]);
  const agentOnly = (list: typeof tab) => list.filter((i) => i[6] !== undefined);
  expect(agentOnly(tab)).toEqual(agentOnly(pane));
  expect(agentOnly(tab).length).toBe(actions.length);
});

test("a pane or tab with no agent lists no agent actions, and a split tab names no single agent", async () => {
  expect((await menuItems("pane", "p3", [shell])).some((i) => i[6] !== undefined)).toBe(false);
  const split = await menuItems("tab", "tab1", [agent, { ...shell, tab: "tab1" }]);
  expect(split.some((i) => i[6] !== undefined)).toBe(false);
});

// t-3yezmrda: Split right with Diff showed Split right's Cmd+D, because the hint matched the first argument alone.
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
  const { shortcut } = new Function(...Object.keys(bindings), `${source}\nreturn { shortcut };`)(...Object.values(bindings));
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
      shared: (k: string) => (k === "tabs.closed" ? closed : null), pages: () => [], views: () => ({}), features: () => [], formatShortcut: (await loadUi()).formatShortcut,
    };
    const { items } = new Function(...Object.keys(bindings), `${source}\nreturn { items };`)(...Object.values(bindings));
    const list = items({ tab: "tab", target: { id, space: "s-1" } }) as [string, string, Record<string, unknown>, boolean, string | false][];
    return Object.fromEntries(list.map((i) => [i[0], { command: i[1], args: i[2], disabled: i[4] || false }]));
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
