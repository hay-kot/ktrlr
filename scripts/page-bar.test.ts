import { expect, test } from "bun:test";
import { readFile } from "node:fs/promises";

// Renders the shipped page bar without a window: every page tab closes like a session tab.
class Element {
  nodes: Element[] = [];
  calls: Record<string, unknown[]> = {};
  findById(id: string): Element | undefined {
    if (this.calls.id?.[0] === id) return this;
    for (const child of this.nodes) {
      const found = child?.findById?.(id);
      if (found) return found;
    }
  }
  constructor() {
    const proxy: Element = new Proxy(this, {
      get: (target, key: string) => key in target ? Reflect.get(target, key) : (...args: unknown[]) => {
        if (key === "child") target.nodes.push(args[0] as Element);
        else if (key === "children") target.nodes.push(...(args[0] as Element[]));
        else if (key === "when") { if (args[0]) (args[1] as (el: Element) => void)(proxy); }
        else if (key === "on_mouse_down") target.calls[`on_mouse_down:${args[0]}`] = args.slice(1);
        else target.calls[key] = args;
        return proxy;
      },
    });
    return proxy;
  }
}
const cx = { notify() {}, stop_propagation() {} };

async function pageBar(tabs: Record<string, unknown>[]) {
  const ran: unknown[] = [];
  const text = (await readFile(new URL("../defaults/mods/page-bar/main.js", import.meta.url), "utf8"))
    .replace(/^import .*;\n/gm, "").replace("export default class PageBar", "return class PageBar");
  const element = () => new Element();
  const values: Record<string, unknown> = {
    View: class {}, div: element, svg: element, h_flex: element,
    Reorder: class { plan() { return null; } tab(el: Element) { return el; } held() { return false; } down() {} move() {} up() {} },
    pages: () => tabs, layout: () => ({ id: "root", children: [] }), shared: () => null, setShared() {},
    run: (...args: unknown[]) => ran.push(args), openOverlay() {}, theme: () => ({}), window: () => ({ platform: "linux" }), settings: () => ({ zoom: 1 }),
  };
  const PageBar = new Function(...Object.keys(values), text)(...Object.values(values));
  const bar = new PageBar();
  bar.init();
  return { ran, render: () => bar.render() as Element };
}

const tabs = [
  { id: "code", layout: "code", title: "Code", icon: "code", single: true, active: true },
  { id: "tasks-1", layout: "tasks", title: "Tasks", icon: "tasks", single: false, active: false },
];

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
