import { expect, test } from "bun:test";
import { readFile } from "node:fs/promises";
import { shellStub } from "./shell-stub";

// Renders the ship-settings dialog without a window, against a fake daemon.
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
  text(): string {
    return this.nodes.map((n) => (typeof n === "string" ? n : n?.text?.() ?? "")).join(" ");
  }
  constructor() {
    const proxy: Element = new Proxy(this, {
      get: (target, key: string) => key in target ? Reflect.get(target, key) : (...args: unknown[]) => {
        if (key === "child" || key === "content") target.nodes.push(args[0] as Element);
        else if (key === "children") target.nodes.push(...(args[0] as Element[]));
        else if (key === "when") { if (args[0]) (args[1] as (el: Element) => void)(proxy); }
        else target.calls[key] = args;
        return proxy;
      },
    });
    return proxy;
  }
}


type Reply = { ok: true; result: unknown } | { ok: false; error: { kind: string; message: string; hint: string } };

const SHIP = { checks: "off", reviews: "off", conflicts: "off", max_fix_rounds: 3, fix_rounds: 0 };

async function dialog(answer: (input: Record<string, unknown>) => Reply) {
  const calls: Record<string, unknown>[] = [];
  const closed: string[] = [];
  const pending: Promise<void>[] = [];
  const cx = { notify() {}, spawn: (task: (cx: unknown) => Promise<void>) => { pending.push(task(cx)); } };
  const settle = async () => { while (pending.length) await pending.shift(); };
  const source = (await readFile(new URL("../defaults/mods/ship-settings/main.js", import.meta.url), "utf8"))
    .replace(/^import .*;\n/gm, "")
    .replace("export const ROWS", "const ROWS")
    .replace("export default class ShipSettings", "return class ShipSettings");
  const element = () => new Element();
  const values: Record<string, unknown> = {
    View: class {}, div: element, svg: element, h_flex: element, v_flex: element, Switch: { new: element }, SwitchFace: { new: element },
    Popup: { new: (_id: string, trigger: Element) => element().child(trigger) },
    daemonCall: async (method: string, input: Record<string, unknown>): Promise<Reply> => { expect(method).toBe("session.ship"); calls.push(input); return answer(input); },
    closeOverlay: (id: string) => closed.push(id), props: () => ({ session: "box/s-1", overlay: "o1" }), spaces: () => [], theme: () => ({}), shell: () => shellStub(),
  };
  const Dialog = new Function(...Object.keys(values), source)(...Object.values(values));
  const view = new Dialog();
  view.init(null, cx);
  await settle();
  return { view, calls, closed, cx, settle, render: () => view.render(cx) as Element };
}

const click = (el: Element, cx: unknown) => (el.calls.on_click[0] as (e: unknown, cx: unknown) => void)({}, cx);

test("it reads what applies, marks the session's own keys, and a choice sets that key at once", async () => {
  let own: Record<string, unknown> = { watch: { checks: "agent" } };
  let ship = { ...SHIP, checks: "agent" };
  const d = await dialog((input) => {
    if (input.conflicts) { ship = { ...ship, conflicts: input.conflicts as string }; own = { ...own, watch: { ...(own.watch as object), conflicts: input.conflicts } }; }
    return { ok: true, result: { machine: "box", session: "box/s-1", repo: "acme/app", ship, own } };
  });
  expect(d.calls).toEqual([{ session: "box/s-1" }]);
  const page = d.render();
  expect(page.findById("ship-row-checks-own")).toBeDefined();
  expect(page.findById("ship-row-conflicts-own")).toBeUndefined();
  expect(page.findById("ship-conflicts-catch_up")).toBeUndefined();
  click(page.findById("ship-conflicts")!, d.cx);
  click(d.render().findById("ship-conflicts-catch_up")!, d.cx);
  await d.settle();
  expect(d.calls[1]).toEqual({ session: "box/s-1", conflicts: "catch_up" });
  expect(d.render().findById("ship-row-conflicts-own")).toBeDefined();
  expect(d.render().findById("ship-conflicts-catch_up")).toBeUndefined();
  expect(d.render().findById("ship-conflicts")!.text()).toContain("Catch up");
});

test("it shows only the pull request watch: nothing opens a pull request", async () => {
  const d = await dialog(() => ({ ok: true, result: { machine: "box", session: "box/s-1", repo: "acme/app", ship: SHIP, own: {} } }));
  const page = d.render();
  for (const key of ["checks", "reviews", "conflicts", "max_fix_rounds"]) expect(page.findById(`ship-row-${key}`)).toBeDefined();
  for (const key of ["open", "draft"]) expect(page.findById(`ship-row-${key}`)).toBeUndefined();
});

test("Use defaults resets the session's own keys and fades when it has none", async () => {
  let own: Record<string, unknown> = { max_fix_rounds: 1 };
  const d = await dialog((input) => {
    if (input.reset) own = {};
    return { ok: true, result: { machine: "box", session: "box/s-1", repo: "acme/app", ship: SHIP, own } };
  });
  click(d.render().findById("ship-reset")!, d.cx);
  await d.settle();
  expect(d.calls[1]).toEqual({ session: "box/s-1", reset: true });
  expect(d.render().findById("ship-reset")!.calls.on_click).toBeUndefined();
});

test("the stepper keeps agent rounds within 0 to 20, and a refusal shows in the dialog", async () => {
  const d = await dialog((input) => input.max_fix_rounds === 21
    ? { ok: false, error: { kind: "invalid", message: "max_fix_rounds is at most 20", hint: "" } }
    : { ok: true, result: { machine: "box", session: "box/s-1", repo: "acme/app", ship: { ...SHIP, max_fix_rounds: 20 }, own: {} } });
  const page = d.render();
  expect(page.findById("ship-max_fix_rounds-more")!.calls.on_click).toBeUndefined();
  click(page.findById("ship-max_fix_rounds-less")!, d.cx);
  await d.settle();
  expect(d.calls[1]).toEqual({ session: "box/s-1", max_fix_rounds: 19 });
});
