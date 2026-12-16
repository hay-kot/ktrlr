import { expect, test } from "bun:test";
import { shellStub } from "./shell-stub";
import { readFile } from "node:fs/promises";
import { loadUi } from "./ktrlr-ui";

type Item = { label: string; icon?: string; action?: () => void };
type Pane = { pane: string; tab: string; terminal: string | null; pinned?: boolean };

async function source(path: string) {
  return (await readFile(new URL(`../defaults/mods/${path}`, import.meta.url), "utf8")).replace(/^import .*;\n/gm, "");
}

// The sidebar session menu, built without a window.
async function sessionMenu(options: Record<string, unknown>, spaces: unknown[] = [], actions: unknown[] = []) {
  const ran: unknown[] = [];
  const asked: unknown[] = [];
  const text = (await source("sidebar/menus.js")).replace(/^export /gm, "");
  const bindings: Record<string, unknown> = {
    div: () => ({}), svg: () => ({}), shell: () => shellStub(), h_flex: () => ({}), v_flex: () => ({}), ScrollHandle: {},
    agents: () => [], closeOverlay() {}, shared: () => null, daemonCall: async (...args: unknown[]) => { asked.push(args); return { ok: true, result: { actions } }; }, keys: () => [], machines: () => [], props: () => ({}),
    run: (...args: unknown[]) => ran.push(args), spaces: () => spaces, window: () => ({ platform: "linux" }),
    coreMachines: async () => [], PALETTE: [], markFill: () => "",
    formatShortcut: (await loadUi()).formatShortcut, agentMenu: (await loadUi()).agentMenu, agentsMenu: (await loadUi()).agentsMenu,
    moveSection() {}, moveTarget: () => null, sidebarSections: () => [], toggleSection() {},
  };
  const { SidebarMenu } = new Function(...Object.keys(bindings), `${text}\nreturn { SidebarMenu };`)(...Object.values(bindings));
  const pending: Promise<unknown>[] = [];
  const cx = { focus_handle: () => ({ focus() {} }), notify() {}, spawn: (task: (cx: unknown) => Promise<unknown>) => pending.push(task(cx)) };
  const menu = new SidebarMenu({ menu: "space", ...options }, cx);
  await Promise.all(pending);
  return { items: menu.spaceItems() as Item[], ran, asked };
}

const pinItem = (items: Item[]) => items.find(i => i.label === "Pin" || i.label === "Unpin");

test("a session's menu lists its machine's session actions before Stop, and a chat's lists none", async () => {
  const actions = [
    { id: "restart", label: "Restart dev server", type: "shell", inputs: [] },
    { id: "deploy", label: "Deploy", type: "shell", inputs: [{ name: "env" }] },
  ];
  const { items, ran, asked } = await sessionMenu({ space: "box/s-1", state: "active" }, [], actions);
  expect(asked).toEqual([["action.list", { machine: "box", target: "session" }]]);
  const labels = items.map(i => i.label);
  expect(labels.indexOf("Deploy...")).toBe(labels.indexOf("Restart dev server") + 1);
  expect(labels.indexOf("Stop")).toBe(labels.indexOf("Deploy...") + 1);
  items.find(i => i.label === "Restart dev server")!.action!();
  expect(ran).toEqual([["session.action", { session: "box/s-1", action: "restart" }]]);

  const chat = await sessionMenu({ space: "s-2", state: "active", chat: true }, [], actions);
  expect(chat.asked).toEqual([]);
  expect(chat.items.map(i => i.label)).not.toContain("Restart dev server");
});

test("a session or chat row menu pins with pin.add and unpins with pin.remove", async () => {
  const chat = await sessionMenu({ space: "box/s-1", state: "active", chat: true, pinned: false });
  expect(pinItem(chat.items)?.label).toBe("Pin");
  pinItem(chat.items)!.action!();
  expect(chat.ran).toEqual([["pin.add", { session: "box/s-1" }]]);

  const code = await sessionMenu({ space: "s-2", state: "stopped", pinned: true });
  expect(pinItem(code.items)?.label).toBe("Unpin");
  pinItem(code.items)!.action!();
  expect(code.ran).toEqual([["pin.remove", { session: "s-2" }]]);
});

test("the menu has no Show in Code, and a plain space has no Pin", async () => {
  const { items } = await sessionMenu({ space: "s-1", state: "active", chat: true, pinned: false });
  expect(items.map(i => i.label)).not.toContain("Show in Code");
  expect(items.map(i => i.label)).not.toContain("Hide from Code");
  const plain = await sessionMenu({ space: "p1" }, [{ id: "p1", sessionState: null }]);
  expect(pinItem(plain.items)).toBeUndefined();
});

test("a code session's menu has no Open diff: the new-tab menu, status bar and palette open it", async () => {
  const { items } = await sessionMenu({ space: "s-1", state: "active", chat: false });
  expect(items.map(i => i.label)).not.toContain("Open diff");
});

test("a menu opened from the spaces list reads the pin from the space", async () => {
  const { items } = await sessionMenu({ space: "s-3" }, [{ id: "s-3", sessionState: "active", pinned: true }]);
  expect(pinItem(items)?.label).toBe("Unpin");
});

// The menu mod's items for a target.
async function menuItems(target: { tab: string; target: Record<string, unknown> }, panes: Pane[]) {
  const text = (await source("menu/main.js")).replace("export default class Menu extends View", "class Menu extends View");
  const bindings: Record<string, unknown> = {
    View: class {}, div: () => ({}), svg: () => ({}), shell: () => shellStub(), v_flex: () => ({}), h_flex: () => ({}),
    run() {}, props: () => target, closeOverlay() {}, theme: () => ({}), keys: () => [], window: () => null,
    terminals: () => [{ address: "t1", labels: {} }, { address: "t2", labels: {} }], spaces: () => [{ id: "terminals", tabs: [{ id: "tab1" }, { id: "tab2" }] }],
    panes: () => panes, viewKinds: () => [], features: () => [], setShared() {}, shared: () => null, formatShortcut: (await loadUi()).formatShortcut, agentMenu: (await loadUi()).agentMenu, agentsMenu: (await loadUi()).agentsMenu,
  };
  const { items } = new Function(...Object.keys(bindings), `${text}\nreturn { items };`)(...Object.values(bindings));
  // Headings and submenus group the rows; the pin items are plain rows.
  return (items(target) as unknown[]).filter(Array.isArray) as [string, string, Record<string, unknown>][];
}

const panes: Pane[] = [
  { pane: "p1", tab: "tab1", terminal: "t1", pinned: true },
  { pane: "p2", tab: "tab2", terminal: "t2" },
  { pane: "p3", tab: "tab2", terminal: "t3" },
];

test("a pane menu pins its terminal and unpins a pinned one", async () => {
  const unpinned = await menuItems({ tab: "pane", target: { pane: "p2", terminal: "t2", tab: "tab2", space: "terminals" } }, panes);
  expect(unpinned.find(i => i[0] === "Pin")).toEqual(["Pin", "pin.add", { terminal: "t2" }]);
  const pinned = await menuItems({ tab: "pane", target: { pane: "p1", terminal: "t1", tab: "tab1", space: "terminals" } }, panes);
  expect(pinned.find(i => i[0] === "Unpin")).toEqual(["Unpin", "pin.remove", { terminal: "t1" }]);
});

test("a tab menu pins the terminal of a tab that holds one, and offers nothing for a split tab", async () => {
  const lone = await menuItems({ tab: "tab", target: { id: "tab1", space: "terminals" } }, panes);
  expect(lone.find(i => i[0] === "Unpin")).toEqual(["Unpin", "pin.remove", { terminal: "t1" }]);
  const split = await menuItems({ tab: "tab", target: { id: "tab2", space: "terminals" } }, panes);
  expect(split.some(i => i[1].startsWith("pin."))).toBe(false);
});
