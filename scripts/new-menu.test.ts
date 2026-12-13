import { test, expect } from "bun:test";
import { shellStub } from "./shell-stub";
import { readFile } from "node:fs/promises";
import { loadUi } from "./ktrlr-ui";

// Lightweight element descriptions: execute conditional builders and retain text,
// without running input callbacks or pretending to exercise native GPUI layout.
function element() {
  const node = { id: "", children: [] as any[] };
  const el: any = new Proxy(node, { get: (_, method) => {
    if (method === "node") return node;
    return (...args: any[]) => {
      if (method === "id") node.id = args[0];
      if (method === "on_click") (node as any).click = args[0];
      if (method === "on_key_down") (node as any).key = args[0];
      if (method === "bg") (node as any).bg = args[0];
      if (method === "child") node.children.push(args[0]?.node ?? args[0]);
      if (method === "children") node.children.push(...args[0].map((child: any) => child?.node ?? child));
      if (method === "when" && args[0]) args[1](el);
      return el;
    };
  } });
  return el;
}
function textOf(node: any): string {
  return typeof node === "string" ? node : (node?.children ?? []).map(textOf).join(" ");
}

test("a failed agent check keeps cached launchable agents and shows an error instead of missing agents", async () => {
  const menuSource = (await readFile(new URL("../defaults/mods/new-menu/main.js", import.meta.url), "utf8"))
    .replace(/^import .*;\n/gm, "").replace("export default class NewMenu", "class NewMenu");
  const cached = [
    { key: "claude", name: "Claude Code", run: ["claude"], installed: true },
    { key: "codex", name: "Codex", run: ["codex"], installed: false },
  ];
  for (const agents of [[], cached]) {
    const writes: unknown[] = [];
    const globals = {
      formatShortcut: (await loadUi()).formatShortcut, View: class {}, shell: () => shellStub(), modEnabled: () => true, spaces: () => [], viewKinds: () => [], commands: () => [], shared: () => ({ "": agents }), setShared: (...args: unknown[]) => writes.push(args),
      knownAgents: async () => { throw Error("shell failed"); },
      theme: () => ({}), props: () => ({}), keys: () => [], window: () => ({ platform: "macos" }), panes: () => [],
      daemonCall: async () => ({ ok: true, result: { listable: ["claude"] } }), openOverlay: () => "o2",
      div: element, svg: element, image: element, h_flex: element, v_flex: element,
    };
    const NewMenu = new Function(...Object.keys(globals), `${menuSource}; return NewMenu;`)(...Object.values(globals));
    const menu = new NewMenu();
    let task: Promise<void>;
    menu.init({}, { focus_handle: () => ({ focus() {} }), spawn: (run: (cx: unknown) => Promise<void>) => { task = run({ notify() {} }); } });
    await task!;
    const text = textOf(menu.render().node);
    expect(text).toContain("Could not check installed agents");
    expect(text).not.toContain("not installed");
    expect(text).not.toContain("Codex");
    if (agents.length) expect(text).toContain("Claude Code");
    expect(writes).toEqual([]);
  }
});

test("the agent menu lists only installed agents", async () => {
  const menuSource = (await readFile(new URL("../defaults/mods/new-menu/main.js", import.meta.url), "utf8"))
    .replace(/^import .*;\n/gm, "").replace("export default class NewMenu", "class NewMenu");
  const checked = [
    { key: "claude", name: "Claude Code", run: ["claude"], installed: true },
    { key: "cursor", name: "Cursor", run: ["agent"], installed: false },
    { key: "opencode", name: "OpenCode", run: ["opencode"], installed: false },
  ];
  const globals = { formatShortcut: (await loadUi()).formatShortcut,
    View: class {}, shell: () => shellStub(), modEnabled: () => true, spaces: () => [], viewKinds: () => [], commands: () => [], shared: () => ({}), setShared: () => {},
    knownAgents: async () => checked,
    theme: () => ({}), props: () => ({}), keys: () => [], window: () => ({ platform: "macos" }), panes: () => [],
      daemonCall: async () => ({ ok: true, result: { listable: ["claude"] } }), openOverlay: () => "o2",
    div: element, svg: element, image: element, h_flex: element, v_flex: element,
  };
  const NewMenu = new Function(...Object.keys(globals), `${menuSource}; return NewMenu;`)(...Object.values(globals));
  const menu = new NewMenu();
  let task: Promise<void>;
  menu.init({}, { focus_handle: () => ({ focus() {} }), spawn: (run: (cx: unknown) => Promise<void>) => { task = run({ notify() {} }); } });
  await task!;
  const text = textOf(menu.render().node);
  expect(text).toContain("Claude Code");
  expect(text).not.toContain("Cursor");
  expect(text).not.toContain("OpenCode");
  expect(text).not.toContain("not installed");
});

const AGENTS = [{ key: "claude", name: "Claude", installed: true, run: ["claude"], icon: "c.svg" }];

async function newMenu(menuProps: Record<string, unknown>, plain = false, own: Record<string, unknown> | null = null, more: { space?: Record<string, unknown>, agents?: unknown[], history?: unknown | ((method: string, input: any) => unknown) } = {}) {
  const menuSource = (await readFile(new URL("../defaults/mods/new-menu/main.js", import.meta.url), "utf8"))
    .replace(/^import .*;\n/gm, "").replace("export default class NewMenu", "class NewMenu");
  const runs: unknown[][] = [];
  const closed: unknown[] = [];
  const asked: unknown[] = [];
  const opened: unknown[] = [];
  const calls: unknown[] = [];
  const space = { id: "s1", active: true, plain, session: !plain, tabs: [{ id: "tab1" }], new: own, ...more.space };
  const globals = { formatShortcut: (await loadUi()).formatShortcut,
    View: class {}, shell: () => shellStub(), modEnabled: () => true, spaces: () => [space], shared: () => ({}), setShared: () => {},
    // The app's gate: Tasks opens only in a session.
    viewKinds: (id?: string) => { asked.push(id); return id === "s1" && space.session ? [{ kind: "tasks", title: "Tasks", icon: "tasks", where: ["sessions"] }] : []; },
    commands: () => [{ name: "tab.new", args: [], about: "" }, { name: "launcher.open", args: [{ name: "id", required: true }], about: "" }, { name: "launcher.lazygit", title: "Lazygit", args: [], about: "" }],
    knownAgents: async () => more.agents ?? AGENTS,
    run: (...args: unknown[]) => runs.push(args), closeOverlay: (...args: unknown[]) => closed.push(args),
    openOverlay: (spec: unknown) => { opened.push(spec); return "o2"; },
    daemonCall: async (method: string, input: unknown) => { calls.push([method, input]); return (typeof more.history === "function" ? more.history(method, input) : more.history) ?? { ok: true, result: { listable: ["claude"] } }; },
    theme: () => ({ selected: "selected", hover: "hover" }), props: () => ({ overlay: "o1", ...menuProps }), keys: () => [], window: () => ({ platform: "macos" }), panes: () => [{ pane: "p1", tab: "tab1" }],
    div: element, svg: element, image: element, h_flex: element, v_flex: element,
  };
  const NewMenu = new Function(...Object.keys(globals), `${menuSource}; return NewMenu;`)(...Object.values(globals));
  const menu = new NewMenu();
  let task: Promise<void>;
  menu.init({}, { focus_handle: () => ({ focus() {} }), spawn: (run: (cx: unknown) => Promise<void>) => { task = run({ notify() {} }); } });
  await task!;
  const find = (node: any, id: string): any => node?.id === id ? node : (node?.children ?? []).map((c: any) => find(c, id)).find(Boolean);
  const cx = { notify() {} };
  const self = {
    tree: menu.render(cx).node, runs, closed, asked, opened, calls,
    find: (id: string) => find(self.tree, id),
    key: (key: string) => { find(self.tree, "new-menu").key({ key, modifiers: {} }); self.tree = menu.render(cx).node; },
    highlighted: () => { const out: string[] = []; const walk = (n: any) => { if (n?.bg === "selected") out.push(n.id); (n?.children ?? []).forEach(walk); }; walk(self.tree); return out; },
  };
  return self;
}

test("the new menu lists the views a session can open and opens one in the shown space", async () => {
  const menu = await newMenu({});
  const text = textOf(menu.tree);
  expect(text).toContain("Views");
  expect(text).toContain("Tasks");
  expect(menu.asked).toEqual(["s1"]);
  menu.find("view-tasks").click();
  expect(menu.closed).toEqual([["o1"]]);
  expect(menu.runs).toEqual([["tab.new", { view: "tasks", space: "s1" }]]);
});

test("in a session the split chooser offers Terminal, agents and views, and never launchers or raw commands", async () => {
  const split = { pane: "p1", direction: "down" };
  const menu = await newMenu({ split });
  const text = textOf(menu.tree);
  expect(text).not.toContain("launcher.open");
  expect(text).not.toContain("Lazygit");
  expect(text).not.toContain("Launchers");
  menu.find("terminal").click();
  menu.find("claude").click();
  menu.find("view-tasks").click();
  menu.key("enter");
  expect(menu.runs).toEqual([
    ["pane.split", { ...split }],
    ["pane.split", { ...split, argv: ["claude"] }],
    ["pane.split", { ...split, view: "tasks" }],
    ["pane.split", { ...split }],
  ]);
});

test("one row is highlighted: the keyboard cursor, which starts on Terminal and Enter picks", async () => {
  const split = { pane: "p1", direction: "right" };
  const menu = await newMenu({ split });
  expect(menu.highlighted()).toEqual(["terminal"]);
  menu.key("down");
  menu.key("down");
  expect(menu.highlighted()).toEqual(["view-tasks"]);
  menu.key("up");
  expect(menu.highlighted()).toEqual(["claude"]);
  menu.key("enter");
  expect(menu.runs).toEqual([["pane.split", { ...split, argv: ["claude"] }]]);
});

test("a session row's + opens tabs in that session", async () => {
  const menu = await newMenu({ space: "s1" });
  menu.find("terminal").click();
  expect(menu.runs).toEqual([["tab.new", { space: "s1" }]]);
});

test("a + on a session with no terminals yet opens in that session, not the shown space", async () => {
  const menu = await newMenu({ space: "s9" });
  menu.find("terminal").click();
  menu.find("claude").click();
  expect(menu.asked).toEqual(["s9"]);
  expect(menu.runs).toEqual([["tab.new", { space: "s9" }], ["tab.new", { space: "s9", argv: ["claude"] }]]);
});

test("in the plain terminals space the new-tab menu offers only a terminal", async () => {
  const menu = await newMenu({}, true);
  const text = textOf(menu.tree);
  expect(menu.find("terminal")).toBeTruthy();
  expect(menu.find("view-tasks")).toBeFalsy();
  expect(menu.find("claude")).toBeFalsy();
  expect(text).not.toContain("Start an agent");
  expect(text).not.toContain("Lazygit");
});

test("in a workflow's space the new-tab menu leads with a new workflow, then a terminal", async () => {
  const menu = await newMenu({ space: "s1" }, true, { kind: "workflow", title: "Workflow", icon: "flow", command: "workflow.new" });
  expect(menu.highlighted()).toEqual(["new-workflow"]);
  menu.key("enter");
  menu.find("terminal").click();
  expect(menu.runs).toEqual([["workflow.new", {}], ["tab.new", { space: "s1" }]]);
});

test("a split never offers the space's own kind: a workflow is a tab, not a pane", async () => {
  const menu = await newMenu({ split: { pane: "p1", direction: "right" } }, true, { kind: "workflow", title: "Workflow", icon: "flow", command: "workflow.new" });
  expect(menu.find("new-workflow")).toBeFalsy();
  expect(menu.highlighted()).toEqual(["terminal"]);
});

test("the + menu takes no fixed height in either tab bar, so the popup fits its rows", async () => {
  for (const mod of ["session-tabs", "sheet-tabs"]) {
    const opened: any[] = [];
    const source = (await readFile(new URL(`../defaults/mods/${mod}/new.js`, import.meta.url), "utf8")).replace(/^import .*;\n/gm, "").replace(/export /g, "");
    const { newMenu } = new Function("run", "openOverlay", `${source}\nreturn { newMenu };`)(() => {}, (spec: unknown) => opened.push(spec));
    newMenu({ id: "s1" });
    expect(opened).toEqual([{ mod: "new-menu", kind: "popup", width: 250, props: { space: "s1" } }]);
  }
});

// The op a menu pick runs, as a session's `refuses` names it: session.open by its terminal.
function opOf([name, args]: unknown[]): string {
  return name === "session.open" ? `session.open:${(args as { terminal: string }).terminal}` : String(name);
}

test("a session row's and a chat row's + offer only what the session runs: Terminal, each installed agent and views", async () => {
  const agents = [
    { key: "claude", name: "Claude", installed: true, run: ["claude"], icon: "c.svg" },
    { key: "codex", name: "Codex", installed: true, run: ["codex"], icon: "x.svg" },
  ];
  for (const [kind, refuses] of [["code", []], ["chat", ["session.open:agent"]]] as const) {
    const menu = await newMenu({ session: true, space: "s1" }, false, null, { space: { kind, refuses }, agents });
    const text = textOf(menu.tree);
    expect(text).not.toContain("Session agent");
    expect(menu.find("session-agent")).toBeFalsy();
    expect(text).toContain("Start an agent");
    for (const id of ["terminal", "claude", "codex", "view-tasks"]) menu.find(id).click();
    expect(menu.runs).toEqual([
      ["session.open", { id: "s1", terminal: "shell" }],
      ["tab.new", { space: "s1", argv: ["claude"] }],
      ["tab.new", { space: "s1", argv: ["codex"] }],
      ["session.tasks", { id: "s1" }],
    ]);
    expect(menu.runs.map(opOf).filter(op => (refuses as readonly string[]).includes(op)), `${kind}: no row runs an op the session refuses`).toEqual([]);
  }
});

test("number keys pick the installed agents in order, with no row before them", async () => {
  const agents = [
    { key: "claude", name: "Claude", installed: true, run: ["claude"], icon: "c.svg" },
    { key: "cursor", name: "Cursor", installed: false, run: ["agent"], icon: "a.svg" },
    { key: "codex", name: "Codex", installed: true, run: ["codex"], icon: "x.svg" },
  ];
  const menu = await newMenu({ session: true, space: "s1" }, false, null, { space: { kind: "chat", refuses: ["session.open:agent"] }, agents });
  menu.key("2");
  menu.key("1");
  menu.key("3");
  expect(menu.runs).toEqual([["tab.new", { space: "s1", argv: ["codex"] }], ["tab.new", { space: "s1", argv: ["claude"] }]]);
  expect(menu.highlighted()).toEqual(["terminal"]);
  menu.key("enter");
  expect(menu.runs.at(-1)).toEqual(["session.open", { id: "s1", terminal: "shell" }]);
});

test("in a session each agent row has a clock that opens its past conversations", async () => {
  const agents = [...AGENTS, { key: "gemini", name: "Gemini", installed: true, run: ["gemini"], icon: "g.svg" }];
  const menu = await newMenu({}, false, null, { agents });
  expect(menu.calls).toEqual([["conversation.history", { session: "s1", limit: 0 }], ["conversation.history", { session: "s1", agent: "gemini", limit: 0 }]]);
  expect(menu.find("history-gemini")).toBeTruthy();
  menu.find("history-gemini").click({}, { stop_propagation() {} });
  expect(menu.opened).toEqual([]);
  let stopped = false;
  menu.find("history-claude").click({}, { stop_propagation() { stopped = true; } });
  expect(stopped).toBe(true);
  expect(menu.runs).toEqual([]);
  expect(menu.closed).toEqual([["o1"]]);
  expect(menu.opened).toEqual([{ mod: "history-picker", kind: "popup", width: 520, props: { session: "s1", agent: "claude", name: "Claude", machine: null, repo: null, folder: null, icon: "c.svg" } }]);
});

test("an agent the session's answer leaves out is asked by itself and its clock opens when it lists", async () => {
  const agents = [...AGENTS, { key: "gemini", name: "Gemini", installed: true, run: ["gemini"], icon: "g.svg" }, { key: "opencode", name: "OpenCode", installed: true, run: ["opencode"], icon: "o.svg" }];
  const history = (_method: string, input: any) => input.agent === "gemini" ? { ok: true, result: { listable: ["claude", "gemini"] } }
    : input.agent === "opencode" ? { ok: true, result: { listable: ["claude"], unsupported: "opencode can't list its past conversations" } } : { ok: true, result: { listable: ["claude"] } };
  const menu = await newMenu({}, false, null, { agents, history });
  expect(menu.calls.map((c: any) => c[1].agent)).toEqual([undefined, "gemini", "opencode"]);
  menu.find("history-gemini").click({}, { stop_propagation() {} });
  expect((menu.opened as any[])[0]?.props?.agent).toBe("gemini");
  menu.find("history-opencode").click({}, { stop_propagation() {} });
  expect(menu.opened).toHaveLength(1);
});

test("the right arrow on an agent row opens its history, and the plain terminals space has no clocks", async () => {
  const menu = await newMenu({});
  menu.key("down");
  menu.key("right");
  expect((menu.opened as any[])[0]?.props?.agent).toBe("claude");
  const plain = await newMenu({}, true);
  expect(plain.calls).toEqual([]);
  expect(plain.find("history-claude")).toBeFalsy();
});

test("a machine that can't answer leaves every clock faded in place", async () => {
  const menu = await newMenu({}, false, null, { history: { ok: false, error: { message: "box unreachable" } } });
  expect(menu.find("history-claude")).toBeTruthy();
  menu.find("history-claude").click({}, { stop_propagation() {} });
  expect(menu.opened).toEqual([]);
});
