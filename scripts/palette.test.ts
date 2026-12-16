import { expect, test } from "bun:test";
import { readFile } from "node:fs/promises";
import { shellStub } from "./shell-stub";
import { loadUi } from "./ktrlr-ui";

// Exercise the shipped palette's handler with the pixel deltas from GPUI.
class Element {
  nodes: Element[] = [];
  calls: Record<string, any[]> = {};
  constructor() {
    const proxy: Element = new Proxy(this, {
      get: (target, key: string) => key in target ? (target as any)[key] : (...args: any[]) => {
        if (key === "child") target.nodes.push(args[0]);
        else if (key === "children") target.nodes.push(...args[0]);
        else if (key === "when") { if (args[0]) args[1](proxy); }
        else target.calls[key] = args;
        return proxy;
      },
    });
    return proxy;
  }
}
const source = await readFile(new URL("../defaults/frame/palette/main.js", import.meta.url), "utf8");
const element = () => new Element();
let platform = "linux";
const icons: string[] = [];
let dark = true;
const home = "/home/app";
let disk: Record<string, string> = {};
let testSpaces: any[] = [];
let testPanes: any[] = [];
let testMachines: any[] = [];
let testWorkspaces: any[] = [];
let chatsOn = true;
let liveRows: any[] = [];
const ran: unknown[][] = [];
const stored: Record<string, string> = {};
(globalThis as any).localStorage ??= { getItem: (k: string) => stored[k] ?? null, setItem: (k: string, v: string) => { stored[k] = v; } };
const shipped = [["graphite", false], ["ink", false], ["moss", false], ["paper", true], ["atom-one-dark", false], ["mine-light", true], ["win98", true]];
const values = {
  shell: () => shellStub(),
  inkOn: () => "#ffffff", View: class {}, div: element, svg: (path: string) => { icons.push(path); return element(); }, v_flex: element, h_flex: element, Input: { new: element }, theme: () => ({}), keys: () => [], win: () => ({ platform }),
  commands: () => [
    { name: "app.theme", args: [{ name: "name", required: true }], about: "Use a theme." },
    { name: "mod.open", args: [{ name: "name", required: true }], about: "Open a mod." },
    { name: "mod.clone", args: [{ name: "name", required: true }], about: "Copy a mod." },
    { name: "tab.rename", args: [{ name: "id", required: false }, { name: "name", required: true }], about: "Rename a tab." },
    { name: "layout.resize", args: [{ name: "id", required: true }, { name: "px", required: false }], about: "Resize." },
    { name: "tab.new", args: [{ name: "name", required: false }], about: "New tab." },
  ], layouts: () => ["main", "win98"], shared: () => "main", modEnabled: () => true,
  pages: () => [], pageKinds: () => [],
  image: element, props: () => ({ overlay: "o1" }), setShared() {}, closeOverlay() {}, openOverlay() {}, run: (...args: unknown[]) => { ran.push(args); },
  spaces: () => testSpaces, panes: () => testPanes, agents: () => [], machines: () => testMachines, workspaces: () => testWorkspaces, featureEnabled: () => chatsOn, viewKinds: () => [{ kind: "tasks", title: "Tasks", icon: "tasks", svg: "mods/page-bar/tasks.svg" }],
  themes: () => shipped.map(([name, light]) => ({ name, light })), settings: () => ({ dark }),
  appHome: () => home,
  daemonCall: async () => ({ ok: true, result: { sessions: [] } }),
  paletteEntries: () => liveRows,
  readdir: async (path: string) => {
    if (path !== `${home}/mods`) throw new Error("no such folder");
    return [...new Set(Object.keys(disk).map((k) => k.split("/")[4]))];
  },
  exists: (path: string) => {
    if (path === `${home}/mods/blocked/main.js`) throw new Error("permission denied");
    return Promise.resolve(path in disk);
  },
  readFile: async (path: string) => {
    if (!(path in disk)) throw new Error("no such file");
    return disk[path];
  },
};
const body = source
  .replace(/^import .*;\n/gm, "")
  .replace("export default class Palette", "class Palette")
  .replace("export async function modPalettes", "async function modPalettes")
  .replace("export async function paletteMods", "async function paletteMods");
const { formatShortcut } = await loadUi();
Object.assign(values, { formatShortcut });
const { Palette, modPalettes, paletteMods, keyOf, keyIndex, entries } = new Function(...Object.keys(values), `${body}\nreturn { Palette, modPalettes, paletteMods, keyOf, keyIndex, entries };`)(...Object.values(values));
function find(root: Element, id: string): Element | undefined {
  if (root?.calls?.id?.[0] === id) return root;
  for (const child of root?.nodes ?? []) {
    const found = find(child, id);
    if (found) return found;
  }
}

test("shortcut labels follow the key grammar on both platforms", () => {
  for (const [keys, linux, mac] of [
    ["ctrl-shift-t", "Ctrl ⇧ T", "⌃⇧T"],
    ["sHiFt-cTrL->", "Ctrl ⇧ >", "⌃⇧>"],
    ["ctrl->", "Ctrl >", "⌃>"],
    ["ctrl-a->ä", "Ctrl A", "⌃A"],
    ["ctrl--", "Ctrl -", "⌃-"],
    ["-", "-", "-"],
    ["f2", "F2", "F2"],
    ["ctrl-shift", "Ctrl ⇧", "⌃⇧"],
    ["shift-ctrl", "Ctrl ⇧", "⌃⇧"],
    ["cmd-alt-shift-ctrl-fn", "Ctrl Alt Super Fn ⇧", "⌃⌥⌘Fn⇧"],
    ["secondary-T f2 ctrl--", "Ctrl ⇧ T, F2, Ctrl -", "⇧⌘T, F2, ⌃-"],
    ["ctrl-a", "Ctrl A", "⌃A"],
    ["ctrl a", "Ctrl, A", "⌃, A"],
    ["shift-a", "⇧ A", "⇧A"],
    ["shift a", "⇧, A", "⇧, A"],
    ["shift-pageup win-]", "⇧ Page Up, Super ]", "⇧Page Up, ⌘]"],
    ["   ", "", ""],
  ]) {
    expect(formatShortcut(keys, false)).toBe(linux);
    expect(formatShortcut(keys, true)).toBe(mac);
  }
});

test("palette follows small pixel movements and converted wheel deltas", () => {
  for (const delta of [-1, -3.9, -4, -48]) {
    const view = new Palette();
    view.query = "command"; view.at = 0; view.scroll = 0; view.input = {}; view.handle = {};
    view.rows = () => Array.from({ length: 50 }, (_, i) => ({ e: { name: "test", title: `Command ${i}`, args: {} } }));
    const list = find(view.render(), "palette-rows");
    expect(list).toBeDefined();
    list!.calls.on_scroll_wheel[0]({ delta: { y: delta } }, { notify() {} });
    expect(view.scroll).toBe(-delta);
  }
});

test("palette input shows the search icon on every platform, as Hive's does", () => {
  for (const [os, icon] of [["macos", "icons/ui/search.svg"], ["windows", "icons/ui/search.svg"], ["linux", "icons/ui/search.svg"]]) {
    platform = os; icons.length = 0;
    const view = new Palette();
    view.query = ""; view.at = 0; view.scroll = 0; view.input = {}; view.handle = {};
    view.rows = () => [];
    view.render();
    expect(icons).toEqual([icon]);
  }
});

test("palette scrolls past group titles with small movements", () => {
  for (const delta of [-3, -16, -25]) {
    const view = new Palette();
    view.query = ""; view.at = 0; view.scroll = 0; view.input = {}; view.handle = {};
    view.rows = () => Array.from({ length: 30 }, (_, i) => ({ head: `Group ${Math.floor(i / 6)}`, e: { name: "test", title: `Command ${i}`, args: {} } }));
    for (let step = 0; step < 400 && (step === 0 || view.scroll < view.maxScroll); step++) {
      const list = find(view.render(), "palette-rows");
      const before = view.scroll;
      list!.calls.on_scroll_wheel[0]({ delta: { y: delta } }, { notify() {} });
      view.render();
      expect(view.scroll).toBe(Math.min(before - delta, view.maxScroll));
    }
    expect(view.scroll).toBe(view.maxScroll);
  }
});

test("palette offers only the themes that can show in the current appearance", () => {
  const offered = () => {
    const view = new Palette();
    view.query = ""; view.recent = [];
    return view.rows().map((r: any) => r.e).filter((e: any) => e.name === "app.theme").map((e: any) => e.args.name);
  };
  dark = true;
  expect(offered()).toEqual(["graphite", "ink", "moss", "atom-one-dark"]);
  dark = false;
  // win98 is the Ktrlr 98 layout's own theme, so it isn't offered here.
  expect(offered()).toEqual(["paper", "mine-light"]);
});

// Entries from the mods' mod.json files, as the palette lists them.
async function listed(spec: Record<string, unknown>, query = "") {
  disk = {};
  for (const [name, manifest] of Object.entries(spec)) {
    disk[`${home}/mods/${name}/mod.json`] = typeof manifest === "string" ? manifest : JSON.stringify(manifest);
    disk[`${home}/mods/${name}/main.js`] = "";
  }
  const view = new Palette();
  view.query = query; view.recent = [];
  const before = new Set(view.rows().map((r: any) => r.e.id));
  view.mods = await paletteMods(home);
  return view.rows().map((r: any) => r.e).filter((e: any) => !before.has(e.id));
}
const tui = { title: "TUI sessions", command: "mod.open", args: { name: "tui-sessions" }, words: "tui agents" };

test("rows a running mod adds list beside its mod.json's and follow the same rules", async () => {
  liveRows = [
    { title: "Restart web", command: "docker.restart", mod: "docker", words: "container" },
    { title: "Not its own command", command: "other.run", mod: "docker" },
    { title: "Same as the manifest's", command: "mod.open", args: { name: "tui-sessions" }, mod: "docker" },
    { title: "Show containers", command: "mod.open", args: { name: "docker" }, mod: "docker" },
  ];
  try {
    const rows = await listed({ docker: { place: "none" }, "tui-sessions": { place: "none", palette: [tui] } });
    expect(rows.map((e: any) => [e.title, e.name])).toEqual([["TUI sessions", "mod.open"], ["Restart web", "docker.restart"], ["Show containers", "mod.open"]]);
    expect(rows[1].words).toContain("container docker");
  } finally {
    liveRows = [];
  }
});

test("a mod's palette entry is listed under Mod and found by its words", async () => {
  const spec = { "tui-sessions": { place: "none", palette: [tui] } };
  const [e, ...rest] = await listed(spec);
  expect(rest).toEqual([]);
  expect(e).toMatchObject({ name: "mod.open", args: { name: "tui-sessions" }, group: "Mod", title: "TUI sessions" });
  expect(e.words).toContain("tui agents");
  expect((await listed(spec, "agents")).map((x: any) => x.title)).toEqual(["TUI sessions"]);
});

test("a mod's palette entry defaults args and words, and may pick a group", async () => {
  const found = await listed({
    a: { palette: [{ title: "New tab here", command: "tab.new", args: { name: "work" }, group: "Tab" }] },
    b: { palette: [{ title: "Other", command: "b.toggle" }] },
    c: { palette: [{ title: "Scaled", command: "layout.resize", args: { id: "sidebar" } }] },
  });
  expect(found.find((e: any) => e.title === "New tab here")).toMatchObject({ args: { name: "work" }, group: "Tab" });
  expect(found.find((e: any) => e.title === "Other")).toMatchObject({ name: "b.toggle", group: "Mod" });
  expect(found.find((e: any) => e.title === "Scaled")).toMatchObject({ args: { id: "sidebar" } });
});

test("entries that can't run are skipped", async () => {
  const found = await listed({
    ok: { palette: [{ title: "Fine", command: "mod.open", args: { name: "ok" } }] },
    bad: {
      palette: [
        { command: "tab.new" },
        { title: "  ", command: "tab.new" },
        { title: "No command" },
        { title: "Unknown command", command: "nothing.here" },
        { title: "Unknown arg", command: "tab.new", args: { nope: 1 } },
        { title: "Missing arg", command: "mod.open" },
        { title: "Missing id", command: "layout.resize" },
        { title: "Args not an object", command: "tab.new", args: ["x"] },
        { title: "Missing mod folder", command: "mod.open", args: { name: "gone" } },
        { title: "Null required arg", command: "layout.resize", args: { id: null } },
        { title: "Blank required arg", command: "layout.resize", args: { id: "  " } },
        { title: "Non-string target", command: "layout.resize", args: { id: 42 } },
        { title: "An empty mod command", command: "bad." },
        { title: "Another mod's action", command: "ok.toggle", mod: "ok" },
        { title: "Mod command with args", command: "bad.toggle", args: { a: 1 } },
        { title: "Mod not installed", command: "gone.toggle" },
        "not an entry",
        null,
      ],
    },
    broken: "{ not json",
    plain: { place: "right" },
  });
  expect(found.map((e: any) => e.title)).toEqual(["Fine"]);
});

test("a rename entry may leave the name for the window to ask", async () => {
  const found = await listed({ a: { palette: [{ title: "Rename this tab", command: "tab.rename", args: { id: "t1" } }] } });
  expect(found.map((e: any) => e.title)).toEqual(["Rename this tab"]);
});

test("a mod's entry that repeats a listed one isn't listed twice", async () => {
  const found = await listed({ a: { palette: [
    { title: "Mine", command: "tab.new" },
    { title: "Next to Mine", command: "tab.new" },
    { title: "Go", command: "mod.open", args: { name: "picker" } },
  ] } });
  expect(found).toEqual([]);
});

test("palette loader skips hidden folders and survives a folder it can't read", async () => {
  disk = {
    [`${home}/mods/.git/mod.json`]: JSON.stringify({ palette: [{ title: "Hidden", command: "tab.new" }] }),
    [`${home}/mods/a/mod.json`]: JSON.stringify({ palette: [{ title: "Shown", command: "tab.new" }] }),
  };
  const linkOnly = { palette: [
    { ...tui, args: { name: "a" } },
    { ...tui, args: { name: "blocked" } },
    { title: "Still listed", command: "tab.new" },
  ] };
  disk[`${home}/mods/b/mod.json`] = JSON.stringify(linkOnly);
  disk[`${home}/mods/blocked/main.js`] = "";
  expect((await modPalettes(home)).map((e: any) => e.title)).toEqual(["Shown", "Still listed"]);
  expect(await modPalettes("/elsewhere")).toEqual([]);
});

test("the palette deduplicates equivalent arguments and shows the binding for the whole action", async () => {
  const [first, ...rest] = await listed({
    a: { palette: [
      { title: "Show left", command: "layout.resize", args: { id: "left", px: 250 }, group: "Recent" },
      { title: "Same action", command: "layout.resize", args: { px: 250, id: "left" } },
    ] },
  });
  expect(rest).toEqual([]);
  expect(first).toMatchObject({ title: "Show left", group: "Mod" });
  expect(keyOf(first, keyIndex([
    { section: "global", keys: "f6", action: "layout.resize:left" },
    { section: "global", keys: "f7", action: '{"args":{"px":250,"id":"left"},"command":"layout.resize"}' },
  ]))).toBe("f7");
});

function palette(scope = "all") {
  const view = new Palette();
  view.query = ""; view.at = 0; view.scroll = 0; view.mods = []; view.recent = []; view.scope = scope; view.handle = {};
  view.input = { value: () => view.query, set_value(v: string) { view.query = v; }, focus() {} };
  return view;
}
const tab = (id: string, name: string, extra: any = {}) => ({ id, name, named: true, active: false, status: null, ...extra });
const titles = (view: any) => view.rows().map((r: any) => r.e.title);

test("go to lists sessions' tabs, the ones that need you first, then new work", () => {
  testSpaces = [
    { id: "quiet", name: "quiet", title: "Quiet one", tabs: [tab("q1", "notes")] },
    { id: "busy", name: "busy", title: "Busy one", status: "blocked", active: true, tabs: [tab("b1", "build", { status: "blocked" })] },
  ];
  testMachines = [{ name: null, layout: "ready" }, { name: "cloud", layout: "ready" }, { name: "off", layout: "unavailable" }];
  const view = palette("goto");
  expect(titles(view)).toEqual(["build", "notes", "New session…", "New terminal", "New Tasks tab", "New terminal on cloud"]);
  expect(view.rows().map((r: any) => r.e.group).slice(0, 2)).toEqual(["Busy one", "Quiet one"]);
  ran.length = 0;
  view.go(view.rows()[5].e);
  view.go(view.rows()[0].e);
  expect(ran).toEqual([["space.new", { machine: "cloud" }], ["nav.go", { tab: "b1" }]]);
});

test("go to lists the daemon's sessions and chats with no tab open here, and goes there with nav.go", () => {
  testSpaces = [
    { id: "s1", name: "web", title: "web", session: true, kind: "code", tabs: [tab("t1", "web")] },
    { id: "c1", name: "plan", title: "Release planning", session: true, kind: "chat", tabs: [tab("ct1", "chat")] },
  ];
  testPanes = [];
  testMachines = [];
  const view = palette("goto");
  view.unopened = [
    { id: "local/s1", name: "web", kind: "code", state: "active" },
    { id: "local/s2", name: "billing", kind: "code", state: "stopped", repo: "acme/billing" },
    { id: "box/c2", name: "dns", kind: "chat", state: "active", machine: "box" },
    { id: "local/s3", name: "gone", kind: "code", state: "creating" },
  ];
  const rows = view.rows();
  const heads = rows.map((r: any) => r.head);
  expect(rows.slice(0, 4).map((r: any) => [r.head, r.e.title])).toEqual([["s1", "web"], ["chats", "Release planning"], ["chats", "dns"], ["other sessions", "billing"]]);
  expect(heads.filter((h: string, i: number) => h !== heads[i - 1]).slice(0, 3)).toEqual(["s1", "chats", "other sessions"]);
  expect(textIn(view.heading({}, rows[3]))).toEqual(["Other sessions"]);
  ran.length = 0;
  view.go(rows[3].e);
  view.go(rows[2].e);
  expect(ran).toEqual([["nav.go", { session: "s2" }], ["nav.go", { session: "box/c2" }]]);
});

test("go to offers a new chat in every workspace, naming the machine when it is not this computer", () => {
  testSpaces = [];
  testMachines = [{ name: null, layout: "ready" }];
  testWorkspaces = [
    { id: "box/workspace/gtm", machine: "box", name: "gtm" },
    { id: "local/workspace/homelab", machine: "local", name: "homelab" },
  ];
  const view = palette("goto");
  expect(titles(view)).toEqual(["New session…", "New terminal", "New chat in homelab", "New chat in gtm on box"]);
  ran.length = 0;
  view.go(view.rows()[3].e);
  view.go(view.rows()[2].e);
  expect(ran).toEqual([["chat.new", { workspace: "box/workspace/gtm" }], ["chat.new", { workspace: "local/workspace/homelab" }]]);
  chatsOn = false;
  expect(titles(palette("goto")).some((t: string) => t.startsWith("New chat"))).toBe(false);
  chatsOn = true;
  testWorkspaces = [];
});

test("go to never labels a session by its space id, but finds it by one", () => {
  testSpaces = [{ id: "hive-y940sb", name: "hive-y940sb", title: "Fix the login race", tabs: [tab("t1", "1", { named: false })] }];
  testPanes = [{ tab: "t1", title: "Claude Code", program: { name: "Claude", agent: true } }];
  const view = palette("goto");
  const first = view.rows()[0].e;
  expect([first.group, first.title]).toEqual(["Fix the login race", "Claude"]);
  view.query = "y940";
  expect(titles(view)[0]).toBe("Claude");
  testPanes = [];
});

test("a prefix typed first picks the scope and Tab cycles the scopes that have entries", () => {
  testSpaces = [];
  const view = palette();
  view.typed("@build");
  expect([view.scope, view.query]).toEqual(["goto", "build"]);
  view.typed(">");
  expect([view.scope, view.query]).toEqual(["actions", ""]);
  expect(view.scopes().map((c: any) => c.id)).toEqual(["all", "goto", "actions", "keys"]);
  view.cycle(1);
  expect(view.scope).toBe("keys");
  view.cycle(1);
  expect(view.scope).toBe("all");
  view.mods = [{ title: "Mine", command: "mine.go", mod: "mine" }];
  expect(view.scopes().map((c: any) => c.id)).toContain("mods");
});

test("ctrl+d in go to closes the selected tab", () => {
  testSpaces = [{ id: "s", name: "s", title: "S", tabs: [tab("t1", "build")] }];
  const view = palette("goto");
  ran.length = 0;
  view.render().calls.on_key_down[0]({ key: "d", modifiers: { control: true } }, { notify() {}, stop_propagation() {} });
  expect(ran).toEqual([["tab.close", { id: "t1" }]]);
});

const textIn = (node: any): string[] => typeof node === "string" ? [node] : (node?.nodes ?? []).flatMap(textIn);

test("every group heading is one quiet style: no tile, sentence case, chats in a group of their own", () => {
  testSpaces = [
    { id: "s1", name: "web-pricing", title: "web-pricing", repo: "acme/web", branch: "main", active: true, session: true, kind: "code", tabs: [tab("t1", "web")] },
    { id: "c1", name: "plan", title: "Release planning", session: true, kind: "chat", tabs: [tab("ct1", "chat")] },
    { id: "terminals", name: "~", title: "~", plain: true, session: false, tabs: [tab("p1", "zsh")] },
  ];
  testPanes = [];
  const view = palette("all");
  const rows = view.rows();
  const heads = rows.filter((r: any, i: number) => i === 0 || r.head !== rows[i - 1].head);
  expect(heads.slice(0, 3).map((r: any) => r.head)).toEqual(["s1", "chats", "Tab"]);
  const goto = palette("goto").rows().find((r: any) => r.head === "terminals");
  expect(rows.find((r: any) => r.head === "chats").e).toMatchObject({ title: "Release planning", name: "nav.go", args: { session: "c1" } });
  expect(rows.find((r: any) => r.head === "chats").session).toBeFalsy();
  icons.length = 0;
  const words = (r: any) => textIn(view.heading({}, r));
  expect(words(heads[0])).toEqual(["web-pricing", "acme/web · main"]);
  expect(words(heads[1])).toEqual(["Chats"]);
  expect(words(goto)).toEqual(["Terminals"]);
  expect(words(heads[2])).toEqual(["Tab"]);
  expect(icons).toEqual([]);
});

test("rows with the same name get a dim second label from the pane's detail", () => {
  testSpaces = [{ id: "s1", name: "web", title: "web", active: true, session: true, kind: "code", tabs: [tab("t1", "web"), tab("t2", "web"), tab("t3", "api")] }];
  testPanes = [
    { tab: "t1", terminal: "a", title: "zsh", detail: "~/work" },
    { tab: "t2", terminal: "b", title: "zsh", detail: "box" },
    { tab: "t3", terminal: "c", title: "zsh", detail: null, label: "api" },
  ];
  const view = palette("goto");
  const rows = view.rows().filter((r: any) => r.e.place);
  expect(rows.map((r: any) => r.e.place.detail)).toEqual(["~/work", "box", undefined]);
  expect(textIn(view.render())).toContain("~/work");
  testPanes = [
    { tab: "t1", terminal: "a", detail: null, label: "shell" },
    { tab: "t2", terminal: "b", detail: null, label: "codex" },
    { tab: "t3", terminal: "c", detail: null, label: "web" },
  ];
  expect(view.rows().filter((r: any) => r.e.place).map((r: any) => r.e.place.detail)).toEqual(["shell", "codex", undefined]);
  testPanes = [
    { tab: "t1", terminal: "a", detail: null, label: "shell" },
    { tab: "t2", terminal: "b", detail: null, label: "shell" },
  ];
  expect(view.rows().filter((r: any) => r.e.place).map((r: any) => r.e.place.detail).slice(0, 2)).toEqual(["shell", "shell"]);
  testPanes = [];
});

test("the mode row and the search line are as tall as a bar", () => {
  testSpaces = [];
  const root = palette("all").render();
  const [modes, search] = root.nodes;
  expect(modes.calls.h).toEqual([shellStub().bar]);
  expect(search.calls.h).toEqual([shellStub().bar]);
});

test("the focused agent's actions show under Agent, naming it; faded and checked ones are left out", () => {
  const act = (id: string, label: string, command: string, extra: Record<string, unknown> = {}) =>
    ({ id, label, icon: "x", group: "agent", command, args: { session: "s-1", agent: "pi", pane: "p1" }, checked: false, disabled: null, ...extra });
  testPanes = [{ pane: "p1", tab: "tab1", terminal: "t1", agent: "pi", focused: true, agent_actions: [
    act("switch", "Switch agent...", "session.switch"),
    act("interrupt", "Interrupt", "agent.interrupt", { disabled: "The agent isn't working" }),
    act("notify-default", "Notify by default", "agent.notify", { checked: true }),
  ] }];
  try {
    const rows = entries().filter((e: any) => e.group === "Agent");
    expect(rows.map((e: any) => [e.title, e.name, e.args])).toEqual([["Switch agent (pi)", "session.switch", { session: "s-1", agent: "pi", pane: "p1" }]]);
  } finally {
    testPanes = [];
  }
});
