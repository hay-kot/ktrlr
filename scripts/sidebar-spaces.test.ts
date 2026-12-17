import { test, expect, spyOn } from "bun:test";
import { readFile } from "node:fs/promises";
import { shellStub } from "./shell-stub";
import { modFunction } from "./mod-function";

const source = (await readFile(new URL("../defaults/mods/sidebar/spaces.js", import.meta.url), "utf8"))
  .replace(/^import .*;\n/gm, "").replace(/^export /gm, "");

type Space = { id: string; name: string; folder: string; machine?: string | null; active?: boolean };
function harness(replies: unknown[] = [], storage = new Map<string, string>(), snapshot: Space[] = [], daemonCall?: (...args: any[]) => Promise<unknown>, watch?: (repo: string) => Promise<string[]>) {
  const calls: string[][] = [];
  const tasks: Promise<unknown>[] = [];
  const availability = [{ name: null as string | null, layout: "ready" }];
  const moves: { id: string; index: number }[] = [];
  const handlers: Record<string, (...args: any[]) => void> = {};
  const labels: string[] = [];
  const element: any = new Proxy({}, { get: (_, method) => (...args: any[]) => {
    if (String(method).startsWith("on_")) handlers[String(method)] = args.at(-1);
    if (method === "when" && args[0]) args[1](element);
    if (method === "child" && typeof args[0] === "string") labels.push(args[0]);
    return element;
  } });
  const bindings: Record<string, unknown> = {
    inkOn: () => "#ffffff",
    spaces: () => snapshot,
    machines: () => availability,
    panes: () => [],
    run: (name: string, args: { id: string; index: number }) => {
      expect(name).toBe("space.move");
      moves.push(args);
    },
    openOverlay() {}, setShared() {}, shared: () => null, window: () => ({ active: true }), checking: () => true,
    layoutOptions: () => ({ space_marks: "letter" }),
    shell: () => shellStub(),
    div: () => element, svg: () => element, v_flex: () => element, h_flex: () => element,
    GROUP_HEIGHT: 30, ROW_GAP: 4, ROW_INSET: 14, ROW_RIGHT: 12, quietSelection: (el: unknown) => el,
    CHEVRON: 12, ROW_BUTTON: 22, ROW_ICON: 14,
    hc: async (args: string[]) => {
      calls.push(args);
      const reply = replies.shift();
      if (reply instanceof Error) throw reply;
      return reply ?? { code: 0, stdout: "{}", stderr: "" };
    },
    localStorage: { setItem(key: string, value: string) { storage.set(key, value); }, getItem(key: string) { return storage.get(key) ?? null; } },
    daemonCall,
    watchFolder: watch,
  };
  const exports = modFunction(bindings, `${source}; return { SpaceList, markFill, PALETTE, movesRepoInfo };`);
  const SpaceList = exports.SpaceList;
  const cx = { timer: { every() {} }, notify() {}, spawn(fn: (cx: unknown) => Promise<unknown>) { tasks.push(fn(cx)); } };
  const make = (stored = storage) => {
    const list = new SpaceList(cx, true);
    list.folded = new Set(["cloud"]);
    list.refreshMachines = () => {};
    return list;
  };
  const view = make();
  return { view, calls, tasks, cx, storage, moves, handlers, snapshot, availability, labels, make, exports };
}

const repoReply = (over: Record<string, unknown> = {}) => ({ ok: true, result: { status: "repo", top: "/work/repo", branch: "main", common_dir: "/work/repo/.git", ahead: 0, behind: 0, ...over } });

async function checked(reply: unknown, on: string | null = null, cwd = "/work/repo") {
  const requests: unknown[][] = [];
  const h = harness([], new Map(), [], async (...args: unknown[]) => { requests.push(args); return reply; });
  Object.assign(h.view, { git: {}, checked: {}, unsure: new Set() });
  h.view.watch = () => {};
  const key = JSON.stringify([on, cwd]);
  await h.view.check(key, h.cx);
  return { h, key, requests };
}

test("the Color row offers the fourteen swatch tokens, and colours saved before them still draw", () => {
  const { markFill, PALETTE } = harness().exports;
  expect(PALETTE.map(([token]: [string]) => token)).toEqual(["swatch_red", "swatch_orange", "swatch_yellow", "swatch_lime", "swatch_green",
    "swatch_teal", "swatch_cyan", "swatch_sky", "swatch_blue", "swatch_indigo", "swatch_violet", "swatch_magenta", "swatch_pink", "swatch_slate"]);
  const theme = { dim: "#dim", swatch_red: "#f87171", swatch_cyan: "#22d3ee", ansi5: "#c678dd" };
  expect(markFill(theme, "swatch_red")).toBe("#f87171");
  expect(markFill(theme, "ansi5")).toBe("#c678dd");
  expect(markFill(theme, "#123456")).toBe("#123456");
  expect(markFill(theme, "gone_token")).toBe("#22d3ee");
  expect(markFill(theme, null)).toBe("#dim");
});

test("git grouping maps repo.info for normal, linked, detached and counted places", async () => {
  const normal = await checked(repoReply({ ahead: 1, behind: 2 }));
  expect(normal.requests).toEqual([["repo.info", { path: "/work/repo", machine: "local" }]]);
  expect(normal.h.view.git[normal.key]).toEqual({ name: "repo", branch: "main", ahead: 1, behind: 2, repo: JSON.stringify([null, "/work/repo/.git"]), linked: false });

  const linked = await checked(repoReply({ top: "/work/tree", branch: "topic" }), "box", "/work/tree");
  expect(linked.requests[0]).toEqual(["repo.info", { path: "/work/tree", machine: "box" }]);
  expect(linked.h.view.git[linked.key]).toMatchObject({ name: "repo", branch: "topic", linked: true, repo: JSON.stringify(["box", "/work/repo/.git"]) });

  const detached = await checked(repoReply({ branch: null, ahead: null, behind: null }));
  expect(detached.h.view.git[detached.key]).toMatchObject({ branch: "(detached)", ahead: 0, behind: 0 });

  const bare = await checked(repoReply({ top: "/work/tree", branch: "bare-topic", common_dir: "/work/bare.git" }), null, "/work/tree");
  expect(bare.h.view.git[bare.key]).toMatchObject({ name: "bare", linked: true });
  const hidden = await checked(repoReply({ top: "/work/project/topic", common_dir: "/work/project/.bare" }), null, "/work/project/topic");
  expect(hidden.h.view.git[hidden.key]).toMatchObject({ name: "project", linked: true });
});

test("a folder is remembered as no repo", async () => {
  const { h, key } = await checked({ ok: true, result: { status: "folder" } });
  expect(h.view.git[key]).toBeNull();
  expect(h.view.unsure.has(key)).toBe(false);
});

test.each([
  ["unknown", { ok: true, result: { status: "unknown" } }],
  ["a repo without a common dir", repoReply({ common_dir: null })],
  ["a refusal", { ok: false, error: { kind: "unavailable", message: "away", hint: "", reason: null } }],
])("%s keeps the last answer and asks again", async (_name, reply) => {
  const { h, key } = await checked(reply);
  expect(h.view.git[key]).toBeNull();
  expect(h.view.unsure.has(key)).toBe(true);
  const shown = { name: "repo", branch: "main", ahead: 0, behind: 0, repo: "r", linked: false };
  h.view.git[key] = shown;
  await h.view.check(key, h.cx);
  expect(h.view.git[key]).toBe(shown);
});

test.each(["unknown", "refused"])("a %s answer keeps worktrees nested until the daemon can answer again", async (failure) => {
  let failing = false;
  const snapshot = [{ id: "main", name: "main", folder: "/repo" }, { id: "tree", name: "tree", folder: "/tree" }];
  const h = harness([], new Map(), snapshot, async (_method: string, { path }: { path: string }) => {
    if (path === "/repo" && failing) return failure === "unknown" ? { ok: true, result: { status: "unknown" } } : { ok: false, error: { kind: "unavailable", message: "", hint: "", reason: null } };
    return repoReply({ top: path, common_dir: "/repo/.git" });
  });
  h.view.watch = () => {};
  const main = JSON.stringify([null, "/repo"]);
  const tree = JSON.stringify([null, "/tree"]);
  await h.view.check(main, h.cx);
  await h.view.check(tree, h.cx);
  const nesting = () => h.view.ordered(snapshot, h.availability).map((r: any) => [r.w.id, r.tree]);
  expect(nesting()).toEqual([["main", false], ["tree", true]]);
  const cached = h.view.git[main];

  failing = true;
  await h.view.check(main, h.cx);
  expect(nesting()).toEqual([["main", false], ["tree", true]]);
  expect(h.view.git[main]).toBe(cached);
  expect(h.view.unsure.has(main)).toBe(true);
  expect(h.view.due(Date.now() + 60001, snapshot, [], []).has(main)).toBe(true);

  failing = false;
  await h.view.check(main, h.cx);
  expect(h.view.unsure.has(main)).toBe(false);
  expect(nesting()).toEqual([["main", false], ["tree", true]]);
});

test("closing spaces forgets old git state but keeps a shown worktree", () => {
  const h = harness();
  Object.assign(h.view, { git: {}, checked: {}, unsure: new Set(), watching: new Map(), at: {}, busy: {}, ready: {} });
  const key = (folder: string) => JSON.stringify([null, folder]);
  for (let i = 0; i < 75; i++) {
    const folder = "/repo-" + i, repo = folder + "/.git";
    h.view.git[key(folder)] = { repo: key(repo) };
    h.view.checked[key(folder)] = 1;
    h.view.unsure.add(key(folder));
    h.view.due(100, [{ id: "current", folder }], [], []);
    expect(Object.keys(h.view.git)).toEqual([key(folder)]);
    expect([...h.view.unsure]).toEqual([key(folder)]);
    expect(Object.keys(h.view.checked)).toEqual([key(folder)]);
  }
  const repo = "/repo-74/.git";
  h.view.git[key("/worktree")] = { repo: key(repo) };
  h.view.due(100, [{ id: "tree", folder: "/worktree" }], [], []);
  h.view.due(100, [], [], []);
  expect(h.view.git).toEqual({});
  expect(h.view.checked).toEqual({});
  expect(h.view.unsure.size).toBe(0);
  expect(h.view.watching.size).toBe(0);
});

test("closing 75 quiet repos cancels each watch, preserving a shown worktree and reopened watch", async () => {
  const pending = new Set<Promise<string[]>>();
  let cancelled = 0;
  const h = harness([], new Map(), [], undefined, () => {
    let settle!: (paths: string[]) => void;
    const promise = Object.assign(new Promise<string[]>(resolve => { settle = resolve; }), {
      cancel() { if (pending.delete(promise)) { cancelled++; settle([]); } },
    });
    pending.add(promise);
    return promise;
  });
  Object.assign(h.view, { git: {}, watching: new Map(), checked: {}, unsure: new Set(), at: {}, busy: {}, ready: {} });
  let refreshes = 0;
  h.view.refreshGit = () => refreshes++;
  const key = (folder: string) => JSON.stringify([null, folder]);
  for (let i = 0; i < 75; i++) {
    const repo = "/repo-" + i + "/.git", folder = "/repo-" + i;
    h.view.git[key(folder)] = { repo: key(repo) };
    h.view.git[key("/worktree")] = { repo: key(repo) };
    h.view.watch(repo, h.cx);
    h.view.watch(repo, h.cx);
    expect(pending.size).toBe(1);
    h.view.due(100, [{ id: "tree", folder: "/worktree" }], [], []);
    expect(pending.size).toBe(1);
    h.view.due(100, [], [], []);
    expect(pending.size).toBe(0);
  }
  // Reopen before the old cancelled continuation runs.
  const repo = "/repo-74/.git";
  h.view.git[key("/repo-74")] = { repo: key(repo) };
  h.view.watch(repo, h.cx);
  await Promise.resolve();
  expect(h.view.watching.has(repo)).toBe(true);
  expect(pending.size).toBe(1);
  h.view.due(100, [], [], []);
  await Promise.all(h.tasks);
  expect(cancelled).toBe(76);
  expect(refreshes).toBe(0);
  expect(h.view.watching.size).toBe(0);
});

test("only changes that can move a branch or its counts ask for a repo's git again", async () => {
  const repo = "/work/repo/.git";
  const batches = [
    ["objects/ab/cdef", "objects/pack/pack-1.pack"], ["index.lock", "index"], ["ktrlr-status-index", "ktrlr-status-index.lock"],
    ["logs/HEAD", "FETCH_HEAD", "COMMIT_EDITMSG"], ["worktrees/tree/index", "worktrees/tree/logs/HEAD"],
    ["index", "HEAD"], ["refs/heads/topic"], ["refs/remotes/origin/main.lock"], ["packed-refs"], ["config"], ["worktrees/tree/HEAD"], ["worktrees/tree"],
  ].map(batch => batch.map(path => `${repo}/${path}`)).concat([[repo]], [["/elsewhere"]]);
  const total = batches.length;
  const refreshed: number[] = [];
  let given = 0;
  const h = harness([], new Map(), [], undefined, async () => {
    const batch = batches.shift();
    if (!batch) h.view.git = {};
    given++;
    return batch ?? [];
  });
  Object.assign(h.view, { git: { [JSON.stringify([null, "/work/repo"])]: { repo: JSON.stringify([null, repo]) } }, watching: new Map() });
  h.view.refreshGit = () => refreshed.push(given);
  h.view.watch(repo, h.cx);
  await Promise.all(h.tasks);
  expect(refreshed).toEqual(Array.from({ length: total - 5 }, (_, i) => i + 6));
});

const machine = { name: "cloud", id: "old", target: "user@host", session: null, via: false };

test("Connect removes then pairs the same SSH machine, ignoring repeat clicks", async () => {
  const { view, calls, tasks, cx } = harness();
  view.reconnect(machine, cx);
  view.reconnect(machine, cx);
  await Promise.all(tasks);
  expect(calls).toEqual([
    ["machine", "rm", "cloud", "--json"],
    ["machine", "add", "user@host", "--name", "cloud", "--json"],
  ]);
  expect(view.reconnecting).toEqual({});
  expect(view.folded.has("cloud")).toBe(false);
});

test("Connect preserves a via command and nondefault core session", async () => {
  const { view, calls, tasks, cx } = harness();
  view.reconnect({ ...machine, via: true, target: "ssh -p 2222 host", session: "work" }, cx);
  await Promise.all(tasks);
  expect(calls[1]).toEqual([
    "machine", "add", "--via", "ssh -p 2222 host", "--name", "cloud", "--session", "work", "--json",
  ]);
});

test("a failed removal never adds, and a failed add remains retryable without another removal", async () => {
  const failure = { code: 1, stdout: "", stderr: '{"error":{"message":"no connection"}}' };
  const removed = harness([failure]);
  removed.view.reconnect(machine, removed.cx);
  await Promise.all(removed.tasks);
  expect(removed.calls).toHaveLength(1);
  expect(removed.view.reconnecting.cloud.error).toBe("no connection");
  expect(removed.view.reconnecting.cloud.removed).toBe(false);

  const added = harness([{ code: 0 }, failure]);
  added.view.reconnect(machine, added.cx);
  await Promise.all(added.tasks);
  expect(added.view.reconnecting.cloud.machine).toEqual(machine);
  expect(added.view.reconnecting.cloud.busy).toBe(false);
  added.view.reconnect(machine, added.cx);
  await Promise.all(added.tasks);
  expect(added.calls.map(c => c[1])).toEqual(["rm", "add", "add"]);
  expect(added.view.reconnecting).toEqual({});
});

test("temporary reconnects remain temporary", async () => {
  const { view, calls, tasks, cx } = harness();
  view.reconnect({ ...machine, temporary: true }, cx);
  await Promise.all(tasks);
  expect(calls[1]).toContain("--temp");
});

test("failed pairing survives a sidebar restart and retries without removal", async () => {
  const failed = harness([{ code: 0 }, { code: 1, stderr: "core too old" }]);
  failed.view.reconnect(machine, failed.cx);
  await Promise.all(failed.tasks);
  const restarted = harness([], failed.storage);
  expect(restarted.view.reconnecting.cloud.machine).toEqual(machine);
  expect(restarted.view.reconnecting.cloud.error).toBe("core too old");
  expect(restarted.view.reconnecting.cloud.busy).toBe(false);
  restarted.view.reconnect(machine, restarted.cx);
  await Promise.all(restarted.tasks);
  expect(restarted.calls.map(c => c[1])).toEqual(["add"]);
  const completed = harness([], failed.storage);
  expect(completed.view.reconnecting).toEqual({});
});

test("unexpected transport failures clear the busy state", async () => {
  const { view, tasks, cx } = harness([new Error("offline")]);
  view.reconnect(machine, cx);
  await Promise.all(tasks);
  expect(view.reconnecting.cloud.busy).toBe(false);
  expect(view.reconnecting.cloud.error).toBe("offline");
});

const colors = new Proxy({}, { get: () => "#000000" });

function orderedHarness(ids: string[]) {
  const h = harness([], new Map(), ids.map(id => ({ id, name: id, folder: "/" + id })));
  h.view.git = {};
  h.view.shown = new Set(ids);
  h.view.born = {};
  h.view.pressed = null;
  h.view.over = null;
  const git = (id: string, repo: string, linked: boolean) => {
    const s = h.snapshot.find(s => s.id === id)!;
    h.view.git[JSON.stringify([s.machine ?? null, s.folder])] = { repo, linked };
  };
  const flush = () => {
    for (const { id, index } of h.moves.splice(0)) {
      const from = h.snapshot.findIndex(s => s.id === id);
      h.snapshot.splice(index - 1, 0, h.snapshot.splice(from, 1)[0]);
    }
  };
  const rows = () => h.view.ordered(h.snapshot, h.availability);
  const order = () => h.snapshot.map(s => s.id);
  return { ...h, git, flush, rows, order };
}

test("the sidebar reconciles a full batch once, then the core echo is a no-op", () => {
  const h = orderedHarness(["other", "a", "main", "tail", "b"]);
  h.git("main", "repo", false);
  h.git("a", "repo", true);
  h.git("b", "repo", true);
  expect(h.rows().map((r: any) => r.w.id)).toEqual(["other", "main", "a", "b", "tail"]);
  expect(h.moves).toEqual([{ id: "main", index: 2 }, { id: "b", index: 4 }]);
  h.rows();
  expect(h.moves).toHaveLength(2);
  h.flush();
  h.rows();
  expect(h.moves).toEqual([]);
  expect(h.order()).toEqual(["other", "main", "a", "b", "tail"]);
});

test("unshown spaces are preserved and orphan worktrees stay in model order", () => {
  const h = orderedHarness(["new", "orphan", "a", "main"]);
  h.view.shown.delete("new");
  h.view.born.new = Date.now();
  h.git("orphan", "elsewhere", true);
  h.git("main", "repo", false);
  h.git("a", "repo", true);
  expect(h.rows().map((r: any) => r.w.id)).toEqual(["orphan", "main", "a"]);
  h.flush();
  expect(h.order()).toEqual(["new", "orphan", "main", "a"]);
});

test("machines and duplicate main-checkout spaces keep their own order", () => {
  const h = orderedHarness(["a", "main", "main2", "remote-a", "remote-main"]);
  for (const s of h.snapshot) if (s.id.startsWith("remote-")) s.machine = "cloud";
  h.git("main", "local-repo", false);
  h.git("main2", "local-repo", false);
  h.git("a", "local-repo", true);
  h.git("remote-main", "remote-repo", false);
  h.git("remote-a", "remote-repo", true);
  h.rows();
  h.flush();
  expect(h.order()).toEqual(["main", "a", "main2", "remote-main", "remote-a"]);
  expect(h.rows().filter((r: any) => r.tree).map((r: any) => r.w.id)).toEqual(["a", "remote-a"]);
  expect(h.moves).toEqual([]);
});

test("dragging a main checkout moves the right id and its children follow", () => {
  const h = orderedHarness(["other", "topic", "main", "last"]);
  h.git("main", "repo", false);
  h.git("topic", "repo", true);
  const first = h.rows();
  h.flush();
  // The row was built before reconciliation: neither its old index nor the
  // dragged row's old index may be used to resolve the drop.
  h.view.pressed = "main";
  h.view.over = "last";
  h.view.row(first.find((r: any) => r.w.id === "last"), colors, "#000000", h.snapshot.findIndex(s => s.id === "main"), h.snapshot);
  h.handlers.on_mouse_up({}, h.cx);
  expect(h.moves).toEqual([{ id: "main", index: 4 }]);
  h.flush();
  h.rows();
  h.flush();
  expect(h.order()).toEqual(["other", "last", "main", "topic"]);
  h.rows();
  expect(h.moves).toEqual([]);
});

test("a machine becoming ready retries a previously rejected batch", () => {
  const h = orderedHarness(["topic", "main"]);
  h.git("main", "repo", false);
  h.git("topic", "repo", true);
  h.availability[0].layout = "unavailable";
  h.rows();
  h.moves.splice(0); // The unavailable machine rejected the moves.
  h.rows();
  expect(h.moves).toEqual([]);
  h.availability[0].layout = "ready";
  h.rows();
  expect(h.moves).toEqual([{ id: "main", index: 1 }]);
  h.flush();
  h.rows();
  expect(h.moves).toEqual([]);
});

test("a lost write retries after settling even without an intermediate ordered render", () => {
  const now = spyOn(Date, "now").mockReturnValue(10000);
  try {
    const h = orderedHarness(["topic", "main"]);
    h.git("main", "repo", false);
    h.git("topic", "repo", true);
    h.rows();
    h.flush();
    // A mirror conflict restores the original same-ID order before rendering.
    h.snapshot.reverse();
    now.mockReturnValue(10999);
    h.rows();
    expect(h.moves).toEqual([]);
    now.mockReturnValue(11000);
    let notified = false;
    h.view.due = () => new Set();
    h.view.checkNew({ notify() { notified = true; } });
    expect(notified).toBe(true);
    h.rows();
    expect(h.moves).toEqual([{ id: "main", index: 1 }]);
    h.rows();
    expect(h.moves).toHaveLength(1);
    h.flush();
    h.rows();
    now.mockReturnValue(12000);
    h.rows();
    expect(h.moves).toEqual([]);
    expect(h.view.ordering).toBeNull();
  } finally {
    now.mockRestore();
  }
});

test("settled retries wait for the affected machine to be ready", () => {
  const now = spyOn(Date, "now").mockReturnValue(10000);
  try {
    const h = orderedHarness(["topic", "main"]);
    h.git("main", "repo", false);
    h.git("topic", "repo", true);
    h.availability[0].layout = "unavailable";
    h.rows();
    h.moves.splice(0);
    now.mockReturnValue(12000);
    expect(h.view.orderingDue(Date.now(), h.availability)).toBe(false);
    h.rows();
    expect(h.moves).toEqual([]);
    h.availability[0].layout = "ready";
    h.rows();
    expect(h.moves).toEqual([{ id: "main", index: 1 }]);
  } finally {
    now.mockRestore();
  }
});

test("no reconciliation without a rendered sidebar", () => {
  const h = orderedHarness(["topic", "main"]);
  h.git("main", "repo", false);
  h.git("topic", "repo", true);
  expect(h.moves).toEqual([]);
  h.rows();
  h.flush();
  expect(h.order()).toEqual(["main", "topic"]);
});

test("git checks run a few spaces at a time, not every space at once", async () => {
  let running = 0, most = 0;
  const daemonCall = async () => {
    running++;
    most = Math.max(most, running);
    // timing: holds the slot across a timer turn so the runs overlap
    await new Promise((resolve) => setTimeout(resolve, 1));
    running--;
    return repoReply({ top: "/repo", common_dir: "/repo/.git" });
  };
  const h = harness([], new Map(), [], daemonCall);
  Object.assign(h.view, { git: {}, checked: {}, unsure: new Set(), pending: new Set(), watching: new Map() });
  h.view.watch = () => {};
  const keys = Array.from({ length: 40 }, (_, i) => JSON.stringify([null, `/repo/${i}`]));
  h.view.refreshGit(keys, h.cx);
  await Promise.all(h.tasks);
  expect(Object.values(h.view.git).filter(Boolean)).toHaveLength(40);
  expect(most).toBeLessThanOrEqual(6);
});

// The list scrolls by its direct children, so the active space's place counts machine headers too.
function placeHarness(spaces: Space[]) {
  const h = harness([], new Map(), spaces);
  Object.assign(h.view, { git: {}, checked: {}, unsure: new Set(), pending: new Set(), watching: new Map(), folded: new Set(), machines: [] });
  h.view.shown = new Set(spaces.map(s => s.id));
  h.view.born = {};
  return h;
}
const spaceList = (ids: string[], active: string, remote: string[] = []): Space[] =>
  ids.map(id => ({ id, name: id, folder: "/" + id, active: id === active, ...(remote.includes(id) ? { machine: "cloud" } : {}) }));
const activeAt = (h: ReturnType<typeof harness>, collapsed = false) => {
  h.view.rows(colors, collapsed, h.snapshot);
  return h.view.activeAt;
};

test("the active space's place is its row's index when only this computer has spaces", () => {
  expect(activeAt(placeHarness(spaceList(["a", "b", "c", "d"], "c")))).toBe(2);
});

test("the active space's place counts a remote machine's header and rows", () => {
  const h = placeHarness(spaceList(["a", "b", "r1", "r2"], "r2", ["r1", "r2"]));
  // children: this computer's header, a, b, cloud's header, r1, r2
  expect(activeAt(h)).toBe(5);
});

test("a folded machine's active space has no row to reveal", () => {
  const h = placeHarness(spaceList(["a", "r1"], "r1", ["r1"]));
  h.view.folded = new Set(["cloud"]);
  expect(activeAt(h)).toBe(-1);
});

test("the narrow rail has the same place", () => {
  expect(activeAt(placeHarness(spaceList(["a", "b", "c"], "c")), true)).toBe(2);
});

test("the active space's place moves when a machine header shifts it", () => {
  const h = placeHarness(spaceList(["a", "b", "c", "d"], "b"));
  expect(activeAt(h)).toBe(1);
  // A machine joins: its header and rows come after this computer's, and now this computer gets a header too,
  // so the same active space sits one child further down.
  h.snapshot.push({ id: "r1", name: "r1", folder: "/r1", machine: "cloud", active: false });
  h.view.shown.add("r1");
  expect(activeAt(h)).toBe(2);
});

// The avatar is the first label a compact row draws.
function avatar(name: string) {
  const h = harness();
  h.labels.length = 0;
  h.view.compact({ w: { id: "s1", name, status: "idle" } }, colors, "#000000");
  return h.labels[0];
}

test("space avatars keep complete emoji sequences", () => {
  const england = "🏴\u{E0067}\u{E0062}\u{E0065}\u{E006E}\u{E0067}\u{E007F}";
  const cases = [
    ["🐼 notes", "🐼"],
    ["⚙️ops", "⚙️"],
    ["🧑🏻‍🦳Old", "🧑🏻‍🦳"],
    ["🧑🏻‍🦳", "🧑🏻‍🦳"],
    ["✌🏻 peace", "✌🏻"],
    ["☝🏻 up", "☝🏻"],
    ["⛹🏻‍♀️ play", "⛹🏻‍♀️"],
    ["🖥️ server", "🖥️"],
    ["🖥 desk", "🖥"],
    ["🇦🇹 trip", "🇦🇹"],
    [`${england} trip`, england],
    ["🏳️‍🌈 Pride", "🏳️‍🌈"],
    ["1️⃣ eins", "1️⃣"],
    ["© Corp", "©"],
    ["⚙ops", "⚙"],
    ["☕︎ cafe", "☕"],
    ["plain", "P"],
    ["", "?"],
  ];
  for (const [name, expected] of cases) expect(avatar(name)).toBe(expected);
});

test("space rows show a leading emoji as the mark, not in the label, and omit matching git details after an emoji", () => {
  const h = harness();
  h.view.git = {};
  const g = { name: "ktrlr", branch: "topic", ahead: 2, behind: 0 };
  const rowLabels = (name: string, tree: string | null = null) => {
    h.labels.length = 0;
    h.view.row({ w: { id: "s1", name }, i: 0, g, tree }, colors, "#000000", -1, []);
    return h.labels;
  };
  expect(rowLabels("🐼 Ktrlr")).toEqual(["🐼", "Ktrlr", "topic", "↑2"]);
  expect(rowLabels("✌🏻 topic")).toEqual(["✌🏻", "topic", "ktrlr", "↑2"]);
  expect(rowLabels("🐼 topic", "└─")).toEqual(["🐼 topic", "↑2"]);
});
