import { test, expect } from "bun:test";
import { shellStub } from "./shell-stub";
import { readFile } from "node:fs/promises";
import { locked, modFunction } from "./mod-function";
import { rowsModule } from "./mod-rows";

const source = (await readFile(new URL("../defaults/mods/sidebar/agents.js", import.meta.url), "utf8"))
  .replace(/^import .*;\n/gm, "").replace(/^export /gm, "");

// Lightweight element descriptions: execute conditional builders and retain text,
// without running input callbacks or pretending to exercise native GPUI layout.
function element() {
  const node = { id: "", children: [] as any[] };
  const el: any = new Proxy(node, { get: (_, method) => {
    if (method === "node") return node;
    return (...args: any[]) => {
      if (method === "id") node.id = args[0];
      if (method === "on_click") (node as any).click = args[0];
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

const colors = new Proxy({}, { get: (_, key) => String(key) });

function load(globals: Record<string, unknown> = {}) {
  const writes: unknown[] = [];
  const data = new Map<string, string>([["idle.open", "true"]]);
  const bindings: Record<string, unknown> = {
    div: element, svg: element, image: element, h_flex: element,
    allAgents: () => [], terminals: () => [], panes: () => [], focused: () => null, spaces: () => [],
    openOverlay() {}, run: (...args: unknown[]) => writes.push(args), shared: () => null, setAgentOrder() {}, setSectionEmpty() {},
    window: () => null, layoutOptions: () => ({}), shell: () => shellStub(), tint: () => "#000000",
    scopeOf: () => [],
    ...rowsModule(element), quietSelection: (el: any) => el.bg("selected"),
    CHEVRON: 12, ROW_BUTTON: 22, ROW_ICON: 14,
    localStorage: { getItem: (k: string) => data.get(k) ?? null, setItem: (k: string, v: string) => data.set(k, v), removeItem: (k: string) => data.delete(k) },
    ...globals,
  };
  if (globals.agents) { bindings.allAgents = globals.agents; delete bindings.agents; }
  const exported = modFunction(bindings, `${source}; return { AgentList, clean, labelsFor };`);
  return { ...exported, writes };
}

function labelOf(tab: Record<string, unknown>, lead: Record<string, unknown>) {
  const address = (lead.address ?? lead.terminal ?? "t1") as string;
  const pane = { tab: "tab", terminal: address, ...lead };
  const { labelsFor } = load({ panes: () => [pane], spaces: () => [{ tabs: [{ id: "tab", ...tab }] }] });
  return labelsFor([{ address: "a1", tab: "tab", space_name: "Project", title: "" }]).get("a1").label;
}

test("an unnamed tab's row reads its terminal's title, not the tab number", () => {
  const claude = { program: { name: "claude", key: "claude" }, title: "Ktrlr session names" };
  expect(labelOf({ name: "3", named: false }, claude)).toBe("Ktrlr session names");
  expect(labelOf({ name: "claude", named: true }, claude)).toBe("Ktrlr session names");
  expect(labelOf({ name: "fix login", named: true }, claude)).toBe("fix login");
  expect(labelOf({ name: "3", named: false }, { ...claude, title: "claude" })).toBe("3");
});

test("an empty OSC title published as the terminal address keeps the tab name", () => {
  for (const address of ["t2", "remote/t2"]) {
    for (const identity of [{ terminal: address }, { address }]) {
      const lead = { ...identity, program: { name: "Claude Code", key: "claude" }, title: address };
      expect(labelOf({ name: "2", named: false }, lead)).toBe("2");
      expect(labelOf({ name: "Claude Code", named: true }, lead)).toBe("Claude Code");
      expect(labelOf({ name: "fix login", named: true }, lead)).toBe("fix login");
      expect(labelOf({ name: "2", named: false }, { ...lead, title: "renamed-task" })).toBe("renamed-task");
    }
  }
});

test("a title that is a folder never replaces the tab's name", () => {
  const claude = { program: { name: "claude", key: "claude" }, title: "Ktrlr session names" };
  expect(labelOf({ name: "3", named: false }, { ...claude, title: "~/src/api" })).toBe("3");
  expect(labelOf({ name: "3", named: false }, { ...claude, title: "/tmp" })).toBe("3");
  expect(labelOf({ name: "3", named: false }, { ...claude, title: "\u2733 ~/src/api" })).toBe("3");
  expect(labelOf({ name: "3", named: false }, { ...claude, title: "C:\\src\\api" })).toBe("3");
  expect(labelOf({ name: "3", named: false }, { ...claude, title: "\u2733 Ktrlr session names" })).toBe("Ktrlr session names");
});

test("tab labels prefer the first agent, then focused terminal, then first terminal", () => {
  const pane = (tab: string, terminal: string, agent = false, focused = false) => ({ tab, terminal, program: { agent, name: terminal }, title: `title ${terminal}`, focused });
  const all = [
    { tab: "agent", focused: true }, // A mod pane has no terminal.
    pane("agent", "shell", false, true), pane("agent", "first-agent", true), pane("agent", "second-agent", true, true),
    pane("focused", "first-shell"), pane("focused", "focused-shell", false, true),
    pane("first", "first"), pane("first", "second"),
  ];
  const tabs = ["agent", "focused", "first"].map(id => ({ id, name: "1", named: false }));
  const { labelsFor } = load({ panes: () => all, spaces: () => [{ tabs }] });
  const labels = labelsFor(tabs.map(tab => ({ address: tab.id, tab: tab.id, space_name: "Project", title: "" })));
  expect(["agent", "focused", "first"].map(tab => labels.get(tab).label)).toEqual(["title first-agent", "title focused-shell", "title first"]);
});

test("a title that opens with a bracket keeps it; each agent's own prefix still goes", () => {
  const { clean } = load();
  expect(labelOf({ name: "3", named: false }, { program: { name: "claude", key: "claude" }, title: "[ktrlr] config" })).toBe("[ktrlr] config");
  const titles: [string, string][] = [
    ["[ktrlr] config", "[ktrlr] config"],
    ["⠋ [ktrlr] config | ktrlr", "[ktrlr] config | ktrlr"],
    ["[ ! ] Action Required | [ktrlr] config | ktrlr", "Action Required | [ktrlr] config | ktrlr"],
    ["[ . ] Action Required | [ktrlr] config | ktrlr", "Action Required | [ktrlr] config | ktrlr"],
    ["● [ ! ] Action Required | ktrlr", "Action Required | ktrlr"],
    ["✦  [ktrlr] config (ktrlr)", "[ktrlr] config (ktrlr)"],
    ["◇  Ready (ktrlr)", "Ready (ktrlr)"],
    ["OC | [ktrlr] config", "OC | [ktrlr] config"],
    ["π - [ktrlr] config - ktrlr", "π - [ktrlr] config - ktrlr"],
    ["⠋ - Thinking - [ktrlr] config - grok", "Thinking - [ktrlr] config - grok"],
  ];
  for (const [raw, shown] of titles) expect(clean(raw)).toBe(shown);
});

test("a title's leading emoji stays, a status glyph before it goes", () => {
  const row = (t: string) => labelOf({ name: "3", named: false }, { program: { name: "claude", key: "claude" }, title: t });
  for (const e of ["🔴", "🟦", "✅", "❌", "⭐", "🚀", "🧠", "⚪", "🇰🇷", "👍🏽", "👨\u200d💻", "❤️", "⚙️", "#️⃣", "✋🏽"]) expect(row(`${e} login`)).toBe(`${e} login`);
  expect(row("\u2733 🟢 login")).toBe("🟢 login");
  expect(row("[ ! ] 🔴 login")).toBe("🔴 login");
  expect(row("\u25cf [ ! ] 🔴 login")).toBe("🔴 login");
  expect(row("\u2733 login")).toBe("login");
  expect(row("\u280b - Thinking")).toBe("Thinking");
  expect(row("✋  Action Required (proj)")).toBe("Action Required (proj)");
  expect(row("⏳  ❤️ deploy")).toBe("❤️ deploy");
  expect(row("🔴 ~/proj")).toBe("3");
  expect(row("🔴")).toBe("🔴");
  expect(row("🔴 claude")).toBe("🔴 claude");
});

function render(globals: Record<string, unknown>, sort: string, rail = false, options: { filter?: string } = {}) {
  const { AgentList, writes } = load({ shared: () => sort, ...globals });
  const list = new AgentList({ timer: { every() {} } }, false, options.filter ?? null);
  return { list, writes, tree: () => list.rows(colors, rail).map((row: any) => row.node) };
}
function walk(nodes: any[], visit: (node: any) => void) {
  const go = (node: any) => { if (node && typeof node === "object") { visit(node); node.children.forEach(go); } };
  nodes.forEach(go);
}

for (const sort of ["priority", "grouped"]) test(`${sort} render reads panes once and refreshes labels on the next render`, () => {
  const list = Array.from({ length: 64 }, (_, i) => ({
    address: `t${i}`, pane: `p${i}`, tab: `tab${i}`, space: "s1", space_name: "Project",
    program: { name: "Claude", key: "claude", agent: true }, title: "Fallback", status: "idle", seq: i,
  }));
  const snapshot = list.map(a => ({ tab: a.tab, terminal: a.address, program: a.program, title: `Task ${i(a)}` }));
  function i(a: { address: string }) { return a.address.slice(1); }
  let reads = 0;
  const orders: string[][] = [];
  const r = render({
    agents: () => list, terminals: () => list.map(a => ({ ...a, state: "live" })),
    panes: () => { reads++; return structuredClone(snapshot); },
    spaces: () => [{ tabs: list.map(a => ({ id: a.tab, name: "Claude", named: true })) }],
    layout: () => ({ id: "sidebar", size: { px: 268 } }), setAgentOrder: (order: string[]) => orders.push(order),
  }, sort);
  const text = () => r.tree().map(textOf).join(" ");
  const first = text();
  expect(reads).toBe(1);
  expect(first).toContain("Task 0");
  expect(first).toContain("Task 63");
  expect(orders[0]).toHaveLength(list.length);
  snapshot[63].title = "Updated task";
  const second = text();
  expect(reads).toBe(2);
  expect(second).toContain("Updated task");
  expect(second).not.toContain("Task 63");
  expect(orders[1]).toEqual(orders[0]);
});

for (const sort of ["priority", "grouped"]) for (const named of [false, true]) test(`${sort}: agents sharing a ${named ? "named" : "numbered"} tab keep their own titles`, () => {
  const program = { name: "Claude", key: "claude", agent: true };
  let list = ["Alpha task", "Beta task", "Solo task"].map((title, i) => ({
    address: `t${i}`, pane: `p${i}`, tab: i < 2 ? "shared" : "solo", space: "s1", space_name: "Project",
    program, title, status: "idle", seq: i,
  }));
  const r = render({
    agents: () => list, terminals: () => list.map(a => ({ ...a, state: "live" })),
    panes: () => list.map(a => ({ ...a, terminal: a.address })),
    spaces: () => [{ tabs: [{ id: "shared", name: named ? "Named tab" : "1", named }, { id: "solo", name: "Solo tab", named: true }] }],
    layout: () => ({ id: "sidebar", size: { px: 268 } }),
  }, sort);
  const rows = () => {
    const result = new Map<string, string>();
    walk(r.tree(), node => { if (node.id.startsWith("agent-t")) result.set(node.id, textOf(node)); });
    return result;
  };
  const shown = rows();
  expect(shown.get("agent-t0")).toContain("Alpha task");
  expect(shown.get("agent-t1")).toContain("Beta task");
  expect(shown.get("agent-t1")).not.toContain("Alpha task");
  expect(shown.get("agent-t0")).not.toContain("Named tab");
  expect(shown.get("agent-t2")).toContain("Solo tab");
  expect(shown.get("agent-t2")).not.toContain("Solo task");
  list = list.filter(a => a.address !== "t1");
  expect(rows().get("agent-t0")).toContain(named ? "Named tab" : "Alpha task");
});

test("the rows a small section keeps end at the third one: a group's label is none, a folded group's stands in for its rows", () => {
  const program = { name: "Claude", key: "claude", agent: true };
  const agent = (i: number, status: string) => ({ address: `t${i}`, pane: `p${i}`, tab: `tab${i}`, space: "s1", space_name: "Project", program, title: `Task ${i}`, status, seq: i });
  const few = (statuses: string[], folded: string[] = []) => {
    const list = statuses.map((status, i) => agent(i, status));
    const r = render({ agents: () => list, terminals: () => list.map(a => ({ ...a, state: "live", labels: {} })), panes: () => list.map(a => ({ ...a, terminal: a.address })) }, "priority");
    for (const id of folded) r.list.folded.add(id);
    const rows = r.tree();
    return rows.slice(0, r.list.few).map((n: any) => n.id);
  };
  expect(few(["blocked", "done"])).toEqual(["agent-section-status-blocked", "agent-t0", "agent-section-status-done", "agent-t1"]);
  expect(few(["blocked", "done", "working", "working"])).toEqual(["agent-section-status-blocked", "agent-t0", "agent-section-status-working", "agent-t3", "agent-t2"]);
  expect(few(["blocked", "done", "working", "done"], ["status-blocked"])).toEqual(["agent-section-status-blocked", "agent-section-status-working", "agent-t2", "agent-section-status-done", "agent-t3"]);
});

// A kept sub-agent: started by t1 (`hc run`), then given a pane (`terminal.keep`).
function keptRender(sort: string, { rail = false, kept = [{ address: "t3", parent: "t1" }], paneless = [] as { address: string; parent: string }[], pinned = [] as string[], statuses = {} as Record<string, string>, others = [] as string[] } = {}) {
  const program = { name: "Claude", key: "claude", agent: true };
  const status = (address: string) => statuses[address] ?? "working";
  const row = (address: string, seq: number) => ({ address, pane: `p-${address}`, tab: "tab1", space: "s1", space_name: "Project", program, title: `Task ${address}`, status: status(address), seq, pinned: pinned.includes(address) });
  const list = [row("t1", 1), ...kept.map((k, i) => row(k.address, i + 2)), ...others.map((a, i) => row(a, i + 10))];
  const live = (address: string, parent: string | null) => ({ address, parent, state: "live", status: status(address), program, labels: {} });
  const orders: string[][] = [];
  const r = render({
    agents: () => list,
    terminals: () => [live("t1", null), ...others.map(a => live(a, null)), ...paneless.map(k => live(k.address, k.parent)), ...kept.map(k => live(k.address, k.parent))],
    panes: () => list.map(a => ({ tab: a.tab, terminal: a.address, program, title: a.title })),
    spaces: () => [{ tabs: [{ id: "tab1", name: "Project", named: true }] }],
    setAgentOrder: (order: string[]) => orders.push(order),
    layoutOptions: () => ({ helpers: "shown" }),
  }, sort, rail);
  const ids: string[] = [];
  const clicks = new Map<string, () => void>();
  const texts = new Map<string, string>();
  walk(r.tree(), node => { if (node.id) { ids.push(node.id); texts.set(node.id, textOf(node)); if (node.click) clicks.set(node.id, node.click); } });
  const helper = (parent: string, address: string) => `helper-${parent}-${address}`;
  return { ids, clicks, writes: r.writes, texts, helper, order: orders[orders.length - 1] };
}

for (const sort of ["priority", "grouped"]) test(`${sort}: a kept sub-agent shows once, under its parent, and its row focuses its pane`, () => {
  const { ids, clicks, writes, texts, order, helper } = keptRender(sort);
  expect(texts.get("agent-t1")).toContain("Project");
  expect(texts.get(helper("t1", "t3"))).toContain("Claude");
  expect(texts.get(helper("t1", "t3"))).not.toContain("Project");
  expect(ids).toContain("agent-t1");
  expect(ids).toContain(helper("t1", "t3"));
  expect(ids).not.toContain("agent-t3");
  expect(order).toEqual(["t1"]);
  clicks.get(helper("t1", "t3"))!();
  expect(writes).toContainEqual(["nav.go", { terminal: "t3" }]);
});

for (const sort of ["priority", "grouped"]) test(`${sort}: a kept sub-agent under a pane-less one shows once in the tree`, () => {
  const { ids, helper } = keptRender(sort, { paneless: [{ address: "t3", parent: "t1" }], kept: [{ address: "t4", parent: "t3" }] });
  expect(ids).toContain(helper("t1", "t3"));
  expect(ids).toContain(helper("t1", "t4"));
  expect(ids).not.toContain("agent-t4");
});

for (const sort of ["priority", "grouped"]) test(`${sort}: a kept sub-agent keeps its own row where no tree shows it`, () => {
  expect(keptRender(sort, { rail: true }).ids).toContain("agent-t3"); // the rail draws no trees
});

test("a kept sub-agent's done doesn't pull its working parent above other working agents", () => {
  const { order, ids, helper } = keptRender("priority", { statuses: { t3: "done" }, others: ["t5"] });
  expect(order).toEqual(["t5", "t1"]);
  expect(ids).toContain(helper("t1", "t3"));
});

for (const rail of [false, true]) test(`the focused agent's row is marked as selected ${rail ? "in the rail" : "in the wide list"}`, () => {
  const program = { name: "Claude", key: "claude", agent: true };
  const list = ["t1", "t2"].map((address, i) => ({
    address, pane: `p-${address}`, tab: address, space: "s1", space_name: "Project",
    program, title: address, status: "idle", seq: i, focused: address === "t2",
  }));
  const r = render({
    agents: () => list, terminals: () => list.map(a => ({ ...a, state: "live", labels: {} })),
    panes: () => list.map(a => ({ ...a, terminal: a.address })), focused: () => ({ agent: "t2" }),
    spaces: () => [{ tabs: list.map(a => ({ id: a.tab, name: a.address, named: true })) }],
  }, "grouped", rail);
  const fills = new Map<string, unknown>();
  walk(r.tree(), node => { if (node.id.startsWith("agent-t")) fills.set(node.id, node.bg); });
  expect([...fills]).toEqual([["agent-t1", undefined], ["agent-t2", "selected"]]);
});

const drawing = { PathBuilder: { fill: element }, Background: { linear_gradient: () => null } };

// The whole sidebar mod with its own files, on stand-ins for the modules the app provides.
async function sidebarSection(host: Record<string, unknown>) {
  const dir = new URL("../defaults/mods/sidebar/", import.meta.url).pathname;
  const files = [...new Bun.Glob("*.js").scanSync(dir)];
  const names = new Map<string, Set<string>>();
  for (const file of files) {
    for (const [, list, from] of (await Bun.file(dir + file).text()).matchAll(/^import \{([^}]*)\} from "([^".][^"]*)";/gm)) {
      const known = names.get(from) ?? new Set<string>();
      for (const name of list.split(",")) known.add(name.trim().split(" as ")[0]);
      names.set(from, known);
    }
  }
  (globalThis as any).__sidebarHost = new Proxy(host, { get: (target, key) => key in target ? target[key as string] : () => null });
  const built = await Bun.build({
    entrypoints: [dir + "main.js"], target: "bun", define: { localStorage: "globalThis.__sidebarHost.localStorage", "window.paint_path": "globalThis.__sidebarHost.svg" },
    plugins: [{
      name: "app-modules",
      setup(build) {
        build.onResolve({ filter: /^(gpui-|ktrlr)/ }, ({ path }) => ({ path, namespace: "app" }));
        build.onLoad({ filter: /.*/, namespace: "app" }, ({ path }) => ({
          loader: "js", contents: [...names.get(path)!].map(name => `export const ${name} = globalThis.__sidebarHost[${JSON.stringify(name)}];`).join("\n"),
        }));
      },
    }],
  });
  const { default: Section } = await import(URL.createObjectURL(built.outputs[0]));
  const section = new Section();
  section.init({}, { timer: { every() {} } });
  return section;
}

for (const part of ["agents", "terminals"]) test(`the ${part} section reads each list from the app once per render`, async () => {
  const program = { name: "Claude", key: "claude", agent: true };
  const reads: Record<string, number> = {};
  const list = (name: string, rows: unknown[]) => () => { reads[name] = (reads[name] ?? 0) + 1; return locked(structuredClone(rows)); };
  const section = await sidebarSection({
    View: class {}, Rename: class { init() {} editing() { return false; } }, SIDEBAR: { id: "sidebar" }, DEFAULT_SIDEBAR_WIDTH: 268,
    div: element, svg: element, image: element, h_flex: element, v_flex: element, ...drawing,
    props: () => ({ part }), shell: () => shellStub(), theme: () => colors, expanded: () => true, checking: () => true,
    layoutOptions: () => ({}), tint: () => "#000000", localStorage: { getItem: () => null, setItem() {} },
    agents: list("agents", [{ address: "t1", tab: "c1", space: "s1", space_name: "Project", program, title: "Task", status: "working", seq: 1 }]),
    terminals: list("terminals", [{ address: "t1", state: "live", status: "working", program }]),
    panes: list("panes", [{ pane: "p1", tab: "c1", terminal: "t1", program, title: "Task", display: "build" }]),
    spaces: list("spaces", [{ id: "s1", tabs: [{ id: "c1", name: "1" }] }]),
  });
  for (const name of Object.keys(reads)) delete reads[name];
  const tree = section.render().node;
  expect(textOf(tree)).toContain(part === "agents" ? "Project" : "build");
  expect(reads).toEqual(part === "agents" ? { agents: 1, terminals: 1, panes: 1, spaces: 1 } : { panes: 1, spaces: 1 });
});
