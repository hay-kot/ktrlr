import { expect, test } from "bun:test";
import { shellStub } from "./shell-stub";
import { readFile } from "node:fs/promises";
import { loadUi } from "./ktrlr-ui";

type Item = { label: string; icon?: string; command?: string; hint?: string; picture?: unknown; disabled?: string; action?: () => void };

async function source(path: string) {
  return (await readFile(new URL(`../defaults/mods/${path}`, import.meta.url), "utf8")).replace(/^import .*;\n/gm, "");
}

async function sidebarMenu(options: Record<string, unknown>) {
  const ran: unknown[] = [];
  const text = (await source("sidebar/menus.js")).replace(/^export /gm, "");
  const bindings: Record<string, unknown> = {
    div: () => ({}), image: () => ({}), svg: () => ({}), shell: () => shellStub(), h_flex: () => ({}), v_flex: () => ({}), ScrollHandle: {},
    agents: () => [], closeOverlay() {}, shared: () => null, daemonCall: async () => ({ ok: true, result: { actions: [] } }), keys: () => [], machines: () => [], props: () => ({}),
    run: (...args: unknown[]) => ran.push(args), openOverlay: (o: unknown) => ran.push(["openOverlay", o]), spaces: () => [], window: () => ({ platform: "linux" }),
    coreMachines: async () => [], PALETTE: [], markFill: () => "",
    formatShortcut: (await loadUi()).formatShortcut,
    moveSection() {}, moveTarget: () => null, sidebarSections: () => [], toggleSection() {},
  };
  const { SidebarMenu } = new Function(...Object.keys(bindings), `${text}\nreturn { SidebarMenu };`)(...Object.values(bindings));
  const pending: Promise<unknown>[] = [];
  const cx = { focus_handle: () => ({ focus() {} }), notify() {}, spawn: (task: (cx: unknown) => Promise<unknown>) => pending.push(task(cx)) };
  const menu = new SidebarMenu(options, cx);
  await Promise.all(pending);
  return { menu, ran };
}

const switchItem = (items: Item[]) => items.find(i => i.command === "session.switch");

test("an active coding session's menu offers Switch agent, which asks the app for the agent list", async () => {
  const { menu, ran } = await sidebarMenu({ menu: "space", space: "box/s-1", state: "active", refuses: ["session.recycle"] });
  const item = switchItem(menu.spaceItems())!;
  expect(item.label).toBe("Switch agent...");
  expect(item.disabled).toBeUndefined();
  item.action!();
  expect(ran).toEqual([["session.switch", { session: "box/s-1" }]]);
});

test("a chat's menu leaves out Switch agent because the daemon lists it in refuses", async () => {
  const { menu } = await sidebarMenu({ menu: "space", space: "s-2", state: "active", chat: true, refuses: ["session.recycle", "session.open:agent", "session.switch"] });
  expect(switchItem(menu.spaceItems())).toBeUndefined();
});

test("a stopped session shows Switch agent faded, with the reason", async () => {
  const { menu } = await sidebarMenu({ menu: "space", space: "s-3", state: "stopped", refuses: [] });
  expect(switchItem(menu.spaceItems())?.disabled).toBe("Start the session first");
});

test("a session that is still being made has no Switch agent", async () => {
  const { menu } = await sidebarMenu({ menu: "space", space: "s-4", state: "creating", refuses: [] });
  expect(switchItem(menu.spaceItems())).toBeUndefined();
});

test("the agent menu the app opens runs session.switch with the pick and shows each agent's hint and icon", async () => {
  const items = [
    { label: "Codex", icon: "terminal", picture: { path: "icons/codex.svg", tint: true }, hint: "keeps the conversation", command: "session.switch", args: { session: "box/s-1", to: "codex" } },
    { label: "Gemini", icon: "terminal", picture: null, hint: "sends a summary", command: "session.switch", args: { session: "box/s-1", to: "gemini" } },
  ];
  const { menu, ran } = await sidebarMenu({ menu: "items", items });
  const shown = menu.commandItems() as Item[];
  expect(shown.map(i => [i.label, i.hint])).toEqual([["Codex", "keeps the conversation"], ["Gemini", "sends a summary"]]);
  expect(shown[0].picture).toEqual({ path: "icons/codex.svg", tint: true });
  shown[1].action!();
  expect(ran).toEqual([["session.switch", { session: "box/s-1", to: "gemini" }]]);
});

async function paneItems(pane: Record<string, unknown>, conversationOn = true) {
  const text = (await source("menu/main.js")).replace("export default class Menu extends View", "class Menu extends View");
  const target = { tab: "pane", target: { pane: pane.pane } };
  const bindings: Record<string, unknown> = {
    View: class {}, div: () => ({}), svg: () => ({}), shell: () => shellStub(), v_flex: () => ({}), h_flex: () => ({}),
    run() {}, props: () => target, closeOverlay() {}, theme: () => ({}), keys: () => [], window: () => null,
    terminals: () => [], spaces: () => [{ id: "s-1", tabs: [{ id: "tab1" }] }],
    panes: () => [{ tab: "tab1", terminal: null, ...pane }], viewKinds: () => [], setShared() {}, shared: () => null, pages: () => [], views: () => ({}),
    features: () => [{ id: "conversation", enabled: conversationOn }], formatShortcut: (await loadUi()).formatShortcut,
  };
  const { items } = new Function(...Object.keys(bindings), `${text}\nreturn { items };`)(...Object.values(bindings));
  return items(target) as [string, string, Record<string, unknown>][];
}

test("a conversation pane of a session's own agent offers Switch agent in its right-click menu", async () => {
  const items = await paneItems({ pane: "p2", view: "conversation", conversation: "conversation", switch_agent: true });
  expect(items.find(i => i[0] === "Switch agent...")).toEqual(["Switch agent...", "session.switch", { pane: "p2" }]);
});

test("a conversation pane the app says cannot switch, and a pane with the feature off, have no Switch agent", async () => {
  expect((await paneItems({ pane: "p2", view: "conversation", conversation: "conversation", switch_agent: false })).some(i => i[1] === "session.switch")).toBe(false);
  expect((await paneItems({ pane: "p2", view: "conversation", conversation: "conversation", switch_agent: true }, false)).some(i => i[1] === "session.switch")).toBe(false);
});

test("a session's menu offers Ship settings, which opens its dialog; a chat's does not", async () => {
  const { menu, ran } = await sidebarMenu({ menu: "space", space: "box/s-1", state: "stopped", refuses: [] });
  const item = (menu.spaceItems() as Item[]).find(i => i.label === "Ship settings...")!;
  item.action!();
  expect(ran).toEqual([["openOverlay", { mod: "ship-settings", kind: "dialog", props: { session: "box/s-1" } }]]);
  const chat = await sidebarMenu({ menu: "space", space: "s-2", state: "active", chat: true, refuses: ["session.switch"] });
  expect((chat.menu.spaceItems() as Item[]).some(i => i.label === "Ship settings...")).toBe(false);
});
