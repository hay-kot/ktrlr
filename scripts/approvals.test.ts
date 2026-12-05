import { expect, test } from "bun:test";
import { readFile } from "node:fs/promises";
import { Answer, announce, client, decideArgs, linkAction, orcProgram, toastFor } from "../examples/mods/approvals/data.js";

const approval = (id: number, extra: Record<string, unknown> = {}) => ({
  id, lane: "ktrlr", title: `Question ${id}`, detail: "", session_name: "", links: [], status: "pending",
  created_at: "2026-12-05T10:00:00Z", kind: "approval", options: [], multi: false, allow_other: false, answer: {}, ...extra,
});
const choice = (id: number, extra: Record<string, unknown> = {}) => approval(id, {
  kind: "choice", allow_other: true,
  options: [{ label: "Oldest first", recommended: true }, { label: "Name A-Z" }, { label: "Newest first" }], ...extra,
});

test("orc comes from the mod's config.json, else PATH", () => {
  expect(orcProgram('{ "orc": " /ws/bin/orc " }')).toBe("/ws/bin/orc");
  expect(orcProgram(null)).toBe("orc");
  expect(orcProgram("{ broken")).toBe("orc");
  expect(orcProgram('{ "orc": 3 }')).toBe("orc");
});

test("orc runs as an argument list, never through a shell", async () => {
  const calls: unknown[][] = [];
  const exec = async (cmd: string, args: string[]) => {
    calls.push([cmd, ...args]);
    return { code: 0, stdout: JSON.stringify({ approvals: [approval(1)], id: 1, status: "answered" }), stderr: "" };
  };
  const orc = client(exec, "/ws/bin/orc");
  await orc.pending();
  await orc.recent(3);
  await orc.decide(7, "answer", { note: "it's fine; $(rm -rf ~)", picks: [3, 1, 12], other: "" });
  expect(calls).toEqual([
    ["/ws/bin/orc", "approval", "ls", "--all", "--status", "pending", "--json"],
    ["/ws/bin/orc", "approval", "ls", "--all", "--status", "decided", "--limit", "3", "--json"],
    ["/ws/bin/orc", "approval", "decide", "7", "answer", "--note", "it's fine; $(rm -rf ~)", "--other", "", "--pick", "3", "--pick", "1", "--json"],
  ]);
  expect(decideArgs(2, "deny")).toEqual(["approval", "decide", "2", "deny", "--note", "", "--other", "", "--json"]);
});

test("orc's own error text is what a failure says", async () => {
  const failing = client(async () => ({ code: 3, stdout: "", stderr: "error: approval 7 is already answered\n" }), "orc");
  await expect(failing.decide(7, "approve")).rejects.toThrow("approval 7 is already answered");
  const missing = client(async () => { throw new Error("cannot run orc: No such file or directory"); }, "orc");
  await expect(missing.pending()).rejects.toThrow(/Put orc on PATH/);
});

test("each new request toasts once: not on a first install, not again after a restart", () => {
  const first = announce([approval(1), approval(2)], null);
  expect(first.fresh).toEqual([]);
  const seen = JSON.stringify(first.seen);
  expect(announce([approval(1), approval(2)], seen).fresh).toEqual([]);
  const next = announce([approval(1), approval(2), approval(3)], seen);
  expect(next.fresh.map((a) => a.id)).toEqual([3]);
  expect(announce([approval(3)], JSON.stringify(next.seen)).fresh).toEqual([]);
  expect(announce([approval(4)], "not json").fresh.map((a) => a.id)).toEqual([4]);
  expect(toastFor([approval(3, { session_name: "ktrlr-sessions" })])).toEqual({ title: "Approval needed: Question 3", body: "lane ktrlr · ktrlr-sessions", level: "warning" });
  expect(toastFor([approval(3), approval(4)])?.title).toBe("2 approvals needed");
  expect(toastFor([])).toBe(null);
});

test("links: web links and local paths open, anything else is copied", () => {
  expect(linkAction("https://github.com/x/y/pull/1", "/home/me")).toEqual({ open: "url", target: "https://github.com/x/y/pull/1" });
  expect(linkAction("~/notes/plan.md", "/home/me")).toEqual({ open: "path", target: "/home/me/notes/plan.md" });
  expect(linkAction("/srv/log.txt", "/home/me")).toEqual({ open: "path", target: "/srv/log.txt" });
  expect(linkAction("hc-t905jh90", "/home/me")).toEqual({ open: "copy", target: "hc-t905jh90" });
  expect(linkAction("javascript:alert(1)", "/home/me").open).toBe("copy");
});

test("a choice answers only what was picked; the note never becomes the answer", () => {
  const a = new Answer(choice(5));
  expect(a.submit()).toEqual({ error: "Nothing picked yet." });
  a.note = "why not both?";
  expect(a.canReply).toBe(true);
  expect(a.submit().error).toMatch(/press Reply/);
  a.toggle(2);
  expect(a.canReply).toBe(false);
  expect(a.submit()).toEqual({ decision: "answer" });
  a.toggle(3);
  expect([...a.picks]).toEqual([3]);
  a.toggle(4);
  expect([a.otherPicked, a.picks.size, a.answered]).toEqual([true, 0, false]);
  a.other = "  both, alphabetical  ";
  expect(a.args("answer")).toEqual({ note: "why not both?", picks: [], other: "both, alphabetical" });
  expect(a.submit(true)).toEqual({ decision: "deny" });
  expect(a.args("deny")).toEqual({ note: "why not both?", picks: [], other: "" });

  const multi = new Answer(choice(6, { multi: true, allow_other: false }));
  [3, 1, 9].forEach((n) => multi.toggle(n));
  expect(multi.args("answer").picks).toEqual([1, 3]);
  expect(new Answer(approval(7)).submit()).toEqual({ decision: "approve" });
});

// ---- the view, rendered with fakes ---------------------------------------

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

class FakeInput {
  text = "";
  focused = false;
  handlers: Record<string, (e: unknown, cx: unknown) => void> = {};
  static new() { return new FakeInput(); }
  on(event: string, handler: (e: unknown, cx: unknown) => void) { this.handlers[event] = handler; }
  value() { return this.text; }
  focus() { this.focused = true; }
  type(text: string, cx: unknown) { this.text = text; this.handlers.change?.({}, cx); }
}

async function mod(slot: boolean, orc: (args: string[]) => { code: number; stdout: string; stderr: string } | Promise<never>, shared: Record<string, unknown> = {}) {
  const dir = new URL("../examples/mods/approvals/", import.meta.url);
  const strip = (src: string) => src.replace(/^import [^;]*;\n/gms, "");
  const data = await import("../examples/mods/approvals/data.js");
  const text = strip(await readFile(new URL("main.js", dir), "utf8")).replace("export default class Approvals", "return class Approvals");
  const store = new Map<string, string>();
  const notified: unknown[] = [];
  const ran: unknown[] = [];
  const execs: string[][] = [];
  const tasks: Promise<void>[] = [];
  const timers: ((cx: unknown) => void)[] = [];
  const cx = {
    notify() {}, stop_propagation() {}, focus_handle: () => ({ focus() {} }),
    spawn(f: (cx: unknown) => Promise<void>) { tasks.push(f(cx)); },
    timer: { every(_ms: number, f: (cx: unknown) => void) { timers.push(f); } },
    open_url(u: string) { ran.push(["open_url", u]); }, write_to_clipboard(t: string) { ran.push(["copy", t]); },
  };
  const element = () => new Element();
  const values: Record<string, unknown> = {
    View: class {}, div: element, svg: element, v_flex: element, h_flex: element,
    InputState: FakeInput, Input: { new: element }, TextView: { markdown: element },
    Badge: { new: element }, Chip: { new: element }, SectionLabel: { new: element },
    exec: async (cmd: string, args: string[]) => { execs.push([cmd, ...args]); return orc(args); },
    readTextFile: async () => JSON.stringify({ orc: "/ws/bin/orc" }), modDir: () => "/app/mods/approvals", home: () => "/home/me",
    notify: (n: unknown) => notified.push(n), openPath: (p: string) => ran.push(["openPath", p]),
    props: () => (slot ? { slot: "status" } : {}), run: (...a: unknown[]) => ran.push(a),
    shared: (k: string) => shared[k] ?? null, setShared: (k: string, v: unknown) => { shared[k] = v; }, theme: () => ({}),
    localStorage: { getItem: (k: string) => store.get(k) ?? null, setItem: (k: string, v: string) => store.set(k, v) },
    ...data,
  };
  const Approvals = new Function(...Object.keys(values), text)(...Object.values(values));
  const make = () => {
    const view = new Approvals();
    view.init({}, cx);
    return view;
  };
  const settle = async () => { while (tasks.length) await tasks.shift(); };
  const view = make();
  await settle();
  return { view, make, settle, cx, store, shared, notified, ran, execs, timers, render: () => view.render(cx) as Element };
}

const listing = (pending: unknown[], recent: unknown[] = []) => (args: string[]) => ({
  code: 0, stderr: "", stdout: JSON.stringify({ approvals: args.includes("pending") ? pending : recent }),
});

test("the pill counts, fades when nothing waits, toasts each new id once and opens the list", async () => {
  let pending = [approval(1)];
  const pill = await mod(true, (args) => listing(pending)(args));
  const button = () => pill.render().findById("approvals-pill")!;
  expect(button().calls.opacity).toEqual([1]);
  expect(button().calls.tooltip).toEqual(["1 approval waiting"]);
  expect(pill.notified).toEqual([]);
  expect(pill.shared["approvals.pending"]).toEqual({ count: 1, ids: [1] });

  pending = [approval(1), approval(2)];
  pill.timers[0](pill.cx);
  await pill.settle();
  expect(pill.notified).toEqual([{ title: "Approval needed: Question 2", body: "lane ktrlr", level: "warning", action: { name: "mod.open", args: { name: "approvals" } } }]);
  const again = pill.make();
  await pill.settle();
  expect(pill.notified.length).toBe(1);
  expect((again.render(pill.cx) as Element).findById("approvals-pill")!.calls.tooltip).toEqual(["2 approvals waiting"]);

  pending = [];
  pill.timers[0](pill.cx);
  await pill.settle();
  expect(button().calls.opacity).toEqual([0.5]);
  (button().calls.on_click[0] as () => void)();
  expect(pill.ran).toEqual([["mod.open", { name: "approvals" }]]);
  expect(pill.execs.every(([cmd]) => cmd === "/ws/bin/orc")).toBe(true);
});

test("the pill shows orc's error and does not poll while a call runs", async () => {
  let release: () => void = () => {};
  let calls = 0;
  const pill = await mod(true, () => {
    calls++;
    if (calls === 1) return { code: 3, stdout: "", stderr: "the orchestrator is not in lanes mode" };
    return new Promise<never>((_, reject) => { release = () => reject(new Error("late")); });
  });
  expect(pill.render().findById("approvals-pill")!.calls.tooltip).toEqual(["Approvals: the orchestrator is not in lanes mode"]);
  pill.timers[0](pill.cx);
  pill.timers[0](pill.cx);
  pill.timers[0](pill.cx);
  expect(calls).toBe(2);
  release();
  await pill.settle();
});

test("the list: digits pick, Cmd+Enter submits and moves on, a refused answer comes back", async () => {
  let refuse = false;
  const decided: string[][] = [];
  const list = await mod(false, (args) => {
    if (args[1] === "decide") {
      decided.push(args);
      if (refuse) return { code: 1, stdout: "", stderr: "error: approval 9 is already answered" };
      return { code: 0, stderr: "", stdout: JSON.stringify(approval(Number(args[2]), { status: args[3] === "answer" ? "answered" : "approved" })) };
    }
    return listing([choice(8), approval(9)])(args);
  });
  const key = (k: string, modifiers: Record<string, boolean> = {}) =>
    (list.render().calls.on_key_down[0] as (e: unknown, cx: unknown) => void)({ key: k, modifiers }, list.cx);
  key("2");
  key("enter", { platform: true });
  await list.settle();
  expect(decided).toEqual([["approval", "decide", "8", "answer", "--note", "", "--other", "", "--pick", "2", "--json"]]);
  expect(list.render().findById("ap-row-8")).toBeUndefined();
  expect(list.shared["approvals.pending"]).toEqual({ count: 1, ids: [9] });

  refuse = true;
  key("enter", { platform: true });
  await list.settle();
  expect(decided[1]).toEqual(["approval", "decide", "9", "approve", "--note", "", "--other", "", "--json"]);
  expect(list.render().findById("ap-row-9")).toBeDefined();
  expect(list.notified).toEqual([{ title: "Couldn't record the answer", body: "approval 9 is already answered", level: "error" }]);
});

test("an answer in the list shows on the pill at once, before its next poll", async () => {
  const shared: Record<string, unknown> = {};
  let pending = [approval(1), approval(2)];
  const orc = (args: string[]) => {
    if (args[1] === "decide") {
      pending = pending.filter((a) => a.id !== Number(args[2]));
      return { code: 0, stderr: "", stdout: JSON.stringify(approval(Number(args[2]), { status: "approved" })) };
    }
    return listing(pending)(args);
  };
  const pill = await mod(true, orc, shared);
  const tip = () => pill.render().findById("approvals-pill")!.calls.tooltip;
  expect(tip()).toEqual(["2 approvals waiting"]);

  const list = await mod(false, orc, shared);
  (list.render().calls.on_key_down[0] as (e: unknown, cx: unknown) => void)({ key: "enter", modifiers: { platform: true } }, list.cx);
  expect(tip()).toEqual(["1 approval waiting"]);
  await list.settle();
  expect(tip()).toEqual(["1 approval waiting"]);
  expect(pill.timers.length).toBe(1);
});
