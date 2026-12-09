import { expect, test } from "bun:test";
import { readFile } from "node:fs/promises";
import { shellStub } from "./shell-stub";

// Builds the session status bar's action buttons without a window, recording each call.
class Element {
  nodes: unknown[] = [];
  calls: Record<string, unknown[]> = {};
  constructor(path?: string) {
    if (path) this.calls.path = [path];
    const proxy: Element = new Proxy(this, {
      get: (target, key: string) => key in target ? Reflect.get(target, key) : (...args: unknown[]) => {
        if (key === "child") target.nodes.push(args[0]);
        else target.calls[key] = args;
        return proxy;
      },
    });
    return proxy;
  }
}

async function statusBar() {
  const ran: unknown[] = [];
  const source = await readFile(new URL("../defaults/mods/session-status/main.js", import.meta.url), "utf8");
  const text = source.replace(/^import .*;\n/gm, "").replace("export default class SessionStatus", "class SessionStatus") + "\nreturn { SessionStatus, diffChip, nextStep, conflictMessage, conflictsOf };";
  const element = (path?: string) => new Element(path);
  const values: Record<string, unknown> = {
    View: class {}, div: element, svg: element, h_flex: element,
    daemonCall: async () => ({ ok: false }), spaces: () => [], machines: () => [], run: (...args: unknown[]) => ran.push(args),
    theme: () => ({}), layoutOptions: () => ({}), setSectionEmpty() {}, settings: () => ({}), shell: () => shellStub(), openOverlay() {}, notify() {},
  };
  const { SessionStatus, diffChip, nextStep, conflictMessage, conflictsOf } = new Function(...Object.keys(values), text)(...Object.values(values));
  const button = (action: Record<string, unknown>) =>
    SessionStatus.prototype.actionButton.call({}, {}, { id: "local/s-1" }, { type: "shell", inputs: [], icon: null, statusbar_label: true, ...action }) as Element;
  return { ran, button, diffChip, nextStep, conflictMessage, conflictsOf };
}

const glyph = (button: Element) => (button.nodes[0] as Element).calls.path[0];

test("a status bar action draws its own icon, and the type's icon without one", async () => {
  const { button } = await statusBar();
  expect(glyph(button({ id: "web", label: "Open on the web", icon: "globe" }))).toBe("icons/ui/globe.svg");
  expect(glyph(button({ id: "test", label: "Test" }))).toBe("icons/ui/terminal.svg");
  expect(glyph(button({ id: "work", label: "Work on it", type: "launch-session" }))).toBe("icons/ui/play.svg");
});

test("an action without its status bar label is its icon alone, with the label as its tooltip", async () => {
  const { button, ran } = await statusBar();
  const plain = button({ id: "web", label: "Open on the web", icon: "globe" });
  expect(plain.nodes).toHaveLength(2);
  expect((plain.nodes[1] as Element).nodes).toEqual(["Open on the web"]);
  const bare = button({ id: "web", label: "Open on the web", icon: "globe", statusbar_label: false });
  expect(bare.nodes).toHaveLength(1);
  expect(bare.calls.w).toEqual([24]);
  expect(bare.calls.tooltip).toEqual(["Open on the web"]);
  expect(button({ id: "ask", label: "Ask", statusbar_label: false, inputs: [{ name: "n" }] }).calls.tooltip).toEqual(["Ask: asks first"]);
  (bare.calls.on_click[0] as () => void)();
  expect(ran).toEqual([["session.action", { session: "local/s-1", action: "web" }]]);
});

test("the status bar's git group draws a zero count dim and a real count in its tone", async () => {
  const { diffChip } = await statusBar();
  const tone = { git_added: "green", git_removed: "red", dim: "grey" };
  const colors = (git: { additions: number; deletions: number }) =>
    (diffChip(tone, git) as Element).nodes.map((n) => (n as Element).calls.text_color[0]);
  expect(colors({ additions: 5, deletions: 0 })).toEqual(["green", "grey"]);
  expect(colors({ additions: 0, deletions: 2 })).toEqual(["grey", "red"]);
  expect(colors({ additions: 3, deletions: 1 })).toEqual(["green", "red"]);
});

test("the next-step button follows the daemon's git.next and stays in place when there is nothing to do", async () => {
  const { nextStep } = await statusBar();
  const step = (git: Record<string, unknown> | null, busy: string | null = null) => nextStep(git, busy);
  expect(step({ next: "commit", dirty: 2 })).toMatchObject({ step: "commit", label: "Commit", enabled: true });
  expect(step({ next: "push", ahead: null, ahead_base: 3 }).tip).toBe("Push 3 commits the remote does not have");
  expect(step({ next: "push", ahead: 1 }, "push")).toMatchObject({ label: "Pushing", enabled: false, busy: true });
  expect(step({ next: "catch_up", behind: 0, behind_base: 1, base: "trunk" })).toMatchObject({ step: "catch_up", label: "Catch up", enabled: true });
  expect(step({ next: "catch_up", behind: 0, behind_base: 2, base: "trunk" }, "catch_up")).toMatchObject({ label: "Catching up", enabled: false, busy: true });
  expect(step({ next: "catch_up", behind: 0, behind_base: 1, base: "trunk" }).tip).toContain("1 commit behind trunk");
  expect(step({ next: "up_to_date" })).toMatchObject({ label: "Up to date", enabled: false });
  expect(step({ dirty: 1 })).toBeNull();
  expect(step(null)).toBeNull();
});

test("a clashed catch-up names its files for the agent, and only a conflict that lists files opens the card", async () => {
  const { conflictMessage, conflictsOf } = await statusBar();
  const message = conflictMessage("main", ["src/a.rs", "b.txt"]);
  expect(message).toContain("origin/main");
  expect(message).toContain("src/a.rs, b.txt");
  expect(conflictsOf({ kind: "conflict", detail: { conflicts: ["a"] } })).toEqual(["a"]);
  expect(conflictsOf({ kind: "conflict", detail: null })).toBeNull();
  expect(conflictsOf({ kind: "conflict", detail: { conflicts: [] } })).toBeNull();
  expect(conflictsOf({ kind: "invalid", detail: { conflicts: ["a"] } })).toBeNull();
});
