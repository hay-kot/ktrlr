import { expect, test } from "bun:test";
import { readFile } from "node:fs/promises";
import { Element } from "./element-stub";
import { rowsModule } from "./mod-rows";
import { shellStub } from "./shell-stub";
import { loadUi } from "./ktrlr-ui";
import { modFunction } from "./mod-function";

// Renders the sidebar's Terminals rows without a window and drives their handlers.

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
const colors = new Proxy({}, { get: (_, name) => `#${String(name)}` });

async function source(file: string, exported: string) {
  const text = await readFile(new URL(`../defaults/mods/sidebar/${file}`, import.meta.url), "utf8");
  return text.replace(/^import .*;\n/gm, "").replace(/^export (function|const) /gm, "$1 ").replace(`export class ${exported}`, `return class ${exported}`);
}

const tabs = (...ids: string[]) => ids.map(id => ({ id, name: "", named: false }));
// plain: tab1 (one pane), tab2 (two panes), tab3 (one pane); a second machine's plain space has tab9.
const world = {
  spaces: [
    { id: "terminals", machine: null, tabs: tabs("tab1", "tab2", "tab3") },
    { id: "box/terminals", machine: "box", tabs: tabs("tab9") },
  ],
  panes: [
    { pane: "p1", tab: "tab1", terminal: "t1", title: "one", display: "one" },
    { pane: "p2", tab: "tab2", terminal: "t2", title: "two", display: "two" },
    { pane: "p3", tab: "tab2", terminal: "t3", title: "three", display: "three" },
    { pane: "p4", tab: "tab3", terminal: "t4", title: "four", display: "four", focused: true },
    { pane: "p9", tab: "tab9", terminal: "t9", title: "nine", display: "nine" },
  ],
};

async function list() {
  const ran: unknown[] = [];
  const opened: unknown[] = [];
  const element = () => new Element();
  const { Rename } = await loadUi({ div: element, InputState: FakeInput, Input: { new: element } });
  const icons = new Function("shell", `${await source("icons.js", "")}\nreturn { ROW_BUTTON, ROW_ICON };`)(() => shellStub());
  const values: Record<string, unknown> = {
    ...rowsModule(element),
    ...icons,
    div: element, svg: element, h_flex: element, Rename, appIcon: () => null, mark: element, shell: () => shellStub(),
    spaces: () => world.spaces, panes: () => world.panes, run: (...args: unknown[]) => ran.push(args),
    openOverlay: (spec: unknown) => opened.push(spec), theme: () => ({ drag: "drag" }), scopeOf: () => [],
  };
  const TerminalRows = modFunction(values, await source("terminals.js", "TerminalRows"));
  const rows = new TerminalRows();
  rows.init();
  const row = (pane: string, rail = false) => rows.rows(colors, rail).find((r: Element) => r.calls.id[0] === `plain-${pane}`) as Element;
  return { rows, ran, opened, row };
}

type Handler = (e: unknown, cx: unknown) => void;
const press = (el: Element, button: string, e: Record<string, unknown> = {}) =>
  (el.calls[`on_mouse_down:${button}`][0] as Handler)({ click_count: 1, position: { x: 0, y: 0 }, ...e }, cx);
const click = (el: Element) => (el.calls.on_click[0] as Handler)({}, cx);

test("a double-click renames the tab of a lone terminal and the pane of a shared tab", async () => {
  const { ran, row } = await list();
  press(row("p1"), "left", { click_count: 2 });
  expect(FakeInput.last.text).toBe("one");
  expect(FakeInput.last.focused).toBe(true);
  FakeInput.last.text = "  logs ";
  FakeInput.last.handlers.submit({}, cx);
  press(row("p2"), "left", { click_count: 2 });
  FakeInput.last.text = "api";
  FakeInput.last.handlers.submit({}, cx);
  expect(ran).toEqual([["tab.rename", { id: "tab1", name: "logs" }], ["pane.rename", { pane: "p2", name: "api" }]]);
});

test("a click elsewhere saves, as in Hive, and the second click does not focus the pane", async () => {
  const { ran, rows, row } = await list();
  const el = row("p1");
  press(el, "left", { click_count: 2 });
  click(el);
  FakeInput.last.text = "web";
  FakeInput.last.blur();
  expect(ran.length).toBe(1);
  expect(JSON.stringify(ran[0])).toContain('"name":"web"');
  expect(rows.rename.active).toBe(false);
  click(el);
  expect(ran.at(-1)).toEqual(["pane.focus", { pane: "p1" }]);
});

test("the X keeps its place, shows on hover only, and closes the terminal", async () => {
  const { ran, rows, row } = await list();
  // The X's backing, in the row's own colour.
  const backing = (pane: string) => row(pane).nodes.find((n) => n?.ids?.("plain-close-").length)!;
  const opacity = (pane: string) => backing(pane).calls.opacity[0];
  expect([opacity("p1"), opacity("p4")]).toEqual([0, 0]);
  expect([backing("p1").calls.bg[0], backing("p4").calls.bg[0]]).toEqual(["#row_step_solid", "#row_selected_solid"]);
  (row("p1").calls.on_hover[0] as Handler)(true, cx);
  expect(opacity("p1")).toBe(1);
  click(row("p1").findById("plain-close-p1")!);
  expect(ran).toEqual([["pane.close", { pane: "p1" }]]);
  expect(rows.hovered).toBe("p1");
});

test("the title fades out just before the X, into the row's own colour", async () => {
  const { row } = await list();
  for (const [pane, fill] of [["p1", "#row_step_solid"], ["p4", "#row_selected_solid"]]) {
    const backing = row(pane).nodes.find((n) => n?.ids?.("plain-close-").length)!;
    const fade = backing.nodes.find((n) => n.calls.left?.[0] === -16)!;
    expect(fade.calls.w).toEqual([16]);
    expect(fade.nodes[0].calls.paint).toEqual([[90, `${fill.slice(0, 7)}00`, fill]]);
  }
});

test("a row being renamed has no X and no backing over its field", async () => {
  const { row } = await list();
  (row("p1").calls.on_hover[0] as Handler)(true, cx);
  expect(row("p1").findById("plain-close-p1")).toBeDefined();
  press(row("p1"), "left", { click_count: 2 });
  expect(row("p1").findById("plain-close-p1")).toBeUndefined();
});

test("middle-click closes the terminal", async () => {
  const { ran, row } = await list();
  press(row("p3"), "middle");
  expect(ran).toEqual([["pane.close", { pane: "p3" }]]);
});

test("right-click opens the tab menu for a lone terminal and the pane menu for a shared tab", async () => {
  const { opened, row } = await list();
  press(row("p1"), "right");
  press(row("p2"), "right");
  expect(opened).toEqual([
    { mod: "menu", kind: "popup", width: 200, props: { tab: "tab", target: { id: "tab1", space: "terminals" } } },
    { mod: "menu", kind: "popup", width: 200, props: { tab: "pane", target: { pane: "p2", terminal: "t2", tab: "tab2", space: "terminals" } } },
  ]);
});

const drag = (rows: { move: Handler; up: (cx: unknown) => void }, from: number, to: number) => {
  rows.move({ pressed_button: "left", position: { y: from } }, cx);
  rows.move({ pressed_button: "left", position: { y: to } }, cx);
  rows.up(cx);
};

test("dragging a row past the threshold moves its tab to the row it lands on", async () => {
  const { ran, row, rows } = await list();
  press(row("p1"), "left", { position: { y: 15 } });
  drag(rows, 15, 15 + 30 * 3);
  // Rows of the space: p1 p2 p3 p4. Three rows down is p4, in tab3: the third tab.
  expect(ran).toEqual([["tab.move", { id: "tab1", index: 3 }]]);
  press(row("p4"), "left", { position: { y: 100 } });
  drag(rows, 100, 100 - 30 * 3);
  expect(ran[1]).toEqual(["tab.move", { id: "tab3", index: 1 }]);
});

test("a short press is a click, and a drag never leaves its space", async () => {
  const { ran, row, rows } = await list();
  press(row("p1"), "left", { position: { y: 15 } });
  drag(rows, 15, 18);
  expect(ran).toEqual([]);
  click(row("p1"));
  expect(ran).toEqual([["pane.focus", { pane: "p1" }]]);
  press(row("p4"), "left", { position: { y: 0 } });
  drag(rows, 0, 30 * 10);
  expect(ran).toEqual([["pane.focus", { pane: "p1" }]]);
  press(row("p9"), "left", { position: { y: 0 } });
  drag(rows, 0, -300);
  expect(ran.length).toBe(1);
});

test("the click after a drop does not focus the row, and the drop line wears the drag color", async () => {
  const { ran, row, rows } = await list();
  press(row("p1"), "left", { position: { y: 0 } });
  rows.move({ pressed_button: "left", position: { y: 30 } }, cx);
  const line = row("p2").nodes.find(n => n?.calls?.bg);
  expect(line?.calls.bg[0]).toBe("drag");
  expect(row("p1").calls.border_color[0]).toBe("drag");
  rows.up(cx);
  click(row("p1"));
  expect(ran).toEqual([["tab.move", { id: "tab1", index: 2 }]]);
});

test("a button released elsewhere cancels the drag", async () => {
  const { ran, row, rows } = await list();
  press(row("p1"), "left", { position: { y: 0 } });
  rows.move({ pressed_button: "left", position: { y: 40 } }, cx);
  rows.move({ pressed_button: undefined, position: { y: 90 } }, cx);
  rows.up(cx);
  expect(ran).toEqual([]);
  expect(rows.drag).toBeNull();
});
