import { expect, test } from "bun:test";
import { Element } from "./element-stub";
import { shellStub } from "./shell-stub";
import { readFile } from "node:fs/promises";
import { loadUi } from "./ktrlr-ui";
import { modFunction } from "./mod-function";

// Renders the shipped session tab bar without a window and clicks its +.

// The text field Rename (ktrlr-ui) drives: what it holds, and its submit and blur handlers.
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
const cx = { notify() {}, stop_propagation() {} };

async function source(file: string, exported: string) {
  const text = await readFile(new URL(`../defaults/mods/session-tabs/${file}`, import.meta.url), "utf8");
  return text.replace(/^import .*;\n/gm, "").replace(`export default class ${exported}`, `return class ${exported}`).replace(`export class ${exported}`, `return class ${exported}`);
}

async function tabBar(space: Record<string, unknown> | null, panes: Record<string, unknown>[] = [], props: Record<string, unknown> | null = null) {
  const ran: unknown[] = [];
  const opened: unknown[] = [];
  const element = () => new Element();
  const { Rename } = await loadUi({ div: element, InputState: FakeInput, Input: { new: element } });
  const values: Record<string, unknown> = {
    View: class {}, div: element, image: element, h_flex: element, Rename,
    svg: (path: string) => { const el = new Element(); el.calls.path = [path]; return el; },
    Reorder: class { plan() { return null; } tab(el: Element) { return el; } down() {} },
    spaces: () => space ? [{ tabs: [], ...space, active: true }] : [], panes: () => panes, props: () => props,
    run: (...args: unknown[]) => ran.push(args), openOverlay: (spec: unknown) => opened.push(spec), theme: () => ({}), shell: () => shellStub(),
  };
  const plus = (await source("new.js", "")).replace(/^export function/gm, "function");
  Object.assign(values, new Function("run", "openOverlay", `${plus}; return { newTab, newMenu, newTip };`)(values.run, values.openOverlay));
  const SessionTabs = modFunction(values, await source("main.js", "SessionTabs"));
  const view = new SessionTabs();
  view.init();
  return { view, ran, opened, render: () => view.render() as Element };
}

async function clickPlus(space: Record<string, unknown> | null) {
  const { ran, opened, render } = await tabBar(space);
  const plus = render().findById("stab-new")!;
  (plus.calls.on_click[0] as () => void)();
  return { ran, opened, tooltip: plus.calls.tooltip[0] };
}

test("+ in the plain terminals space starts a terminal at once", async () => {
  const click = await clickPlus({ id: "terminals", plain: true });
  expect(click.ran).toEqual([["tab.new", { space: "terminals" }]]);
  expect(click.opened).toEqual([]);
  expect(click.tooltip).toBe("New terminal");
});

test("+ with no space open starts a plain terminal too", async () => {
  expect((await clickPlus(null)).ran).toEqual([["tab.new", { space: "terminals" }]]);
});

test("a layout whose tabs hold only their own things has no +", async () => {
  expect((await tabBar({ id: "shared:local/sh-1", plain: true }, [], { new: false })).render().findById("stab-new")).toBeUndefined();
});

test("+ in a session opens the agents and views menu", async () => {
  const click = await clickPlus({ id: "s1", plain: false });
  expect(click.ran).toEqual([]);
  expect(click.opened).toEqual([{ mod: "new-menu", kind: "popup", width: 250, props: { space: "s1" } }]);
  expect(click.tooltip).toBe("New tab");
});

const workflowSpace = { id: "workflow:local/w1", plain: true, new: { kind: "workflow", title: "Workflow", icon: "flow", command: "workflow.new" } };

test("+ in a workflow's space makes a new workflow, as the Workflows section's + does", async () => {
  const click = await clickPlus(workflowSpace);
  expect(click.ran).toEqual([["workflow.new", {}]]);
  expect(click.opened).toEqual([]);
  expect(click.tooltip).toBe("New workflow");
});

test("a right-click on + opens the new-tab menu for the shown space", async () => {
  for (const space of [workflowSpace, { id: "terminals", plain: true }, { id: "s1", plain: false }]) {
    const { ran, opened, render } = await tabBar(space);
    const plus = render().findById("stab-new")!;
    (plus.calls["on_mouse_down:right"][0] as (e: unknown, cx: unknown) => void)({}, cx);
    expect(ran).toEqual([]);
    expect(opened).toEqual([{ mod: "new-menu", kind: "popup", width: 250, props: { space: space.id } }]);
  }
});

const session = { id: "s1", plain: false, tabs: [
  { id: "tab1", name: "", named: false, active: true },
  { id: "tab2", name: "api", named: true, active: false },
] };
const press = (el: Element, button: string, click_count = 1) =>
  (el.calls[`on_mouse_down:${button}`][0] as (e: unknown, cx: unknown) => void)({ click_count, position: { x: 0 } }, cx);

test("a tab whose conversation is being shared wears the share mark, and the others do not", async () => {
  const marks = (el: Element | string | null | undefined): number =>
    !el || typeof el === "string" || !el.calls ? 0 : ((el.calls.path?.[0] === "icons/ui/share.svg" ? 1 : 0) + el.nodes.reduce((n: number, child: Element) => n + marks(child), 0));
  const bar = await tabBar(session, [
    { pane: "p1", tab: "tab1", shared: true, program: { agent: true } },
    { pane: "p2", tab: "tab2", shared: false, program: { agent: true } },
  ]);
  expect(marks(bar.render().findById("stab-tab1")!)).toBe(1);
  expect(marks(bar.render().findById("stab-tab2")!)).toBe(0);
});

test("a double-click renames a tab in place and Enter saves it", async () => {
  const bar = await tabBar(session);
  press(bar.render().findById("stab-tab2")!, "left", 2);
  expect(FakeInput.last.text).toBe("api");
  expect(FakeInput.last.focused).toBe(true);
  const field = (el: Element): boolean => Boolean(el?.calls?.on_key_down) || (el?.nodes ?? []).some(field);
  expect(field(bar.render().findById("stab-tab2")!)).toBe(true);
  FakeInput.last.text = "  server  ";
  FakeInput.last.handlers.submit({}, cx);
  expect(bar.ran).toEqual([["tab.rename", { id: "tab2", name: "server" }]]);
});

test("a click elsewhere saves, as in Hive, and the second click doesn't select", async () => {
  const bar = await tabBar(session);
  const tab = bar.render().findById("stab-tab2")!;
  press(tab, "left", 2);
  (tab.calls.on_click[0] as () => void)();
  FakeInput.last.text = "web";
  FakeInput.last.blur();
  expect(bar.ran).toEqual([["tab.rename", { id: "tab2", name: "web" }]]);
  expect(bar.view.rename.active).toBe(false);
});

test("Esc keeps the old name", async () => {
  const bar = await tabBar(session);
  press(bar.render().findById("stab-tab2")!, "left", 2);
  const esc = (el: Element): Element | undefined => el?.calls?.on_key_down ? el : (el?.nodes ?? []).map(esc).find(Boolean);
  const field = esc(bar.render().findById("stab-tab2")!)!;
  FakeInput.last.text = "web";
  (field.calls.on_key_down[0] as (e: unknown, cx: unknown) => void)({ key: "escape" }, cx);
  FakeInput.last.blur();
  expect(bar.ran).toEqual([]);
  expect(bar.view.rename.active).toBe(false);
});

test("every tab keeps its X: shown on the active tab and on hover, and it closes the tab", async () => {
  const bar = await tabBar(session);
  const opacity = (id: string) => bar.render().findById(id)!.calls.opacity[0];
  expect([opacity("stab-close-tab1"), opacity("stab-close-tab2")]).toEqual([1, 0]);
  (bar.render().findById("stab-tab2")!.calls.on_hover[0] as (h: boolean, cx: unknown) => void)(true, cx);
  expect(opacity("stab-close-tab2")).toBe(1);
  (bar.render().findById("stab-close-tab2")!.calls.on_click[0] as (e: unknown, cx: unknown) => void)({}, cx);
  press(bar.render().findById("stab-tab1")!, "middle");
  expect(bar.ran).toEqual([["tab.close", { id: "tab2" }], ["tab.close", { id: "tab1" }]]);
});

test("a tab that is one view pane goes by the view's title and icon", async () => {
  const bar = await tabBar({ id: "s1", plain: false, tabs: [{ id: "tv", name: "2", named: false, active: true, view: { kind: "tasks", title: "Tasks", icon: "tasks", svg: "mods/page-bar/tasks.svg" } }] });
  const text = (el: Element): string[] => [...el.nodes.flatMap(n => typeof n === "string" ? [n] : n?.nodes ? text(n) : [])];
  const tab = bar.render().findById("stab-tv")!;
  expect(text(tab)).toContain("Tasks");
  expect(JSON.stringify(tab, (_k, v) => v instanceof Element ? { calls: v.calls, nodes: v.nodes } : v)).toContain("mods/page-bar/tasks.svg");
});
