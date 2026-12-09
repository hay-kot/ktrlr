import { expect, test } from "bun:test";
import { readFile } from "node:fs/promises";
import { shellStub } from "./shell-stub";

// Renders the shipped branch popup without a window, against a fake daemon.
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
  ids(prefix: string): string[] {
    const own = typeof this.calls.id?.[0] === "string" && (this.calls.id[0] as string).startsWith(prefix) ? [this.calls.id[0] as string] : [];
    return [...own, ...this.nodes.flatMap((child) => child?.ids?.(prefix) ?? [])];
  }
  text(): string {
    return this.nodes.map((n) => (typeof n === "string" ? n : n?.text?.() ?? "")).join(" ");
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

class FakeInput {
  text = "";
  handlers: Record<string, (e: unknown, cx: unknown) => void> = {};
  static last: FakeInput;
  static new() { return (FakeInput.last = new FakeInput()); }
  on(event: string, handler: (e: unknown, cx: unknown) => void) { this.handlers[event] = handler; return true; }
  value() { return this.text; }
  focus() {}
  type(text: string, cx: unknown) { this.text = text; this.handlers.change({}, cx); }
}

type Reply = { ok: true; result: unknown } | { ok: false; error: { kind: string; message: string; hint: string; reason: null } };

async function picker(list: Record<string, unknown>, switched: Reply = { ok: true, result: {} }, given: Record<string, unknown> = { session: "box/s-1" }) {
  const calls: [string, unknown][] = [];
  const closed: string[] = [];
  const pending: Promise<void>[] = [];
  const cx = { notify() {}, spawn: (task: (cx: unknown) => Promise<void>) => { pending.push(task(cx)); } };
  const settle = async () => { while (pending.length) await pending.shift(); };
  const source = (await readFile(new URL("../defaults/mods/branch-picker/main.js", import.meta.url), "utf8"))
    .replace(/^import .*;\n/gm, "")
    .replace("export default class BranchPicker", "return class BranchPicker");
  const element = () => new Element();
  const values: Record<string, unknown> = {
    View: class {}, div: element, svg: element, h_flex: element, v_flex: element,
    InputState: FakeInput, Input: { new: element },
    daemonCall: async (method: string, input: unknown): Promise<Reply> => {
      calls.push([method, input]);
      return method === "branch.list" ? { ok: true, result: { current: "main", head: "abc1234", dirty: false, local: [], remote: [], prefix: null, ...list } } : switched;
    },
    closeOverlay: (id: string) => closed.push(id),
    props: () => ({ ...given, overlay: "o1" }),
    spaces: () => [{ id: "local/s-9", session: true, active: false }, { id: "local/s-2", session: true, active: true }],
    theme: () => ({}), shell: () => shellStub(), settings: () => ({}),
  };
  const Picker = new Function(...Object.keys(values), source)(...Object.values(values));
  const view = new Picker();
  view.init(null, cx);
  await settle();
  return { view, calls, closed, cx, settle, render: () => view.render(cx) as Element };
}

const click = (el: Element, cx: unknown) => (el.calls.on_click[0] as (e: unknown, cx: unknown) => void)({}, cx);

test("the popup lists the current branch first, then the others, then the remote ones, read on the session's machine", async () => {
  const p = await picker({ current: "feat/b", local: ["main", "feat/b"], remote: ["origin/fix-c"] });
  expect(p.calls).toEqual([["branch.list", { session: "box/s-1" }]]);
  expect(p.render().ids("branch-")).toEqual(["branch-picker", "branch-branch-feat/b", "branch-branch-main", "branch-section-remote", "branch-branch-origin/fix-c"]);
});

test("typing filters the branches and offers to create the name with the rules' prefix, which Enter picks", async () => {
  const p = await picker({ local: ["main", "hay-kot/login"], prefix: "hay-kot/" });
  FakeInput.last.type("log", p.cx);
  expect(p.render().ids("branch-branch")).toEqual(["branch-branch-hay-kot/login"]);
  expect(p.render().findById("branch-create-hay-kot/log")).toBeDefined();
  FakeInput.last.type("signup", p.cx);
  expect(p.render().ids("branch-branch")).toEqual([]);
  FakeInput.last.handlers.submit({}, p.cx);
  await p.settle();
  expect(p.calls.at(-1)).toEqual(["branch.switch", { session: "box/s-1", branch: "hay-kot/signup", create: true }]);
  expect(p.closed).toEqual(["o1"]);
});

test("a name with a slash is created as typed, and a name that exists offers no create row", async () => {
  const p = await picker({ local: ["main"], remote: ["origin/x"], prefix: "hay-kot/" });
  FakeInput.last.type("fix/now", p.cx);
  expect(p.render().findById("branch-create-fix/now")).toBeDefined();
  FakeInput.last.type("origin/x", p.cx);
  expect(p.render().ids("branch-create")).toEqual([]);
});

test("picking another branch switches to it; picking the current one only closes", async () => {
  const p = await picker({ local: ["main", "dev"] });
  click(p.render().findById("branch-branch-main")!, p.cx);
  await p.settle();
  expect(p.calls.length).toBe(1);
  click(p.render().findById("branch-branch-dev")!, p.cx);
  await p.settle();
  expect(p.calls.at(-1)).toEqual(["branch.switch", { session: "box/s-1", branch: "dev", create: false }]);
  expect(p.closed).toEqual(["o1", "o1"]);
});

test("uncommitted changes fade the other branches in place and keep the create row", async () => {
  const p = await picker({ local: ["main", "dev"], dirty: true });
  const dev = p.render().findById("branch-branch-dev")!;
  expect(dev.calls.opacity).toBeDefined();
  expect(dev.calls.tooltip[0]).toContain("Commit or stash");
  click(dev, p.cx);
  await p.settle();
  expect(p.calls.length).toBe(1);
  expect(p.render().findById("branch-note")!.text()).toContain("Uncommitted changes");
  FakeInput.last.type("next", p.cx);
  click(p.render().findById("branch-create-next")!, p.cx);
  await p.settle();
  expect(p.calls.at(-1)).toEqual(["branch.switch", { session: "box/s-1", branch: "next", create: true }]);
});

test("a refused switch stays open and says why", async () => {
  const p = await picker({ local: ["main", "dev"] }, { ok: false, error: { kind: "conflict", message: "the checkout has uncommitted changes", hint: "commit or stash them", reason: null } });
  click(p.render().findById("branch-branch-dev")!, p.cx);
  await p.settle();
  expect(p.closed).toEqual([]);
  expect(p.render().findById("branch-note")!.text()).toBe("the checkout has uncommitted changes: commit or stash them");
});

test("a detached HEAD says where it is and lists every branch to switch to", async () => {
  const p = await picker({ current: null, head: "abc1234", local: ["main"] });
  expect(p.render().findById("branch-detached")!.text()).toBe("Detached at abc1234");
  expect(p.render().findById("branch-branch-main")!.calls.opacity).toBeUndefined();
});

test("opened from a key with no session, it reads the shown session's branches", async () => {
  const p = await picker({ local: ["main"] }, { ok: true, result: {} }, {});
  expect(p.calls).toEqual([["branch.list", { session: "local/s-2" }]]);
});
