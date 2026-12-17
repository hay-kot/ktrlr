import { expect, test } from "bun:test";
import { readFile } from "node:fs/promises";
import { shellStub } from "./shell-stub";
import { modFunction } from "./mod-function";

// Builds the session status bar's action buttons without a window, recording each call.
class Element {
  nodes: unknown[] = [];
  calls: Record<string, unknown[]> = {};
  constructor(path?: string) {
    if (path) this.calls.path = [path];
    const proxy: Element = new Proxy(this, {
      get: (target, key: string) => key in target ? Reflect.get(target, key) : (...args: unknown[]) => {
        if (key === "child") target.nodes.push(args[0]);
        else if (key === "when") { if (args[0]) (args[1] as (el: Element) => void)(proxy); }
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
  const text = source.replace(/^import .*;\n/gm, "").replace("export default class SessionStatus", "class SessionStatus") + "\nreturn { SessionStatus, diffChip, gitStep, branchChip };";
  const element = (path?: string) => new Element(path);
  const values: Record<string, unknown> = {
    View: class {}, div: element, svg: element, h_flex: element,
    daemonCall: async () => ({ ok: false }), spaces: () => [], machines: () => [], run: (...args: unknown[]) => ran.push(args),
    theme: () => ({}), layoutOptions: () => ({}), setSectionEmpty() {}, settings: () => ({}), shell: () => shellStub(), openOverlay() {},
  };
  const { SessionStatus, diffChip, gitStep, branchChip } = modFunction(values, text);
  const button = (action: Record<string, unknown>) =>
    SessionStatus.prototype.actionButton.call({}, {}, { id: "local/s-1" }, { type: "shell", inputs: [], icon: null, statusbar_label: true, ...action }) as Element;
  return { ran, button, diffChip, gitStep, branchChip };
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

test("the branch item shows the due step as an icon and a count, and its tooltip names the step", async () => {
  const { gitStep } = await statusBar();
  const step = (git: unknown) => {
    const found = gitStep(git);
    return found && [found.icon.split("/").pop(), found.count, found.tip];
  };
  expect(step({ next: "commit", dirty: 3 })).toEqual(["git-commit.svg", 3, "3 uncommitted files"]);
  expect(step({ next: "commit", dirty: 1 })).toEqual(["git-commit.svg", 1, "1 uncommitted file"]);
  expect(step({ next: "push", ahead: 1 })).toEqual(["arrow-up.svg", 1, "1 commit to push"]);
  expect(step({ next: "push", ahead: 0, ahead_base: 4 })).toEqual(["arrow-up.svg", 4, "4 commits to push"]);
  expect(step({ next: "push", ahead: 0, ahead_base: 0 })).toEqual(["arrow-up.svg", null, "Commits to push"]);
  // What a push sends, not what the upstream lacks: main merged in after a push is on origin already.
  expect(step({ next: "push", ahead: 2948, unpushed: 1 })).toEqual(["arrow-up.svg", 1, "1 commit to push"]);
  expect(step({ next: "push", ahead: 2948, unpushed: 0 })).toEqual(["arrow-up.svg", null, "Commits to push"]);
  expect(step({ next: "push", ahead: null, ahead_base: 2, unpushed: 2 })).toEqual(["arrow-up-new.svg", 2, "2 commits, not on origin yet"]);
  expect(step({ next: "catch_up", behind_base: 12, base: "main" })).toEqual(["arrow-down.svg", 12, "12 behind main"]);
  expect(step({ next: "catch_up", behind: 1, behind_base: 5, base: "trunk" })).toEqual(["arrow-down.svg", 1, "1 behind origin"]);
  expect(step({ next: "catch_up", behind: 0, behind_base: 5, base: "trunk" })).toEqual(["arrow-down.svg", 5, "5 behind trunk"]);
  expect(step({ next: "catch_up", behind: 0, behind_base: 0, base: "main" })).toEqual(["arrow-down.svg", null, "Behind main"]);
  expect(step({ next: "up_to_date" })).toBeNull();
  expect(step({ dirty: 4, ahead: 2 })).toBeNull();
  expect(step({ next: "later" })).toBeNull();
  expect(step(null)).toBeNull();
});

test("the branch item keeps a long branch to a capped width and carries the whole name as its tooltip", async () => {
  const { branchChip } = await statusBar();
  const name = "hay-kot/" + "a-very-long-branch-name-".repeat(6);
  const chip = branchChip({ accent: "orange" }, { id: "local/s-1", branch: name, git: { next: "push", ahead: 2 } }) as Element;
  expect(chip.calls.tooltip[0]).toContain(name);
  const [, label, step] = chip.nodes as Element[];
  expect(label.calls.min_w).toEqual([0]);
  expect(label.calls.max_w).toEqual([180]);
  expect(label.calls.truncate).toBeDefined();
  expect(label.nodes).toEqual([name]);
  expect(step.nodes[1]).toBe("2");
  expect(step.calls.tooltip).toEqual(["2 commits to push"]);
  expect(step.calls.flex_none).toBeDefined();
  const quiet = branchChip({}, { id: "local/s-1", branch: "main", git: { next: "up_to_date" } }) as Element;
  expect(quiet.nodes).toHaveLength(2);
  expect(quiet.calls.tooltip[0]).toBe("main: Up to date. Open to switch branch.");
});
