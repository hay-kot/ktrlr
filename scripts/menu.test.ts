import { expect, test } from "bun:test";
import { shellStub } from "./shell-stub";
import { readFile } from "node:fs/promises";
import { loadUi } from "./ktrlr-ui";

type Pane = { pane: string; tab: string; terminal: string | null; conversation?: "terminal" | "conversation" | null; view?: string };

// The menu mod's pane items for a target, with the conversation feature on or off.
async function paneItems(pane: string, panes: Pane[], conversationOn: boolean) {
  const source = (await readFile(new URL("../defaults/mods/menu/main.js", import.meta.url), "utf8"))
    .replace(/^import .*;\n/gm, "").replace("export default class Menu extends View", "class Menu extends View");
  const target = { tab: "pane", target: { pane, terminal: panes.find((p) => p.pane === pane)?.terminal ?? undefined } };
  const bindings: Record<string, unknown> = {
    View: class {}, div: () => ({}), svg: () => ({}), shell: () => shellStub(), v_flex: () => ({}), h_flex: () => ({}),
    run() {}, props: () => target, closeOverlay() {}, theme: () => ({}), keys: () => [], window: () => null,
    terminals: () => [{ address: "t1", labels: {} }], spaces: () => [{ id: "s-1", tabs: [{ id: "tab1" }] }],
    panes: () => panes, viewKinds: () => [], setShared() {}, shared: () => null, pages: () => [], views: () => ({}),
    features: () => [{ id: "conversation", enabled: conversationOn }], formatShortcut: (await loadUi()).formatShortcut,
  };
  const { items } = new Function(...Object.keys(bindings), `${source}\nreturn { items };`)(...Object.values(bindings));
  return items(target) as [string, string, Record<string, unknown>][];
}

const agent: Pane = { pane: "p1", tab: "tab1", terminal: "t1", conversation: "terminal" };
const conversation: Pane = { pane: "p2", tab: "tab1", terminal: null, view: "conversation", conversation: "conversation" };

test("an agent pane offers Conversation View when the feature is on", async () => {
  const items = await paneItems("p1", [agent], true);
  expect(items.find((i) => i[0] === "Conversation View")).toEqual(["Conversation View", "conversation.switch", { pane: "p1", view: "conversation" }]);
  expect(items.some((i) => i[0] === "Terminal View")).toBe(false);
});

test("a conversation pane offers Terminal View", async () => {
  const items = await paneItems("p2", [conversation], true);
  expect(items.find((i) => i[0] === "Terminal View")).toEqual(["Terminal View", "conversation.switch", { pane: "p2", view: "terminal" }]);
  expect(items.some((i) => i[0] === "Conversation View")).toBe(false);
});

test("with the feature off no pane offers either view", async () => {
  for (const [pane, panes] of [["p1", [agent]], ["p2", [conversation]]] as const) {
    const items = await paneItems(pane, [...panes], false);
    expect(items.some((i) => i[1] === "conversation.switch")).toBe(false);
  }
});

test("a terminal that is not a session's agent offers neither view", async () => {
  const items = await paneItems("p1", [{ pane: "p1", tab: "tab1", terminal: "t1", conversation: null }], true);
  expect(items.some((i) => i[1] === "conversation.switch")).toBe(false);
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
