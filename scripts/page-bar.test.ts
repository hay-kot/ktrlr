import { expect, test } from "bun:test";
import { Element } from "./element-stub";
import { shellStub } from "./shell-stub";
import { readFile } from "node:fs/promises";
import { loadUi } from "./ktrlr-ui";

// Renders the shipped page bar without a window: every page tab closes like a session tab.

const cx = { notify() {}, stop_propagation() {} };

// The text field Rename (ktrlr-ui) drives.
class FakeInput {
  text = "";
  focused = false;
  handlers: Record<string, (e: unknown, cx: unknown) => void> = {};
  static last: FakeInput;
  static new() { return (FakeInput.last = new FakeInput()); }
  on(event: string, handler: (e: unknown, cx: unknown) => void) { this.handlers[event] = handler; return true; }
  set_value(text: string) { this.text = text; }
  set_selected_range() {}
  value() { return this.text; }
  focus() { this.focused = true; }
  blur() { if (this.focused) { this.focused = false; this.handlers.blur?.({}, cx); } }
}

async function pageBar(tabs: Record<string, unknown>[], store: Record<string, unknown> = {}, win: Record<string, unknown> = { platform: "linux" }, page: { layout?: unknown; sidebar?: { hidden: boolean } | null } = {}) {
  const ran: unknown[] = [];
  const opened: unknown[] = [];
  // nextCommand() as the host delivers "page-bar.<command>": one waiter at a time.
  let waiting: ((command: string) => void) | null = null;
  const nextCommand = () => new Promise<string>(resolve => { waiting = resolve; });
  const send = async (command: string) => { waiting?.(command); await new Promise(r => setTimeout(r, 0)); };
  const read = async (file: string) => (await readFile(new URL(`../defaults/mods/page-bar/${file}`, import.meta.url), "utf8")).replace(/^import .*;\n/gm, "");
  const text = (await read("main.js")).replace("export default class PageBar", "return class PageBar");
  const element = () => new Element();
  const { Rename, findNode, formatShortcut } = await loadUi({ div: element, InputState: FakeInput, Input: { new: element } });
  const values: Record<string, unknown> = {
    View: class {}, div: element, svg: element, h_flex: element, Rename, findNode, formatShortcut,
    Reorder: class { plan() { return null; } tab(el: Element) { return el; } held() { return false; } down() {} move() {} up() {} },
    pages: () => tabs, layout: () => page.layout ?? { id: "root", children: [] }, pageSidebar: () => page.sidebar ?? null, shared: (k: string) => store[k] ?? null, setShared: (k: string, v: unknown) => { store[k] = v; },
    nextCommand, run: (...args: unknown[]) => ran.push(args), openOverlay: (spec: unknown) => opened.push(spec), theme: () => ({}), shell: () => shellStub(), window: () => win, settings: () => ({ zoom: 1 }),
    notifications: () => ({ unread: 0, changed: 0 }), sharing: () => ({ changed: 0, waiting: Number(store["test.waiting"] ?? 0), on: store["test.sharing"] !== false }),
    needsYou: () => store["test.needs"] ?? { count: 0, shown: false },
    BarButton: { new: (_id: string, props: unknown) => Object.assign(element(), { props }) },
    keys: () => [{ section: "global", keys: "cmd-shift-m", action: "machine.menu" }], tint: (c: unknown, level: string) => `${c}/${level}`, daemonMachines: () => [],
  };
  const PageBar = new Function(...Object.keys(values), text)(...Object.values(values));
  const bar = new PageBar();
  bar.init(null, { ...cx, spawn: (task: (cx: unknown) => Promise<void>) => { task(cx); } });
  return { ran, opened, send, view: bar, render: () => bar.render(cx) as Element };
}

// The bar's controls left to right; the right end's buttons are one group (`page-bar-end`), listed one by one.
const order = (row: Element) => row.nodes.flatMap(n => n?.calls?.id?.[0] === "page-bar-end"
  ? (n.nodes as Element[]).map(c => c?.calls?.id?.[0])
  : [(n?.nodes?.[0] as Element | undefined)?.calls?.id?.[0] ?? n?.calls?.id?.[0]]);

const press = (el: Element, button: string, clicks = 1) =>
  (el.calls[`on_mouse_down:${button}`][0] as (e: unknown, cx: unknown) => void)({ click_count: clicks, position: { x: 0, y: 0 } }, cx);

const tabs = [
  { id: "code", layout: "code", title: "Code", icon: "code", single: true, active: true },
  { id: "tasks-1", layout: "tasks", title: "Tasks", icon: "tasks", single: false, active: false },
];

test("a dev build names its session and commit in a chip; a release shows none", async () => {
  const release = await pageBar(tabs, {}, { platform: "macos", dev: null });
  expect(release.render().findById("page-dev")).toBeUndefined();
  const dev = await pageBar(tabs, {}, { platform: "macos", dev: { session: "ktrlr-pages", commit: "93f90b8", label: "dev · ktrlr-pages · 93f90b8" } });
  const chip = dev.render().findById("page-dev")!;
  expect(chip.nodes).toContain("dev · ktrlr-pages · 93f90b8");
  expect(chip.calls.tooltip[0]).toBe("Dev build from ktrlr-pages at 93f90b8");
});

test("every page tab has an X, shown on the shown tab and on hover, that closes it", async () => {
  const bar = await pageBar(tabs);
  const opacity = (id: string) => bar.render().findById(id)!.calls.opacity[0];
  expect([opacity("page-close-code"), opacity("page-close-tasks-1")]).toEqual([1, 0]);
  (bar.render().findById("page-tasks-1")!.calls.on_hover[0] as (h: boolean, cx: unknown) => void)(true, cx);
  expect(opacity("page-close-tasks-1")).toBe(1);
  (bar.render().findById("page-close-code")!.calls.on_click[0] as (e: unknown, cx: unknown) => void)({}, cx);
  (bar.render().findById("page-tasks-1")!.calls["on_mouse_down:middle"][0] as (e: unknown, cx: unknown) => void)({}, cx);
  expect(bar.ran).toEqual([["page.close", { id: "code" }], ["page.close", { id: "tasks-1" }]]);
});

const pinnedTabs = [
  { id: "code", layout: "code", title: "Code", icon: "code", single: true, active: true, pinned: true },
  { id: "tasks-1", layout: "tasks", title: "Tasks", icon: "tasks", single: false, active: false, pinned: true },
  { id: "tasks-2", layout: "tasks", title: "Tasks 2", icon: "tasks", single: false, active: false, pinned: false },
  { id: "tasks-3", layout: "tasks", title: "Tasks 3", icon: "tasks", single: false, active: false, pinned: false },
];

test("a pinned tab keeps its label, has no X and does not close on a middle click", async () => {
  const bar = await pageBar(pinnedTabs);
  const row = bar.render();
  expect(row.findById("page-code")!.text()).toContain("Code");
  expect(row.ids("page-close-")).toEqual(["page-close-tasks-2", "page-close-tasks-3"]);
  expect(row.findById("page-pins-end")).toBeDefined();
  (row.findById("page-code")!.calls["on_mouse_down:middle"][0] as (e: unknown, cx: unknown) => void)({}, cx);
  expect(bar.ran).toEqual([]);
  expect((await pageBar(tabs)).render().findById("page-pins-end")).toBeUndefined();
});

const slimTab = (extra: Record<string, unknown> = {}) => ({ id: "terms", layout: "code", title: "Terminals", icon: "terminal", single: false, active: false, pinned: false, icon_only: true, query: "kind:terminal", filter_changed: false, ...extra });

test("an icon-only tab draws no label and no X, and names itself in its tooltip", async () => {
  for (const pinned of [false, true]) {
    const row = (await pageBar([slimTab({ pinned, active: true })])).render();
    const tab = row.findById("page-terms")!;
    expect(tab.text()).not.toContain("Terminals");
    expect(tab.calls.tooltip[0]).toBe("Terminals");
    expect(tab.calls.accessibility_label[0]).toBe("Terminals");
    expect(tab.calls.bg).toBeDefined();
    expect(row.ids("page-close-")).toEqual([]);
  }
});

test("an icon-only tab shows its filter on hover, and always once the filter is not its view's", async () => {
  const mark = (bar: Awaited<ReturnType<typeof pageBar>>) => bar.render().findById("page-filter-terms");
  const same = await pageBar([slimTab()]);
  expect(mark(same)!.calls.opacity[0]).toBe(0);
  expect(mark(same)!.calls.tab_index[0]).toBe(0);
  (same.render().findById("page-terms")!.calls.on_hover[0] as (h: boolean, cx: unknown) => void)(true, cx);
  expect(mark(same)!.calls.opacity[0]).toBe(1);
  (mark(same)!.calls.on_key_down[0] as (e: unknown, cx: unknown) => void)({ key: "enter" }, cx);
  expect(same.ran).toEqual([["page.select", { id: "terms" }], ["page.filter", { id: "terms" }]]);

  const changed = await pageBar([slimTab({ query: "kind:chat", filter_changed: true })]);
  expect(mark(changed)!.calls.opacity[0]).toBe(1);
  expect(mark(changed)!.calls.tooltip[0]).toBe("Terminals. Filtered: kind:chat");
  const cleared = await pageBar([slimTab({ query: null, filter_changed: true })]);
  expect(mark(cleared)!.calls.tooltip[0]).toBe("Terminals. Filter cleared");
  expect(mark(await pageBar([slimTab({ query: null })]))).toBeUndefined();
  expect(mark(await pageBar([slimTab({ icon_only: false })]))).toBeUndefined();
});

test("a press on an icon-only tab's filter mark is a press on the tab", async () => {
  const bar = await pageBar([slimTab()]);
  (bar.render().findById("page-filter-terms")!.calls.on_click[0] as (e: unknown, cx: unknown) => void)({}, cx);
  expect(bar.ran).toEqual([["page.select", { id: "terms" }]]);
});

test("the menu's Rename opens the name field on an icon-only tab", async () => {
  const store: Record<string, unknown> = { "page-bar.rename": "terms" };
  const bar = await pageBar([slimTab()], store);
  await bar.send("rename");
  expect(FakeInput.last.text).toBe("Terminals");
  FakeInput.last.text = "Shells";
  FakeInput.last.handlers.submit({}, cx);
  expect(bar.ran).toEqual([["page.rename", { id: "terms", name: "Shells" }]]);
});

test("a dragged tab lands inside its own group", async () => {
  const { Reorder } = await loadUi({ run: (...args: unknown[]) => ran.push(args), theme: () => ({}) });
  const ran: unknown[][] = [];
  const bar = await pageBar(pinnedTabs);
  const reorder = (bar.view as { reorder: unknown }).reorder = new Reorder("page.move");
  const drag = (id: string, dx: number) => {
    const row = bar.render();
    for (const p of pinnedTabs) (row.findById(`page-${p.id}`)!.calls.on_size_change[0] as (s: { width: number }) => void)({ width: 100 });
    press(row.findById(`page-${id}`)!, "left");
    reorder.move({ pressed_button: "left", position: { x: dx, y: 0 } }, cx);
    (bar.render().calls.on_window_mouse_up[1] as (e: unknown, cx: unknown) => void)({}, cx);
  };
  drag("code", 900);
  drag("tasks-3", -900);
  expect(ran).toEqual([["page.move", { id: "code", index: 2 }], ["page.move", { id: "tasks-3", index: 3 }]]);
});

test("a double-click renames a page tab in place; Enter saves, and an empty name resets it", async () => {
  const bar = await pageBar(tabs);
  press(bar.render().findById("page-tasks-1")!, "left", 2);
  expect(FakeInput.last.text).toBe("Tasks");
  expect(FakeInput.last.focused).toBe(true);
  FakeInput.last.text = "  Review  ";
  FakeInput.last.handlers.submit({}, cx);
  press(bar.render().findById("page-code")!, "left", 2);
  FakeInput.last.text = "";
  FakeInput.last.blur();
  expect(bar.ran).toEqual([["page.rename", { id: "tasks-1", name: "Review" }], ["page.rename", { id: "code", name: "" }]]);
});

test("Esc keeps the page's name", async () => {
  const bar = await pageBar(tabs);
  press(bar.render().findById("page-tasks-1")!, "left", 2);
  const esc = (el: Element): Element | undefined => el?.calls?.on_key_down ? el : (el?.nodes ?? []).map(esc).find(Boolean);
  (esc(bar.render().findById("page-tasks-1")!)!.calls.on_key_down[0] as (e: unknown, cx: unknown) => void)({ key: "escape" }, cx);
  FakeInput.last.blur();
  expect(bar.ran).toEqual([]);
});

test("a right-click opens the tab's menu, whose Rename edits the tab in place", async () => {
  const store: Record<string, unknown> = {};
  const bar = await pageBar(tabs, store);
  press(bar.render().findById("page-tasks-1")!, "right");
  expect(bar.opened).toEqual([{ mod: "menu", kind: "popup", width: 200, props: { tab: "page", target: { id: "tasks-1", single: false } } }]);
  // The menu names the tab, then sends the command: the field must open outside
  // render, where an input can take the keyboard.
  store["page-bar.rename"] = "tasks-1";
  bar.render();
  expect(FakeInput.last.focused).toBe(false);
  await bar.send("rename");
  expect(store["page-bar.rename"]).toBe(null);
  expect(FakeInput.last.focused).toBe(true);
  expect(FakeInput.last.text).toBe("Tasks");
});

test("the sidebar button folds a layout's sidebar node, or the page's own sidebar, and is faded on a page with none", async () => {
  const click = (bar: Awaited<ReturnType<typeof pageBar>>) => (bar.render().findById("page-sidebar")!.calls.on_click[0] as (e: unknown, cx: unknown) => void)({}, cx);
  const tip = (bar: Awaited<ReturnType<typeof pageBar>>) => bar.render().findById("page-sidebar")!.calls.tooltip[0];

  const node = await pageBar(tabs, {}, undefined, { layout: { id: "root", children: [{ id: "page", children: [{ id: "sidebar", hidden: false }] }] } });
  expect(tip(node)).toBe("Hide sidebar");
  click(node);
  expect(node.ran).toEqual([["layout.toggle", { id: "sidebar", page: true }]]);

  const own = await pageBar(tabs, {}, undefined, { sidebar: { hidden: false } });
  expect(tip(own)).toBe("Hide sidebar");
  click(own);
  expect(own.ran).toEqual([["layout.toggle", { id: "sidebar", page: true }]]);
  const folded = await pageBar(tabs, {}, undefined, { sidebar: { hidden: true } });
  expect(tip(folded)).toBe("Show sidebar");

  const none = await pageBar(tabs);
  expect(tip(none)).toBe("This page has no sidebar");
  expect(none.render().findById("page-sidebar")!.calls.opacity[0]).toBe(0.4);
  click(none);
  expect(none.ran).toEqual([]);
});

// t-v8yvywwi: the picker sits at the bar's far right. t-tvvh0y9b: it is an icon alone in every scope; one machine tints the
// icon with the accent and the tooltip names the machine.
test("the machine picker is the last control: an icon alone, tinted with the accent for one machine", async () => {
  const texts = (el: Element): string[] => el.nodes.flatMap(n => typeof n === "string" ? [n] : n?.nodes ? texts(n) : []);

  const all = (await pageBar(tabs, {}, { platform: "macos" })).render();
  const allIds = order(all);
  expect(allIds.at(-1)).toBe("page-machine");
  expect(allIds.indexOf("page-bell")).toBeLessThan(allIds.indexOf("page-machine"));
  const icon = all.findById("page-machine")!;
  expect(texts(icon)).toEqual([]);
  expect(icon.calls.tooltip[0]).toContain("All machines");
  expect(icon.calls.tooltip[0]).toContain("M");
  expect(icon.calls.bg).toBeUndefined();
  expect((icon.nodes[0] as Element).calls.text_color).toBeUndefined();

  const one = (await pageBar(tabs, { "machine.scope": { machine: "box" } }, { platform: "macos" })).render().findById("page-machine")!;
  expect(texts(one)).toEqual([]);
  expect(one.calls.tooltip[0]).toContain("box");
  expect(one.calls.bg).toBeUndefined();
  expect(one.calls.size[0]).toBe(28);
  expect((one.nodes[0] as Element).calls.text_color).toBeDefined();
});

// H8: the Share button sits left of the bell, counts what waits for the host (none at 0) and opens the Share page.
test("the Share button is left of the bell, counts what waits for the host and opens the Share page", async () => {
  const waiting = (await pageBar(tabs, { "test.waiting": 3 })).render();
  const ids = order(waiting);
  expect(ids.indexOf("page-share")).toBeGreaterThan(-1);
  expect(ids.indexOf("page-share")).toBeLessThan(ids.indexOf("page-bell"));
  const button = (row: Element) => (row.findById("page-share")!.nodes[0] as unknown as { props: Record<string, unknown> }).props;
  expect(button(waiting)).toMatchObject({ label: "Sharing", count: 3 });
  expect(button((await pageBar(tabs)).render()).count).toBe(0);

  const off = (await pageBar(tabs, { "test.sharing": false })).render();
  expect(order(off)).toContain("page-share");
  expect(order(off).indexOf("page-share")).toBeLessThan(order(off).indexOf("page-bell"));
  expect(button(off).count).toBe(0);

  const bar = await pageBar(tabs);
  (bar.render().findById("page-share")!.calls.on_click[0] as () => void)();
  expect(bar.ran).toEqual([["page.open", { kind: "share" }]]);
});

test("the Needs you button is the first at the right end, and only while the app says it shows", async () => {
  const quiet = order((await pageBar(tabs)).render());
  expect(quiet).not.toContain("page-needs-you");
  const bar = await pageBar(tabs, { "test.needs": { count: 3, shown: true } });
  const row = bar.render();
  expect((row.findById("page-bar-end")!.nodes as Element[])[0].calls.id[0]).toBe("page-needs-you");
  expect(order(row).filter(id => id !== "page-needs-you")).toEqual(quiet);
  const button = row.findById("page-needs-you")!;
  expect((button.nodes[0] as unknown as { props: unknown }).props).toMatchObject({ label: "Needs you", count: 3 });
  (button.calls.on_click[0] as () => void)();
  expect(bar.ran).toEqual([["needs_you.open"]]);
});

test("the right end's buttons sit one gap apart, and a layout with a bar slot gets the bar's end from the slot", async () => {
  const plain = await pageBar(tabs);
  const row = plain.render();
  const end = row.findById("page-bar-end")!;
  expect(end.calls.gap).toEqual([4]);
  expect(["page-share", "page-bell", "page-machine"].map(id => end.findById(id) !== undefined)).toEqual([true, true, true]);
  expect(row.calls.pr).toEqual([8]);
  const slotted = await pageBar(tabs, {}, { platform: "linux" }, {
    layout: { id: "root", children: [{ id: "topbar", children: [{ id: "page-tabs", content: { mod: "page-bar" } }, { id: "status", content: { slot: "bar" } }] }] },
  });
  expect(slotted.render().calls.pr).toEqual([0]);
});
