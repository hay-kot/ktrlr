import { expect, test } from "bun:test";
import { readFile } from "node:fs/promises";
import { shellStub } from "./shell-stub";
import { loadUi } from "./ktrlr-ui";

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
  static all: FakeInput[] = [];
  static new() { return (FakeInput.last = new FakeInput()).also(); }
  also() { FakeInput.all.push(this); return this; }
  on(event: string, handler: (e: unknown, cx: unknown) => void) { this.handlers[event] = handler; return true; }
  value() { return this.text; }
  focused = false;
  placeholder = "";
  focus() { this.focused = true; }
  set_value(text: string) { this.text = text; }
  set_placeholder(text: string) { this.placeholder = text; }
  type(text: string, cx: unknown) { this.text = text; this.handlers.change({}, cx); }
}

type Reply = { ok: true; result: unknown } | { ok: false; error: { kind: string; message: string; hint: string; reason: null } };

async function picker(list: Record<string, unknown>, switched: Reply = { ok: true, result: {} }, given: Record<string, unknown> = { session: "box/s-1" }, git: Record<string, unknown> | null = null, replies: Record<string, Reply> = {}, extra: Record<string, unknown> = {}) {
  FakeInput.all = [];
  const calls: [string, unknown][] = [];
  const closed: string[] = [];
  const pending: Promise<void>[] = [];
  const toasts: unknown[] = [];
  const dialogs: unknown[] = [];
  const opened: string[] = [];
  const cx = { notify() {}, open_url: (url: string) => opened.push(url), timer: { every() {} }, spawn: (task: (cx: unknown) => Promise<void>) => { pending.push(task(cx)); } };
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
      if (replies[method]) return replies[method];
      if (method === "repo.status") return { ok: true, result: { state: "repo", root: "/repo", last_subject: "feat: add a bucket" } };
      return method === "branch.list" ? { ok: true, result: { current: "main", head: "abc1234", dirty: false, local: [], remote: [], prefix: null, ...list } } : switched;
    },
    closeOverlay: (id: string) => closed.push(id),
    openOverlay: (spec: unknown) => dialogs.push(spec),
    notify: (toast: unknown) => toasts.push(toast),
    props: () => ({ ...given, overlay: "o1" }),
    spaces: () => [{ id: "local/s-9", session: true, active: false }, { id: "local/s-2", session: true, active: true },
      { id: "box/s-1", session: true, active: false, folder: "/work/app", machine: "box", branch: "feat/x", git, ...extra }],
    theme: () => ({}), shell: () => shellStub(), settings: () => ({}),
    agentOf: (await loadUi({ focused: () => null, panes: () => [], spaces: () => [{ id: "box/s-1", agent: given.agent }] })).agentOf,
  };
  const Picker = new Function(...Object.keys(values), source)(...Object.values(values));
  const view = new Picker();
  view.init(null, cx);
  await settle();
  return { view, calls, closed, toasts, dialogs, opened, cx, settle, render: () => view.render(cx) as Element };
}

const click = (el: Element, cx: unknown) => (el.calls.on_click[0] as (e: unknown, cx: unknown) => void)({}, cx);

test("the popup lists the current branch first, then the others, then the remote ones, read on the session's machine", async () => {
  const p = await picker({ current: "feat/b", local: ["main", "feat/b"], remote: ["origin/fix-c"] });
  expect(p.calls[0]).toEqual(["branch.list", { session: "box/s-1" }]);
  expect(p.render().ids("branch-")).toEqual(["branch-picker", "branch-head", "branch-current", "branch-commit", "branch-push", "branch-catch-up", "branch-open-pr", "branch-branch-feat/b", "branch-branch-main", "branch-section-remote", "branch-branch-origin/fix-c"]);
});

test("typing filters the branches and offers to create the name with the rules' prefix, which Enter picks", async () => {
  const p = await picker({ local: ["main", "hay-kot/login"], prefix: "hay-kot/" });
  FakeInput.all[0].type("log", p.cx);
  expect(p.render().ids("branch-branch")).toEqual(["branch-branch-hay-kot/login"]);
  expect(p.render().findById("branch-create-hay-kot/log")).toBeDefined();
  FakeInput.all[0].type("signup", p.cx);
  expect(p.render().ids("branch-branch")).toEqual([]);
  FakeInput.all[0].handlers.submit({}, p.cx);
  await p.settle();
  expect(p.calls.at(-1)).toEqual(["branch.switch", { session: "box/s-1", branch: "hay-kot/signup", create: true }]);
  expect(p.closed).toEqual(["o1"]);
});

test("a name with a slash is created as typed, and a name that exists offers no create row", async () => {
  const p = await picker({ local: ["main"], remote: ["origin/x"], prefix: "hay-kot/" });
  FakeInput.all[0].type("fix/now", p.cx);
  expect(p.render().findById("branch-create-fix/now")).toBeDefined();
  FakeInput.all[0].type("origin/x", p.cx);
  expect(p.render().ids("branch-create")).toEqual([]);
});

test("picking another branch switches to it; picking the current one only closes", async () => {
  const p = await picker({ local: ["main", "dev"] });
  click(p.render().findById("branch-branch-main")!, p.cx);
  await p.settle();
  expect(p.calls.filter(([m]) => m === "branch.switch").length).toBe(0);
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
  expect(p.calls.filter(([m]) => m === "branch.switch").length).toBe(0);
  expect(p.render().findById("branch-note")!.text()).toContain("Uncommitted changes");
  FakeInput.all[0].type("next", p.cx);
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

const GIT = { dirty: 0, ahead: 1, behind: 0, base: "main", behind_base: 0, ahead_base: 1, next: "up_to_date" };
const rowOf = (p: { render: () => Element }, id: string) => p.render().findById(id)!;
const faded = (el: Element) => el.calls.opacity !== undefined;

test("the header names the branch with its counts, and a long branch is cut and shown whole on hover", async () => {
  const name = "hay-kot/" + "long-name-".repeat(20);
  const p = await picker({ current: name, local: [name, "main"] }, undefined, { session: "box/s-1" }, { ...GIT, dirty: 3, ahead: 2, behind_base: 4 });
  expect(rowOf(p, "branch-facts").text()).toBe("3 uncommitted · 2 to push · 4 behind main");
  const head = rowOf(p, "branch-current");
  expect(head.calls.tooltip).toEqual([name]);
  const label = head.nodes[1] as Element;
  expect(label.calls.max_w).toEqual([340]);
  expect(label.calls.truncate).toBeDefined();
  const listed = rowOf(p, `branch-branch-${name}`);
  expect(listed.calls.tooltip).toEqual([name]);
  expect((listed.nodes[1] as Element).calls.max_w).toEqual([340]);
});

test("without an upstream the push count is the base count, and a base other than main is named", async () => {
  const p = await picker({}, undefined, { session: "box/s-1" }, { ...GIT, ahead: null, ahead_base: 5, base: "trunk", behind_base: 1 });
  expect(rowOf(p, "branch-facts").text()).toBe("0 uncommitted · 5 to push · 1 behind trunk");
  const merged = await picker({}, undefined, { session: "box/s-1" }, { ...GIT, ahead: 2948, unpushed: 1, next: "push" });
  expect(rowOf(merged, "branch-facts").text()).toBe("0 uncommitted · 1 to push · 0 behind main");
  expect(rowOf(merged, "branch-push").text()).toContain("Push 1 commit");
});

test("uncommitted work puts the focus in the commit field and fades Push and Catch up with their reason", async () => {
  const p = await picker({ local: ["main"] }, undefined, { session: "box/s-1" }, { ...GIT, dirty: 2, next: "commit" });
  const [search, commit] = [FakeInput.all[0], FakeInput.all[1]];
  expect(commit.focused).toBe(true);
  expect(search.focused).toBe(false);
  expect(faded(rowOf(p, "branch-push"))).toBe(true);
  expect(rowOf(p, "branch-push").text()).toContain("Commit first");
  expect(rowOf(p, "branch-catch-up").text()).toContain("Commit first");
  expect(p.view.at).toBe(3);
});

test("a clean checkout focuses the search, and an unknown git.next fades both actions", async () => {
  const p = await picker({}, undefined, { session: "box/s-1" }, { dirty: 0, ahead: 0, behind: 0 });
  expect(FakeInput.all[0].focused).toBe(true);
  expect(FakeInput.all[1].focused).toBe(false);
  expect(faded(rowOf(p, "branch-push"))).toBe(true);
  expect(faded(rowOf(p, "branch-catch-up"))).toBe(true);
});

test("Push is due: it holds the selection, names its upstream, and Enter runs branch.push", async () => {
  const p = await picker({ local: ["main"] }, undefined, { session: "box/s-1" }, { ...GIT, ahead: 2, ahead_base: 2, next: "push" });
  const push = rowOf(p, "branch-push");
  expect(faded(push)).toBe(false);
  expect(push.text()).toContain("Push 2 commits");
  expect(push.text()).toContain("origin");
  expect(p.view.at).toBe(0);
  expect(faded(rowOf(p, "branch-catch-up"))).toBe(true);
  expect(rowOf(p, "branch-catch-up").text()).toContain("Up to date");
  FakeInput.all[0].handlers.submit({}, p.cx);
  await p.settle();
  expect(p.calls.at(-1)).toEqual(["branch.push", { session: "box/s-1" }]);
  expect(p.closed).toEqual(["o1"]);
});

test("Push says why it cannot run: catch up first, or nothing to push", async () => {
  const behind = await picker({}, undefined, { session: "box/s-1" }, { ...GIT, ahead: 1, behind: 2, next: "catch_up" });
  expect(rowOf(behind, "branch-push").text()).toContain("Catch up first");
  expect(faded(rowOf(behind, "branch-push"))).toBe(true);
  const none = await picker({}, undefined, { session: "box/s-1" }, { ...GIT, ahead: 0, ahead_base: 0 });
  expect(rowOf(none, "branch-push").text()).toContain("Nothing to push");
});

test("Catch up names the count and merges a pushed branch, rebases an unpushed one", async () => {
  const merge = await picker({}, undefined, { session: "box/s-1" }, { ...GIT, ahead: 0, behind_base: 4, next: "catch_up" });
  const row = rowOf(merge, "branch-catch-up");
  expect(row.text()).toContain("Catch up with main, 4 commits");
  expect(row.text()).toContain("merge");
  expect(merge.view.at).toBe(1);
  const rebase = await picker({}, undefined, { session: "box/s-1" }, { ...GIT, ahead: null, ahead_base: 0, behind_base: 1, next: "catch_up" });
  expect(rowOf(rebase, "branch-catch-up").text()).toContain("Catch up with main, 1 commit");
  expect(rowOf(rebase, "branch-catch-up").text()).toContain("rebase");
});

test("a failed push shows the toast, and a catch-up clash opens the conflicts dialog", async () => {
  const refused: Reply = { ok: false, error: { kind: "invalid", message: "no remote", hint: "", reason: null } };
  const push = await picker({}, undefined, { session: "box/s-1" }, { ...GIT, ahead: 1, next: "push" }, { "branch.push": refused });
  click(rowOf(push, "branch-push"), push.cx);
  await push.settle();
  expect(push.toasts).toEqual([{ title: "Couldn't push", body: "no remote", level: "needs" }]);
  expect(push.closed).toEqual([]);

  const clash = { ok: false, error: { kind: "conflict", message: "clash", hint: "", reason: null, detail: { conflicts: ["a.rs"] } } } as unknown as Reply;
  const sync = await picker({}, undefined, { session: "box/s-1" }, { ...GIT, behind_base: 2, next: "catch_up" }, { "branch.sync": clash });
  click(rowOf(sync, "branch-catch-up"), sync.cx);
  await sync.settle();
  expect(sync.calls.at(-1)).toEqual(["branch.sync", { session: "box/s-1" }]);
  expect(sync.dialogs).toEqual([{ mod: "catch-up-conflicts", kind: "dialog", props: { session: "box/s-1", base: "main", files: ["a.rs"], message: expect.stringContaining("origin/main") } }]);
  expect(sync.toasts).toEqual([]);
});

test("up and down move over the action rows and the branch rows together", async () => {
  const p = await picker({ local: ["main", "dev"], current: "main" }, undefined, { session: "box/s-1" }, { ...GIT, ahead: 1, next: "push" });
  const key = (name: string) => (p.render().calls.on_key_down[0] as (e: unknown, cx: unknown) => void)({ key: name, modifiers: {} }, p.cx);
  expect(p.view.at).toBe(0);
  key("down");
  expect(p.view.at).toBe(1);
  key("down");
  key("down");
  expect(p.view.at).toBe(3);
  key("up");
  key("up");
  key("up");
  expect(p.view.at).toBe(0);
});

test("the commit field shows the last subject, commits through repo.commit on Enter, and clears", async () => {
  const p = await picker({}, undefined, { session: "box/s-1" }, { ...GIT, dirty: 1, next: "commit" });
  const commit = FakeInput.all[1];
  expect(commit.placeholder).toBe("Last: feat: add a bucket");
  expect(p.calls).toContainEqual(["repo.status", { path: "/work/app", machine: "box" }]);
  commit.type("  fix it ", p.cx);
  commit.handlers.submit({}, p.cx);
  await p.settle();
  expect(p.calls).toContainEqual(["repo.commit", { path: "/repo", machine: "box", message: "fix it" }]);
  expect(commit.text).toBe("");
  expect(p.view.error).toBeNull();
});

test("a refused commit shows git's message, and an empty message commits nothing", async () => {
  const refused: Reply = { ok: false, error: { kind: "conflict", message: "nothing to commit\n", hint: "", reason: null } };
  const p = await picker({}, undefined, { session: "box/s-1" }, { ...GIT, dirty: 1, next: "commit" }, { "repo.commit": refused });
  FakeInput.all[1].handlers.submit({}, p.cx);
  await p.settle();
  expect(p.calls.filter(([m]) => m === "repo.commit")).toEqual([]);
  FakeInput.all[1].type("x", p.cx);
  FakeInput.all[1].handlers.submit({}, p.cx);
  await p.settle();
  expect(p.render().findById("branch-note")!.text()).toBe("Commit failed: nothing to commit");
});

test("the Agent button is faded with a reason without a session or without changes", async () => {
  const none = await picker({}, undefined, { session: "box/s-1" }, { ...GIT });
  expect(rowOf(none, "commit-agent").calls.tooltip).toEqual(["No changes to commit"]);
  expect(faded(rowOf(none, "commit-agent"))).toBe(true);
  const p = await picker({}, undefined, { session: "box/s-1" }, { ...GIT, dirty: 2, next: "commit" });
  expect(faded(rowOf(p, "commit-agent"))).toBe(false);
  click(rowOf(p, "commit-agent"), p.cx);
  await p.settle();
  expect(p.calls.at(-1)).toEqual(["session.send", { session: "box/s-1", text: expect.stringContaining("Commit the current changes") }]);
  const named = await picker({}, undefined, { session: "box/s-1", agent: "pi" }, { ...GIT, dirty: 2, next: "commit" });
  click(rowOf(named, "commit-agent"), named.cx);
  await named.settle();
  expect(named.calls.at(-1)).toEqual(["session.send", { session: "box/s-1", agent: "pi", text: expect.stringContaining("Commit the current changes") }]);
  const failed = await picker({}, undefined, { session: "box/s-1" }, { ...GIT, dirty: 2, next: "commit" }, { "session.send": { ok: false, error: { kind: "busy", message: "busy", hint: "try later", reason: null } } });
  click(rowOf(failed, "commit-agent"), failed.cx);
  await failed.settle();
  expect(failed.toasts).toEqual([{ title: "Couldn't ask the agent", body: "busy: try later", level: "needs" }]);
  expect(failed.closed).toEqual([]);
});

const SHIP = { checks: "off", reviews: "off", conflicts: "off", max_fix_rounds: 3, fix_rounds: 0 };

test("Open pull request is there whatever the ship settings, and is not a draft hint", async () => {
  for (const ship of [null, SHIP]) {
    const p = await picker({}, undefined, { session: "box/s-1" }, { ...GIT, ahead: 0, unpushed: 0 }, {}, { ship });
    const row = rowOf(p, "branch-open-pr");
    expect(faded(row)).toBe(false);
    expect(row.text()).not.toContain("Draft");
  }
});

test("a pushed branch makes Open pull request the due step, and a pick opens the dialog", async () => {
  const p = await picker({ local: ["main"] }, undefined, { session: "box/s-1" }, { ...GIT, ahead: 0, unpushed: 0 }, {}, { ship: SHIP });
  const row = rowOf(p, "branch-open-pr");
  expect(faded(row)).toBe(false);
  expect(p.view.at).toBe(2);
  FakeInput.all[0].handlers.submit({}, p.cx);
  await p.settle();
  expect(p.dialogs).toEqual([{ mod: "open-pr", kind: "dialog", props: { session: "box/s-1" } }]);
  expect(p.closed).toEqual(["o1"]);
});

test("Open pull request keeps its place, faded with the reason, until the branch is ready", async () => {
  const cases: [Record<string, unknown>, string, Record<string, unknown>][] = [
    [{ ...GIT, dirty: 1, next: "commit" }, "Commit first", {}],
    [{ ...GIT, ahead: 2, next: "push" }, "Push first", {}],
    [{ ...GIT, ahead: null, ahead_base: 1 }, "Push first", {}],
    [{ ...GIT, ahead: 0 }, "On main", { branch: "main" }],
  ];
  for (const [git, why, extra] of cases) {
    const p = await picker({}, undefined, { session: "box/s-1" }, git, {}, { ship: SHIP, ...extra });
    const row = rowOf(p, "branch-open-pr");
    expect(faded(row)).toBe(true);
    expect(row.text()).toContain(why);
  }
});

test("an open pull request names itself, is never due, and a pick opens it in the browser", async () => {
  const pr = { number: 7, url: "https://github.com/o/r/pull/7", state: "open", draft: false };
  const p = await picker({ local: ["main"] }, undefined, { session: "box/s-1" }, { ...GIT, ahead: 0 }, {}, { ship: SHIP, pr });
  const row = rowOf(p, "branch-view-pr");
  expect(row.text()).toContain("Pull request #7");
  expect(p.view.at).toBe(3);
  click(row, p.cx);
  expect(p.opened).toEqual([pr.url]);
});
