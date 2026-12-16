import { expect, test } from "bun:test";
import { readdirSync, readFileSync } from "node:fs";
import { join, relative } from "node:path";
import { loadUi } from "./ktrlr-ui";

const root = new URL("..", import.meta.url).pathname;
const SHIPPED = ["defaults/mods", "defaults/frame"];
// Helpers that live in `ktrlr-ui`: a mod that ships its own copy drifts from the others.
const MOVED_FILES = ["rename.js", "reorder.js", "sidebar.js", "release-notes.js"];
const MOVED_FUNCTIONS = /^\s*(?:export\s+)?(?:function|const|let|class)\s+(formatShortcut|findNode|relativeTime)\b/m;

function files(dir: string): string[] {
  return readdirSync(dir, { withFileTypes: true }).flatMap((entry) =>
    entry.isDirectory() ? files(join(dir, entry.name)) : [join(dir, entry.name)],
  );
}

const shipped = SHIPPED.flatMap((dir) => files(join(root, dir))).filter((file) => file.endsWith(".js"));

test("no shipped mod or frame carries its own copy of a ktrlr-ui helper", () => {
  const copies = shipped.flatMap((file) => {
    const name = relative(root, file);
    const found: string[] = [];
    if (MOVED_FILES.some((moved) => file.endsWith(`/${moved}`))) found.push(`${name} is a ktrlr-ui helper file`);
    const defined = readFileSync(file, "utf8").match(MOVED_FUNCTIONS);
    if (defined) found.push(`${name} defines ${defined[1]}`);
    return found;
  });
  expect(copies, "import these from \"ktrlr-ui\" (defaults/ktrlr-ui/ktrlr-ui.js)").toEqual([]);
});

test("every name a shipped mod imports from ktrlr-ui is exported by it", async () => {
  const exported = new Set(Object.keys(await loadUi()));
  const missing = shipped.flatMap((file) =>
    [...readFileSync(file, "utf8").matchAll(/import \{([^}]*)\} from "ktrlr-ui";/g)]
      .flatMap((match) => match[1].split(",").map((name) => name.trim()).filter(Boolean))
      .filter((name) => !exported.has(name))
      .map((name) => `${relative(root, file)} imports ${name}`),
  );
  expect(missing).toEqual([]);
});

// A stand-in element: every builder call chains, and the handlers a test needs are kept.
function element(): any {
  const handlers: Record<string, Function> = {};
  const calls: [string, unknown[]][] = [];
  const el: any = new Proxy({}, {
    get(_t, name: string) {
      if (name === "handlers") return handlers;
      if (name === "calls") return calls;
      return (...args: unknown[]) => {
        calls.push([name, args]);
        if (name === "when") return args[0] ? (args[1] as Function)(el) : el;
        if (name === "on_hover") handlers.hover = args[0] as Function;
        if (name === "on_mouse_down") handlers[`down:${args[0]}`] = args[1] as Function;
        return el;
      };
    },
  });
  return el;
}

async function sideWidth(zoom = 1) {
  const store: Record<string, any> = {};
  const ui = await loadUi({
    div: element,
    shared: (key: string) => store[key],
    setShared: (key: string, value: unknown) => { store[key] = value; },
    settings: () => ({ zoom }),
    theme: () => ({ drag: "#drag" }),
  });
  const cx = { notified: 0, notify() { this.notified++; }, stop_propagation() {} };
  return { ui, store, cx };
}

const press = (el: any, x: number, click_count = 1, cx: any = { notify() {}, stop_propagation() {} }) =>
  el.handlers["down:left"]({ position: { x, y: 0 }, click_count }, cx);

test("a mod's side panel drags from its edge, keeps the width, and a double-click resets it", async () => {
  const { ui, store, cx } = await sideWidth();
  const nav = new ui.SideWidth({ key: "t.nav", width: 190, min: 140, maxShare: 0.4 });
  expect(nav.width(1000)).toBe(190);

  press(nav.edge("e"), 190);
  expect(nav.resizing).toBe(true);
  nav.move({ position: { x: 250, y: 0 }, pressed_button: "left" }, cx);
  expect(nav.width()).toBe(250);
  expect(nav.up(cx)).toBe(true);
  expect(store["t.nav"]).toEqual({ width: 250 });
  expect(nav.width()).toBe(250);

  press(nav.edge("e"), 250);
  nav.move({ position: { x: 900, y: 0 }, pressed_button: "left" }, cx);
  expect(nav.width()).toBe(400);
  nav.move({ position: { x: 0, y: 0 }, pressed_button: "left" }, cx);
  expect(nav.width()).toBe(140);
  nav.up(cx);

  press(nav.edge("e"), 140, 2);
  expect(nav.resizing).toBe(false);
  expect(nav.width()).toBe(190);
});

test("a released button ends the drag, a right panel grows leftward, and zoom scales the pointer", async () => {
  const { ui, store, cx } = await sideWidth(2);
  const right = new ui.SideWidth({ key: "t.right", side: "right", width: 300, min: 200, maxShare: 0.5 });
  right.width(1000);
  press(right.edge("e"), 700);
  right.move({ position: { x: 600, y: 0 }, pressed_button: "left" }, cx);
  expect(right.width()).toBe(350);
  right.move({ position: { x: 500, y: 0 } }, cx);
  expect(right.resizing).toBe(false);
  expect(store["t.right"]).toEqual({ width: 350 });
  expect(right.up(cx)).toBe(false);
});

test("a side panel's edge sits on its inner side and lights only while hovered or held", async () => {
  const { ui, cx } = await sideWidth();
  const nav = new ui.SideWidth({ key: "t.lit", width: 190, min: 140 });
  nav.width(1000);
  const dark = nav.edge("e");
  expect(dark.calls).toContainEqual(["left", [187]]);
  expect(dark.calls.filter(([n]: [string]) => n === "child")).toEqual([]);
  dark.handlers.hover(true, cx);
  const lit = nav.edge("e");
  expect(lit.calls.filter(([n]: [string]) => n === "child").length).toBe(1);
  expect(lit.calls).toContainEqual(["cursor_col_resize", []]);
});

test("a release note's CLI only or Backend only marker is a neutral label, not the outline a link takes", () => {
  const text = readFileSync(join(root, "defaults/ktrlr-ui/ktrlr-ui.js"), "utf8");
  const marker = text.split("\n").find((line) => line.includes("-marker`"));
  expect(marker, "the marker chip is drawn").toBeTruthy();
  expect(marker).toContain('tone: "neutral"');
  expect(marker).not.toContain("outline");
});

test("agentOf names the focused pane's agent when it is of the session, else the one that changed last", async () => {
  const panes = [{ pane: "p1", space: "s-1", agent: "claude" }, { pane: "p2", space: "s-1", agent: "pi" }, { pane: "p3", space: "s-2", agent: "codex" }];
  const spaces = [{ id: "s-1", agent: "pi" }, { id: "s-2", agent: "codex" }, { id: "s-3", agent: null }];
  const agentOf = async (focused: unknown) => (await loadUi({ focused: () => focused, panes: () => panes, spaces: () => spaces })).agentOf;
  expect((await agentOf({ space: "s-1", pane: "p1" }))("s-1")).toBe("claude");
  expect((await agentOf({ space: "s-2", pane: "p3" }))("s-1")).toBe("pi");
  expect((await agentOf(null))("s-2")).toBe("codex");
  expect((await agentOf({ space: "s-3", pane: null }))("s-3")).toBeUndefined();
  expect((await agentOf(null))("s-9")).toBeUndefined();
});
