import { expect, test } from "bun:test";
import { readFile } from "node:fs/promises";

// Renders the shipped session tab bar without a window and clicks its +.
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
        else target.calls[key] = args;
        return proxy;
      },
    });
    return proxy;
  }
}

async function clickPlus(space: Record<string, unknown> | null) {
  const source = await readFile(new URL("../defaults/mods/session-tabs/main.js", import.meta.url), "utf8");
  const ran: unknown[] = [];
  const opened: unknown[] = [];
  const element = () => new Element();
  const values: Record<string, unknown> = {
    View: class {}, div: element, svg: element, image: element, h_flex: element,
    Reorder: class { plan() { return null; } tab(el: Element) { return el; } },
    spaces: () => space ? [{ tabs: [], ...space, active: true }] : [], panes: () => [],
    run: (...args: unknown[]) => ran.push(args), openOverlay: (spec: unknown) => opened.push(spec), theme: () => ({}),
  };
  const SessionTabs = new Function(...Object.keys(values), source.replace(/^import .*;\n/gm, "").replace("export default class SessionTabs", "return class SessionTabs"))(...Object.values(values));
  const view = new SessionTabs();
  view.init();
  const plus = (view.render() as Element).findById("stab-new")!;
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

test("+ in a session opens the agents and views menu", async () => {
  const click = await clickPlus({ id: "s1", plain: false });
  expect(click.ran).toEqual([]);
  expect(click.opened).toEqual([{ mod: "new-menu", kind: "popup", width: 250, height: 420 }]);
});
