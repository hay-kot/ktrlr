import { test, expect } from "bun:test";
import { shellStub } from "./shell-stub";
import { readFile } from "node:fs/promises";

const source = await readFile(new URL("../defaults/mods/changes/main.js", import.meta.url), "utf8");
const filesSource = await readFile(new URL("../defaults/mods/files/main.js", import.meta.url), "utf8");
const rowsSource = source.slice(source.indexOf("const untab ="), source.indexOf("\nexport default class"));
const { diffRows, placeholderFor, agentButtonState } = new Function(`${rowsSource}; return { diffRows, placeholderFor, agentButtonState };`)();

test("the commit placeholder shows the last subject, cut at 60 columns, else the plain hint", () => {
  expect(placeholderFor(undefined)).toBe("Commit message");
  expect(placeholderFor("  ")).toBe("Commit message");
  expect(placeholderFor("fix: keep one stream")).toBe("Last: fix: keep one stream");
  const long = "feat: " + "x".repeat(80);
  const shown = placeholderFor(long).slice("Last: ".length);
  expect(shown.length).toBe(60);
  expect(shown.endsWith("…")).toBe(true);
  expect(placeholderFor("x".repeat(60))).toBe(`Last: ${"x".repeat(60)}`);
});

test("the Agent button is faded with a reason without a session or without changes", () => {
  const files = [{ path: "a" }];
  expect(agentButtonState({ session: null, files, sending: false })).toEqual({ enabled: false, label: "Agent", why: "No agent session here" });
  expect(agentButtonState({ session: "s1", files: [], sending: false })).toEqual({ enabled: false, label: "Agent", why: "No changes to commit" });
  expect(agentButtonState({ session: "s1", files, sending: false })).toEqual({ enabled: true, label: "Agent", why: null });
  expect(agentButtonState({ session: "s1", files, sending: true })).toEqual({ enabled: false, label: "Asking…", why: null });
});

test("Changes keeps tab indentation, to the next 4-column stop", () => {
  const rows = diffRows(["@@ -1,2 +1,2 @@", "-\tif x {", "+\t\tif x {", " a\tb", "+    spaces"]);
  expect(rows.map((r: { text: string }) => r.text)).toEqual(["@@ -1,2 +1,2 @@", "    if x {", "        if x {", "a   b", "    spaces"]);
});

// A timer turn runs every promise continuation that is ready.
const settled = () => new Promise(resolve => setTimeout(resolve));
const held = () => { let release!: () => void; const wait = new Promise<void>(resolve => { release = resolve; }); return { wait, release }; };
const never = new Promise<void>(() => {});
type Answer<T> = T & { wait?: Promise<void>; fail?: boolean };

// The panel on a machine with git repos /repo-a and /repo-b; any other folder is not a repo.
// Each repo.status in a repo, and each repo.diff of a file, takes the next answer queued for it, after its
// wait; without one, a repo has one untracked file (a.txt, b.txt) and a file reads "text".
async function panel(statuses: Record<string, Answer<{ files: string[], last_subject?: string }>[]> = {}, reads: Record<string, Answer<{ text: string }>[]> = {}, both = false, startDelay = 50) {
  const at = { cwd: "/repo-a", active: true, session: null as string | null };
  const placeholders: string[] = [], toasts: any[] = [];
  let sendReply: unknown = { ok: true, result: {} };
  const directoryEntries = new Set(["a.txt"]);
  const asked: string[] = [], calls: [string, any][] = [], vm = {};
  let commitReply: unknown = { ok: true, result: {} };
  let now = 1;
  const sleepers: { at: number, wake: () => void }[] = [];
  const watches = new Set<(paths: string[]) => void>();
  const define = (source: string) => new Function("View", "InputState", "spaces", "panes", "focused", "exec", "readTextFile", "daemonCall", "watchFolder", "window", "globalThis", "Date", "shell", "notify",
    source.replace(/^import .*;\n/gm, "").replace("export default class", "return class"))(
    class {},
    { new: () => ({ on() {}, value: () => "", set_value() {}, set_placeholder: (text: string) => placeholders.push(text) }) },
    () => [{ active: true, folder: at.cwd, machine: null, session: at.session !== null, id: at.session }], () => [], () => null,
    async () => { throw new Error("the folder listing goes through the daemon"); },
    async (path: string) => {
      const answer = reads[path]?.shift() ?? { text: "text\n" };
      await answer.wait;
      return answer.text;
    },
    async (method: string, params: { path: string, file?: string }) => {
      if (method === "file.list") return { ok: true, result: { entries: [...directoryEntries].map(name => ({ name, dir: false })), truncated: false } };
      const repo = /^\/repo-[ab]/.exec(params.path)?.[0];
      if (method === "repo.status") {
        calls.push([method, params]);
        if (!repo) return { ok: true, result: { state: "folder", entries: [] } };
        asked.push(repo);
        const answer = statuses[repo]?.shift() ?? { files: [`${repo.slice(-1)}.txt`] };
        await answer.wait;
        if (answer.fail) return { ok: false, error: { kind: "internal", message: "fatal: bad object HEAD" } };
        return { ok: true, result: { state: "repo", root: repo, has_head: false, ...(answer.last_subject ? { last_subject: answer.last_subject } : {}), total: answer.files.length, limited: false,
          entries: answer.files.map(path => ({ path, xy: "??", ...(params.counts ? { add: 0, del: 0 } : {}), binary: false })) } };
      }
      if (method === "session.send") {
        calls.push([method, params]);
        return sendReply;
      }
      if (method === "repo.commit") {
        calls.push([method, params]);
        return commitReply;
      }
      expect(method).toBe("repo.diff");
      calls.push([method, params]);
      // The daemon reads an untracked file itself; the canned text stands for it.
      const answer = reads[`${params.path}/${params.file}`]?.shift() ?? { text: "text\n" };
      await answer.wait;
      const added = answer.text.split("\n").length - Number(answer.text.endsWith("\n"));
      return { ok: true, result: { kind: "text", added, lines: [`@@ -0,0 +1,${added} @@`, ...answer.text.replace(/\n$/, "").split("\n").map(l => `+${l}`)] } };
    },
    () => {
      let deliver!: (paths: string[]) => void;
      const promise = new Promise<string[]>(resolve => { deliver = resolve; watches.add(resolve); });
      return Object.assign(promise, { cancel() { watches.delete(deliver); deliver([]); } });
    },
    () => ({ active: at.active }), vm, { now: () => now }, () => shellStub(), (toast: unknown) => toasts.push(toast),
  );
  const Changes = define(source), view = new Changes();
  const ticks: ((cx: unknown) => void)[] = [];
  const cx = {
    focus_handle: () => ({}),
    timer: { every(_interval: number, tick: (cx: unknown) => void) { ticks.push(tick); } },
    sleep(ms: number) { return new Promise<void>(wake => sleepers.push({ at: now + ms, wake })); },
    notify() {},
    spawn(task: (cx: unknown) => Promise<unknown>) {
      let done = false;
      task(cx).finally(() => { done = true; });
      return { is_done: () => done };
    },
  };
  const wait = async (ms: number) => {
    const until = now + ms;
    for (;;) {
      sleepers.sort((a, b) => a.at - b.at);
      const next = sleepers[0];
      if (!next || next.at > until) break;
      now = next.at;
      sleepers.shift()?.wake();
      await settled();
    }
    now = until;
    await settled();
  };
  view.init({}, cx);
  const files = both ? new (define(filesSource))() : null;
  files?.init({}, cx);
  await settled();
  await wait(startDelay);
  const show = async (cwd: string) => { at.cwd = cwd; view.refresh(cx); await settled(); await wait(50); };
  const edit = async (name = "a.txt") => {
    now++;
    directoryEntries.add(name);
    const listeners = [...watches];
    watches.clear();
    for (const deliver of listeners) deliver([`${at.cwd}/${name}`]);
    await settled();
  };
  return {
    view, files, cx, show, asked, calls, edit, at, placeholders, toasts,
    failSend: (message: string) => { sendReply = { ok: false, error: { kind: "busy", message, hint: "try later" } }; },
    failCommit: (message: string) => { commitReply = { ok: false, error: { kind: "conflict", message } }; },
    wait,
    poll: async () => { for (const tick of ticks) tick(cx); await settled(); await wait(50); },
    paths: () => view.files.map((f: { path: string }) => f.path),
    preview: () => view.rows.map((r: { text: string }) => r.text),
  };
}

test.each([
  ["Bengali spacing marks", "বাংলা ".repeat(8) + "END", 51],
  ["tab-indented CJK glyphs", "\t" + "界".repeat(20) + "END", 47],
])("Changes leaves horizontal room for %s", async (_name, text, columns) => {
  const h = await panel({}, { "/repo-a/a.txt": [{ text }] });
  expect(h.view.longest).toBeGreaterThanOrEqual(columns);
});

test("Changes follows a space switch while the last repo's preview never finishes", async () => {
  const h = await panel({}, { "/repo-a/a.txt": [{ text: "", wait: never }] });
  expect(h.paths()).toEqual(["a.txt"]);
  await h.show("/repo-b");
  expect(h.paths()).toEqual(["b.txt"]);
  await h.show("/plain");
  expect(h.paths()).toEqual([]);
  expect(h.view.error).toBe("Not a git repository");
});

test("Changes runs one load at a time in a repo, even when the one it left finishes late", async () => {
  const preview = held(), status = held();
  const h = await panel({ "/repo-b": [{ files: ["b.txt"], wait: status.wait }] }, { "/repo-a/a.txt": [{ text: "text\n", wait: preview.wait }] });
  await h.show("/repo-b");
  preview.release();
  await settled();
  h.view.refresh(h.cx);
  await settled();
  expect(h.asked).toEqual(["/repo-a", "/repo-b"]);
  status.release();
  await settled();
  await h.wait(50);
  expect(h.paths()).toEqual(["b.txt"]);
  expect(h.view.loading).toBe(false);
});

test("Changes keeps the newer list when a load from an earlier visit to the repo finishes last", async () => {
  const first = held();
  const h = await panel({ "/repo-a": [{ files: ["old.txt"], wait: first.wait }, { files: ["new.txt"] }] });
  await h.show("/repo-b");
  await h.show("/repo-a");
  expect(h.paths()).toEqual(["new.txt"]);
  first.release();
  await settled();
  await h.wait(50);
  expect(h.paths()).toEqual(["new.txt"]);
  expect(h.view.loading).toBe(false);
});

test("Changes keeps the newer preview when one from an earlier visit to the repo finishes last", async () => {
  const first = held();
  const h = await panel({}, { "/repo-a/a.txt": [{ text: "old\n", wait: first.wait }, { text: "new\n" }] });
  await h.show("/repo-b");
  await h.show("/repo-a");
  expect(h.preview()).toEqual(["@@ -0,0 +1,1 @@", "new"]);
  first.release();
  await settled();
  expect(h.preview()).toEqual(["@@ -0,0 +1,1 @@", "new"]);
});

test("Files and Changes use one status and both catch edits during it", async () => {
  const first = held();
  const h = await panel({ "/repo-a": [{ files: [], wait: first.wait }, { files: ["a.txt"] }] }, {}, true);
  expect(h.asked).toEqual(["/repo-a"]);
  await h.edit();
  await h.edit();
  expect(h.asked).toEqual(["/repo-a"]);
  first.release();
  await settled();
  await h.wait(50);
  await h.poll();
  expect(h.asked).toEqual(["/repo-a", "/repo-a"]);
  expect(h.paths()).toEqual(["a.txt"]);
  expect(h.files.marks).toEqual({ "/repo-a/a.txt": "A" });
});

test("Files lists a file created between its directory listing and the Git scan", async () => {
  const h = await panel({ "/repo-a": [{ files: ["created.txt"] }] }, {}, true, 0);
  await h.edit("created.txt");
  await h.wait(50);
  await h.poll();
  expect(h.files.entries.get("").map((entry: { name: string }) => entry.name)).toContain("created.txt");
  expect(h.files.marks).toEqual({ "/repo-a/created.txt": "A" });
  expect(h.asked).toEqual(["/repo-a"]);
});

test("Changes backs off a slow poll until five scan lengths after it finished", async () => {
  const first = held();
  const h = await panel({ "/repo-a": [{ files: [], wait: first.wait }] });
  await h.wait(5000);
  first.release();
  await settled();
  await h.wait(24900);
  await h.poll();
  expect(h.asked).toEqual(["/repo-a"]);
  await h.wait(200);
  await h.poll();
  expect(h.asked).toEqual(["/repo-a", "/repo-a"]);
});

test("Changes doesn't rescan in a loop when git status keeps failing after an edit", async () => {
  const failing = Array.from({ length: 50 }, () => ({ files: [], fail: true }));
  const h = await panel({ "/repo-a": failing });
  expect(h.view.error).toContain("bad object HEAD");
  const before = h.asked.length;
  await h.edit();
  for (let frame = 0; frame < 60; frame++) {
    h.view.refreshIfDue(h.cx);
    await h.wait(16);
  }
  expect(h.asked.length - before).toBeLessThanOrEqual(1);
});

test("Files and Changes space out watch scans, pause while unfocused and catch up once", async () => {
  const first = held();
  const h = await panel({ "/repo-a": [{ files: [], wait: first.wait }] }, {}, true);
  await h.wait(5000);
  first.release();
  await h.wait(50);
  await h.edit();
  await h.edit();
  await h.wait(5000);
  await h.poll();
  expect(h.asked).toEqual(["/repo-a"]);

  h.at.active = false;
  await h.edit();
  await h.wait(30000);
  await h.poll();
  expect(h.asked).toEqual(["/repo-a"]);

  h.at.active = true;
  await h.poll();
  expect(h.asked).toEqual(["/repo-a", "/repo-a"]);
  expect(h.paths()).toEqual(["a.txt"]);
  expect(h.files.marks).toEqual({ "/repo-a/a.txt": "A" });
  await h.poll();
  expect(h.asked).toEqual(["/repo-a", "/repo-a"]);
});

test("Changes asks the daemon for status with counts, and for the whole file of an untracked one", async () => {
  const h = await panel({}, {}, true);
  expect(h.calls[0]).toEqual(["repo.status", { path: "/repo-a", machine: "local", counts: true }]);
  expect(h.calls.filter(([method]) => method === "repo.status").length).toBe(1);
  expect(h.calls.find(([method]) => method === "repo.diff")).toEqual(["repo.diff", { path: "/repo-a", machine: "local", file: "a.txt", whole: true, has_head: false }]);
});

test("Changes commits through repo.commit and shows git's message when it fails", async () => {
  const h = await panel();
  h.view.message = "  fix it ";
  h.view.commit(h.cx);
  await settled();
  await h.wait(50);
  expect(h.calls.find(([method]) => method === "repo.commit")).toEqual(["repo.commit", { path: "/repo-a", machine: "local", message: "fix it" }]);
  expect(h.view.note).toBeNull();

  h.failCommit("nothing to commit, working tree clean");
  h.view.message = "again";
  h.view.commit(h.cx);
  await settled();
  await h.wait(50);
  expect(h.view.note).toBe("Commit failed: Error: nothing to commit, working tree clean");
});

test("the commit placeholder follows the status's last subject", async () => {
  const p = await panel({ "/repo-a": [{ files: ["a.txt"], last_subject: "fix: one" }] });
  expect(p.placeholders.at(-1)).toBe("Last: fix: one");
  await p.show("/not-a-repo");
  expect(p.placeholders.at(-1)).toBe("Commit message");
});

test("the Agent button asks the space's session to commit, and one toast reports a failure", async () => {
  const p = await panel();
  p.at.session = "s1";
  p.view.askAgent(p.cx);
  await settled();
  expect(p.calls.filter(([m]) => m === "session.send")).toEqual([["session.send", { session: "s1", text: expect.stringContaining("Commit the current changes") }]]);
  expect(p.toasts).toEqual([]);
  p.failSend("busy");
  p.view.askAgent(p.cx);
  await settled();
  expect(p.toasts).toEqual([{ title: "Couldn't ask the agent", body: "busy: try later", level: "needs" }]);
  expect(p.view.asking).toBe(false);
});

test("the Agent button asks nothing without a session", async () => {
  const p = await panel();
  p.view.askAgent(p.cx);
  await settled();
  expect(p.calls.filter(([m]) => m === "session.send")).toEqual([]);
});
