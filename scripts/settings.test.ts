import { test, expect, beforeEach } from "bun:test";
import { readFile } from "node:fs/promises";
import { shellStub } from "./shell-stub";

// What a click in the Settings window writes to settings.json, without a window or a core.
// What the system folder picker answers: a folder, or null when the person cancels.
const picked: { folder: string | null } = { folder: null };
const source = await readFile(new URL("../defaults/frame/settings/main.js", import.meta.url), "utf8");
// settings.json as the mod sees it through readTextFile / writeTextFile.
const disk: {
  raw: string | null;
  writes: number;
  fail?: string;
  readFail?: string;
  race?: string;
  beforeWrite?: () => Promise<void>;
  toasts: any[];
} = { raw: null, writes: 0, toasts: [] };

function resetDisk(raw: string | null, { fail, readFail, race }: Pick<typeof disk, "fail" | "readFail" | "race"> = {}) {
  Object.assign(disk, { raw, writes: 0, fail, readFail, race, beforeWrite: undefined, toasts: [] });
  shown.name = "example";
}

function delayNextWrite() {
  let signalStarted!: () => void;
  let release!: () => void;
  const started = new Promise<void>((resolve) => { signalStarted = resolve; });
  const released = new Promise<void>((resolve) => { release = resolve; });
  disk.beforeWrite = () => {
    disk.beforeWrite = undefined;
    signalStarted();
    return released;
  };
  return { started, release };
}
const shown = {
  name: "example",
  options: {
    zebra: { kind: "switch", label: "Zebra", default: false },
    apple: { kind: "switch", label: "Apple", default: true },
    mode: { kind: "choice", label: "Sidebar button", default: "rail", choices: [
      { value: "rail", label: "Rail" }, { value: "hide", label: "Hide" },
    ] },
  },
};
const element: any = new Proxy({}, {
  get: () => () => element,
});
type Rendered = {
  items: (Rendered | string)[];
  id?: string;
  tip?: string;
  fill?: string;
  disabled?: boolean;
  click?: (event: unknown, cx: unknown) => void;
};

function recordElement() {
  const node: Rendered = { items: [] };
  const proxy: any = new Proxy(node, {
    get(target, method) {
      if (method in target || method === "id" || method === "click") {
        if (method === "id" && !target.id) return (id: string) => { target.id = id; return proxy; };
        return Reflect.get(target, method);
      }
      if (method === "child") return (item: Rendered | string) => { node.items.push(item); return proxy; };
      if (method === "content") return (item: Rendered) => { node.items.push(item); return proxy; };
      if (method === "children") return (items: Rendered[]) => { node.items.push(...items); return proxy; };
      if (method === "when") return (yes: boolean, build: (el: Rendered) => void) => { if (yes) build(proxy); return proxy; };
      if (method === "disabled") return (off: boolean) => { node.disabled = off; return proxy; };
      if (method === "bg") return (fill: string) => { node.fill = fill; return proxy; };
      if (method === "tooltip") return (tip: string) => { node.tip = tip; return proxy; };
      if (method === "on_click") return (action: Rendered["click"]) => { node.click = action; return proxy; };
      // A Switch reports its next value; for the tests a flip is a click.
      if (method === "on_change") return (action: (next: boolean, cx: unknown) => void) => { node.click = (_event, cx) => action(true, cx); return proxy; };
      return () => proxy;
    },
  });
  return proxy;
}

function* renderedItems(node: Rendered | string): Iterable<Rendered | string> {
  yield node;
  if (typeof node !== "string") for (const child of node.items) yield* renderedItems(child);
}

function control(tree: Rendered | string, id: string) {
  return Array.from(renderedItems(tree)).find((item): item is Rendered => typeof item !== "string" && item.id === id);
}

let record = false;
let platform = "linux";
let wslList: { code: number; stdout: string; stderr: string } | Error;
const commands: string[] = [];
const commandArgs: any[] = [];
let otherLayouts: Record<string, { title?: string }> = {};
let pageList: { layout: string }[] = [];
const makeElement = () => record ? recordElement() : element;
let unavailable: Record<string, unknown> = {};
let daemonList: any[] = [];
const daemonCalls: [string, any][] = [];
let daemonAnswers: Record<string, any> = {};
let pluginsChanged = 0;
let sharingChanged = 0;
let releaseReads = 0;
let releaseFeed: any[] = [];
const overlays: any[] = [];
let updatesState: any = { core: { version: "0.1.22" }, daemon: { state: "connected", version: "0.2.0" }, app: { version: "0.2.0", path: "/Applications/Ktrlr.app/Contents/MacOS/ktrlr" } };
const values: Record<string, any> = {
  shell: () => shellStub(),
  View: class {},
  div: makeElement,
  h_flex: makeElement,
  v_flex: makeElement,
  svg: makeElement,
  Popup: { new: (id: string, trigger: Rendered) => makeElement().id(id).child(trigger) },
  Input: { new: makeElement },
  Switch: { new: (id: string) => makeElement().id(id) },
  // The face keeps the state it shows, so a test reads what the person sees.
  SwitchFace: { new: (id: string, props: { on: boolean }) => Object.assign(makeElement().id(id), { on: props.on }) },
  Chip: { new: (id: string, props: { label: string }) => makeElement().id(id).child(props.label) },
  plugins: () => ({ changed: pluginsChanged }),
  sharing: () => ({ changed: sharingChanged }),
  SectionLabel: { new: (id: string, props: { text: string }) => makeElement().id(id).child(props.text) },
  window: () => ({ platform }),
  updates: () => updatesState,
  releaseNotes: async () => {
    releaseReads++;
    return releaseFeed;
  },
  tint: (color: string) => color,
  versionHeader: (_t: unknown, note: { version: string }, trailing?: Rendered) => {
    const header = makeElement().child(`Ktrlr ${note.version}`);
    return trailing ? header.child(trailing) : header;
  },
  releaseItems: (_t: unknown, note: { items: { markdown: string }[] }) => makeElement().children(note.items.map((it) => it.markdown)),
  devReleases: (_t: unknown, note: { version: string; dev?: unknown[] }, opts: { open?: boolean; onToggle?: (open: boolean, cx: unknown) => void }) =>
    note.dev?.length ? Object.assign(makeElement().id(`dev-${note.version}`).child(opts.open ? "dev open" : "dev folded"), { onToggle: opts.onToggle }) : null,
  hc: async () => ({ code: 0, stdout: '{"machines":[]}', stderr: "" }),
  daemonMachines: () => daemonList,
  knownAgents: async () => [
    { key: "claude", name: "Claude Code", run: ["claude"] },
    { key: "aider", name: "Aider", run: ["aider"] },
    { key: "codex", name: "Codex", run: ["codex"] },
  ],
  daemonCall: async (method: string, input: any) => {
    daemonCalls.push([method, input]);
    // An answer may be a function of the input, for a fake daemon whose writes change what the next read answers.
    const answer = daemonAnswers[method];
    return (typeof answer === "function" ? answer(input) : answer) ?? { ok: true, result: {} };
  },
  exec: async () => {
    if (wslList instanceof Error) throw wslList;
    return wslList;
  },
  layout: () => otherLayouts[shown.name] ?? shown,
  layouts: () => ["example", ...Object.keys(otherLayouts)],
  pages: () => pageList,
  pageKinds: () => pageList,
  features: () => featureList,
  run: (cmd: string, args: { name: string }) => {
    commands.push(cmd);
    commandArgs.push(args);
    if (cmd === "layout.switch") shown.name = args.name;
  },
  layoutOptions: () => ({}),
  unavailableLayoutOptions: () => unavailable,
  shared: () => shown.name,
  openOverlay: (spec: any) => { overlays.push(spec); return "o1"; },
  appHome: () => "/home",
  pickFolder: async () => picked.folder,
  notify: (n: any) => { disk.toasts.push(n); },
  readTextFile: async () => {
    if (disk.readFail) throw new Error(disk.readFail);
    return disk.raw;
  },
  writeTextFile: async (_path: string, text: string, expected: string | null) => {
    disk.writes++;
    if (disk.beforeWrite) await disk.beforeWrite();
    if (disk.fail) throw new Error(disk.fail);
    if (disk.race !== undefined) {
      disk.raw = disk.race;
      disk.race = undefined;
    }
    if (expected !== disk.raw) throw new Error("changed since read");
    disk.raw = text;
  },
};
const names = [...source.matchAll(/^import \{([^}]*)\}/gm)].flatMap(m => m[1].split(",").map(n => n.trim()));
const args = names.map(name => values[name] ?? (() => undefined));
const Settings = new Function(...names, source.replace(/^import .*;\n/gm, "").replace("export default class Settings", "return class Settings"))(...args);

function settled(invoke: (cx: unknown) => void) {
  return new Promise<void>((done) => {
    invoke({ spawn: (task: (cx: unknown) => Promise<void>) => task({ notify: done }) });
  });
}

async function change(raw: string | null, edit: (q: Record<string, any>) => void, fail?: string, readFail?: string) {
  resetDisk(raw, { fail, readFail });
  const view = new Settings();
  await settled((cx) => view.change(edit, cx));
  return { view, toasts: disk.toasts };
}

let featureList: any[] = [];

test("Always show Needs you is in settings.json only while it is on", async () => {
  resetDisk('{"zoom":1}');
  const view = new Settings();
  const set = async (patch: Record<string, unknown>) => {
    await settled((cx) => view.setNotifications(patch, cx));
    return JSON.parse(disk.raw!).notifications;
  };
  const other = await set({ badge: false });
  expect(other.badge).toBe(false);
  expect(other).not.toHaveProperty("always_show_needs_you");
  expect((await set({ always_show_needs_you: true })).always_show_needs_you).toBe(true);
  expect((await set({ dock_bounce: false })).always_show_needs_you, "another change keeps it on").toBe(true);
  expect(await set({ always_show_needs_you: false })).not.toHaveProperty("always_show_needs_you");
  expect(disk.toasts).toEqual([]);
});

test("the nav groups its pages under headings, and a group with no shown page goes", () => {
  record = true;
  featureList = [{ id: "drive", enabled: false, adds: { settings: ["drive"] } }];
  try {
    const view = new Settings();
    const tree = view.navList({}, false);
    const groups = [...renderedItems(tree)].filter((item): item is Rendered => typeof item !== "string" && typeof item.id === "string" && item.id.startsWith("st-g-"));
    const pagesOf = (g: Rendered) => [...renderedItems(g)].filter((item): item is Rendered => typeof item !== "string" && typeof item.id === "string" && item.id.startsWith("st-s-")).map((r) => r.id);
    expect(groups.map((g) => g.id)).toEqual(["st-g-app", "st-g-machines", "st-g-core", "st-g-system", "st-g-plugins"]);
    expect(groups.map(pagesOf)).toEqual([["st-s-setup", "st-s-look", "st-s-alerts"], ["st-s-machines", "st-s-config", "st-s-sharing"], ["st-s-features", "st-s-agents"], ["st-s-updates"], ["st-s-plugins"]]);
    expect([...renderedItems(control(tree, "st-gh-core")!)]).toContain("Core features");
    expect(texts(control(tree, "st-s-config")!)).toContain("Paths");
    expect(texts(control(tree, "st-s-plugins")!)).toContain("Plugins");
    featureList = [];
    const all = view.navList({}, false);
    expect(pagesOf(control(all, "st-g-core")!)).toEqual(["st-s-features", "st-s-agents", "st-s-drive"]);
  } finally {
    record = false;
    featureList = [];
  }
});

test("Up and Down walk every page across the groups and stop at the ends", () => {
  const view = new Settings();
  view.handle = { is_focused: () => true, focus: () => {} };
  view.setup = {};
  view.config = {};
  view.configMachine = "local";
  view.agentViews = {};
  view.agentsMachine = "local";
  view.sharingState = {};
  view.sharingMachine = "local";
  const cx = { notify: () => {}, stop_propagation: () => {}, spawn: () => {} };
  const walk = (by: number, times: number) => { for (let i = 0; i < times; i++) view.step(by, cx); return view.section; };
  view.section = "look";
  expect(walk(1, 1)).toBe("alerts");
  expect(walk(1, 1)).toBe("machines");
  expect(walk(1, 1)).toBe("config");
  expect(walk(1, 1)).toBe("sharing");
  expect(walk(1, 1)).toBe("features");
  expect(walk(1, 1)).toBe("agents");
  expect(walk(1, 10)).toBe("plugins");
  expect(walk(-1, 2)).toBe("drive");
  expect(walk(-1, 10)).toBe("setup");
});

test("Settings opened on Config reads the paths at once", async () => {
  daemonCalls.length = 0;
  daemonAnswers["daemon.paths"] = { ok: true, result: { machine: "local", version: "0.2.0", groups: [] } };
  try {
    const view = new Settings();
    Object.assign(view, { section: "config", config: {}, configMachine: "local" });
    await settled((sx: any) => view.readShownSection({ notify: () => {}, spawn: sx.spawn }));
    expect(daemonCalls).toContainEqual(["daemon.paths", { machine: "local" }]);
    expect(view.config.local?.loading).toBe(false);
  } finally {
    delete daemonAnswers["daemon.paths"];
  }
});

test("Config lists the daemon's paths for the picked machine, marks a missing one and reveals only this computer's", async () => {
  record = true;
  platform = "macos";
  daemonList = [{ name: "box", link: "connected" }];
  daemonCalls.length = 0;
  const answer = (machine: string) => ({ ok: true, result: { machine, version: "0.2.0", groups: [
    { id: "binaries", title: "Binaries", rows: [{ label: "ktrl", path: `/${machine}/bin/ktrl`, kind: "binary", exists: true, version: "0.2.0" }] },
    { id: "config", title: "Config", rows: [
      { label: "settings.json", path: `/${machine}/cfg/settings.json`, kind: "file", exists: true, size: 2048 },
      { label: "daemon.json", path: `/${machine}/cfg/daemon.json`, kind: "file", exists: false },
    ] },
  ] } });
  const runs: [string, any][] = [];
  const realRun = values.run;
  try {
    const view = new Settings();
    view.setup = {};
    view.config = {};
    view.configMachine = "local";
    const cx = { notify: () => {}, stop_propagation: () => {}, write_to_clipboard: (text: string) => runs.push(["clipboard", text]) };
    daemonAnswers["daemon.paths"] = answer("local");
    await settled((sx: any) => view.loadConfig("local", { ...cx, spawn: sx.spawn }));
    expect(daemonCalls.at(-1)).toEqual(["daemon.paths", { machine: "local" }]);
    let tree = view.configSection({ danger: "red", dim: "dim" }, cx);
    const text = [...renderedItems(tree)].filter((i) => typeof i === "string");
    expect(text).toContain("Ktrlr app");
    expect(text).toContain("/local/cfg/settings.json");
    expect(text).toContain("2.0 KB");
    expect(text).toContain("Missing");
    expect(control(tree, "st-cfg-config-1-reveal")?.click).toBeUndefined();
    control(tree, "st-cfg-config-0-copy")!.click!({}, cx);
    expect(runs).toEqual([["clipboard", "/local/cfg/settings.json"]]);

    daemonAnswers["daemon.paths"] = answer("box");
    view.configMachine = "box";
    await settled((sx: any) => view.loadConfig("box", { ...cx, spawn: sx.spawn }));
    expect(daemonCalls.at(-1)).toEqual(["daemon.paths", { machine: "box" }]);
    tree = view.configSection({ danger: "red", dim: "dim" }, cx);
    const boxText = [...renderedItems(tree)].filter((i) => typeof i === "string");
    expect(boxText).toContain("/box/cfg/settings.json");
    expect(boxText).not.toContain("Ktrlr app");
    expect(control(tree, "st-cfg-config-0-reveal")?.click).toBeUndefined();
  } finally {
    record = false;
    platform = "linux";
    daemonList = [];
    delete daemonAnswers["daemon.paths"];
    values.run = realRun;
  }
});

test("Agents picks the view new agents open in per agent on the picked machine, and an agent without one says why", async () => {
  record = true;
  featureList = [{ id: "conversation", enabled: true }];
  daemonList = [{ name: "box", link: "connected" }];
  daemonCalls.length = 0;
  disk.toasts = [];
  daemonAnswers["agent.detect"] = (input: any) => ({ ok: true, result: { machine: input.machine, agents: [
    { command: "claude", found: "/bin/claude", view: { current: input.machine === "box" ? "conversation" : "terminal" } },
    { command: "aider", found: "/bin/aider", view: { current: "terminal", unavailable: "aider has no conversation view. Ktrlr has one for claude." } },
    { command: "codex", found: null, view: { current: "terminal" } },
  ] } });
  daemonAnswers["agent.view"] = (input: any) => ({ ok: true, result: { machine: input.machine, agent: input.agent, view: input.view } });
  try {
    const view = new Settings();
    Object.assign(view, { section: "agents", setup: {}, agentViews: {}, agentsMachine: "local" });
    const cx = { notify: () => {}, stop_propagation: () => {} };
    await settled((sx: any) => view.readShownSection({ ...cx, spawn: sx.spawn }));
    expect(daemonCalls).toContainEqual(["agent.detect", { machine: "local", commands: ["claude", "aider", "codex"] }]);
    let tree = view.agentsSection({ danger: "red", dim: "dim" }, cx);
    const text = [...renderedItems(tree)].filter((i) => typeof i === "string");
    expect(text).toContain("Open new Claude Code agents in");
    expect(text).toContain("The view new sessions and new tabs of this agent open in. Agents already started keep their view.");
    expect(text.some((s) => String(s).startsWith("Codex"))).toBe(false);
    expect(text).toContain("Terminal");
    expect(text).toContain("Conversation");
    expect(control(tree, "st-agent-view-local-claude-terminal")!.click).toBeUndefined();
    expect(control(tree, "st-agent-view-local-claude-conversation")!.click).toBeDefined();
    expect(control(tree, "st-agent-view-local-aider-conversation")!.click, "an agent without an adapter cannot be switched").toBeUndefined();
    expect(control(tree, "st-agent-view-local-aider-slot")!.tip).toBe("aider has no conversation view. Ktrlr has one for claude.");
    expect(text).toContain("aider has no conversation view. Ktrlr has one for claude.");

    await settled((sx: any) => control(tree, "st-agent-view-local-claude-conversation")!.click!({}, { ...cx, spawn: sx.spawn }));
    expect(daemonCalls.at(-1)).toEqual(["agent.view", { machine: "local", agent: "claude", view: "conversation" }]);
    tree = view.agentsSection({ danger: "red", dim: "dim" }, cx);
    expect(control(tree, "st-agent-view-local-claude-conversation")!.click, "the chosen segment is not a button").toBeUndefined();
    expect(control(tree, "st-agent-view-local-claude-terminal")!.click).toBeDefined();

    await settled((sx: any) => control(tree, "st-agents-m-box")!.click!({}, { ...cx, spawn: sx.spawn }));
    expect(daemonCalls.at(-1)).toEqual(["agent.detect", { machine: "box", commands: ["claude", "aider", "codex"] }]);
    tree = view.agentsSection({ danger: "red", dim: "dim" }, cx);
    expect(control(tree, "st-agent-view-box-claude-conversation")!.click).toBeUndefined();
    expect(control(tree, "st-agent-view-box-claude-terminal")!.click).toBeDefined();
    featureList = [{ id: "conversation", enabled: false }];
    tree = view.agentsSection({ danger: "red", dim: "dim" }, cx);
    expect(control(tree, "st-agent-view-box-claude-slot"), "the rows show only while Conversation View is on").toBeUndefined();
    expect([...renderedItems(tree)]).toContain("Conversation View is off");
    expect(disk.toasts).toEqual([]);
  } finally {
    record = false;
    daemonList = [];
    delete daemonAnswers["agent.detect"];
    delete daemonAnswers["agent.view"];
    featureList = [];
  }
});

function sharingView(machine = "local") {
  const view = new Settings();
  Object.assign(view, { section: "sharing", sharingState: {}, sharingMachine: machine, sharingSeen: -1, sharingFocusMachine: {}, relayInput: fakeField(), codeServerInput: fakeField() });
  return view;
}

const sharingCx = { notify: () => {}, stop_propagation: () => {} };
const shareTheme = { danger: "red", dim: "dim", muted: "muted", foreground: "fg", border: "b", popover: "p", background: "bg", input: "in", accent: "ac" };

test("Sharing reads share.settings, writes the switch back, and fades the server rows in place while sharing is off", async () => {
  record = true;
  daemonList = [];
  daemonCalls.length = 0;
  disk.toasts = [];
  let held = { machine: "local", enabled: false, relay: "https://relay.ktrlr.app", code_server: "wss://cloud.ktrlr.app/codes" };
  daemonAnswers["share.settings"] = (input: any) => {
    const { machine: _m, ...change } = input;
    held = { ...held, ...change };
    return { ok: true, result: held };
  };
  try {
    const view = sharingView();
    await settled((sx: any) => view.loadSharing("local", { ...sharingCx, spawn: sx.spawn }));
    expect(daemonCalls).toContainEqual(["share.settings", { machine: "local" }]);
    let tree = view.stacked(view.sharingBlocks(shareTheme, sharingCx));
    let text = [...renderedItems(tree)].filter((i) => typeof i === "string");
    expect(text).toContain("Allow sharing from this computer");
    expect(text).toContain("Relay server");
    expect(text).toContain("Code server");
    expect(view.relayInput.value(), "the field shows the saved address").toBe("https://relay.ktrlr.app");
    expect(view.codeServerInput.value()).toBe("wss://cloud.ktrlr.app/codes");
    expect(control(tree, "st-sharing-relay")?.tip, "off: the row fades in place and says why").toBe("Turn on sharing to change this");
    expect(control(tree, "st-sharing-code-server")?.tip).toBe("Turn on sharing to change this");

    await settled((sx: any) => control(tree, "st-sharing-enabled")!.click!({}, { ...sharingCx, spawn: sx.spawn }));
    expect(daemonCalls.at(-1)).toEqual(["share.settings", { machine: "local", enabled: true }]);
    tree = view.stacked(view.sharingBlocks(shareTheme, sharingCx));
    expect(control(tree, "st-sharing-relay"), "on: the row is the field itself").toBeUndefined();
    expect(control(tree, "st-sharing-code-server")).toBeUndefined();

    view.focusSharingField("relay", sharingCx);
    view.relayInput.set_value("https://relay.example.org");
    await settled((sx: any) => view.saveSharingServer("relay", { ...sharingCx, spawn: sx.spawn }));
    expect(daemonCalls.at(-1)).toEqual(["share.settings", { machine: "local", relay: "https://relay.example.org" }]);
    expect(held.relay).toBe("https://relay.example.org");
    const writes = daemonCalls.length;
    view.saveSharingServer("relay", sharingCx);
    expect(daemonCalls.length, "an unchanged address writes nothing").toBe(writes);
    expect(disk.toasts).toEqual([]);
  } finally {
    record = false;
    delete daemonAnswers["share.settings"];
  }
});

test("Sharing queues an edit made while another is on its way, restores an emptied address, and saves an address to the machine it was typed for", async () => {
  record = true;
  daemonList = [{ name: "box", link: "connected" }];
  daemonCalls.length = 0;
  disk.toasts = [];
  const held: Record<string, any> = {
    local: { machine: "local", enabled: true, relay: "relay-local", code_server: "codes-local" },
    box: { machine: "box", enabled: true, relay: "relay-box", code_server: "codes-box" },
  };
  let release: () => void = () => {};
  let gate: Promise<void> | undefined = new Promise<void>((open) => { release = open; });
  daemonAnswers["share.settings"] = async (input: any) => {
    const { machine, ...change } = input;
    if (Object.keys(change).length && gate) {
      const wait = gate;
      gate = undefined;
      await wait;
    }
    held[machine] = { ...held[machine], ...change };
    return { ok: true, result: held[machine] };
  };
  const writes = () => daemonCalls.filter(([m, input]) => m === "share.settings" && Object.keys(input).length > 1).map(([, input]) => input);
  const until = async (done: () => boolean) => { for (let turn = 0; turn < 200 && !done(); turn++) await new Promise((r) => setTimeout(r, 0)); };
  try {
    const view = sharingView();
    await settled((sx: any) => view.loadSharing("local", { ...sharingCx, spawn: sx.spawn }));
    await settled((sx: any) => view.loadSharing("box", { ...sharingCx, spawn: sx.spawn }));

    view.focusSharingField("relay", sharingCx);
    view.relayInput.set_value("relay-new");
    view.saveSharingServer("relay", asyncCx);
    view.focusSharingField("code_server", sharingCx);
    view.codeServerInput.set_value("codes-new");
    view.saveSharingServer("code_server", asyncCx);
    expect(writes(), "the second edit waits for the first").toEqual([{ machine: "local", relay: "relay-new" }]);
    expect(view.sharingState.local.queued).toEqual({ code_server: "codes-new" });
    view.saveSharingServer("code_server", asyncCx);
    release();
    await until(() => writes().length === 2);
    expect(writes(), "and goes out after it").toEqual([{ machine: "local", relay: "relay-new" }, { machine: "local", code_server: "codes-new" }]);
    await until(() => !view.sharingState.local.pending);
    expect(held.local).toMatchObject({ relay: "relay-new", code_server: "codes-new" });

    view.relayInput.set_value("  ");
    view.blurSharingField("relay", asyncCx);
    expect(view.relayInput.value(), "an emptied address comes back on blur").toBe("relay-new");
    expect(writes()).toHaveLength(2);

    view.sharingMachine = "local";
    view.focusSharingField("relay", sharingCx);
    view.relayInput.set_value("typed-for-local");
    view.sharingMachine = "box";
    view.blurSharingField("relay", asyncCx);
    await until(() => writes().length === 3);
    expect(writes().at(-1), "the machine the field was focused on gets it, not the one shown by the time it blurs").toEqual({ machine: "local", relay: "typed-for-local" });
    expect(held.box.relay).toBe("relay-box");
    expect(disk.toasts).toEqual([]);
  } finally {
    record = false;
    daemonList = [];
    delete daemonAnswers["share.settings"];
  }
});

test("Sharing reads again when sharing() moves, and a refused write tells the person and keeps what the daemon holds", async () => {
  record = true;
  daemonList = [];
  daemonCalls.length = 0;
  disk.toasts = [];
  let held = { machine: "local", enabled: true, relay: "r", code_server: "c" };
  daemonAnswers["share.settings"] = (input: any) => "enabled" in input ? { ok: false, error: { message: "daemon.json is read-only" } } : { ok: true, result: held };
  try {
    const view = sharingView();
    await settled((sx: any) => view.loadSharing("local", { ...sharingCx, spawn: sx.spawn }));
    const reads = () => daemonCalls.filter(([m]) => m === "share.settings").length;
    const first = reads();
    view.stacked(view.sharingBlocks(shareTheme, sharingCx));
    expect(reads(), "nothing moved: no read").toBe(first);
    held = { ...held, enabled: false, relay: "edited by hand" };
    sharingChanged++;
    await settled((sx: any) => view.sharingBlocks(shareTheme, { ...sharingCx, spawn: sx.spawn }));
    expect(reads(), "daemon.json changed: the page reads again").toBe(first + 1);
    expect(view.sharingState.local.settings.relay).toBe("edited by hand");

    const tree = view.stacked(view.sharingBlocks(shareTheme, sharingCx));
    await settled((sx: any) => control(tree, "st-sharing-enabled")!.click!({}, { ...sharingCx, spawn: sx.spawn }));
    expect(disk.toasts).toHaveLength(1);
    expect(disk.toasts[0].body).toContain("daemon.json is read-only");
    expect(view.sharingState.local.settings.enabled, "the page keeps what the daemon holds").toBe(false);
  } finally {
    record = false;
    delete daemonAnswers["share.settings"];
  }
});

test("Sharing's relay-only switch shows the daemon's value, writes the flip, and fades in place while sharing is off", async () => {
  record = true;
  daemonList = [];
  daemonCalls.length = 0;
  disk.toasts = [];
  let held: Record<string, any> = { machine: "local", enabled: false, relay: "r", code_server: "c", relay_only: true };
  daemonAnswers["share.settings"] = (input: any) => {
    const { machine: _m, ...change } = input;
    held = { ...held, ...change };
    return { ok: true, result: held };
  };
  const draw = (view: any) => view.stacked(view.sharingBlocks(shareTheme, sharingCx));
  const face = (tree: any) => control(tree, "st-sharing-relay-only-face") as any;
  try {
    const view = sharingView();
    await settled((sx: any) => view.loadSharing("local", { ...sharingCx, spawn: sx.spawn }));
    let tree = draw(view);
    expect([...renderedItems(tree)].filter((i) => typeof i === "string")).toContain("Use the relay only");
    expect(face(tree).on, "the switch shows the daemon's value").toBe(true);
    expect(control(tree, "st-sharing-relay-only")?.disabled, "sharing off: inert").toBe(true);
    expect(control(tree, "st-sharing-relay-only-slot")?.tip, "and says why").toBe("Turn on sharing to change this");

    await settled((sx: any) => control(tree, "st-sharing-enabled")!.click!({}, { ...sharingCx, spawn: sx.spawn }));
    tree = draw(view);
    expect(control(tree, "st-sharing-relay-only")?.disabled).toBe(false);
    expect(Object.hasOwn(control(tree, "st-sharing-relay-only-slot")!, "tip"), "no tooltip once sharing is on").toBe(false);

    await settled((sx: any) => control(tree, "st-sharing-relay-only")!.click!({}, { ...sharingCx, spawn: sx.spawn }));
    expect(daemonCalls.at(-1)).toEqual(["share.settings", { machine: "local", relay_only: false }]);
    expect(face(draw(view)).on).toBe(false);
    expect(disk.toasts).toEqual([]);
  } finally {
    record = false;
    delete daemonAnswers["share.settings"];
  }
});

test("Sharing's relay-only switch reads off when the daemon's reply has no relay_only", async () => {
  record = true;
  daemonList = [];
  daemonCalls.length = 0;
  daemonAnswers["share.settings"] = () => ({ ok: true, result: { machine: "local", enabled: true, relay: "r", code_server: "c" } });
  try {
    const view = sharingView();
    await settled((sx: any) => view.loadSharing("local", { ...sharingCx, spawn: sx.spawn }));
    expect((control(view.stacked(view.sharingBlocks(shareTheme, sharingCx)), "st-sharing-relay-only-face") as any).on).toBe(false);
  } finally {
    record = false;
    delete daemonAnswers["share.settings"];
  }
});

test("a refused relay-only write tells the person and keeps what the daemon holds", async () => {
  record = true;
  daemonList = [];
  daemonCalls.length = 0;
  disk.toasts = [];
  const held = { machine: "local", enabled: true, relay: "r", code_server: "c", relay_only: false };
  daemonAnswers["share.settings"] = (input: any) => "relay_only" in input ? { ok: false, error: { message: "daemon.json is read-only" } } : { ok: true, result: held };
  try {
    const view = sharingView();
    await settled((sx: any) => view.loadSharing("local", { ...sharingCx, spawn: sx.spawn }));
    const tree = view.stacked(view.sharingBlocks(shareTheme, sharingCx));
    await settled((sx: any) => control(tree, "st-sharing-relay-only")!.click!({}, { ...sharingCx, spawn: sx.spawn }));
    expect(daemonCalls.at(-1)).toEqual(["share.settings", { machine: "local", relay_only: true }]);
    expect(disk.toasts).toHaveLength(1);
    expect(disk.toasts[0].body).toContain("daemon.json is read-only");
    expect(view.sharingState.local.settings.relay_only).toBe(false);
    expect((control(view.stacked(view.sharingBlocks(shareTheme, sharingCx)), "st-sharing-relay-only-face") as any).on).toBe(false);
  } finally {
    record = false;
    delete daemonAnswers["share.settings"];
  }
});

test("an experimental feature wears its badge in Settings > Features, and the others do not", () => {
  record = true;
  featureList = [
    { id: "tasks", title: "Tasks", about: "A task list.", enabled: false, experimental: false },
    { id: "inbox", title: "Inbox", about: "Items.", enabled: false, experimental: true },
  ];
  try {
    const view = sharingView();
    view.sharingSeen = sharingChanged;
    const tree = view.featureToggles({}, sharingCx);
    const strings = [...renderedItems(tree)].filter((item) => typeof item === "string");
    expect(strings.filter((s) => s === "Experimental"), "Inbox and Session sharing").toHaveLength(2);
    expect(strings).toContain("Inbox");
    expect(strings).toContain("Tasks");
  } finally {
    record = false;
    featureList = [];
  }
});

test("Settings > Features has a Session sharing switch that reads and writes share.enabled and wears the badge, as the Sharing page does", async () => {
  record = true;
  daemonList = [];
  daemonCalls.length = 0;
  disk.toasts = [];
  let held = { machine: "local", enabled: false, relay: "r", code_server: "c" };
  let refuse = false;
  daemonAnswers["share.settings"] = (input: any) => {
    const { machine: _m, ...change } = input;
    if (refuse && "enabled" in change) return { ok: false, error: { message: "daemon.json is read-only" } };
    held = { ...held, ...change };
    return { ok: true, result: held };
  };
  try {
    const view = sharingView();
    view.section = "features";
    view.sharingSeen = sharingChanged;
    let tree = view.featureToggles(shareTheme, sharingCx);
    expect(control(tree, "st-feature-sharing")?.disabled, "not read yet: inert").toBe(true);
    expect(control(tree, "st-experimental-sharing"), "the badge shows while unread too").toBeDefined();

    await settled((sx: any) => view.loadSharing("local", { ...sharingCx, spawn: sx.spawn }));
    expect(daemonCalls).toContainEqual(["share.settings", { machine: "local" }]);
    tree = view.featureToggles(shareTheme, sharingCx);
    const strings = [...renderedItems(tree)].filter((i) => typeof i === "string");
    expect(strings).toContain("Session sharing");
    expect(strings.filter((s) => s === "Experimental")).toHaveLength(1);
    expect(control(tree, "st-feature-sharing")?.disabled).toBe(false);

    await settled((sx: any) => control(tree, "st-feature-sharing")!.click!({}, { ...sharingCx, spawn: sx.spawn }));
    expect(daemonCalls.at(-1)).toEqual(["share.settings", { machine: "local", enabled: true }]);
    expect(held.enabled).toBe(true);

    refuse = true;
    tree = view.featureToggles(shareTheme, sharingCx);
    held = { ...held, enabled: false };
    view.sharingState.local.settings = held;
    await settled((sx: any) => control(tree, "st-feature-sharing")!.click!({}, { ...sharingCx, spawn: sx.spawn }));
    expect(disk.toasts).toHaveLength(1);
    expect(disk.toasts[0].body).toContain("daemon.json is read-only");
    expect(view.sharingState.local.settings.enabled, "back to what the daemon holds").toBe(false);
    expect(view.sharingState.local.pending).toBeUndefined();

    const page = view.stacked(view.sharingBlocks(shareTheme, sharingCx));
    expect(control(page, "st-experimental-sharing"), "the Sharing page wears the badge too").toBeDefined();
  } finally {
    record = false;
    delete daemonAnswers["share.settings"];
  }
});

test("Settings > Features shows why Session sharing is unread when the first share.settings read fails, and reads again when opened", async () => {
  record = true;
  daemonList = [];
  daemonCalls.length = 0;
  let failing = true;
  daemonAnswers["share.settings"] = () => failing
    ? { ok: false, error: { message: "the daemon is busy" } }
    : { ok: true, result: { machine: "local", enabled: false, relay: "r", code_server: "c" } };
  try {
    const view = sharingView();
    view.section = "features";
    view.sharingSeen = sharingChanged;
    await settled((sx: any) => view.loadSharing("local", { ...sharingCx, spawn: sx.spawn }));
    let tree = view.featureToggles(shareTheme, sharingCx);
    const strings = [...renderedItems(tree)].filter((i) => typeof i === "string");
    expect(strings).toContain("the daemon is busy");
    expect(control(tree, "st-feature-sharing")?.disabled).toBe(true);

    failing = false;
    view.handle = { focus: () => {} };
    await settled((sx: any) => view.open("features", { ...sharingCx, spawn: sx.spawn }));
    tree = view.featureToggles(shareTheme, sharingCx);
    expect(control(tree, "st-feature-sharing-error")).toBeUndefined();
    expect(control(tree, "st-feature-sharing")?.disabled).toBe(false);
  } finally {
    record = false;
    delete daemonAnswers["share.settings"];
  }
});

test("unavailable positions keep their row, explain why, and cannot be clicked", () => {
  record = true;
  unavailable = {
    zebra: { blocked: { off: ["usage"] }, active: "on" },
    mode: { blocked: { hide: ["panel"] }, active: "rail" },
  };
  try {
    const view = new Settings();
    const tree = view.layoutOptionRows({});
    const strings = [...renderedItems(tree)].filter((item) => typeof item === "string");
    expect(strings).toContain("Zebra");
    expect(strings).toContain("Requires mod: usage.");
    expect(strings).toContain("Requires mod: panel.");
    expect(control(tree, "st-opt-zebra-0")).toBeDefined();
    expect(control(tree, "st-opt-zebra-0")?.click).toBeUndefined();
    expect(control(tree, "st-opt-zebra-1")?.click).toBeFunction();
    expect(control(tree, "st-opt-mode-0")?.click).toBeFunction();
    expect(control(tree, "st-opt-mode-1")?.click).toBeUndefined();
  } finally {
    record = false;
    unavailable = {};
  }
});

test("a change writes settings.json, keeping what else it holds", async () => {
  const { view, toasts } = await change('{"font_size": 15}', (q) => { q.wsl = "Ubuntu"; });
  expect(JSON.parse(disk.raw!)).toEqual({ font_size: 15, wsl: "Ubuntu" });
  expect(view.person).toEqual({ font_size: 15, wsl: "Ubuntu" });
  expect(toasts).toEqual([]);
});

type Choice = (value: string, cx: unknown) => void;

function captureChoice(view: InstanceType<typeof Settings>, render: () => void) {
  let choose!: Choice;
  view.layoutOptionPicker = (_t: unknown, _id: string, _options: unknown, _selected: unknown, action: Choice) => {
    choose = action;
    return element;
  };
  render();
  return (value: string) => settled((cx) => choose(value, cx));
}

async function clickFirstOption(raw: string, race?: string, clicks = 1) {
  resetDisk(raw, { race });
  const view = new Settings();
  const labels: string[] = [];
  const actions: ((event: unknown, cx: unknown) => void)[] = [];
  view.row = (_t: unknown, label: string) => { labels.push(label); return element; };
  view.toggle = (_t: unknown, _id: string, _on: boolean, action: (event: unknown, cx: unknown) => void) => {
    actions.push(action);
    return element;
  };
  captureChoice(view, () => view.layoutOptionRows({}));
  expect(labels).toEqual(["Zebra", "Apple", "Sidebar button"]);
  await Promise.all(Array.from({ length: clicks }, () => settled((cx) => actions[0](null, cx))));
}

function layoutChoice(view: InstanceType<typeof Settings>) {
  view.row = () => element;
  view.toggle = () => element;
  return captureChoice(view, () => view.layoutOptionRows({}));
}

test("Look shows the shown page's own options, and nothing for a page without any", () => {
  resetDisk(null);
  pageList = [{ layout: "example" }, { layout: "other-0" }];
  otherLayouts = { "other-0": { title: "Other 0" } };
  record = true;
  try {
    const view = new Settings();
    const group = view.pageOptions({});
    expect(group).not.toBeNull();
    const items = Array.from(renderedItems(group));
    expect(items).toContain("example");
    expect(items).toContain("Only affects this page.");
    expect(control(group, "st-opt-zebra")).toBeDefined();

    shown.name = "other-0";
    expect(view.pageOptions({})).toBeNull();

    shown.name = "example";
    pageList = [];
    expect(Array.from(renderedItems(view.pageOptions({})))).toContain("Only affects this layout.");
  } finally {
    record = false;
    otherLayouts = {};
    pageList = [];
  }
});

test("an option click can save when settings.json is empty", async () => {
  resetDisk("");
  await layoutChoice(new Settings())("hide");
  expect(JSON.parse(disk.raw!)).toEqual({ layouts: { example: { mode: "hide" } } });
  expect(disk.toasts).toEqual([]);
});

test("overlapping clicks keep the layout each control was rendered for", async () => {
  resetDisk('{"layouts":{"example":{"mode":"rail"},"other":{"mode":"hide"}},"keep":1}');
  const view = new Settings();
  const example = layoutChoice(view);
  const write = delayNextWrite();
  const pending = example("hide");
  await write.started;
  shown.name = "other";
  const other = layoutChoice(view);
  const second = other("rail");
  write.release();
  await Promise.all([pending, second]);
  expect(JSON.parse(disk.raw!)).toEqual({ layouts: { example: { mode: "hide" }, other: { mode: "rail" } }, keep: 1 });
  expect(disk.toasts).toEqual([]);
});

test("an option click retries a conflict and preserves unrelated choices", async () => {
  const raw = '{"layouts":{"example":{"retired":"keep"},"other":{"mode":"full"}},"outside":1}';
  const raced = '{"layouts":{"example":{"retired":"keep"},"other":{"mode":"full"}},"outside":2}';
  await clickFirstOption(raw, raced);
  expect(disk.writes).toBe(2);
  expect(JSON.parse(disk.raw!)).toEqual({
    layouts: { example: { retired: "keep", zebra: true }, other: { mode: "full" } },
    outside: 2,
  });
  expect(disk.toasts).toEqual([]);
});

test("two switch clicks before reload flip the latest saved value twice", async () => {
  await clickFirstOption('{"layouts":{"example":{"zebra":"retired","keep":1}}}', undefined, 2);
  expect(JSON.parse(disk.raw!)).toEqual({ layouts: { example: { zebra: false, keep: 1 } } });
  expect(disk.writes).toBeGreaterThanOrEqual(2);
  expect(disk.toasts).toEqual([]);
});

// Settings > Updates' daily count switch (t-er7y05w2): off writes updates.daily_count false, on deletes the key
// (unset means on), and either way the rest of settings.json stays.
function dailyCount(view: InstanceType<typeof Settings>, u: any) {
  const switches: { on: boolean; action: (event: unknown, cx: unknown) => void; disabled: boolean }[] = [];
  view.toggle = (_t: unknown, _id: string, on: boolean, action: (event: unknown, cx: unknown) => void, disabled = false) => {
    switches.push({ on, action, disabled });
    return makeElement();
  };
  view.row = (_t: unknown, title: unknown, about: unknown, control: unknown) => {
    const row = record ? recordElement() : element;
    return row.child(title).child(about).child(control);
  };
  const tree = view.dailyCountRow({}, u);
  return { tree, switch: switches[0] };
}

const installed = (daily_count: any) => ({ app: { version: "0.2.0", updates: true }, daily_count });

test("the daily count switch saves false, and on again removes the key, keeping the rest of settings.json", async () => {
  resetDisk('{"zoom": 1.1, "updates": {"channel": "dev"}}');
  const view = new Settings();
  view.person = JSON.parse(disk.raw!);
  const first = dailyCount(view, installed({ sends: true, off: null }));
  expect(first.switch.on).toBe(true);
  expect(first.switch.disabled).toBe(false);
  await settled((cx) => first.switch.action(null, cx));
  expect(JSON.parse(disk.raw!)).toEqual({ zoom: 1.1, updates: { channel: "dev", daily_count: false } });

  const second = dailyCount(view, installed({ sends: true, off: null }));
  expect(second.switch.on).toBe(false);
  await settled((cx) => second.switch.action(null, cx));
  expect(JSON.parse(disk.raw!)).toEqual({ zoom: 1.1, updates: { channel: "dev" } });

  resetDisk('{"updates": {"daily_count": false}}');
  view.person = JSON.parse(disk.raw!);
  const lone = dailyCount(view, installed({ sends: true, off: null }));
  await settled((cx) => lone.switch.action(null, cx));
  expect(JSON.parse(disk.raw!)).toEqual({});
  expect(disk.toasts).toEqual([]);
});

test("the daily count row says when it does not send, and a source build fades the switch in place", () => {
  record = true;
  try {
    const view = new Settings();
    view.person = {};
    const text = (u: any) => [...renderedItems(dailyCount(view, u).tree)].filter((item) => typeof item === "string").join(" ");
    expect(text(installed({ sends: true, off: null }))).toContain("No id, name, path or repo.");
    expect(text(installed({ sends: true, off: null }))).not.toContain("Off for this run");
    expect(text(installed({ sends: true, off: "CI is set" }))).toContain("Off for this run: CI is set.");
    const source = dailyCount(view, { app: { version: "0.2.0", updates: false }, daily_count: { sends: false, off: null } });
    expect(source.switch.disabled).toBe(true);
    expect([...renderedItems(source.tree)].some((item) => typeof item !== "string" && item.tip === "A build from source never sends it")).toBe(true);
    expect(text({ app: { version: "0.2.0", updates: false }, daily_count: { sends: false, off: null } })).toContain("A build from source never sends it.");
  } finally {
    record = false;
  }
});

test("an option click leaves malformed settings maps alone", async () => {
  for (const raw of ['{"layouts":[]}', '{"layouts":{"example":[]}}']) {
    await clickFirstOption(raw);
    expect(disk.raw).toBe(raw);
    expect(disk.writes).toBe(0);
    expect(disk.toasts[0].body).toContain("must be an object");
  }
});

test("a broken settings.json is never written over, and says so", async () => {
  for (const raw of ['{"font_size": 15, "theme": "x",}', "null", "[]", "42", "{broken"]) {
    const { toasts } = await change(raw, (q) => { q.wsl = "Ubuntu"; });
    expect(disk.writes).toBe(0);
    expect(toasts).toEqual([{ title: "settings.json has errors: fix it first", level: "needs" }]);
  }
});

test("a write that keeps failing is reported, not dropped", async () => {
  const { view, toasts } = await change("{}", (q) => { q.wsl = "Ubuntu"; }, "disk full");
  expect(disk.writes).toBe(3);
  expect(toasts).toEqual([{ title: "Not saved to settings.json", body: "disk full", level: "needs" }]);
  expect(view.person?.wsl).toBeUndefined();
});

test("a settings.json that can't be read, or an edit that throws, says why", async () => {
  const unread = await change("{}", (q) => { q.wsl = "Ubuntu"; }, undefined, "permission denied");
  expect(disk.writes).toBe(0);
  expect(unread.toasts).toEqual([{ title: "Cannot read settings.json", body: "permission denied", level: "needs" }]);

  const thrown = await change("{}", () => { throw new Error("no such section"); });
  expect(disk.writes).toBe(0);
  expect(thrown.toasts).toEqual([{ title: "Cannot read settings.json", body: "no such section", level: "needs" }]);
});

test("Settings surfaces distro list failures and recovers without losing the selected distro", async () => {
  const view = new Settings();
  view.person = { wsl: "Ubuntu" };
  view.wslDistros = [];
  platform = "windows";
  try {
    wslList = new Error("wsl.exe unavailable");
    await view.loadWsl();
    expect(view.wslListError).toContain("Couldn't list WSL distros: Error: wsl.exe unavailable");
    expect(view.person.wsl).toBe("Ubuntu");
    wslList = { code: 1, stdout: "", stderr: "WSL is starting" };
    await view.loadWsl();
    expect(view.wslListError).toContain("WSL is starting");
    wslList = { code: 0, stdout: "Ubuntu\r\n日本語\r\nubuntu\r\ndocker-desktop\r\n", stderr: "" };
    await view.loadWsl();
    expect(view.wslListError).toBeNull();
    expect(view.wslDistros).toEqual(["Ubuntu", "日本語"]);
  } finally {
    platform = "linux";
  }
});

test("Settings WSL Restart runs app.restart without requesting an update", () => {
  const view = new Settings();
  view.person = { wsl: "Ubuntu" };
  view.wslDistros = ["Ubuntu"];
  daemonList = [];
  commands.length = 0;
  record = true;
  platform = "windows";
  try {
    const restart = control(view.machines({}), "st-wsl-restart");
    expect(restart?.click).toBeFunction();
    restart!.click!(null, {});
    expect(commands).toEqual(["app.restart"]);
  } finally {
    record = false;
    platform = "linux";
  }
});

test("Settings saves the chosen distro at once and keeps what else settings.json holds", async () => {
  resetDisk('{"font":"Geist","core":"/home/Name With Space/hc"}');
  const view = new Settings();
  view.handle = { focus() {} };
  await view.load();
  await settled((cx) => view.selectWsl("Ubuntu", cx));
  const expected = { font: "Geist", core: "/home/Name With Space/hc", wsl: "Ubuntu" };
  expect(view.person).toEqual(expected);
  expect(JSON.parse(disk.raw!)).toEqual(expected);
});

test("Settings saves Windows as no distro", async () => {
  resetDisk('{"font":"Geist","wsl":"Ubuntu"}');
  const view = new Settings();
  view.handle = { focus() {} };
  await view.load();
  await settled((cx) => view.selectWsl(null, cx));
  expect(view.person).toEqual({ font: "Geist" });
  expect(JSON.parse(disk.raw!)).toEqual({ font: "Geist" });
});

// A cx that also notifies outside spawn, as machineAction does before it spawns.
function settledAction(invoke: (cx: unknown) => void) {
  return new Promise<void>((done) => {
    invoke({ notify() {}, spawn: (task: (cx: unknown) => Promise<void>) => task({ notify: done }) });
  });
}

const machine = (name: string, link: string, more: Record<string, unknown> = {}) => ({ name, target: `me@${name}`, link, core_version: "0.1.22", version: "0.1.22", outdated: ["incompatible", "not_installed"].includes(link), ...more });

// A rendered machines card, as strings and controls: what a person sees and can click.
function machineCard(list: any[], person: any = {}) {
  daemonList = list;
  record = true;
  try {
    const view = new Settings();
    Object.assign(view, { person, handle: { focus() {} }, machineBusy: {}, machineResults: {}, machineRuns: {}, linger: {}, machineEdit: null, machineNotice: null, wslDistros: [] });
    return { view, tree: view.machines({}) };
  } finally {
    record = false;
  }
}

const textOf = (tree: Rendered | string) => Array.from(renderedItems(tree)).filter((i): i is string => typeof i === "string").join("\n");
const isFaded = (tree: Rendered, id: string) => control(tree, id)?.click === undefined;

test("Settings lists the daemon's machines with each link state and the facts beside it", () => {
  const { tree } = machineCard([
    machine("box", "connected"),
    machine("vps", "offline", { error: "ssh: connect timed out", core_version: undefined }),
    machine("nas", "incompatible", { version: "0.1.0" }),
  ]);
  const text = textOf(tree);
  expect(text).toContain("me@box · connected · ktrl 0.1.22 · hc 0.1.22");
  expect(text).toContain("me@vps · offline · ktrl 0.1.22 · hc version unknown");
  expect(text).toContain("ssh: connect timed out");
  expect(text).toContain("me@nas · needs an update · ktrl 0.1.0 · hc 0.1.22");
  expect(text.indexOf("This computer")).toBeLessThan(text.indexOf("me@box"));
});

test("a row keeps every control and fades the ones that cannot act", () => {
  const { tree } = machineCard([machine("box", "connected"), machine("vps", "offline"), machine("nas", "incompatible")]);
  for (const name of ["box", "vps", "nas"]) {
    for (const action of ["connect", "update", "rename", "rm"]) expect(control(tree, `st-m-${action}-${name}`)).toBeDefined();
  }
  expect(isFaded(tree, "st-m-connect-box")).toBe(true);
  expect(isFaded(tree, "st-m-update-box")).toBe(true);
  expect(isFaded(tree, "st-m-connect-vps")).toBe(false);
  expect(isFaded(tree, "st-m-update-vps")).toBe(true);
  expect(isFaded(tree, "st-m-update-nas")).toBe(false);
  expect(isFaded(tree, "st-m-rm-box")).toBe(false);
});

test("a machine that runs its own Ktrlr shows its channel and never offers Update, and the local row shows its own channel", () => {
  const shown = updatesState;
  updatesState = { ...shown, app: { ...shown.app, updates: true } };
  const { tree } = machineCard([
    machine("linux-desk", "connected", { owner: "app", channel: "stable", version: "0.1.210", outdated: false }),
    machine("old", "connected", { owner: "ktrl", outdated: true }),
  ], { updates: { channel: "dev" } });
  updatesState = shown;
  const text = textOf(tree);
  expect(text).toContain("\nstable\n");
  expect(text).toContain("\ndev\n");
  expect(text).toContain("Updates itself with its own Ktrlr.");
  expect(text.match(/updates itself/gi)).toHaveLength(1);
  expect(control(tree, "st-m-channel-linux-desk")).toBeDefined();
  expect(control(tree, "st-m-channel-old")).toBeUndefined();
  expect(control(tree, "st-m-channel-local"), "This computer's chip is this app's own channel").toBeDefined();
  expect(control(tree, "st-m-update-linux-desk")).toBeDefined();
  expect(isFaded(tree, "st-m-update-linux-desk")).toBe(true);
  expect(isFaded(tree, "st-m-update-old")).toBe(false);
  expect(control(machineCard([]).tree, "st-m-channel-local"), "a build from source has no channel").toBeUndefined();
});

test("a row says whether its ktrl is older or newer, and Update stays faded for a newer one", () => {
  const { tree } = machineCard([
    machine("old", "connected", { version: "0.1.20", skew: "older", outdated: true }),
    machine("new", "connected", { version: "0.1.30", skew: "newer", outdated: false }),
    machine("same", "connected", { skew: "same" }),
  ]);
  const text = textOf(tree);
  expect(text).toContain("ktrl 0.1.20 (older)");
  expect(text).toContain("ktrl 0.1.30 (newer)");
  expect(text).toContain("me@same · connected · ktrl 0.1.22 · hc 0.1.22");
  expect(isFaded(tree, "st-m-update-old")).toBe(false);
  expect(isFaded(tree, "st-m-update-new")).toBe(true);
});

test("Update is offered for an older herdr-core too", () => {
  const { tree } = machineCard([machine("old", "connected", { core_version: "0.1.1" })]);
  expect(isFaded(tree, "st-m-update-old")).toBe(false);
});

test("needs_login and host_key show the fix with a Copy", () => {
  const { tree } = machineCard([machine("pi", "needs_login"), machine("lab", "host_key", { target: "me@lab:2222" })]);
  const text = textOf(tree);
  expect(text).toContain("hc machine login pi");
  expect(text).toContain("ssh -p 2222 me@lab");
  expect(control(tree, "st-m-fix-copy-pi")?.click).toBeFunction();
  expect(control(tree, "st-m-fix-copy-lab")?.click).toBeFunction();
});

test("Remove asks the app, which confirms on the shared dialog", () => {
  const { tree } = machineCard([machine("box", "connected")]);
  commands.length = 0;
  control(tree, "st-m-rm-box")!.click!(null, {});
  expect(commands).toEqual(["machine.remove"]);
});

test("Retry calls machine.connect, and Accept and connect takes a new identity", async () => {
  const { view, tree } = machineCard([machine("vps", "offline"), machine("rebuilt", "identity_changed")]);
  daemonCalls.length = 0;
  await settledAction((cx) => view.machineAction("vps", "connect", cx));
  await settledAction((cx) => view.machineAction("rebuilt", "connect", cx));
  expect(daemonCalls).toEqual([["machine.connect", { machine: "vps", accept: false }], ["machine.connect", { machine: "rebuilt", accept: true }]]);
  expect(control(tree, "st-m-connect-rebuilt")).toBeDefined();
});

test("a refused call shows the daemon's message on the row", async () => {
  const { view } = machineCard([machine("vps", "offline")]);
  daemonAnswers = { "machine.connect": { ok: false, error: { kind: "unavailable", message: "vps is busy", hint: "", reason: null } } };
  try {
    await settledAction((cx) => view.machineAction("vps", "connect", cx));
    expect(view.machineResults.vps).toEqual({ message: "vps is busy", ok: false });
    expect(view.machineBusy.vps).toBeUndefined();
  } finally {
    daemonAnswers = {};
  }
});

test("Update follows its run to the end", async () => {
  const { view } = machineCard([machine("nas", "incompatible")]);
  daemonAnswers = {
    "machine.update": { ok: true, result: { machine: "nas", run_id: "r-9" } },
    "run.show": { ok: true, result: { run: { id: "r-9", status: "running" }, steps: [{ title: "Install ktrl", status: "running" }] } },
  };
  try {
    await settledAction((cx) => view.machineAction("nas", "update", cx));
    expect(view.machineBusy.nas).toBe("update");
    await view.followUpdates();
    expect(view.machineRuns.nas.step).toBe("Install ktrl");
    expect(view.machineBusy.nas).toBe("update");
    daemonAnswers["run.show"] = { ok: true, result: { run: { id: "r-9", status: "failed", error: "ssh: refused" }, steps: [] } };
    await view.followUpdates();
    expect(view.machineBusy.nas).toBeUndefined();
    expect(view.machineResults.nas).toEqual({ message: "ssh: refused", ok: false, run: "r-9" });
    expect(daemonCalls.some(([m, i]) => m === "machine.update" && i.machine === "nas")).toBe(true);
  } finally {
    daemonAnswers = {};
  }
});

test("Rename calls machine.rename", async () => {
  const { view } = machineCard([machine("box", "connected")]);
  daemonCalls.length = 0;
  await settledAction((cx) => view.machineAction("box", "rename", cx, " home "));
  expect(daemonCalls).toEqual([["machine.rename", { machine: "box", name: "home" }]]);
  expect(view.machineNotice).toBe("Renamed box to home.");
});

test("Markdown text size lists the views whose feature is on and steps each one's own key", async () => {
  featureList = [
    { id: "drive", enabled: true, adds: { settings: [] } },
    { id: "inbox", enabled: true, adds: { settings: [] } },
    { id: "conversation", enabled: false, adds: { settings: [] } },
    { id: "tasks", enabled: false, adds: { settings: [] } },
  ];
  record = true;
  try {
    const raw = '{"drive":{"reader":{"width":900}},"markdown":{"inbox":11}}';
    resetDisk(raw);
    const view = new Settings();
    view.person = JSON.parse(raw);
    const rows = view.markdownSizeRows({});
    const ids = rows.flatMap((row: Rendered) => Array.from(renderedItems(row))).filter((i: any) => typeof i !== "string" && typeof i.id === "string" && i.id.startsWith("st-md-") && i.id.endsWith("-plus")).map((i: any) => i.id);
    expect(ids).toEqual(["st-md-drive-plus", "st-md-inbox-plus", "st-md-memories-plus"]);
    const click = (row: number, id: string) => settled((cx) => control(rows[row], id)!.click!(null, cx));

    await click(0, "st-md-drive-plus");
    expect(JSON.parse(disk.raw!)).toEqual({ drive: { reader: { width: 900, text_size: 16 } }, markdown: { inbox: 11 } });
    await click(1, "st-md-inbox-plus");
    await click(1, "st-md-inbox-plus");
    expect(JSON.parse(disk.raw!).markdown, "back at its default, the key goes").toBeUndefined();
  } finally {
    record = false;
    featureList = [];
  }
});

const pluginRow = (over: any = {}) => ({ machine: "local", name: "standup", collection: "team", origin: "collection", version: "1.2.0", description: "A digest.", path: "/p", enabled: false, can_toggle: true, new: false, state: "disabled", problems: [], ...over });
const pluginLists = (plugins: any[], collections: any[] = [{ machine: "local", name: "team", path: "/p", own: false, problems: [], plugins: plugins.length }], machines: any[] = [{ name: "local", state: "connected" }]) => {
  daemonAnswers["plugin.list"] = { ok: true, result: { plugins, machines } };
  daemonAnswers["plugin_collection.list"] = { ok: true, result: { collections, machines } };
};
const drain = () => new Promise((resolve) => setTimeout(resolve, 0)).then(() => { clickStale = false; });

test("the Plugins page reads every machine once, and again only when the counter moves", async () => {
  daemonCalls.length = 0;
  pluginsChanged = 3;
  pluginLists([pluginRow()]);
  try {
    const view = new Settings();
    Object.assign(view, { section: "plugins", pluginData: null, pluginsSeen: null, pluginToken: 0, pluginPending: {}, pluginMachine: {}, navPlugins: null });
    const cx = plainCx;
    view.readShownSection(cx);
    await drain();
    expect(daemonCalls).toContainEqual(["plugin.list", {}]);
    expect(daemonCalls).toContainEqual(["plugin_collection.list", {}]);
    expect(view.pluginData.plugins).toHaveLength(1);
    daemonCalls.length = 0;
    view.pluginsSection({}, cx);
    expect(daemonCalls).toEqual([]);
    pluginsChanged = 4;
    view.pluginsSection({}, cx);
    view.pluginsSection({}, cx);
    await drain();
    expect(daemonCalls.filter(([m]) => m === "plugin.list")).toHaveLength(1);
  } finally {
    daemonAnswers = {};
    pluginsChanged = 0;
  }
});

test("a plugin switch goes to the machine of its row, and a refusal reverts it with one toast", async () => {
  daemonCalls.length = 0;
  resetDisk(null);
  const row = pluginRow({ machine: "box" });
  pluginLists([row], [{ machine: "box", name: "team", path: "/p", own: false, problems: [], plugins: 1 }], [{ name: "local", state: "connected" }, { name: "box", state: "connected" }]);
  try {
    const view = new Settings();
    Object.assign(view, { section: "plugins", pluginData: null, pluginsSeen: null, pluginToken: 0, pluginPending: {}, pluginMachine: {}, navPlugins: null });
    const cx = plainCx;
    view.togglePlugin(row, cx);
    expect(view.pluginPending["box/standup"]).toBe(true);
    await drain();
    expect(daemonCalls).toContainEqual(["plugin.enable", { machine: "box", plugin: "standup" }]);
    expect(disk.toasts).toEqual([]);
    expect(view.pluginPending).toEqual({});

    daemonAnswers["plugin.enable"] = { ok: false, error: { kind: "invalid", message: "Plugin standup has a problem that blocks it." } };
    view.togglePlugin(row, cx);
    await drain();
    expect(disk.toasts).toEqual([{ title: "Couldn't change the plugin", body: "Plugin standup has a problem that blocks it. Nothing changed.", level: "needs" }]);
    expect(view.pluginPending).toEqual({});
  } finally {
    daemonAnswers = {};
  }
});

test("the Plugins page lists each plugin once with its switch, and its page shows the problems of the machine picked", async () => {
  pluginLists(
    [
      pluginRow({ path: "/p/standup" }),
      pluginRow({ machine: "box", new: true, problems: [{ kind: "job", message: "it panicked", piece: "workflow:sweep" }] }),
      pluginRow({ name: "ktrlr", collection: null, origin: "built-in", can_toggle: false, enabled: true, path: "/data/built-in/ktrlr" }),
    ],
    [{ machine: "local", name: "team", path: "/p", own: true, problems: [{ kind: "index", message: "bad index" }], plugins: 1 }],
    [{ name: "local", state: "connected" }, { name: "box", state: "offline", error: "ssh timed out" }],
  );
  record = true;
  try {
    const view = pluginsView();
    view.readShownSection(plainCx);
    await drain();
    const tree = view.pluginsSection({}, plainCx);
    const installed = texts(control(tree, "st-pblock-installed")!);
    expect(installed.filter((x) => x === "standup"), "one row per plugin, not per machine").toHaveLength(1);
    expect(control(tree, "st-plugin-local/standup"), "its switch is the picked machine's").toBeDefined();
    expect(control(tree, "st-plugin-box/standup")).toBeUndefined();
    expect(texts(control(tree, "st-plugin-local/ktrlr")!), "a built-in plugin has no switch").toEqual(["Always on"]);
    expect(installed.indexOf("standup"), "built-in plugins sort last").toBeLessThan(installed.indexOf("ktrlr"));
    expect(["Folder", "Git"].filter((w) => installed.includes(w)), "only the bands that hold a plugin show").toEqual(["Folder"]);
    expect(installed).toContain("Built-in");
    expect(control(tree, "st-pband-git"), "no Git band without an installed copy").toBeUndefined();
    expect(texts(control(tree, "st-pband-folder-about")!)).toEqual(["Edits apply at once. Run git pull in the folder to get changes."]);
    expect(texts(control(tree, "st-pband-folder-team")!).slice(0, 3), "the label, the collection and its count").toEqual(["Folder", "team", "1"]);
    expect(texts(control(tree, "st-pband-folder-team-path")!)).toEqual(["/p"]);
    expect(control(tree, "st-pband-folder-team-open"), "Open folder for a folder on this computer").toBeDefined();
    expect(control(tree, "st-pband-built-in-actions"), "built-in has no actions").toBeDefined();
    expect(texts(control(tree, "st-pband-built-in")!).filter((x) => x === "Folder" || x === "Git")).toEqual([]);
    const needs = texts(control(tree, "st-pblock-needs")!);
    expect(needs).toContain("standup has a problem on box: workflow:sweep: it panicked");
    expect(needs).toContain("The team folder on this computer has a problem: bad index");
    expect(needs, "a plugin with a problem is not also listed as new").not.toContain("standup is new on box: off until you turn it on.");
    expect(texts(tree), "an unreachable machine is the page's footer strip, not a block").not.toContain("Couldn't connect to box");

    Object.assign(view, { handle: { focus: () => {} }, picking: null, installConfirm: null, retrust: {}, inputEdit: null });
    control(tree, "st-plugin-gear-standup")!.click!(null, plainCx);
    expect([view.section, view.pluginMachine.standup], "the gear opens the page on the picked machine").toEqual(["plugin:standup", "local"]);
    view.section = "plugins";
    control(tree, "st-need-open-box/standup")!.click!(null, plainCx);
    expect([view.section, view.pluginMachine.standup]).toEqual(["plugin:standup", "box"]);
    const page = texts(pageOf(view.pluginPage({}, "standup", plainCx)));
    expect(page, "the machine with the problem shows first").toContain("workflow:sweep: it panicked");
    expect(page).toContain("New on box: off until you turn it on.");
    expect(page, "the footer strip is the shell's, not the page's").not.toContain("Couldn't connect to box");
    const built = texts(pageOf(view.pluginPage({}, "ktrlr", plainCx)));
    expect(built).toContain("/data/built-in/ktrlr");
    expect(built).not.toContain("On this machine");
  } finally {
    record = false;
    daemonAnswers = {};
  }
});

test("the Plugins header shows the machine picker only with more than one machine, and Add plugin... opens the dialog on the machine picked", async () => {
  pluginLists([pluginRow({ enabled: true })]);
  record = true;
  try {
    const view = pluginsView();
    view.readShownSection(plainCx);
    await drain();
    let tree = view.pluginsSection({}, plainCx);
    const header = texts(control(tree, "st-plugins-header")!);
    expect(header).toEqual(["Plugins", "Add plugin...", "Plugins from a source you haven't trusted stay off on this computer."]);
    expect(control(tree, "st-plugins-machine"), "no picker for one machine").toBeUndefined();
    control(tree, "st-plugins-add")!.click!(null, plainCx);
    expect([view.section, view.addPlugin.step, view.addPlugin.machine]).toEqual(["plugins", "source", "local"]);
    view.closeAddPlugin();

    const machines = [{ name: "local", state: "connected" }, { name: "box", state: "connected" }, { name: "far", state: "offline", error: "ssh timed out" }];
    pluginLists([pluginRow({ enabled: true }), pluginRow({ name: "other", enabled: false }), pluginRow({ machine: "box", enabled: false })], undefined, machines);
    view.section = "plugins";
    view.loadPlugins(plainCx);
    await drain();
    tree = view.pluginsSection({}, plainCx);
    expect(texts(control(tree, "st-plugins-machine")!), "the picker names the machine shown").toEqual(["This computer"]);
    control(tree, "st-plugins-machine")!.click!(null, plainCx);
    tree = view.pluginsSection({}, plainCx);
    expect(texts(control(tree, "st-plugins-machine-list")!), "each machine with how many of its plugins are on").toEqual(["This computer · 1 of 2 on", "box · 0 of 1 on", "far · Couldn't connect"]);
    control(tree, "st-plugins-machine-box")!.click!(null, plainCx);
    expect(view.pluginsMachine).toBe("box");
    tree = view.pluginsSection({}, plainCx);
    expect(texts(control(tree, "st-plugins-rule")!)).toEqual(["Plugins from a source you haven't trusted stay off on box."]);
    control(tree, "st-plugins-add")!.click!(null, plainCx);
    expect([view.section, view.addPlugin.machine], "Add plugin... reads sources on the machine shown").toEqual(["plugins", "box"]);
  } finally {
    record = false;
    daemonAnswers = {};
  }
});

test("Installed has a gear and a switch per plugin for the machine picked, and a plugin that machine lacks keeps its row, faded, with a switch that can't be clicked", async () => {
  daemonCalls.length = 0;
  const machines = [{ name: "local", state: "connected" }, { name: "box", state: "connected" }];
  pluginLists([
    pluginRow({ name: "standup", enabled: true }),
    pluginRow({ name: "standup", machine: "box", enabled: false }),
    pluginRow({ name: "only-box", machine: "box", enabled: true }),
  ], undefined, machines);
  record = true;
  try {
    const view = pluginsView();
    view.readShownSection(plainCx);
    await drain();
    let tree = view.pluginsSection({}, plainCx);
    expect(control(tree, "st-plugin-gear-only-box"), "every row has a gear").toBeDefined();
    expect(control(tree, "st-plugin-gear-standup")!.tip).toBe("standup settings");
    expect(control(tree, "st-plugin-only-box-slot")).toBeUndefined();
    const missing = control(tree, "st-plugin-local/only-box-slot")!;
    expect(missing.tip, "a faded switch says why").toBe("Not on this computer");
    expect(control(tree, "st-plugin-local/only-box")!.click, "and takes no click").toBeUndefined();
    expect(texts(control(tree, "st-plugin-about-only-box")!)).toEqual(["Not on this computer."]);
    control(tree, "st-plugin-gear-only-box")!.click!(null, plainCx);
    expect([view.section, view.pluginMachine["only-box"]], "its gear opens the machine that has it").toEqual(["plugin:only-box", "box"]);
    view.section = "plugins";

    control(tree, "st-plugin-local/standup")!.click!(null, plainCx);
    await drain();
    expect(daemonCalls).toContainEqual(["plugin.disable", { machine: "local", plugin: "standup" }]);

    view.pickPluginsMachine("box", plainCx);
    tree = view.pluginsSection({}, plainCx);
    expect(typeof control(tree, "st-plugin-box/only-box-slot")!.tip, "on box it has a live switch, with no reason").not.toBe("string");
    expect(control(tree, "st-plugin-box/only-box")!.click).toBeDefined();
    daemonCalls.length = 0;
    control(tree, "st-plugin-box/standup")!.click!(null, plainCx);
    await drain();
    expect(daemonCalls).toContainEqual(["plugin.enable", { machine: "box", plugin: "standup" }]);
  } finally {
    record = false;
    daemonAnswers = {};
  }
});

test("machines that did not answer are one footer strip under the page of every plugin page, not part of the page", async () => {
  const machines = [{ name: "local", state: "connected" }, { name: "box", state: "connected" }, { name: "far", state: "error", error: "timed out" }];
  pluginLists([pluginRow({ enabled: true })], undefined, machines);
  record = true;
  try {
    const view = pluginsView();
    view.readShownSection(plainCx);
    await drain();
    for (const section of ["plugins", "plugin:standup"]) {
      view.section = section;
      const strip = view.pageStrip({})!;
      expect(strip.id, section).toBe("st-plugins-down");
      expect(texts(strip)).toEqual(["Couldn't connect to far"]);
      expect(strip.tip, "the error waits on hover").toBe("Couldn't connect to far: timed out");
    }
    view.section = "look";
    expect(view.pageStrip({}), "a page with no plugin data has no strip").toBeNull();

    view.section = "plugins";
    expect(texts(view.pluginsSection({}, plainCx))).not.toContain("Couldn't connect to far");
    expect(control(view.pluginsSection({}, plainCx), "st-plugins-down")).toBeUndefined();
    expect(control(pageOf(view.pluginPage({}, "standup", plainCx)), "st-ppage-down")).toBeUndefined();

    pluginLists([pluginRow({ enabled: true })], undefined, [...machines, { name: "gone", state: "offline" }]);
    view.loadPlugins(plainCx);
    await drain();
    expect(texts(view.pageStrip({})!)).toEqual(["2 machines unreachable"]);

    pluginLists([pluginRow({ enabled: true })]);
    view.loadPlugins(plainCx);
    await drain();
    expect(view.pageStrip({}), "nothing down, no strip").toBeNull();
  } finally {
    record = false;
    daemonAnswers = {};
  }
});

const jobRow = (over: any = {}) => ({ machine: "local", plugin: "standup", job: "workflow:digest", kind: "workflow", title: "Digest", on: true, new: false, stopped: null, ...over });


test("a plugin's jobs show where they run on its page, a new one waits in Needs you with Show, and a switch goes to its machine", async () => {
  daemonCalls.length = 0;
  resetDisk(null);
  const machines = [{ name: "local", state: "connected" }, { name: "box", state: "connected" }];
  pluginLists([pluginRow({ enabled: true }), pluginRow({ machine: "box", enabled: true })], undefined, machines);
  daemonAnswers["plugin_job.list"] = {
    ok: true,
    result: {
      jobs: [
        jobRow(),
        jobRow({ machine: "box", on: false, new: true, new_reason: "folder", trigger: "GitHub every 5m" }),
        jobRow({ job: "schedule:standup:standup#daily", kind: "schedule", title: "Daily in Standup", on: false, trigger: "Weekdays at 9:00" }),
        jobRow({ machine: "box", plugin: null, job: "schedule:/x/gtm#daily", kind: "schedule", title: "Daily in GTM", on: false, new: true }),
      ],
      machines,
    },
  };
  record = true;
  try {
    const view = pluginsView();
    const cx = plainCx;
    view.readShownSection(cx);
    await drain();
    expect(daemonCalls).toContainEqual(["plugin_job.list", {}]);
    const tree0 = view.pluginsSection({}, cx);
    const overview = texts(tree0);
    expect(overview, "jobs are not listed on the overview").not.toContain("Jobs by machine");
    expect(overview).not.toContain("Workflow · Runs on this computer");
    const needs = texts(control(tree0, "st-pblock-needs")!);
    expect(needs).toContain("standup has a new workflow on box, Digest: off until you turn it on.");
    expect(needs, "a job of no plugin still waits, with no page to Show").toContain("New schedule on box, Daily in GTM: off until you turn it on.");
    expect(control(tree0, "st-need-show-box/schedule:/x/gtm#daily")).toBeUndefined();
    expect(texts(control(tree0, "st-need-show-box/workflow:digest")!)).toEqual(["Show"]);
    expect(control(tree0, "st-need-j-box/workflow:digest-text")!.tip, "the daemon's reason waits in the tooltip").toBe("It appeared in standup's folder, by a sync or an edit, and nobody has switched it on box yet.");
    expect(control(tree0, "st-need-j-box/schedule:/x/gtm#daily-text")!.tip, "a daemon without a reason says only that it waits").toBe("Nobody has switched it on box yet.");
    control(tree0, "st-need-show-box/workflow:digest")!.click!(null, cx);
    expect([view.section, view.pluginMachine.standup, view.reveal], "Show opens the plugin's page on that machine at its jobs").toEqual(["plugin:standup", "box", { id: "standup", anchor: "jobs" }]);
    view.reveal = null;
    const pageTree = pageOf(view.pluginPage({}, "standup", cx));
    const text = [...renderedItems(pageTree)].filter((item): item is string => typeof item === "string");
    expect(text, "the second line says what the job is, what starts it and, on the picked machine, that it waits").toContain("Workflow · GitHub every 5m · New on box: off until you turn it on");
    expect(text, "a job the picked machine lacks still says what starts it").toContain("Schedule · Weekdays at 9:00");
    expect(control(pageTree, "st-job-box/workflow:digest"), "one switch per job, for the picked machine").toBeDefined();
    expect(control(pageTree, "st-job-local/workflow:digest"), "none for the other machines").toBeUndefined();
    expect(text, "no per-machine table head").not.toContain("Job");
    expect(control(pageTree, "st-job-about-workflow:digest")!.tip, "the daemon's reason waits in the tooltip").toBe("It appeared in standup's folder, by a sync or an edit, and nobody has switched it on box yet.");
    expect(control(pageTree, "st-job-box/schedule:standup:standup#daily-slot")?.tip, "a job the picked machine lacks keeps its faded switch").toBe("Not on box");

    daemonCalls.length = 0;
    view.toggleJob(jobRow({ machine: "box", on: false, new: true }), cx);
    expect(view.jobPending["box/workflow:digest"]).toBe(true);
    await drain();
    expect(daemonCalls).toContainEqual(["plugin_job.set", { machine: "box", job: "workflow:digest", on: true }]);
    expect(view.jobPending).toEqual({});

    daemonAnswers["plugin_job.set"] = { ok: false, error: { kind: "not_found", message: "no job workflow:digest on box" } };
    view.toggleJob(jobRow({ machine: "box", on: false }), cx);
    await drain();
    expect(disk.toasts).toEqual([{ title: "Couldn't change the job", body: "no job workflow:digest on box. Nothing changed.", level: "needs" }]);
  } finally {
    record = false;
    daemonAnswers = {};
  }
});

// A switch on the plugin pages, driven through a fake daemon that keeps the state: the face shows where it is going at once, a
// second click while it goes does nothing, and once the write lands the face shows what the daemon answers on the next read.
const faceOf = (tree: Rendered, id: string) => (control(tree, `${id}-face`) as any)?.on;

async function switchRoundTrip(name: string, o: {
  view: any;
  draw: () => Rendered;
  id: (on: boolean) => string;
  setOp: (on: boolean) => string;
  sent: (on: boolean) => any;
  flipOutside: () => void;
}) {
  const { view, draw, id, setOp, sent } = o;
  for (const want of [true, false]) {
    const op = setOp(want);
    const before = daemonCalls.filter(([m]) => m === op).length;
    const tree = draw();
    await drain();
    control(tree, id(!want))!.click!(null, plainCx);
    expect(faceOf(draw(), id(!want)), `${name}: the face shows ${want} while it goes`).toBe(want);
    // The same click again before the write lands: a second event in the host, with the pending state still up.
    control(tree, id(!want))!.click?.(null, asyncCx);
    await drain();
    await drain();
    const sets = daemonCalls.filter(([m]) => m === op).slice(before);
    expect(sets, `${name}: one write per click, and none while one goes`).toEqual([[op, sent(want)]]);
    expect(faceOf(draw(), id(want)), `${name}: after the write it shows what the daemon reads`).toBe(want);
  }
  o.flipOutside();
  pluginsChanged++;
  draw();
  await drain();
  await drain();
  expect(faceOf(draw(), id(true)), `${name}: a change from elsewhere shows after the next read`).toBe(true);
  void view;
}

test("every switch on the plugin pages takes a click, ignores a second one while it goes, and shows the daemon's state after", async () => {
  daemonCalls.length = 0;
  resetDisk(null);
  // A default plugin other than scratch: its workflows keep bare ids.
  const state = { plugin: false, job: false, jobNew: true, flag: false };
  const plugin = () => pluginRow({ name: "core", enabled: state.plugin, state: state.plugin ? "ok" : "disabled" });
  daemonAnswers["plugin.list"] = () => ({ ok: true, result: { plugins: [plugin()], machines: [{ name: "local", state: "connected" }] } });
  daemonAnswers["plugin_collection.list"] = { ok: true, result: { collections: [{ machine: "local", name: "team", path: "/p", own: true, problems: [], plugins: 1 }], machines: [{ name: "local", state: "connected" }] } };
  daemonAnswers["plugin.enable"] = () => { state.plugin = true; return { ok: true, result: plugin() }; };
  daemonAnswers["plugin.disable"] = () => { state.plugin = false; return { ok: true, result: plugin() }; };
  const job = () => jobRow({ plugin: "core", job: "workflow:github", title: "GitHub", on: state.job, new: state.jobNew });
  daemonAnswers["plugin_job.list"] = () => ({ ok: true, result: { jobs: [job()], machines: [{ name: "local", state: "connected" }] } });
  daemonAnswers["plugin_job.set"] = (input: any) => { state.job = input.on; state.jobNew = false; return { ok: true, result: job() }; };
  const input = () => ({ machine: "local", plugin: "core", key: "loud", type: "bool", set: true, env: "KTRLR_INPUT_LOUD", title: "Loud", default: false, value: state.flag });
  daemonAnswers["plugin_input.list"] = () => ({ ok: true, result: { inputs: [input()], machines: [{ name: "local", state: "connected" }] } });
  daemonAnswers["plugin_input.set"] = (i: any) => { state.flag = i.value; return { ok: true, result: input() }; };
  record = true;
  try {
    const view = pluginsView();
    view.readShownSection(plainCx);
    await drain();
    const overview = () => view.pluginsSection({}, plainCx);
    const page = () => pageOf(view.pluginPage({}, "core", plainCx));

    expect(control(overview(), "st-need-j-local/workflow:github"), "a new job waits in Needs you").toBeDefined();
    control(page(), "st-job-local/workflow:github")!.click!(null, plainCx);
    await drain();
    await drain();
    expect(control(overview(), "st-need-j-local/workflow:github"), "turning it on clears it from Needs you").toBeUndefined();
    expect(faceOf(page(), "st-job-local/workflow:github")).toBe(true);
    state.job = false;
    pluginsChanged++;
    page();
    await drain();

    await switchRoundTrip("job", { view, draw: page, id: () => "st-job-local/workflow:github", setOp: () => "plugin_job.set", sent: (on) => ({ machine: "local", job: "workflow:github", on }), flipOutside: () => { state.job = true; } });
    await switchRoundTrip("Installed row", { view, draw: overview, id: () => "st-plugin-local/core", setOp: (on) => (on ? "plugin.enable" : "plugin.disable"), sent: () => ({ machine: "local", plugin: "core" }), flipOutside: () => { state.plugin = true; } });
    state.plugin = false;
    pluginsChanged++;
    page();
    await drain();
    await drain();
    await switchRoundTrip("plugin", { view, draw: page, id: () => "st-plugin-local/core", setOp: (on) => (on ? "plugin.enable" : "plugin.disable"), sent: () => ({ machine: "local", plugin: "core" }), flipOutside: () => { state.plugin = true; } });
    await switchRoundTrip("bool input", { view, draw: page, id: () => "st-input-sw-local/core/loud", setOp: () => "plugin_input.set", sent: (on) => ({ machine: "local", plugin: "core", key: "loud", value: on }), flipOutside: () => { state.flag = true; } });
  } finally {
    record = false;
    daemonAnswers = {};
  }
});

const installedRow = (over: any = {}) => pluginRow({ name: "graveyard", collection: "hay-kot", origin: "installed", version: "0.1.0", enabled: true, state: "ok", installed: { source: "https://github.com/hay-kot/plugins", plugin: "graveyard", git_ref: "graveyard-v0.1.0", commit: "abcdef123", pinned: true, live_chats: [] }, ...over });
// A plugin page is the body's list of sections; the tests read it as one tree.
const pageOf = (items: Rendered[]) => ({ items }) as Rendered;
const texts = (tree: Rendered) => [...renderedItems(tree)].filter((item): item is string => typeof item === "string");
const pluginsView = () => {
  const view = new Settings();
  Object.assign(view, {
    section: "plugins", pluginData: null, pluginsSeen: null, pluginToken: 0, pluginPending: {}, pluginMachine: {}, pluginsMachine: null, picking: null, jobPending: {}, installBusy: {}, trustOpen: {}, installConfirm: null, retrust: {},
    inputEdit: null, inputBusy: {}, inboxChoices: {}, versionChoices: {}, handle: { focus: () => {}, is_focused: () => true }, inputField: fakeField(), titleInput: fakeField(), titleEdit: null, pieces: {},
    addPlugin: null, addToken: 0, addAsk: false, addSourceField: fakeField(), addRefField: fakeField(),
  });
  return view;
};
function fakeField() {
  let text = "";
  return { value: () => text, set_value: (next: string) => { text = next; }, set_selected_range: () => {}, focus: () => {} };
}
// The cx a spawned body gets lasts across awaits. A click's cx does not: the host reports a stale-context error when one is used
// after an await, so this one throws then too, and a handler that keeps it fails the test instead of looking fine.
const asyncCx: any = { notify: () => {}, spawn: (task: (cx: unknown) => Promise<void>) => task(asyncCx), timer: { after: () => {} } };
let clickStale = false;
const stale = () => {
  if (clickStale) throw new Error("a click's cx was used after an await: take the cx cx.spawn hands its body");
};
const plainCx = {
  notify: stale,
  spawn: (task: (cx: unknown) => Promise<void>) => {
    stale();
    // The body's awaits resume in microtasks; the click is over by then. drain() ends the click's turn, as the next event would.
    queueMicrotask(() => { clickStale = true; });
    return task(asyncCx);
  },
};
beforeEach(() => { clickStale = false; });

test("a problem on one of two machines is one Needs-you line with its machine in the sentence, and Open shows its page there", async () => {
  pluginLists(
    [pluginRow({ enabled: true }), pluginRow({ machine: "box", enabled: true, problems: [{ kind: "plugin_yaml", message: "plugin.yaml: bad input" }, { kind: "job", message: "it panicked", piece: "workflow:sweep" }] })],
    undefined,
    [{ name: "local", state: "connected" }, { name: "box", state: "connected" }],
  );
  record = true;
  try {
    const view = pluginsView();
    view.readShownSection(plainCx);
    await drain();
    const tree = view.pluginsSection({}, plainCx);
    const needs = control(tree, "st-pblock-needs")!;
    const lines = [...renderedItems(needs)].filter((item): item is Rendered => typeof item !== "string" && typeof item.id === "string" && /^st-need-p-[^/]+\/[^/]+$/.test(item.id) && !item.id.endsWith("-text"));
    expect(lines.map((r) => r.id)).toEqual(["st-need-p-box/standup"]);
    expect(texts(lines[0]), "one sentence and one button").toEqual(["standup has a problem on box: plugin.yaml: bad input (1 more)", "Open"]);
    expect(texts(needs)).toEqual(["Needs you", "1", "standup has a problem on box: plugin.yaml: bad input (1 more)", "Open"]);

    control(tree, "st-need-open-box/standup")!.click!(null, plainCx);
    expect(view.section).toBe("plugin:standup");
    expect(view.pluginMachine.standup).toBe("box");

    pluginLists([pluginRow({ enabled: true })]);
    view.loadPlugins(plainCx);
    await drain();
    const quiet = view.pluginsSection({}, plainCx);
    expect(control(quiet, "st-pblock-needs"), "the block, heading and all, is gone when nothing waits").toBeUndefined();
    expect(texts(quiet)).not.toContain("Needs you");
  } finally {
    record = false;
    daemonAnswers = {};
  }
});

test("a one-machine Needs-you line leaves the machine out, and a new plugin and a collection problem each get a line", async () => {
  pluginLists(
    [pluginRow({ name: "fresh", new: true, enabled: false }), pluginRow({ name: "broken", can_toggle: false, state: "problem", problems: [{ kind: "plugin_yaml", message: "bad yaml" }] })],
    [{ machine: "local", name: "team", path: "/p", own: false, problems: [{ kind: "index", message: "bad index" }], plugins: 2 }],
  );
  record = true;
  try {
    const view = pluginsView();
    view.readShownSection(plainCx);
    await drain();
    const tree = view.pluginsSection({}, plainCx);
    expect(texts(control(tree, "st-pblock-needs")!)).toEqual([
      "Needs you", "3",
      "broken doesn't load: bad yaml", "Open",
      "The team folder has a problem: bad index",
      "fresh is new here: off until you turn it on.", "Show",
    ]);
    control(tree, "st-need-show-local/fresh")!.click!(null, plainCx);
    expect([view.section, view.pluginMachine.fresh]).toEqual(["plugin:fresh", "local"]);
  } finally {
    record = false;
    daemonAnswers = {};
  }
});

const dialogText = (view: any) => texts(view.addPluginLayer({}));
const dialog = (view: any) => view.addPluginLayer({}) as Rendered;
const key = (view: any, name: string, modifiers: Record<string, boolean> = {}) => view.addPluginKey({ key: name, modifiers }, plainCx);
const hayKot = { machine: "box", source: "https://github.com/hay-kot/plugins", key: "github.com/hay-kot/plugins", name: "hay-kot", trusted: false, pending: [], waiting: [], installed: [], removed: [] };
const boxMachines = [{ name: "local", state: "connected" }, { name: "box", state: "connected" }];
const labAdds = {
  workspaces: [{ name: "lab", command: "claude" }], workflows: [{ name: "sweep", nodes: ["chat", "cron"] }], schedules: [], mcps: [], mods: [], skills: [], bin: ["bin/lab"], requires: ["feed@hay-kot"],
  summary: { lines: ["1 workspace: lab.", "1 workflow: sweep.", "1 command: lab."], risks: ["Workflow sweep starts on its own, on a schedule."], commands: [{ workspace: "lab", command: "claude" }] },
};
const catalogOf = (over: any = {}) => ({ machine: "box", source: hayKot.source, name: "hay-kot", kind: "collection", commit: "0123456789abcdef", trusted: false, plugins: [
  { name: "graveyard", title: "Graveyard", spec: "graveyard@" + hayKot.source, description: "Sweeps old branches.", version: "0.2.0", installed: "graveyard" },
  { name: "lab", spec: "lab@" + hayKot.source, description: "Runs experiments.", version: "1.0.0", installed: null, adds: labAdds },
  { name: "feed", spec: "feed@" + hayKot.source, description: "Reads feeds.", version: null, installed: null, adds: { workspaces: [], workflows: [], schedules: [], mcps: [], mods: [], skills: [], bin: [], requires: [], summary: { lines: [], risks: [], commands: [] } } },
  { name: "elsewhere", spec: "", description: "", version: null, installed: null, problem: "its path is outside the repository" },
], ...over });

async function addView(machines: any[] = boxMachines, plugins: any[] = [pluginRow({ enabled: true })]) {
  daemonCalls.length = 0;
  resetDisk(null);
  pluginLists(plugins, undefined, machines);
  const view = pluginsView();
  view.readShownSection(plainCx);
  await drain();
  return view;
}

test("Add plugin... opens the source step on the machine the page shows, with a picker only for several machines and Read off until a source is typed", async () => {
  record = true;
  try {
    const view = await addView();
    view.pickPluginsMachine("box", plainCx);
    control(view.pluginsSection({}, plainCx), "st-plugins-add")!.click!(null, plainCx);
    expect([view.addPlugin.step, view.addPlugin.machine]).toEqual(["source", "box"]);
    expect(texts(dialog(view))).toEqual(expect.arrayContaining(["Add plugin", "Machine", "box", "Source", "Ref (optional)", "Cancel", "Read"]));
    expect(texts(control(dialog(view), "st-add-source-hint")!)).toEqual(["A git URL (https or ssh), github.com/owner/repo, or a folder on box."]);
    expect(control(dialog(view), "st-add-primary")!.click, "nothing typed, nothing to read").toBeUndefined();
    view.addSourceField.set_value(hayKot.source);
    expect(control(dialog(view), "st-add-primary")!.click).toBeDefined();

    const single = await addView([{ name: "local", state: "connected" }]);
    single.openAddPlugin(plainCx);
    expect(control(dialog(single), "st-add-machine"), "one machine needs no picker").toBeUndefined();
    expect(texts(dialog(single))).not.toContain("Machine");
    control(dialog(single), "st-add-cancel")!.click!(null, plainCx);
    expect(single.addPlugin, "Cancel closes the dialog").toBeNull();
    expect(single.addPluginLayer({})).toBeNull();
  } finally {
    record = false;
    daemonAnswers = {};
  }
});

test("the dialog's machine picker moves the read to another machine and known sources of that machine read in one click", async () => {
  record = true;
  try {
    const view = await addView();
    daemonAnswers["plugin_source.list"] = { ok: true, result: { sources: [hayKot, { ...hayKot, machine: "local", source: "/srv/mine", key: "/srv/mine", name: "mine", trusted: true }], machines: boxMachines } };
    view.loadPlugins(plainCx);
    await drain();
    view.openAddPlugin(plainCx);
    expect(control(dialog(view), "st-add-known-/srv/mine"), "a source of this computer").toBeDefined();
    expect(control(dialog(view), "st-add-known-github.com/hay-kot/plugins"), "one of box is not offered on this computer").toBeUndefined();
    control(dialog(view), "st-add-machine")!.click!(null, plainCx);
    control(dialog(view), "st-add-machine-box")!.click!(null, plainCx);
    expect(view.addPlugin.machine).toBe("box");
    daemonAnswers["plugin.catalog"] = { ok: true, result: catalogOf() };
    control(dialog(view), "st-add-known-github.com/hay-kot/plugins")!.click!(null, plainCx);
    await drain();
    expect(daemonCalls).toContainEqual(["plugin.catalog", { machine: "box", source: hayKot.source }]);
    expect(view.addSourceField.value()).toBe(hayKot.source);
    expect(view.addPlugin.step).toBe("pick");
  } finally {
    record = false;
    daemonAnswers = {};
  }
});

test("a read that fails stays on the source step with the error in the band and what was typed", async () => {
  record = true;
  try {
    const view = await addView();
    view.openAddPlugin(plainCx);
    daemonAnswers["plugin.catalog"] = { ok: false, error: { kind: "invalid", message: "No plugins here: github.com/acme/notes has no ktrlr-plugins.yaml.", hint: "check the ref" } };
    view.addSourceField.set_value("github.com/acme/notes");
    view.addRefField.set_value(" nope ");
    control(dialog(view), "st-add-primary")!.click!(null, plainCx);
    await drain();
    expect(daemonCalls).toContainEqual(["plugin.catalog", { machine: "local", source: "github.com/acme/notes", ref: "nope" }]);
    expect(view.addPlugin.step).toBe("source");
    expect(texts(control(dialog(view), "st-add-error")!)).toEqual(["No plugins here: github.com/acme/notes has no ktrlr-plugins.yaml. check the ref."]);
    expect([view.addSourceField.value(), view.addRefField.value()], "the typed text is kept").toEqual(["github.com/acme/notes", " nope "]);
    expect(control(dialog(view), "st-add-primary")!.click, "Read works again").toBeDefined();
  } finally {
    record = false;
    daemonAnswers = {};
  }
});

test("the pick step lists each plugin with its switch and the daemon's summary, counts the picks in the primary, and Trust and install sends trust: true once per plugin", async () => {
  record = true;
  try {
    const view = await addView();
    view.openAddPlugin(plainCx);
    daemonAnswers["plugin.catalog"] = { ok: true, result: catalogOf({ ref: "next" }) };
    view.addSourceField.set_value(hayKot.source);
    view.addRefField.set_value("next");
    control(dialog(view), "st-add-primary")!.click!(null, plainCx);
    await drain();
    expect(view.addPlugin.step).toBe("pick");
    const text = dialogText(view);
    expect(text).toContain(hayKot.source + "#next @ 0123456789ab · on this computer");
    expect(text, "the same summary as the trust card").toEqual(expect.arrayContaining(["1 workspace: lab.", "1 command: lab.", "Workflow sweep starts on its own, on a schedule.", "Needs plugin feed@hay-kot.", "Details", "Sweeps old branches.", "its path is outside the repository"]));
    expect(text).toContain("This computer doesn't trust this source yet. Its workflows, schedules and commands run there once installed.");
    expect(control(dialog(view), "st-add-installed-graveyard"), "an installed plugin says so").toBeDefined();
    expect(control(dialog(view), "st-add-sw-graveyard"), "and has no switch").toBeUndefined();
    expect(control(dialog(view), "st-add-sw-elsewhere"), "neither has one that can't install").toBeUndefined();
    expect(texts(control(dialog(view), "st-add-footer")!), "Back replaces Cancel").toEqual(["Back", "Trust and install 0"]);
    expect(control(dialog(view), "st-add-primary")!.click, "no pick, no install").toBeUndefined();

    control(dialog(view), "st-add-sw-lab")!.click!(null, plainCx);
    control(dialog(view), "st-add-sw-feed")!.click!(null, plainCx);
    expect(control(dialog(view), "st-add-sw-lab-face")).toMatchObject({ on: true });
    expect(texts(control(dialog(view), "st-add-primary")!)).toEqual(["Trust and install 2"]);
    control(dialog(view), "st-add-sw-feed")!.click!(null, plainCx);
    expect(texts(control(dialog(view), "st-add-primary")!)).toEqual(["Trust and install 1"]);
    control(dialog(view), "st-add-sw-feed")!.click!(null, plainCx);

    daemonAnswers["plugin.install"] = { ok: true, result: { machine: "local", plugin: "x", row: {} } };
    daemonCalls.length = 0;
    control(dialog(view), "st-add-primary")!.click!(null, plainCx);
    await drain();
    expect(daemonCalls.filter(([m]) => m === "plugin.install")).toEqual([
      ["plugin.install", { machine: "local", spec: "lab@" + hayKot.source, trust: true }],
      ["plugin.install", { machine: "local", spec: "feed@" + hayKot.source, trust: true }],
    ]);
    expect(view.addPlugin, "every call went through: the dialog closes").toBeNull();
    expect(daemonCalls.some(([m]) => m === "plugin.list"), "and the lists are read again").toBe(true);

    view.openAddPlugin(plainCx);
    daemonAnswers["plugin.catalog"] = { ok: true, result: catalogOf({ trusted: true, plugins: catalogOf().plugins.slice(1, 2) }) };
    view.addSourceField.set_value(hayKot.source);
    control(dialog(view), "st-add-primary")!.click!(null, plainCx);
    await drain();
    expect(texts(control(dialog(view), "st-add-primary")!), "one plugin to pick is on already, and a trusted source says Install").toEqual(["Install 1"]);
    expect(dialogText(view)).not.toContain("Trust and install 1");
    daemonCalls.length = 0;
    control(dialog(view), "st-add-primary")!.click!(null, plainCx);
    await drain();
    expect(daemonCalls.filter(([m]) => m === "plugin.install"), "a trusted source sends no trust").toEqual([["plugin.install", { machine: "local", spec: "lab@" + hayKot.source }]]);
  } finally {
    record = false;
    daemonAnswers = {};
  }
});

test("an install that fails goes in the error band, keeps the dialog and the failed pick, and marks what did install", async () => {
  record = true;
  try {
    const view = await addView();
    view.openAddPlugin(plainCx);
    daemonAnswers["plugin.catalog"] = { ok: true, result: catalogOf({ trusted: true }) };
    view.addSourceField.set_value(hayKot.source);
    control(dialog(view), "st-add-primary")!.click!(null, plainCx);
    await drain();
    control(dialog(view), "st-add-sw-lab")!.click!(null, plainCx);
    control(dialog(view), "st-add-sw-feed")!.click!(null, plainCx);
    daemonAnswers["plugin.install"] = (input: any) => input.spec.startsWith("lab@")
      ? { ok: false, error: { message: "id taken by mine/lab", hint: "install it with --as" } }
      : { ok: true, result: { machine: "local", plugin: "feed", row: {} } };
    control(dialog(view), "st-add-primary")!.click!(null, plainCx);
    await drain();
    expect(view.addPlugin, "the dialog stays").not.toBeNull();
    expect(texts(control(dialog(view), "st-add-error")!)).toEqual(["lab: id taken by mine/lab. install it with --as."]);
    expect([...view.addPlugin.chosen], "only the failed one stays picked").toEqual(["lab"]);
    expect(control(dialog(view), "st-add-installed-feed"), "the one that installed shows as installed").toBeDefined();
    expect(texts(control(dialog(view), "st-add-primary")!)).toEqual(["Install 1"]);

    daemonAnswers["plugin.install"] = { ok: true, result: { machine: "local", plugin: "lab", needs_trust: { source: hayKot.source, source_key: hayKot.key, collection: "hay-kot", adds: {} } } };
    control(dialog(view), "st-add-primary")!.click!(null, plainCx);
    await drain();
    expect(texts(control(dialog(view), "st-add-error")!), "a daemon that still wants trust is an error, not a success").toEqual(["lab: " + hayKot.source + " is not trusted on this computer yet."]);
  } finally {
    record = false;
    daemonAnswers = {};
  }
});

test("a folder source offers Follow edits: on adds the folder as a collection on that machine, off installs copies", async () => {
  record = true;
  try {
    const view = await addView();
    view.openAddPlugin(plainCx);
    view.pickAddMachine("box", plainCx);
    daemonAnswers["plugin.catalog"] = { ok: true, result: catalogOf({ source: "/srv/team", commit: null, trusted: true, plugins: catalogOf().plugins.slice(1, 3) }) };
    view.addSourceField.set_value("/srv/team");
    control(dialog(view), "st-add-primary")!.click!(null, plainCx);
    await drain();
    expect(daemonCalls).toContainEqual(["plugin.catalog", { machine: "box", source: "/srv/team" }]);
    expect(texts(control(dialog(view), "st-add-follow-row")!)).toEqual(["Follow edits in this folder", "Off: each plugin you pick is installed as a copy."]);
    expect(control(dialog(view), "st-add-sw-lab"), "copies are picked one by one").toBeDefined();

    control(dialog(view), "st-add-follow")!.click!(null, plainCx);
    expect(control(dialog(view), "st-add-sw-lab"), "a followed folder adds every plugin: no picks").toBeUndefined();
    expect(texts(control(dialog(view), "st-add-primary")!)).toEqual(["Add folder"]);
    daemonAnswers["plugin_collection.add"] = { ok: false, error: { message: "/srv/team has no ktrlr-plugins.yaml", hint: "create the index first" } };
    control(dialog(view), "st-add-primary")!.click!(null, plainCx);
    await drain();
    expect(daemonCalls).toContainEqual(["plugin_collection.add", { machine: "box", path: "/srv/team" }]);
    expect(texts(control(dialog(view), "st-add-error")!)).toEqual(["/srv/team has no ktrlr-plugins.yaml. create the index first."]);
    daemonAnswers["plugin_collection.add"] = { ok: true, result: {} };
    control(dialog(view), "st-add-primary")!.click!(null, plainCx);
    await drain();
    expect(view.addPlugin, "an added folder closes the dialog").toBeNull();
    expect(daemonCalls.some(([m]) => m === "plugin.install")).toBe(false);

    const copies = await addView();
    copies.openAddPlugin(plainCx);
    copies.addSourceField.set_value("/srv/team");
    control(dialog(copies), "st-add-primary")!.click!(null, plainCx);
    await drain();
    control(dialog(copies), "st-add-sw-lab")!.click!(null, plainCx);
    control(dialog(copies), "st-add-primary")!.click!(null, plainCx);
    await drain();
    expect(daemonCalls.filter(([m]) => m === "plugin.install")).toEqual([["plugin.install", { machine: "local", spec: "lab@" + hayKot.source }]]);

    const url = await addView();
    url.openAddPlugin(plainCx);
    url.addSourceField.set_value(hayKot.source);
    daemonAnswers["plugin.catalog"] = { ok: true, result: catalogOf() };
    control(dialog(url), "st-add-primary")!.click!(null, plainCx);
    await drain();
    expect(control(dialog(url), "st-add-follow"), "a git URL has nothing to follow").toBeUndefined();
  } finally {
    record = false;
    daemonAnswers = {};
  }
});

test("a source that waits for trust is one Needs-you line, and Review... opens the dialog at the pick step with the daemon's summary, Trust and install and Dismiss", async () => {
  daemonCalls.length = 0;
  resetDisk(null);
  pluginLists([], [], boxMachines);
  const raw = "claude --dangerously-skip-permissions {{ if .Prompt }}-- {{ .Prompt | shq }}{{ end }}";
  const summary = {
    lines: ["1 workspace: graveyard.", "1 workflow: sweep.", "1 command: reap."],
    risks: ["graveyard runs claude with --dangerously-skip-permissions.", "Workflow sweep starts on its own, on a schedule."],
    commands: [{ workspace: "graveyard", command: "claude --dangerously-skip-permissions -- <prompt>" }],
  };
  const adds = { workspaces: [{ name: "graveyard", command: raw }], workflows: [{ name: "sweep", nodes: ["chat", "cron"] }], schedules: [], mcps: [], mods: [], skills: [], bin: ["bin/reap"], requires: ["feed@hay-kot"], summary };
  const waiting = { ...hayKot, pending: ["graveyard"], waiting: [{ plugin: "graveyard", spec: "graveyard@" + hayKot.source, adds }] };
  daemonAnswers["plugin_source.list"] = { ok: true, result: { sources: [waiting, { machine: "local", source: "/srv/mine", key: "/srv/mine", name: "mine", trusted: true, pending: [], waiting: [], installed: ["x"], removed: [] }], machines: boxMachines } };
  record = true;
  try {
    const view = pluginsView();
    view.readShownSection(plainCx);
    await drain();
    const overview = view.pluginsSection({}, plainCx);
    expect(texts(control(overview, "st-pblock-needs")!), "one line and one button; the summary waits behind Review...").toEqual(["Needs you", "1", "hay-kot wants to add a plugin on box.", "Review..."]);
    control(overview, "st-need-review-box/github.com/hay-kot/plugins")!.click!(null, plainCx);
    expect([view.section, view.addPlugin.step, view.addPlugin.machine]).toEqual(["plugins", "pick", "box"]);
    const text = dialogText(view);
    expect(text).toEqual(expect.arrayContaining([...summary.lines, ...summary.risks, "Needs plugin feed@hay-kot.", "Details", hayKot.source + " · on box"]));
    expect(text.join(" "), "no template syntax and no command until Details opens").not.toMatch(/\{\{|<prompt>/);
    expect(control(dialog(view), "st-add-sw-graveyard"), "a waiting source installs as one unit: no switches").toBeUndefined();
    expect(texts(control(dialog(view), "st-add-footer")!), "Dismiss sits beside the primary").toEqual(["Cancel", "Dismiss", "Trust and install 1"]);
    control(dialog(view), "st-src-details-add-graveyard")!.click!(null, plainCx);
    expect(dialogText(view)).toEqual(expect.arrayContaining(["Hide details", "graveyard runs", "claude --dangerously-skip-permissions -- <prompt>"]));

    daemonAnswers["plugin_source.trust"] = { ok: true, result: { source: {}, installed: [], failed: [{ plugin: "graveyard", error: "id taken by mine/graveyard" }] } };
    control(dialog(view), "st-add-primary")!.click!(null, plainCx);
    await drain();
    expect(daemonCalls).toContainEqual(["plugin_source.trust", { machine: "box", source: "github.com/hay-kot/plugins" }]);
    expect(texts(control(dialog(view), "st-add-error")!)).toEqual(["Couldn't install graveyard: id taken by mine/graveyard. It still waits: try again or dismiss it."]);

    daemonAnswers["plugin_source.trust"] = { ok: true, result: { source: {}, installed: ["graveyard"], failed: [] } };
    control(dialog(view), "st-add-primary")!.click!(null, plainCx);
    await drain();
    expect(view.addPlugin, "a trust with no failure closes the dialog").toBeNull();

    control(view.pluginsSection({}, plainCx), "st-need-review-box/github.com/hay-kot/plugins")!.click!(null, plainCx);
    daemonAnswers["plugin_source.dismiss"] = { ok: false, error: { message: "the source did not answer" } };
    control(dialog(view), "st-add-dismiss")!.click!(null, plainCx);
    await drain();
    expect(daemonCalls).toContainEqual(["plugin_source.dismiss", { machine: "box", source: "github.com/hay-kot/plugins", plugins: ["graveyard"] }]);
    expect(texts(control(dialog(view), "st-add-error")!)).toEqual(["Couldn't dismiss the request: the source did not answer. Nothing changed."]);
    daemonAnswers["plugin_source.dismiss"] = { ok: true, result: {} };
    control(dialog(view), "st-add-dismiss")!.click!(null, plainCx);
    await drain();
    expect(view.addPlugin, "Dismiss closes the dialog").toBeNull();
  } finally {
    record = false;
    daemonAnswers = {};
  }
});

test("a request that waits on a trusted source is a Needs-you line too: Install without the trust note, and Dismiss never untrusts", async () => {
  const waiting = { ...hayKot, trusted: true, pending: ["graveyard"], waiting: [{ plugin: "graveyard", spec: "graveyard@" + hayKot.source, digest: "d1", adds: labAdds }] };
  record = true;
  try {
    const view = await addView();
    daemonAnswers["plugin_source.list"] = { ok: true, result: { sources: [waiting], machines: boxMachines } };
    view.loadPlugins(plainCx);
    await drain();
    expect(texts(control(view.pluginsSection({}, plainCx), "st-pblock-needs")!)).toEqual(["Needs you", "1", "hay-kot wants to add a plugin on box.", "Review..."]);
    const review = () => control(view.pluginsSection({}, plainCx), "st-need-review-box/github.com/hay-kot/plugins")!.click!(null, plainCx);
    review();
    expect(texts(control(dialog(view), "st-add-footer")!)).toEqual(["Cancel", "Dismiss", "Install 1"]);
    expect(control(dialog(view), "st-add-trust-note")).toBeUndefined();

    daemonCalls.length = 0;
    daemonAnswers["plugin_source.trust"] = { ok: false, error: { message: "the source did not answer" } };
    control(dialog(view), "st-add-primary")!.click!(null, plainCx);
    await drain();
    expect(daemonCalls).toContainEqual(["plugin_source.trust", { machine: "box", source: "github.com/hay-kot/plugins", digests: ["d1"] }]);
    expect(texts(control(dialog(view), "st-add-error")!)).toEqual(["Couldn't install: the source did not answer."]);

    daemonAnswers["plugin_source.dismiss"] = { ok: true, result: {} };
    control(dialog(view), "st-add-dismiss")!.click!(null, plainCx);
    await drain();
    expect(daemonCalls).toContainEqual(["plugin_source.dismiss", { machine: "box", source: "github.com/hay-kot/plugins", plugins: ["graveyard"] }]);
    expect(daemonCalls.map(([m]) => m)).not.toContain("plugin_source.untrust");
    expect(view.addPlugin).toBeNull();
  } finally {
    record = false;
    daemonAnswers = {};
  }
});

test("the trust prompt answers for what it shows: it sends the digests it read, and a refused answer shows what waits now", async () => {
  const waitingWith = (digest: string, commit: string, line: string) => ({ ...hayKot, pending: ["graveyard"], waiting: [{ plugin: "graveyard", spec: "graveyard@" + hayKot.source, digest, commit, adds: { ...labAdds, summary: { lines: [line], risks: [], commands: [] } } }] });
  const lists = (source: any) => { daemonAnswers["plugin_source.list"] = { ok: true, result: { sources: [source], machines: boxMachines } }; };
  record = true;
  try {
    const view = await addView();
    lists(waitingWith("d1", "aaaaaaaaaaaaaaaa", "1 skill: sweep."));
    view.loadPlugins(plainCx);
    await drain();
    control(view.pluginsSection({}, plainCx), "st-need-review-box/github.com/hay-kot/plugins")!.click!(null, plainCx);
    expect(texts(control(dialog(view), "st-add-commit-graveyard")!)).toEqual(["aaaaaaaaaaaa"]);

    lists(waitingWith("d2", "bbbbbbbbbbbbbbbb", "1 mod: board."));
    daemonAnswers["plugin_source.trust"] = { ok: false, error: { message: "graveyard changed in the source since the request was read; nothing was trusted or installed" } };
    daemonCalls.length = 0;
    control(dialog(view), "st-add-primary")!.click!(null, plainCx);
    await drain();
    const answers = () => daemonCalls.filter(([m]) => m === "plugin_source.trust").map(([, input]: any) => input.digests);
    expect(answers()).toEqual([["d1"]]);
    expect(texts(control(dialog(view), "st-add-error")!)[0]).toContain("graveyard changed in the source");
    expect(dialogText(view)).toEqual(expect.arrayContaining(["1 mod: board.", "bbbbbbbbbbbb"]));

    daemonAnswers["plugin_source.trust"] = { ok: true, result: { source: {}, installed: ["graveyard"], failed: [] } };
    control(dialog(view), "st-add-primary")!.click!(null, plainCx);
    await drain();
    expect(answers()).toEqual([["d1"], ["d2"]]);

    const mixed = waitingWith("d2", "bbbbbbbbbbbbbbbb", "1 mod: board.");
    mixed.waiting.push({ ...mixed.waiting[0], plugin: "older", digest: "" });
    lists(mixed);
    view.loadPlugins(plainCx);
    await drain();
    control(view.pluginsSection({}, plainCx), "st-need-review-box/github.com/hay-kot/plugins")!.click!(null, plainCx);
    control(dialog(view), "st-add-primary")!.click!(null, plainCx);
    await drain();
    expect(answers().at(-1), "a partial list would never match what waits").toBeUndefined();

    view.openAddPlugin(plainCx);
    daemonAnswers["plugin.catalog"] = { ok: true, result: catalogOf({ plugins: [{ ...catalogOf().plugins[1], digest: "d3" }] }) };
    view.addSourceField.set_value(hayKot.source);
    control(dialog(view), "st-add-primary")!.click!(null, plainCx);
    await drain();
    daemonAnswers["plugin.install"] = { ok: true, result: { machine: "local", plugin: "lab", row: {} } };
    control(dialog(view), "st-add-primary")!.click!(null, plainCx);
    await drain();
    expect(daemonCalls.filter(([m]) => m === "plugin.install")).toEqual([["plugin.install", { machine: "local", spec: "lab@" + hayKot.source, trust: true, digest: "d3" }]]);
  } finally {
    record = false;
    daemonAnswers = {};
  }
});

test("Esc goes back from the pick step and closes from the source step, Enter and Cmd+Enter run the primary, and a busy dialog ignores Esc", async () => {
  record = true;
  try {
    const view = await addView();
    view.openAddPlugin(plainCx);
    daemonAnswers["plugin.catalog"] = { ok: true, result: catalogOf({ trusted: true, plugins: catalogOf().plugins.slice(1, 2) }) };
    expect(key(view, "enter"), "Enter with nothing typed does nothing").toBe(true);
    expect(daemonCalls.filter(([m]) => m === "plugin.catalog")).toEqual([]);
    view.addSourceField.set_value(hayKot.source);
    key(view, "enter");
    await drain();
    expect(view.addPlugin.step, "Enter runs Read").toBe("pick");
    expect(key(view, "escape")).toBe(true);
    expect(view.addPlugin.step, "Esc goes back").toBe("source");
    expect(view.addSourceField.value(), "with the source still typed").toBe(hayKot.source);

    key(view, "enter", { platform: true });
    await drain();
    daemonAnswers["plugin.install"] = { ok: true, result: { machine: "local", plugin: "lab", row: {} } };
    daemonCalls.length = 0;
    key(view, "enter", { platform: true });
    await drain();
    expect(daemonCalls.filter(([m]) => m === "plugin.install"), "Cmd+Enter installs").toHaveLength(1);
    expect(view.addPlugin).toBeNull();

    view.openAddPlugin(plainCx);
    key(view, "escape");
    expect(view.addPlugin, "Esc at the first step closes").toBeNull();

    view.openAddPlugin(plainCx);
    view.addPlugin = { ...view.addPlugin, busy: true };
    key(view, "escape");
    expect(view.addPlugin, "work in flight keeps the dialog").not.toBeNull();
  } finally {
    record = false;
    daemonAnswers = {};
  }
});

test("app.settings plugins:add opens the dialog over the Plugins page on the machine asked for and reads the source asked for", async () => {
  daemonCalls.length = 0;
  resetDisk(null);
  pluginLists([], [], boxMachines);
  daemonAnswers["plugin.catalog"] = { ok: true, result: catalogOf({ source: "/srv/linked" }) };
  record = true;
  try {
    const view = pluginsView();
    view.openAddFromProps({ section: "plugins:add", machine: "box", source: " /srv/linked " });
    expect(view.addPlugin).toMatchObject({ step: "source", machine: "box" });
    view.readShownSection(plainCx);
    await drain();
    expect(daemonCalls, "the source is read on that machine as the page opens").toContainEqual(["plugin.catalog", { machine: "box", source: "/srv/linked" }]);
    expect(view.addSourceField.value()).toBe("/srv/linked");
    expect(view.addPlugin.step).toBe("pick");

    const bare = pluginsView();
    bare.openAddFromProps({ section: "plugins:add" });
    expect(bare.addPlugin).toMatchObject({ step: "source", machine: null });
    const other = pluginsView();
    other.openAddFromProps({ section: "plugins" });
    expect(other.addPlugin, "any other section opens no dialog").toBeNull();
  } finally {
    record = false;
    daemonAnswers = {};
  }
});

test("updates available show on the Installed row of the machine picked and on the plugin page, Update all follows the picker, and Check for updates asks every reachable machine", async () => {
  daemonCalls.length = 0;
  resetDisk(null);
  const machines = [{ name: "local", state: "connected" }, { name: "box", state: "connected" }, { name: "far", state: "error", error: "timed out" }];
  const behind = installedRow({ machine: "box", installed: { ...installedRow().installed, update: { version: "0.2.0" } } });
  pluginLists([installedRow(), behind], [], machines);
  const source = { machine: "box", source: "https://github.com/hay-kot/plugins", key: "github.com/hay-kot/plugins", name: "hay-kot", trusted: true, pending: [], waiting: [], installed: ["graveyard"], removed: [] };
  daemonAnswers["plugin_source.list"] = { ok: true, result: { sources: [source], machines } };
  record = true;
  try {
    const view = pluginsView();
    view.readShownSection(plainCx);
    await drain();
    const section = view.pluginsSection({}, plainCx);
    expect(control(section, "st-plugin-avail-graveyard"), "this computer's copy is current").toBeUndefined();
    expect(control(section, "st-pinst-update-all")).toBeUndefined();
    view.pluginMachine.graveyard = "box";
    expect(texts(pageOf(view.pluginPage({}, "graveyard", plainCx)))).toContain("0.2.0 available");
    view.pluginMachine.graveyard = "local";
    expect(control(pageOf(view.pluginPage({}, "graveyard", plainCx)), "st-plugin-avail-local-graveyard"), "this computer's copy is current").toBeUndefined();

    daemonAnswers["plugin.check_updates"] = { ok: true, result: { machine: "box", checked: ["graveyard"], available: [], failed: [{ plugin: "graveyard", error: "git ls-remote timed out" }] } };
    control(section, "st-pinst-check")!.click!(null, plainCx);
    await drain();
    expect(daemonCalls.filter(([m]) => m === "plugin.check_updates"), "every reachable machine, not the one that is down").toEqual([["plugin.check_updates", { machine: "local" }], ["plugin.check_updates", { machine: "box" }]]);
    expect(disk.toasts.at(-1)?.title).toBe("Couldn't check every plugin");
    expect(daemonCalls.filter(([m]) => m === "plugin.list").length, "then the lists are read again").toBeGreaterThan(1);

    view.pickPluginsMachine("box", plainCx);
    const onBox = view.pluginsSection({}, plainCx);
    expect(texts(control(onBox, "st-plugin-avail-graveyard")!)).toEqual(["0.2.0 available"]);
    expect(texts(control(onBox, "st-pinst-update-all")!)).toEqual(["Update all 1"]);
    expect(control(onBox, "st-pinst-check"), "Update all takes the place of Check for updates").toBeUndefined();
    control(onBox, "st-pinst-update-all")!.click!(null, plainCx);
    await drain();
    expect(daemonCalls).toContainEqual(["plugin.update", { machine: "box", plugin: "graveyard" }]);
  } finally {
    record = false;
    daemonAnswers = {};
  }
});

test("an installed plugin whose source lost its trust reviews what the update adds, then trusts and updates to that copy", async () => {
  daemonCalls.length = 0;
  resetDisk(null);
  const lost = installedRow({ installed: { ...installedRow().installed, untrusted: true, live_chats: ["local/s-1"] } });
  pluginLists([lost], [], [{ name: "local", state: "connected" }]);
  record = true;
  try {
    const view = pluginsView();
    view.readShownSection(plainCx);
    await drain();
    expect(texts(control(view.pluginsSection({}, plainCx), "st-plugin-untrusted-graveyard")!)).toEqual(["Source not trusted"]);
    let tree = pageOf(view.pluginPage({}, "graveyard", plainCx));
    expect(texts(control(tree, "st-plugin-update-local/graveyard")!)).toEqual(["Review update"]);
    expect(texts(tree).some((s) => s.includes("no longer trusts this source"))).toBe(true);

    const adds = { workflows: [{ name: "sweep", nodes: ["chat", "cron"] }], summary: { lines: ["1 workflow: sweep"], risks: ["Runs a chat on a schedule"] } };
    const request = { source: "https://github.com/hay-kot/plugins", source_key: "github.com/hay-kot/plugins", collection: "hay-kot", adds, digest: "d-1" };
    daemonAnswers["plugin.update"] = { ok: true, result: { changed: false, from: "0.1.0", to: "0.2.0", stopped: [], needs_trust: request } };
    control(tree, "st-plugin-update-local/graveyard")!.click!(null, plainCx);
    await drain();
    expect(daemonCalls.filter(([m]) => m === "plugin.update"), "the review asks without trust and stops no chat").toEqual([["plugin.update", { machine: "local", plugin: "graveyard", stop: false, review: true }]]);
    expect(disk.toasts, "a review is not an update").toEqual([]);
    tree = pageOf(view.pluginPage({}, "graveyard", plainCx));
    expect(texts(tree)).toContain("Trusting https://github.com/hay-kot/plugins on this computer updates graveyard to 0.2.0. It adds:");
    expect(texts(tree)).toContain("1 workflow: sweep");
    expect(texts(tree)).toContain("Runs a chat on a schedule");
    expect(texts(control(tree, "st-plugin-retrust-go-local/graveyard")!)).toEqual(["Trust, stop chats and update"]);

    control(tree, "st-plugin-retrust-cancel-local/graveyard")!.click!(null, plainCx);
    tree = pageOf(view.pluginPage({}, "graveyard", plainCx));
    expect(control(tree, "st-plugin-retrust-go-local/graveyard"), "Cancel trusts nothing").toBeUndefined();
    expect(daemonCalls.filter(([, input]) => (input as { trust?: boolean })?.trust)).toEqual([]);

    control(tree, "st-plugin-update-local/graveyard")!.click!(null, plainCx);
    await drain();
    daemonCalls.length = 0;
    daemonAnswers["plugin.update"] = { ok: true, result: { changed: true, from: "0.1.0", to: "0.2.0", stopped: ["s-1"] } };
    control(pageOf(view.pluginPage({}, "graveyard", plainCx)), "st-plugin-retrust-go-local/graveyard")!.click!(null, plainCx);
    await drain();
    expect(daemonCalls).toContainEqual(["plugin.update", { machine: "local", plugin: "graveyard", stop: true, trust: true, digest: "d-1" }]);
    expect(disk.toasts.at(-1)).toEqual({ title: "Updated graveyard", body: "0.1.0 to 0.2.0.", level: "success" });
    expect(view.retrust).toEqual({});

    daemonAnswers["plugin.update"] = { ok: true, result: { changed: false, from: "0.1.0", to: "0.2.0", stopped: [], needs_trust: request } };
    control(pageOf(view.pluginPage({}, "graveyard", plainCx)), "st-plugin-update-local/graveyard")!.click!(null, plainCx);
    await drain();
    daemonAnswers["plugin.update"] = { ok: false, error: { kind: "conflict", message: "graveyard changed in the source since it was read; nothing changed", hint: "read the update again, then trust it" } };
    control(pageOf(view.pluginPage({}, "graveyard", plainCx)), "st-plugin-retrust-go-local/graveyard")!.click!(null, plainCx);
    await drain();
    expect(disk.toasts.at(-1)).toEqual({ title: "Couldn't update the plugin", body: "graveyard changed in the source since it was read; nothing changed. read the update again, then trust it.", level: "needs" });
    expect(view.retrust, "a changed source is read again before it is trusted").toEqual({});
  } finally {
    record = false;
    daemonAnswers = {};
  }
});

test("an installed plugin shows its source, updates at once without live chats, and asks before it stops chats or removes", async () => {
  daemonCalls.length = 0;
  resetDisk(null);
  const quiet = installedRow();
  const busy = installedRow({ machine: "box", installed: { ...installedRow().installed, live_chats: ["box/s-1"] } });
  pluginLists([quiet, busy], [], [{ name: "local", state: "connected" }, { name: "box", state: "connected" }]);
  record = true;
  try {
    const view = pluginsView();
    view.readShownSection(plainCx);
    await drain();
    expect(texts(view.pluginsSection({}, plainCx))).toContain("Installed");
    expect(texts(pageOf(view.pluginPage({}, "graveyard", plainCx)))).toContain("From https://github.com/hay-kot/plugins · pinned at graveyard-v0.1.0");

    daemonAnswers["plugin.update"] = { ok: true, result: { changed: true, from: "0.1.0", to: "0.2.0", stopped: [] } };
    view.askInstalled(quiet, "update", plainCx);
    await drain();
    expect(daemonCalls).toContainEqual(["plugin.update", { machine: "local", plugin: "graveyard", stop: false }]);
    expect(disk.toasts).toEqual([{ title: "Updated graveyard", body: "0.1.0 to 0.2.0.", level: "success" }]);

    daemonCalls.length = 0;
    view.askInstalled(busy, "update", plainCx);
    expect(daemonCalls.filter(([m]) => m === "plugin.update")).toEqual([]);
    view.pluginMachine.graveyard = "box";
    let tree = pageOf(view.pluginPage({}, "graveyard", plainCx));
    expect(texts(tree)).toContain("Updating stops its 1 live chat on box.");
    control(tree, "st-plugin-go-box/graveyard")!.click!(null, plainCx);
    await drain();
    expect(daemonCalls).toContainEqual(["plugin.update", { machine: "box", plugin: "graveyard", stop: true }]);
    expect(view.installConfirm).toBe(null);

    disk.toasts.length = 0;
    view.pluginMachine.graveyard = "local";
    view.askInstalled(quiet, "remove", plainCx);
    tree = pageOf(view.pluginPage({}, "graveyard", plainCx));
    expect(texts(tree)).toContain("Remove graveyard from this computer? Its inboxes, items and Drive folders stay.");
    control(tree, "st-plugin-cancel-local/graveyard")!.click!(null, plainCx);
    expect(view.installConfirm).toBe(null);
    daemonAnswers["plugin.remove"] = { ok: false, error: { kind: "invalid", message: "plugin graveyard has live chats: Sweep (local/s-2); nothing changed", hint: "let them finish, or remove with --stop to end them first" } };
    view.askInstalled(quiet, "remove", plainCx);
    control(pageOf(view.pluginPage({}, "graveyard", plainCx)), "st-plugin-go-local/graveyard")!.click!(null, plainCx);
    await drain();
    expect(daemonCalls).toContainEqual(["plugin.remove", { machine: "local", plugin: "graveyard", stop: false }]);
    expect(disk.toasts).toEqual([{ title: "Couldn't remove the plugin", body: "plugin graveyard has live chats: Sweep (local/s-2); nothing changed. let them finish, or remove with --stop to end them first.", level: "needs" }]);
  } finally {
    record = false;
    daemonAnswers = {};
  }
});

test("a first Plugins read that fails draws the error instead of breaking the page", async () => {
  daemonAnswers["plugin.list"] = { ok: false, error: { kind: "unavailable", message: "no ktrl daemon answers" } };
  record = true;
  try {
    const view = pluginsView();
    view.readShownSection(plainCx);
    await drain();
    expect(texts(view.pluginsSection({}, plainCx))).toContain("no ktrl daemon answers");
  } finally {
    record = false;
    daemonAnswers = {};
  }
});

const inputRow = (over: any = {}) => ({ machine: "local", plugin: "standup", key: "host", type: "string", set: true, env: "KTRLR_INPUT_HOST", title: "Host", default: "a.lan", value: null, ...over });
const bindingRow = (over: any = {}) => ({ machine: "local", plugin: "standup", binding: "inbox.alerts", title: "Lab alerts", adopted: true, label: "Alerts", target: "in-1", problem: null, ...over });

test("an input shows its about line and bounds, picks from its options, and says when the machine's value is not used", async () => {
  daemonCalls.length = 0;
  resetDisk(null);
  const machines = [{ name: "local", state: "connected" }];
  pluginLists([pluginRow({ enabled: true })], undefined, machines);
  daemonAnswers["plugin_input.list"] = { ok: true, result: { machines, inputs: [
    inputRow({ key: "region", title: "Region", about: "Where the lab runs", options: ["eu", "us"], default: "eu", env: "KTRLR_INPUT_REGION" }),
    inputRow({ key: "days", type: "number", title: "Days", default: 7, min: 1, max: 14, value: 30, unused: "30 is above the maximum 14", set: true, env: "KTRLR_INPUT_DAYS" }),
    inputRow({ key: "size", type: "number", title: null, default: null, min: 2, set: false, env: "KTRLR_INPUT_SIZE" }),
  ] } };
  record = true;
  try {
    const view = pluginsView();
    view.readShownSection(plainCx);
    await drain();
    let tree = pageOf(view.pluginPage({}, "standup", plainCx));
    const text = texts(tree);
    expect(text).toContain("Where the lab runs");
    expect(text).toContain("Set here: 30");
    expect(text).toContain("Not used: 30 is above the maximum 14, so the default applies.");
    expect(text).toContain("Not set");
    expect(control(tree, "st-input-row-local/standup/size")!.tip, "the type waits in the tooltip").toBe("number, at least 2 · KTRLR_INPUT_SIZE");
    expect(control(tree, "st-input-edit-local/standup/region"), "an input with options has no free text").toBe(undefined);

    control(tree, "st-input-pick-local/standup/region")!.click!(null, plainCx);
    tree = pageOf(view.pluginPage({}, "standup", plainCx));
    expect(texts(tree)).toContain("us");
    control(tree, "st-input-pick-local/standup/region-1")!.click!(null, plainCx);
    await drain();
    expect(daemonCalls).toContainEqual(["plugin_input.set", { machine: "local", plugin: "standup", key: "region", value: "us" }]);
    expect(view.picking).toBe(null);
  } finally {
    record = false;
    daemonAnswers = {};
  }
});

test("a plugin's inputs show each machine's value, and edits go to that machine", async () => {
  daemonCalls.length = 0;
  overlays.length = 0;
  resetDisk(null);
  const machines = [{ name: "local", state: "connected" }, { name: "box", state: "connected" }];
  pluginLists([pluginRow({ enabled: true }), pluginRow({ machine: "box", enabled: true })], undefined, machines);
  daemonAnswers["plugin_input.list"] = { ok: true, result: { machines, inputs: [
    inputRow(),
    inputRow({ machine: "box", value: "box.lan" }),
    inputRow({ key: "quiet", type: "bool", title: null, default: false, env: "KTRLR_INPUT_QUIET" }),
    inputRow({ key: "limit", type: "number", title: null, default: null, set: false, env: "KTRLR_INPUT_LIMIT" }),
  ] } };
  record = true;
  try {
    const view = pluginsView();
    view.readShownSection(plainCx);
    await drain();
    let tree = pageOf(view.pluginPage({}, "standup", plainCx));
    const text = texts(tree);
    expect(text).toContain("Default: a.lan");
    expect(text, "the page shows one machine's values").not.toContain("Set here: box.lan");
    expect(control(tree, "st-input-row-local/standup/limit")!.tip, "the env var waits in the tooltip").toContain("KTRLR_INPUT_LIMIT");

    control(tree, "st-input-edit-local/standup/host")!.click!(null, plainCx);
    expect(view.inputField.value()).toBe("a.lan");
    view.inputField.set_value("b.lan");
    tree = pageOf(view.pluginPage({}, "standup", plainCx));
    control(tree, "st-input-save-local/standup/host")!.click!(null, plainCx);
    await drain();
    expect(daemonCalls).toContainEqual(["plugin_input.set", { machine: "local", plugin: "standup", key: "host", value: "b.lan" }]);
    expect(view.inputEdit).toBe(null);

    view.pluginMachine.standup = "box";
    const boxPage = pageOf(view.pluginPage({}, "standup", plainCx));
    expect(texts(boxPage)).toContain("Set here: box.lan");
    control(boxPage, "st-input-reset-box/standup/host")!.click!(null, plainCx);
    await drain();
    expect(daemonCalls).toContainEqual(["plugin_input.set", { machine: "box", plugin: "standup", key: "host" }]);

    view.pluginMachine.standup = "local";
    control(pageOf(view.pluginPage({}, "standup", plainCx)), "st-input-sw-local/standup/quiet")!.click!(null, plainCx);
    await drain();
    expect(daemonCalls).toContainEqual(["plugin_input.set", { machine: "local", plugin: "standup", key: "quiet", value: true }]);

    view.editInput(inputRow({ key: "limit", type: "number" }), plainCx);
    view.inputField.set_value("ten");
    view.saveTypedInput(plainCx);
    expect(daemonCalls.filter(([m, a]) => m === "plugin_input.set" && a.key === "limit")).toEqual([]);
    expect(disk.toasts).toEqual([{ title: "Couldn't change the input", body: "limit takes a number.", level: "needs" }]);
    view.inputField.set_value("10");
    view.saveTypedInput(plainCx);
    await drain();
    expect(daemonCalls).toContainEqual(["plugin_input.set", { machine: "local", plugin: "standup", key: "limit", value: 10 }]);
  } finally {
    record = false;
    daemonAnswers = {};
  }
});

test("a plugin's inbox keys show what they point at, and the picker binds on the key's machine", async () => {
  daemonCalls.length = 0;
  resetDisk(null);
  const machines = [{ name: "local", state: "connected" }, { name: "box", state: "connected" }];
  pluginLists([pluginRow({ enabled: true }), pluginRow({ machine: "box", enabled: true })], undefined, machines);
  daemonAnswers["plugin_binding.list"] = { ok: true, result: { machines, bindings: [
    bindingRow(),
    bindingRow({ machine: "box", adopted: false, label: null, target: null, problem: "two inboxes could be it: in-a, in-b" }),
    bindingRow({ binding: "drive.notes", title: null, adopted: false, label: "/drive/notes", target: "drive/notes" }),
  ] } };
  daemonAnswers["inbox.list"] = { ok: true, result: { folders: [], machines, inboxes: [
    { machine: "box", id: "box/in-a", title: "Alerts" },
    { machine: "box", id: "box/in-b", title: "Alerts (old)" },
  ] } };
  record = true;
  try {
    const view = pluginsView();
    view.readShownSection(plainCx);
    await drain();
    let tree = pageOf(view.pluginPage({}, "standup", plainCx));
    const text = texts(tree);
    expect(text).toContain("Kept with its items");
    expect(text).toContain("Folder /drive/notes");
    expect(texts(control(tree, "st-bind-pick-local/standup/inbox.alerts")!), "the closed selector names the bound inbox").toContain("Alerts");
    expect(control(tree, "st-bind-pick-local/standup/drive.notes")).toBeUndefined();
    expect(texts(control(tree, "st-bind-title-local/standup/inbox.alerts")!), "a key reads by its title, not its key").toEqual(["Lab alerts inbox"]);
    expect(control(tree, "st-bind-title-local/standup/inbox.alerts")!.tip).toBe("inbox.alerts");
    expect(texts(control(tree, "st-bind-title-local/standup/drive.notes")!), "a Drive key has no title: its key in words").toEqual(["Notes folder"]);
    view.pluginMachine.standup = "box";
    tree = pageOf(view.pluginPage({}, "standup", plainCx));
    expect(texts(tree)).toContain("Not bound here");
    expect(texts(tree)).toContain("two inboxes could be it: in-a, in-b");
    expect(texts(control(tree, "st-bind-pick-box/standup/inbox.alerts")!)).toContain("Choose an inbox...");

    control(tree, "st-bind-pick-box/standup/inbox.alerts")!.click!(null, plainCx);
    await drain();
    expect(daemonCalls).toContainEqual(["inbox.list", { machine: "box" }]);
    tree = pageOf(view.pluginPage({}, "standup", plainCx));
    expect(texts(tree)).toContain("Alerts (old)");
    control(tree, "st-bind-pick-box/standup/inbox.alerts-in-b")!.click!(null, plainCx);
    await drain();
    expect(daemonCalls).toContainEqual(["plugin_binding.set", { machine: "box", plugin: "standup", binding: "inbox.alerts", to: "in-b" }]);
    expect(view.picking).toBe(null);

    view.picking = "st-bind-pick-box/standup/inbox.alerts";
    control(pageOf(view.pluginPage({}, "standup", plainCx)), "st-bind-pick-box/standup/inbox.alerts-new")!.click!(null, plainCx);
    await drain();
    expect(daemonCalls).toContainEqual(["plugin_binding.set", { machine: "box", plugin: "standup", binding: "inbox.alerts" }]);
  } finally {
    record = false;
    daemonAnswers = {};
  }
});

test("an inbox key's selector names its inbox, and says so when the key is unbound, its inbox is gone or the key is orphaned", () => {
  const view = pluginsView();
  expect(view.bindingChoice(bindingRow())).toEqual({ text: "Alerts", tone: "value" });
  expect(view.bindingChoice(bindingRow({ target: null, label: null }))).toEqual({ text: "Choose an inbox...", tone: "placeholder" });
  expect(view.bindingChoice(bindingRow({ label: null }))).toEqual({ text: "Inbox missing", tone: "warning" });
  expect(view.bindingChoice(bindingRow({ orphaned: true }))).toEqual({ text: "No longer declared", tone: "warning" });
  expect(view.bindingText(bindingRow({ adopted: false })), "a bound key adds no line the selector already says").toBe(null);
  expect(view.bindingText(bindingRow({ label: null }))).toBe("Points at in-1, which is gone");
});

test("an open inbox selector marks the bound inbox", async () => {
  resetDisk(null);
  const machines = [{ name: "local", state: "connected" }];
  pluginLists([pluginRow({ enabled: true })], undefined, machines);
  daemonAnswers["plugin_binding.list"] = { ok: true, result: { machines, bindings: [bindingRow({ target: "in-2", label: "Builds" })] } };
  daemonAnswers["inbox.list"] = { ok: true, result: { folders: [], machines, inboxes: [{ machine: "local", id: "in-1", title: "Alerts" }, { machine: "local", id: "in-2", title: "Builds" }] } };
  record = true;
  try {
    const view = pluginsView();
    view.readShownSection(plainCx);
    await drain();
    control(pageOf(view.pluginPage({}, "standup", plainCx)), "st-bind-pick-local/standup/inbox.alerts")!.click!(null, plainCx);
    await drain();
    const tree = pageOf(view.pluginPage({}, "standup", plainCx));
    // The row is its label, plus the check mark when chosen; the recording mock keeps no svg path.
    const marked = (key: string) => control(tree, `st-bind-pick-local/standup/inbox.alerts-${key}`)!.items.length === 2;
    expect(marked("in-2")).toBe(true);
    expect(marked("in-1")).toBe(false);
  } finally {
    record = false;
    daemonAnswers = {};
  }
});

test("an installed plugin's version picker lists its tags newest first and moves to the one picked", async () => {
  daemonCalls.length = 0;
  resetDisk(null);
  const quiet = installedRow({ version: "0.2.0" });
  const busy = installedRow({ machine: "box", version: "0.2.0", installed: { ...installedRow().installed, live_chats: ["box/s-1"] } });
  pluginLists([quiet, busy], [], [{ name: "local", state: "connected" }, { name: "box", state: "connected" }]);
  daemonAnswers["plugin.versions"] = { ok: true, result: { machine: "local", plugin: "graveyard", source: "s", versions: ["0.1.0", "0.2.0", "0.3.0"], installed: "0.2.0" } };
  daemonAnswers["plugin.update"] = { ok: true, result: { changed: true, from: "0.2.0", to: "0.1.0", stopped: [] } };
  record = true;
  try {
    const view = pluginsView();
    view.readShownSection(plainCx);
    await drain();
    view.pluginMachine.graveyard = "local";
    control(pageOf(view.pluginPage({}, "graveyard", plainCx)), "st-plugin-ver-local/graveyard")!.click!(null, plainCx);
    await drain();
    expect(daemonCalls).toContainEqual(["plugin.versions", { machine: "local", plugin: "graveyard" }]);
    const tree = pageOf(view.pluginPage({}, "graveyard", plainCx));
    const list = control(tree, "st-plugin-ver-local/graveyard-list")!;
    expect(texts(list)).toEqual(["0.3.0", "0.2.0", "0.1.0"]);

    daemonCalls.length = 0;
    control(tree, "st-plugin-ver-local/graveyard-0.2.0")!.click!(null, plainCx);
    expect(daemonCalls.filter(([m]) => m === "plugin.update"), "the installed one changes nothing").toEqual([]);
    control(tree, "st-plugin-ver-local/graveyard-0.1.0")!.click!(null, plainCx);
    await drain();
    expect(daemonCalls).toContainEqual(["plugin.update", { machine: "local", plugin: "graveyard", stop: false, version: "0.1.0" }]);
    expect(disk.toasts).toEqual([{ title: "Updated graveyard", body: "0.2.0 to 0.1.0.", level: "success" }]);

    daemonCalls.length = 0;
    view.versionChoices["box/graveyard"] = { versions: ["0.1.0", "0.2.0"], installed: "0.2.0", error: null };
    view.pickVersion(busy, "0.1.0", plainCx);
    expect(daemonCalls).toEqual([]);
    view.pluginMachine.graveyard = "box";
    expect(texts(pageOf(view.pluginPage({}, "graveyard", plainCx)))).toContain("Moving to 0.1.0 stops its 1 live chat on box.");
    control(pageOf(view.pluginPage({}, "graveyard", plainCx)), "st-plugin-go-box/graveyard")!.click!(null, plainCx);
    await drain();
    expect(daemonCalls).toContainEqual(["plugin.update", { machine: "box", plugin: "graveyard", stop: true, version: "0.1.0" }]);
  } finally {
    record = false;
    daemonAnswers = {};
  }
});

test("the nav lists a page per plugin that is not built in, faded while it is off on the machine the Plugins page shows", async () => {
  daemonCalls.length = 0;
  const machines = [{ name: "local", state: "connected" }, { name: "box", state: "connected" }, { name: "far", state: "offline", error: "ssh timed out" }];
  pluginLists([
    pluginRow({ name: "standup", enabled: true }),
    pluginRow({ name: "standup", machine: "box", enabled: true }),
    pluginRow({ name: "scratch", title: "Scratch", origin: "mine", enabled: true }),
    pluginRow({ name: "quiet", enabled: false }),
    pluginRow({ name: "only-far", machine: "far", enabled: true }),
    pluginRow({ name: "broken", enabled: false, problems: [{ kind: "plugin_yaml", message: "bad yaml" }] }),
    pluginRow({ name: "fresh", machine: "box", enabled: false, new: true }),
    pluginRow({ name: "ktrlr", collection: null, origin: "built-in", can_toggle: false, enabled: true }),
  ], undefined, machines);
  record = true;
  try {
    const view = pluginsView();
    view.readShownSection(plainCx);
    await drain();
    expect(view.pluginEntries().map((e) => e.label), "every plugin that is not built in, on or off, wherever it is").toEqual(["broken", "fresh", "only-far", "quiet", "Scratch", "standup"]);
    let nav = view.navList({}, false);
    const pages = (tree: Rendered) => [...renderedItems(control(tree, "st-g-plugins")!)].filter((i): i is Rendered => typeof i !== "string" && typeof i.id === "string" && i.id.startsWith("st-s-")).map((r) => r.id);
    expect(pages(nav)).toEqual(["st-s-plugins", "st-s-plugin:broken", "st-s-plugin:fresh", "st-s-plugin:only-far", "st-s-plugin:quiet", "st-s-plugin:scratch", "st-s-plugin:standup"]);

    const cx = { ...plainCx, stop_propagation: () => {} };
    view.section = "plugins";
    view.step(1, cx);
    expect(view.section, "Down walks into the plugin pages").toBe("plugin:broken");
    view.step(10, cx);
    expect(view.section).toBe("plugin:standup");

    const faded = () => view.pluginEntries().map((e) => [e.id, e.faded]);
    expect(faded(), "faded where it is off or missing on this computer").toEqual([["broken", true], ["fresh", true], ["only-far", true], ["quiet", true], ["scratch", false], ["standup", false]]);
    expect(control(nav, "st-s-plugin:quiet")!.tip, "the fade says where it is off").toBe("Off on this computer");
    view.pickPluginsMachine("box", plainCx);
    expect(faded(), "the nav follows the machine the Plugins page shows").toEqual([["broken", true], ["fresh", true], ["only-far", true], ["quiet", true], ["scratch", true], ["standup", false]]);
    expect(view.pluginEntries().length, "the set itself does not change with the picker").toBe(6);

    view.pickPluginsMachine("local", plainCx);
    pluginLists([
      pluginRow({ name: "standup", enabled: false }),
      pluginRow({ name: "scratch", title: "Scratch", origin: "mine", enabled: true }),
      pluginRow({ name: "ktrlr", collection: null, origin: "built-in", can_toggle: false, enabled: true }),
    ], undefined, machines);
    view.loadPlugins(plainCx);
    await drain();
    expect(faded()).toEqual([["scratch", false], ["standup", true]]);

    // A built-in plugin has no entry; its page keeps Plugins selected.
    view.section = "plugin:ktrlr";
    const theme = { row_selected: "tint" };
    nav = view.navList(theme, false);
    const selected = (id: string) => control(nav, id)!.fill === "tint";
    expect(selected("st-s-plugins")).toBe(true);
    view.section = "plugin:standup";
    nav = view.navList(theme, false);
    expect(selected("st-s-plugins")).toBe(false);
    expect(selected("st-s-plugin:standup")).toBe(true);
  } finally {
    record = false;
    daemonAnswers = {};
  }
});

test("the nav filter keeps the pages whose title or plugin id matches, and a group with none goes", async () => {
  const machines = [{ name: "local", state: "connected" }, { name: "box", state: "connected" }];
  pluginLists([
    pluginRow({ name: "standup", enabled: true }),
    pluginRow({ name: "graveyard", enabled: true }),
    pluginRow({ name: "scratch", title: "Scratch", origin: "mine", enabled: true }),
  ], undefined, machines);
  record = true;
  try {
    const view = pluginsView();
    view.readShownSection(plainCx);
    await drain();
    const ids = (tree: Rendered) => [...renderedItems(tree)].filter((i): i is Rendered => typeof i !== "string" && typeof i.id === "string" && i.id.startsWith("st-s-")).map((r) => r.id);
    const groups = (tree: Rendered) => [...renderedItems(tree)].filter((i): i is Rendered => typeof i !== "string" && typeof i.id === "string" && i.id.startsWith("st-g-")).map((r) => r.id);

    view.setNavQuery("grave", plainCx);
    let nav = view.navList({}, false);
    expect(ids(nav), "a plugin matches by its id").toEqual(["st-s-plugin:graveyard"]);
    expect(groups(nav), "groups with no match go, heading and all").toEqual(["st-g-plugins"]);

    view.setNavQuery("PLUG", plainCx);
    expect(ids(view.navList({}, false)), "case does not matter; All plugins matches by its title").toEqual(["st-s-plugins"]);

    view.setNavQuery("look", plainCx);
    expect(ids(view.navList({}, false))).toEqual(["st-s-look"]);

    view.setNavQuery("zzz", plainCx);
    nav = view.navList({}, false);
    expect(ids(nav)).toEqual([]);
    expect(texts(nav)).toContain("No page matches.");

    view.setNavQuery("", plainCx);
    expect(ids(view.navList({}, false))).toContain("st-s-plugin:standup");
  } finally {
    record = false;
    daemonAnswers = {};
  }
});

test("a plugin shows its title everywhere, sorts and filters by it, and adds its id where two titles read the same", async () => {
  const machines = [{ name: "local", state: "connected" }, { name: "box", state: "connected" }];
  pluginLists([
    pluginRow({ name: "scratch", title: "Scratch", origin: "mine", enabled: true }),
    pluginRow({ name: "recipinned-gtm", title: "GTM", enabled: true }),
    pluginRow({ name: "ktrlr-gtm", machine: "box", title: "gtm", enabled: true }),
    pluginRow({ name: "zebra", title: "Animals", enabled: true }),
    pluginRow({ name: "apple", enabled: true }),
    pluginRow({ name: "mixed", machine: "box", title: "Elsewhere", enabled: true }),
    pluginRow({ name: "mixed", title: "Here", enabled: true }),
  ], undefined, machines);
  record = true;
  try {
    const view = pluginsView();
    view.readShownSection(plainCx);
    await drain();
    expect(view.pluginEntries().map((e) => [e.id, e.label]), "by title, case aside, then by id").toEqual([
      ["zebra", "Animals"], ["apple", "apple"], ["ktrlr-gtm", "gtm"], ["recipinned-gtm", "GTM"], ["mixed", "Here"], ["scratch", "Scratch"],
    ]);
    expect(view.pluginLabel("mixed"), "this computer's title wins").toBe("Here");

    const nav = view.navList({}, false);
    const navRow = (id: string) => texts(control(nav, `st-s-plugin:${id}`)!);
    expect(navRow("ktrlr-gtm"), "a shared title, case aside, adds the id").toEqual(["gtm", "ktrlr-gtm"]);
    expect(navRow("recipinned-gtm")).toEqual(["GTM", "recipinned-gtm"]);
    expect(navRow("zebra"), "a title no other plugin has stands alone").toEqual(["Animals"]);
    expect([view.pluginTip("zebra"), view.pluginTip("apple")], "the tooltip names the id behind a title").toEqual(["Animals (zebra)", "apple"]);

    const overview = view.pluginsSection({}, plainCx);
    expect(texts(control(overview, "st-plugin-row-recipinned-gtm")!).slice(0, 2)).toEqual(["GTM", "recipinned-gtm"]);
    expect(texts(control(overview, "st-plugin-row-zebra")!)[0]).toBe("Animals");

    const page = pageOf(view.pluginPage({}, "zebra", plainCx));
    expect(texts(page)).toContain("Animals");
    expect(texts(control(page, "st-ppage-id-zebra")!), "the header names the id behind the title").toEqual(["zebra"]);
    expect(control(pageOf(view.pluginPage({}, "apple", plainCx)), "st-ppage-id-apple"), "no id twice when there is no title").toBeUndefined();

    view.setNavQuery("anim", plainCx);
    expect(view.navIds(), "the filter matches the title").toEqual(["plugin:zebra"]);
    view.setNavQuery("zeb", plainCx);
    expect(view.navIds(), "and still the id").toEqual(["plugin:zebra"]);
  } finally {
    record = false;
    daemonAnswers = {};
  }
});

test("a plugin of your own collection renames its title in place, and every other plugin's title is plain text", async () => {
  pluginLists([
    pluginRow({ name: "scratch", title: "Scratch", origin: "mine", enabled: true }),
    pluginRow({ name: "bare", origin: "mine", enabled: true }),
    pluginRow({ name: "team-one", title: "Team", enabled: true }),
    pluginRow({ name: "graveyard", origin: "installed", enabled: true }),
  ]);
  record = true;
  daemonCalls.length = 0;
  try {
    const view = pluginsView();
    view.readShownSection(plainCx);
    await drain();
    const page = (id: string) => pageOf(view.pluginPage({}, id, plainCx));
    expect(control(page("scratch"), "st-ppage-title-scratch")!.click, "your own plugin's title takes a click").toBeDefined();
    expect(control(page("scratch"), "st-ppage-title-scratch")!.tip).toBe("Rename");
    expect(control(page("team-one"), "st-ppage-title-team-one")!.click, "a collection of someone else's is plain text").toBeUndefined();
    expect(control(page("graveyard"), "st-ppage-title-graveyard")!.click, "an installed copy too").toBeUndefined();

    control(page("scratch"), "st-ppage-title-scratch")!.click!({}, plainCx);
    expect(view.titleEdit).toMatchObject({ machine: "local", plugin: "scratch" });
    expect(view.titleInput.value(), "the field starts on the title").toBe("Scratch");
    expect(control(page("scratch"), "st-ppage-title-scratch"), "the field takes the title's place").toBeUndefined();
    expect(control(page("bare"), "st-ppage-title-bare"), "another plugin's page is not editing").toBeDefined();

    daemonAnswers["plugin.set_title"] = { ok: false, error: { message: "title is too long" } };
    view.titleInput.set_value("Scratch pad");
    view.saveTitle(asyncCx);
    await drain();
    expect(daemonCalls).toContainEqual(["plugin.set_title", { machine: "local", plugin: "scratch", title: "Scratch pad" }]);
    expect(view.titleEdit, "a refusal keeps the field").not.toBeNull();
    expect(view.titleInput.value(), "and its text").toBe("Scratch pad");
    expect(texts(page("scratch")), "and says why in the header").toContain("title is too long.");

    daemonCalls.length = 0;
    view.saveTitle(asyncCx, true);
    await drain();
    expect(daemonCalls, "a click elsewhere with the refused text asks nothing").toEqual([]);
    expect(view.titleEdit, "and the field stays open with its error").not.toBeNull();

    daemonAnswers["plugin.set_title"] = { ok: true, result: pluginRow({ name: "scratch", title: "Scratch pad", origin: "mine" }) };
    view.titleInput.set_value("Scratch pad 2");
    view.saveTitle(asyncCx, true);
    await drain();
    expect(daemonCalls, "a click elsewhere with new text saves it").toContainEqual(["plugin.set_title", { machine: "local", plugin: "scratch", title: "Scratch pad 2" }]);
    expect(view.titleEdit).toBeNull();
    view.editTitle(view.pluginRowsOf(view.pluginData, "scratch")[0], plainCx);
    view.titleInput.set_value("Scratch pad");
    daemonCalls.length = 0;
    view.saveTitle(asyncCx);
    await drain();
    expect(view.titleEdit).toBeNull();
    expect(daemonCalls.map(([m]) => m), "the page reads the plugins again").toContain("plugin.list");

    view.editTitle(view.pluginRowsOf(view.pluginData, "scratch")[0], plainCx);
    view.titleInput.set_value("");
    daemonCalls.length = 0;
    view.saveTitle(asyncCx);
    await drain();
    expect(daemonCalls).toContainEqual(["plugin.set_title", { machine: "local", plugin: "scratch", title: "" }]);

    view.editTitle(view.pluginRowsOf(view.pluginData, "bare")[0], plainCx);
    daemonCalls.length = 0;
    view.saveTitle(asyncCx);
    expect(daemonCalls, "an unchanged title writes nothing").toEqual([]);
    expect(view.titleEdit).toBeNull();
  } finally {
    record = false;
    daemonAnswers = {};
  }
});

test("Up and Down walk only the pages the filter shows", async () => {
  pluginLists([pluginRow({ name: "standup", enabled: true }), pluginRow({ name: "scratch", title: "Scratch", origin: "mine", enabled: true })]);
  try {
    const view = pluginsView();
    view.readShownSection(plainCx);
    await drain();
    Object.assign(view, { setup: {}, config: {}, configMachine: "local" });
    const cx = { ...plainCx, stop_propagation: () => {} };
    view.section = "look";
    view.setNavQuery("ns", cx);
    const shown = view.navIds();
    expect(shown, "Notifications by its title, All plugins by its title").toEqual(["alerts", "plugins"]);
    view.step(1, cx);
    expect(view.section, "from a hidden page, Down goes to the first shown one").toBe(shown[0]);
    view.step(100, cx);
    expect(view.section, "and stops at the last").toBe(shown[shown.length - 1]);
    view.setNavQuery("stand", cx);
    view.section = "look";
    view.step(-1, cx);
    expect(view.section, "Up from a hidden page goes to the last shown one").toBe("plugin:standup");
  } finally {
    daemonAnswers = {};
  }
});

test("a letter typed while the nav has the keyboard goes to the filter; a chord or a named key does not", () => {
  const view = new Settings();
  let focused = true;
  Object.assign(view, { picking: null, handle: { is_focused: () => focused, focus: () => {} } });
  const key = (key_char: string | undefined, modifiers: any = {}) => view.typesIntoFilter({ key: key_char ?? "escape", keystroke: key_char ?? "escape", key_char, modifiers });
  expect(key("g")).toBe(true);
  expect(key("G", { shift: true })).toBe(true);
  expect(key("s", { platform: true }), "Cmd+S stays a shortcut").toBe(false);
  expect(key("k", { control: true })).toBe(false);
  expect(key(" "), "Space is not a filter").toBe(false);
  expect(key(undefined)).toBe(false);
  focused = false;
  expect(key("g"), "a field or switch with the keyboard keeps its keys").toBe(false);
});

test("a plugin's nav entry counts its problems and what waits, and the Plugins heading sums them", async () => {
  const machines = [{ name: "local", state: "connected" }, { name: "box", state: "connected" }];
  pluginLists([
    pluginRow({ name: "standup", enabled: true, problems: [{ kind: "plugin_yaml", message: "a" }] }),
    pluginRow({ name: "standup", machine: "box", enabled: false, problems: [{ kind: "job", message: "b", piece: "workflow:x" }] }),
    pluginRow({ name: "fresh", machine: "box", enabled: false, new: true }),
    pluginRow({ name: "fresh", enabled: true }),
    pluginRow({ name: "both", enabled: false, new: true, problems: [{ kind: "plugin_yaml", message: "c" }] }),
  ], undefined, machines);
  daemonAnswers["plugin_job.list"] = { ok: true, result: { jobs: [jobRow({ plugin: "fresh", on: false, new: true }), jobRow({ plugin: "fresh", machine: "box", on: true, new: true })], machines } };
  record = true;
  try {
    const view = pluginsView();
    view.readShownSection(plainCx);
    await drain();
    expect(view.pluginCounts("standup")).toEqual({ problems: 2, waiting: 0 });
    expect(view.pluginCounts("fresh"), "a new copy that is off and a new job that is off").toEqual({ problems: 0, waiting: 2 });
    expect(view.pluginCounts("both"), "a new copy with a problem counts as the problem").toEqual({ problems: 1, waiting: 0 });
    const nav = view.navList({}, false);
    expect(texts(control(nav, "st-nav-count-standup-problems")!)).toEqual(["2"]);
    expect(control(nav, "st-nav-count-standup-waiting")).toBeUndefined();
    expect(texts(control(nav, "st-nav-count-fresh-waiting")!)).toEqual(["2"]);
    expect(texts(control(nav, "st-nav-count-plugins-problems")!)).toEqual(["3"]);
    expect(texts(control(nav, "st-nav-count-plugins-waiting")!)).toEqual(["2"]);
  } finally {
    record = false;
    daemonAnswers = {};
  }
});

test("every section a problem can point at draws under its anchor on a page that has it", async () => {
  const anchors = JSON.parse(source.match(/^const PLUGIN_ANCHORS = (\[.*\]);$/m)![1]);
  const machines = [{ name: "local", state: "connected" }];
  pluginLists([pluginRow({ enabled: true, state: "problem", problems: [{ kind: "job", message: "panicked", piece: "workflow:digest", section: "jobs" }] })], undefined, machines);
  daemonAnswers["plugin_input.list"] = { ok: true, result: { machines, inputs: [inputRow()] } };
  daemonAnswers["plugin_binding.list"] = { ok: true, result: { machines, bindings: [bindingRow()] } };
  daemonAnswers["plugin_job.list"] = { ok: true, result: { machines, jobs: [jobRow()] } };
  daemonAnswers["plugin.pieces"] = { ok: true, result: { machine: "local", plugin: "standup", pieces: [{ kind: "skill", id: "standup:deploy" }] } };
  record = true;
  try {
    const view = pluginsView();
    view.readShownSection(plainCx);
    await drain();
    pageOf(view.pluginPage({}, "standup", plainCx));
    await drain();
    const tree = pageOf(view.pluginPage({}, "standup", plainCx));
    for (const anchor of anchors) expect(control(tree, `st-ppage-${anchor}`), anchor).toBeDefined();
  } finally {
    record = false;
    daemonAnswers = {};
  }
});

test("a link scrolls its section to the top and marks it, and a problem's link goes to the section that fixes it", async () => {
  const machines = [{ name: "local", state: "connected" }, { name: "box", state: "connected" }];
  const jobProblem = { kind: "job", message: "panicked", piece: "workflow:digest", section: "jobs" };
  pluginLists([
    pluginRow({ enabled: true }),
    pluginRow({ machine: "box", enabled: true, state: "problem", problems: [jobProblem, { kind: "piece", message: "bad mod", piece: "mod:panel", section: "problems" }] }),
  ], undefined, machines);
  daemonAnswers["plugin_input.list"] = { ok: true, result: { machines, inputs: [inputRow({ machine: "box" })] } };
  daemonAnswers["plugin_job.list"] = { ok: true, result: { machines, jobs: [jobRow({ machine: "box" })] } };
  record = true;
  const scrolls: [number, string][] = [];
  const timers: [number, (cx: unknown) => void][] = [];
  const cx = { ...plainCx, timer: { after: (ms: number, run: (cx: unknown) => void) => { timers.push([ms, run]); } } };
  try {
    const view = pluginsView();
    view.bodyScroll = { scroll_to_item: (index: number, strategy: string) => scrolls.push([index, strategy]) };
    view.section = "plugin:standup";
    view.readShownSection(cx);
    await drain();
    view.pluginMachine.standup = "box";
    view.reveal = { id: "standup", anchor: "jobs" };
    let tree = pageOf(view.pluginPage({}, "standup", cx));
    // header, problems, jobs, inputs, source: jobs is the body's third child.
    expect(scrolls).toEqual([[2, "top"]]);
    expect(view.reveal, "a link is taken once").toBeNull();
    tree = pageOf(view.pluginPage({}, "standup", cx));
    expect(control(tree, "st-flash-jobs"), "the jobs section is marked").toBeDefined();
    expect(scrolls, "drawing again doesn't scroll again").toHaveLength(1);
    expect(timers.map(([ms]) => ms)).toEqual([1600, 1760]);
    timers[0][1](cx);
    expect(view.flash.fading).toBe(true);
    timers[1][1](cx);
    expect(control(pageOf(view.pluginPage({}, "standup", cx)), "st-flash-jobs"), "the mark goes").toBeUndefined();

    tree = pageOf(view.pluginPage({}, "standup", cx));
    expect(control(tree, "st-plugin-p-box-standup-1-go"), "a problem the page has no section for stays a line").toBeUndefined();
    const go = control(tree, "st-plugin-p-box-standup-0-go")!;
    expect(texts(go)).toEqual(["Show"]);
    go.click!(null, cx);
    pageOf(view.pluginPage({}, "standup", cx));
    expect(scrolls[1]).toEqual([2, "top"]);

    view.reveal = { id: "standup", anchor: "bindings" };
    pageOf(view.pluginPage({}, "standup", cx));
    expect(scrolls, "a section this page doesn't draw opens it at the top").toHaveLength(2);
    expect(view.reveal).toBeNull();
  } finally {
    record = false;
    daemonAnswers = {};
  }
});

test("a link to a plugin no machine has opens Plugins, and Needs you opens a problem's section", async () => {
  pluginLists([pluginRow({ enabled: true, state: "problem", problems: [{ kind: "job", message: "panicked", piece: "workflow:digest", section: "jobs" }] })]);
  record = true;
  try {
    const view = pluginsView();
    view.section = "plugin:gone";
    view.reveal = { id: "gone", anchor: "inputs" };
    view.readShownSection(plainCx);
    await drain();
    expect([view.section, view.reveal]).toEqual(["plugins", null]);
    const tree = view.pluginsSection({}, plainCx);
    control(tree, "st-need-open-local/standup")!.click!(null, plainCx);
    expect([view.section, view.pluginMachine.standup, view.reveal]).toEqual(["plugin:standup", "local", { id: "standup", anchor: "jobs" }]);
  } finally {
    record = false;
    daemonAnswers = {};
  }
});

test("a plugin page shows one machine, picked from the machines that have it", async () => {
  const machines = [{ name: "local", state: "connected" }, { name: "box", state: "connected" }, { name: "far", state: "connected" }];
  pluginLists([
    pluginRow({ name: "standup", enabled: true }),
    pluginRow({ name: "standup", machine: "box", enabled: false }),
    pluginRow({ name: "solo", machine: "far", enabled: true }),
  ], undefined, machines);
  record = true;
  try {
    const view = pluginsView();
    view.readShownSection(plainCx);
    await drain();
    expect(view.pageMachine("standup", view.pluginRowsOf(view.pluginData, "standup")), "this computer when nothing is wrong").toBe("local");
    expect(view.pageMachine("solo", view.pluginRowsOf(view.pluginData, "solo")), "the only machine that has it").toBe("far");
    let tree = pageOf(view.pluginPage({}, "standup", plainCx));
    expect(texts(tree), "the picker names the machine the page shows").toContain("This computer");
    expect(control(tree, "st-plugin-local/standup-slot"), "the plugin's switch for that machine is in the header").toBeDefined();
    expect(control(tree, "st-ppage-machine"), "no machine card").toBeUndefined();
    control(tree, "st-pmachine-standup")!.click!(null, plainCx);
    tree = pageOf(view.pluginPage({}, "standup", plainCx));
    const list = control(tree, "st-pmachine-standup-list")!;
    expect(texts(list), "only machines with the plugin").toEqual(["This computer · on", "box · off"]);
    control(tree, "st-pmachine-standup-box")!.click!(null, plainCx);
    expect(view.pluginMachine.standup).toBe("box");
    tree = pageOf(view.pluginPage({}, "standup", plainCx));
    expect(texts(tree)).toContain("box");
    expect(control(tree, "st-plugin-box/standup-slot")).toBeDefined();
    expect(control(tree, "st-plugin-local/standup-slot")).toBeUndefined();
    const solo = pageOf(view.pluginPage({}, "solo", plainCx));
    expect(control(solo, "st-pmachine-solo"), "no picker with one machine").toBeUndefined();
    expect(control(solo, "st-plugin-far/solo-slot")).toBeDefined();
    expect(texts(pageOf(view.pluginPage({}, "gone", plainCx)))).toContain("No machine has a plugin called gone now.");
  } finally {
    record = false;
    daemonAnswers = {};
  }
});

test("a plugin page sits under the Plugins bar and has one header line: title, id, chips, picker and the plugin's switch", async () => {
  const machines = [{ name: "local", state: "connected" }, { name: "box", state: "connected" }];
  pluginLists([
    pluginRow({ name: "standup", title: "Daily standup", enabled: false }),
    pluginRow({ name: "standup", machine: "box", title: "Daily standup", enabled: true }),
    pluginRow({ name: "solo", enabled: true }),
    pluginRow({ name: "broken", enabled: false, can_toggle: false, state: "problem", problems: [{ kind: "plugin_yaml", message: "bad yaml", section: "source" }] }),
    pluginRow({ name: "unloaded", enabled: true, can_toggle: true, state: "problem", problems: [{ kind: "plugin_yaml", message: "bad yaml", section: "source" }] }),
  ], undefined, machines);
  daemonAnswers["plugin_job.list"] = { ok: true, result: { machines, jobs: [jobRow({ on: false }), jobRow({ plugin: "solo", job: "workflow:solo", on: true })] } };
  record = true;
  try {
    const view = pluginsView();
    view.section = "plugin:standup";
    view.readShownSection(plainCx);
    await drain();
    expect(texts(view.headerStrip({})), "the bar names the page group, the page keeps its own heading").toEqual(["Plugins"]);

    let tree = pageOf(view.pluginPage({}, "standup", plainCx));
    const header = control(tree, "st-ppage-header")!;
    expect(texts(header).slice(0, 4), "title, id, origin, version").toEqual(["Daily standup", "standup", "Folder", "1.2.0"]);
    expect(texts(header)).toContain("This computer");
    expect(control(header, "st-pmachine-standup"), "two machines have it, so the picker shows").toBeDefined();
    expect(control(header, "st-plugin-local/standup"), "the switch of the picked machine").toBeDefined();
    expect(texts(control(tree, "st-ppage-jobs-stop")!), "off with jobs: they stop too").toEqual(["Its jobs stop too while it's off."]);
    expect(control(tree, "st-ppage-machine"), "no On this machine card").toBeUndefined();
    expect(texts(tree)).not.toContain("On this machine");

    view.pluginMachine.standup = "box";
    tree = pageOf(view.pluginPage({}, "standup", plainCx));
    expect(control(tree, "st-ppage-jobs-stop"), "nothing under the header while it is on").toBeUndefined();

    const solo = pageOf(view.pluginPage({}, "solo", plainCx));
    expect(control(solo, "st-pmachine-solo"), "one machine, no picker").toBeUndefined();
    expect(control(solo, "st-ppage-jobs-stop")).toBeUndefined();

    const broken = pageOf(view.pluginPage({}, "broken", plainCx));
    expect(control(broken, "st-plugin-local/broken-slot")!.tip, "a plugin that did not load shows its switch faded").toBe("Not loaded: fix the problem first");
    const unloaded = pageOf(view.pluginPage({}, "unloaded", plainCx));
    expect(control(unloaded, "st-plugin-local/unloaded-slot")!.tip, "one that could still be switched off fades too while it isn't loaded").toBe("Not loaded: fix the problem first");
    expect(control(broken, "st-ppage-jobs-stop"), "no jobs, no line about them").toBeUndefined();
  } finally {
    record = false;
    daemonAnswers = {};
  }
});

test("a problem is a row with a dot level with its first line and the button that fixes it", async () => {
  const machines = [{ name: "local", state: "connected" }, { name: "box", state: "connected" }];
  const problems = [
    { kind: "plugin_yaml", message: "bad yaml", section: "source", file: "/p/standup/plugin.yaml" },
    { kind: "piece", message: "no inbox picked", piece: "binding:inbox.alerts", section: "bindings" },
    { kind: "piece", message: "host is not set", piece: "input:host", section: "inputs" },
    { kind: "job", message: "panicked", piece: "workflow:digest", section: "jobs" },
    { kind: "piece", message: "bad mod", piece: "mod:panel", section: "problems" },
  ];
  pluginLists([pluginRow({ enabled: true, state: "problem", problems }), pluginRow({ machine: "box", enabled: true, state: "problem", problems: [problems[0]] })], undefined, machines);
  daemonAnswers["plugin_input.list"] = { ok: true, result: { machines, inputs: [inputRow()] } };
  daemonAnswers["plugin_binding.list"] = { ok: true, result: { machines, bindings: [bindingRow()] } };
  daemonAnswers["plugin_job.list"] = { ok: true, result: { machines, jobs: [jobRow()] } };
  record = true;
  commands.length = 0;
  commandArgs.length = 0;
  const scrolls: [number, string][] = [];
  const cx = { ...plainCx, timer: { after: () => {} } };
  try {
    const view = pluginsView();
    view.section = "plugin:standup";
    view.bodyScroll = { scroll_to_item: (index: number, strategy: string) => scrolls.push([index, strategy]) };
    view.readShownSection(cx);
    await drain();
    let tree = pageOf(view.pluginPage({}, "standup", cx));
    const block = control(tree, "st-ppage-problems")!;
    const key = (i: number) => `st-plugin-p-local-standup-${i}`;
    for (let i = 0; i < problems.length; i++) expect(control(block, `${key(i)}-dot`), `problem ${i} has its dot`).toBeDefined();
    expect(texts(control(block, "st-plugin-p-local-standup-0")!)).toEqual(["bad yaml"]);
    expect(texts(control(block, key(1))!)).toEqual(["binding:inbox.alerts: no inbox picked"]);
    expect(texts(control(block, `${key(0)}-file`)!)).toEqual(["Open plugin.yaml"]);
    expect(texts(control(block, `${key(1)}-go`)!)).toEqual(["Pick inbox"]);
    expect(texts(control(block, `${key(2)}-go`)!)).toEqual(["Set input"]);
    expect(texts(control(block, `${key(3)}-go`)!)).toEqual(["Show"]);
    expect(control(block, `${key(4)}-go`), "a problem with no section on the page has no button").toBeUndefined();
    expect(control(block, `${key(4)}-file`)).toBeUndefined();

    control(block, `${key(0)}-file`)!.click!(null, cx);
    expect([commands.at(-1), commandArgs.at(-1)], "the file opens on the row's machine").toEqual(["file.edit", { file: "/p/standup/plugin.yaml", machine: "local" }]);

    control(block, `${key(1)}-go`)!.click!(null, cx);
    expect(view.reveal).toEqual({ id: "standup", anchor: "bindings" });
    pageOf(view.pluginPage({}, "standup", cx));
    // header, problems, jobs, inputs, bindings
    expect(scrolls.at(-1)).toEqual([4, "top"]);
    control(block, `${key(2)}-go`)!.click!(null, cx);
    expect(view.reveal).toEqual({ id: "standup", anchor: "inputs" });

    const order = (items: string[]) => ["Jobs", "Inputs", "Inboxes and Drive", "Version and source"].map((word) => items.indexOf(word));
    const at = order(texts(tree));
    expect(at.every((n) => n >= 0) && [...at].sort((a, b) => a - b).join() === at.join(), "Jobs, Inputs, Inboxes and Drive, then Source").toBe(true);
    expect(JSON.parse(source.match(/^const PLUGIN_ANCHORS = (\[.*\]);$/m)![1])).toEqual(["problems", "jobs", "inputs", "bindings", "adds", "source"]);

    view.pluginMachine.standup = "box";
    view.pluginData.machines = [{ name: "local", state: "connected" }, { name: "box", state: "offline" }];
    tree = pageOf(view.pluginPage({}, "standup", cx));
    const faded = control(tree, "st-plugin-p-box-standup-0-file")!;
    expect(control(tree, "st-plugin-p-box-standup-0-file-slot")!.tip, "a machine out of reach keeps the button, faded, with the reason").toBe("This machine isn't reachable now");
    commands.length = 0;
    faded.click?.(null, cx);
    expect(commands, "the faded button does nothing").toEqual([]);
  } finally {
    record = false;
    daemonAnswers = {};
  }
});

test("an old link to the machine card lands at the top of the page", async () => {
  pluginLists([pluginRow({ enabled: true })]);
  record = true;
  const scrolls: [number, string][] = [];
  const cx = { ...plainCx, timer: { after: () => {} } };
  try {
    const view = pluginsView();
    view.section = "plugin:standup";
    view.bodyScroll = { scroll_to_item: (index: number, strategy: string) => scrolls.push([index, strategy]) };
    view.readShownSection(cx);
    await drain();
    view.reveal = { id: "standup", anchor: "machine" };
    pageOf(view.pluginPage({}, "standup", cx));
    expect(scrolls).toEqual([[0, "top"]]);
    expect(view.reveal).toBeNull();
  } finally {
    record = false;
    daemonAnswers = {};
  }
});

test("Updates reads the release notes only when it shows, once, and lists them inline with the installed and newer ones marked", async () => {
  const release = (version: string, state: string | null) => ({ version, date: "2026-12-08", items: [{ section: "Fixes", markdown: `Fixed in ${version}`, marker: null, fixed: true, media: [] }], spotlight: false, state });
  releaseFeed = [release("0.3.0", "newer"), release("0.2.0", "installed"), ...Array.from({ length: 10 }, (_, i) => release(`0.1.${20 - i}`, null))];
  releaseReads = 0;
  record = true;
  try {
    const view = new Settings();
    Object.assign(view, { section: "look", handle: { focus: () => {} }, releases: null, releasesShown: 8, releasesWidth: 0 });
    view.readShownSection(plainCx);
    await drain();
    expect(releaseReads, "Settings opened on another page reads no notes").toBe(0);

    view.open("updates", plainCx);
    const loading = view.releaseNotesBlock({}, plainCx);
    expect(control(loading, "st-releases-loading"), "the page draws at once, with a quiet line until the notes come").toBeTruthy();
    await drain();
    expect(releaseReads).toBe(1);

    const block = view.releaseNotesBlock({}, plainCx);
    const words = Array.from(renderedItems(block)).filter((item) => typeof item === "string");
    expect(words).toContain("Release notes");
    expect(words).toContain("Fixed in 0.2.0");
    expect(control(block, "st-release-newer-0.3.0"), "a release past the running one is marked").toBeTruthy();
    expect(control(block, "st-release-installed-0.2.0"), "the running release is marked").toBeTruthy();
    expect(control(block, "st-release-installed-0.3.0")).toBeUndefined();
    expect(control(block, "st-release-0.1.15"), "the first batch is eight releases").toBeTruthy();
    expect(control(block, "st-release-0.1.14")).toBeUndefined();

    const more = control(block, "st-releases-more")!;
    expect(more.items.flatMap((item) => Array.from(renderedItems(item))).filter((item) => typeof item === "string")).toContain("Show older releases (4)");
    more.click!({}, plainCx);
    const all = view.releaseNotesBlock({}, plainCx);
    expect(control(all, "st-release-0.1.11"), "Show older releases draws the rest").toBeTruthy();
    expect(control(all, "st-releases-more")).toBeUndefined();

    view.open("look", plainCx);
    view.open("updates", plainCx);
    await drain();
    expect(releaseReads, "the notes are read once per Settings").toBe(1);
  } finally {
    record = false;
    releaseFeed = [];
  }
});

test("a stable release's dev releases fold under it, and a channel switch reads the notes again", async () => {
  const release = (version: string, extra = {}) => ({ version, date: "2026-12-08", items: [{ section: "Fixes", markdown: `Fixed in ${version}`, marker: null, fixed: true, media: [] }], spotlight: false, state: null, ...extra });
  releaseFeed = [release("0.2.0", { state: "installed", stable: { since: "0.1.9", covers: ["0.1.10", "0.2.0"] }, dev: [release("0.2.0"), release("0.1.10")] }), release("0.1.9")];
  releaseReads = 0;
  record = true;
  try {
    const view = new Settings();
    Object.assign(view, { section: "updates", person: { updates: { channel: "stable" } }, handle: { focus: () => {} }, releases: null, releasesShown: 8, releasesWidth: 0, save: async () => null });
    view.loadReleaseNotes(plainCx);
    await drain();
    let block = view.releaseNotesBlock({}, plainCx);
    expect(texts(control(block, "dev-0.2.0")!)).toEqual(["dev folded"]);
    expect(control(block, "dev-0.1.9"), "a release with no dev releases under it has no fold").toBeUndefined();
    (control(block, "dev-0.2.0") as any).onToggle(true, plainCx);
    block = view.releaseNotesBlock({}, plainCx);
    expect(texts(control(block, "dev-0.2.0")!)).toEqual(["dev open"]);
    view.selectChannel("dev", "stable", plainCx);
    await drain();
    await drain();
    expect(releaseReads, "stable and dev show different notes, so a switch reads them again").toBe(2);
  } finally {
    record = false;
    releaseFeed = [];
  }
});

const timedCx = { ...plainCx, timer: { after: () => {} } };

test("app.settings' anchor on a core page scrolls its group to the top and waits for what it names", () => {
  const scrolled: [number, string][] = [];
  const open = (anchor: string | null) => {
    scrolled.length = 0;
    const view = new Settings();
    Object.assign(view, { section: "updates", reveal: anchor ? { id: "core:updates", anchor } : null, releases: { loading: true }, releasesShown: 8, bodyScroll: { scroll_to_item: (ix: number, to: string) => scrolled.push([ix, to]) } });
    return view;
  };
  const notes = open("notes");
  notes.pagePieces({}, timedCx);
  expect(scrolled, "nothing to scroll to while the notes load").toEqual([]);
  notes.releases = { notes: [] };
  notes.pagePieces({}, timedCx);
  notes.pagePieces({}, timedCx);
  expect(scrolled, "the notes follow the Channel, Versions and Daily count groups, scrolled to once").toEqual([[3, "top"]]);
  expect(notes.flash, "the notes are too tall to ring").toBeFalsy();

  const count = open("daily-count");
  count.pagePieces({}, timedCx);
  expect(scrolled, "a group's id is its anchor, shown before the notes load").toEqual([[2, "top"]]);
  expect(count.flash?.anchor).toBe("daily-count");
  expect(count.reveal).toBeNull();

  const unknown = open("nope");
  unknown.pagePieces({}, timedCx);
  expect(scrolled, "an unknown anchor stays at the top").toEqual([]);
  expect(unknown.reveal, "and is dropped").toBeNull();
});

test("Settings pages draw their groups under the anchors app.settings takes", () => {
  const anchors = (section: string, setup: object = {}) => {
    const view = new Settings();
    Object.assign(view, { section, person: {}, machineBusy: {}, machineResults: {}, ...setup });
    return view.coreBlocks({}, plainCx).map(([anchor]: [string | null]) => anchor).filter(Boolean);
  };
  expect(anchors("features", { sharingState: {}, sharingSeen: sharingChanged })).toEqual(["features"]);
  expect(anchors("keyboard")).toEqual(["option-key"]);
  expect(anchors("drive")).toEqual(["reader"]);
  expect(anchors("alerts")).toEqual(["notifications", "toasts", "sounds"]);
  expect(anchors("updates", { releases: { notes: [] } })).toEqual(["channel", "versions", "daily-count", "notes"]);
});

test("the Plugins page takes needs and installed as anchors, and lands at the top when nothing needs you", async () => {
  pluginLists([pluginRow({ enabled: true })]);
  record = true;
  const scrolls: [number, string][] = [];
  const view = pluginsView();
  view.bodyScroll = { scroll_to_item: (index: number, strategy: string) => scrolls.push([index, strategy]) };
  view.readShownSection(plainCx);
  await drain();
  view.reveal = { id: "core:plugins", anchor: "installed" };
  view.pagePieces({}, timedCx);
  expect(scrolls, "header, then Installed").toEqual([[1, "top"]]);
  view.reveal = { id: "core:plugins", anchor: "needs" };
  view.pagePieces({}, timedCx);
  expect(scrolls, "nothing needs you: no block, no scroll").toHaveLength(1);
  expect(view.reveal).toBeNull();
});

test("What it adds lists each piece of the picked machine with its kind, opens what opens and fades Open where it can't", async () => {
  const machines = [{ name: "local", state: "connected" }, { name: "box", state: "connected" }];
  pluginLists([pluginRow({ enabled: true, state: "ok" }), pluginRow({ machine: "box", enabled: true, state: "ok" })], undefined, machines);
  const asked: any[] = [];
  daemonAnswers["plugin.pieces"] = { ok: true, result: { machine: "box", plugin: "standup", pieces: [
    { kind: "workspace", id: "standup:ops", title: "Ops", open: { name: "workspace.open", args: { id: "box/workspace/standup:ops" } } },
    { kind: "skill", id: "standup:deploy" },
    { kind: "mod", id: "standup:panel", note: "Mods and layouts load only from this computer" },
    { kind: "package", id: "standup:infra", skills: ["deploy", "ship-mcp"] },
  ] } };
  record = true;
  commands.length = 0;
  const cx = { ...plainCx, timer: { after: () => {} } };
  try {
    const view = pluginsView();
    view.section = "plugin:standup";
    view.readShownSection(cx);
    await drain();
    view.pluginMachine.standup = "box";
    view.reveal = { id: "standup", anchor: "adds" };
    const scrolls: [number, string][] = [];
    view.bodyScroll = { scroll_to_item: (index: number, strategy: string) => scrolls.push([index, strategy]) };
    const calls = daemonCalls.length;
    let tree = pageOf(view.pluginPage({}, "standup", cx));
    expect(control(tree, "st-ppage-adds"), "nothing shows until the pieces come").toBeUndefined();
    expect(view.reveal, "a link to What it adds waits for them").not.toBeNull();
    await drain();
    expect(daemonCalls.slice(calls).filter(([m]) => m === "plugin.pieces")).toEqual([["plugin.pieces", { machine: "box", plugin: "standup" }]]);

    tree = pageOf(view.pluginPage({}, "standup", cx));
    expect(scrolls, "then the link scrolls to it").toHaveLength(1);
    const adds = control(tree, "st-ppage-adds")!;
    expect(texts(adds)).toContain("What it adds");
    expect(texts(control(adds, "st-piece-workspace-0")!)).toEqual(["Workspace", "Ops", "standup:ops", "Open"]);
    expect(texts(control(adds, "st-piece-skill-1")!), "a skill opens nowhere, so it has no Open").toEqual(["Skill", "standup:deploy"]);
    expect(control(adds, "st-piece-mod-2-slot"), "a mod that can't open here keeps a faded Open with the reason").toBeDefined();
    expect(texts(control(adds, "st-piece-package-3")!), "a skill package names the skills it selects").toEqual(["Skill package", "standup:infra", "Selects deploy, ship-mcp"]);
    control(adds, "st-piece-workspace-0-open")!.click!(null, cx);
    expect(commands.at(-1)).toBe("workspace.open");
    control(adds, "st-piece-mod-2-open")!.click?.(null, cx);
    expect(commands.at(-1), "the faded Open does nothing").toBe("workspace.open");

    pageOf(view.pluginPage({}, "standup", cx));
    await drain();
    expect(daemonCalls.slice(calls).filter(([m]) => m === "plugin.pieces"), "read once per machine and plugin").toHaveLength(1);
  } finally {
    record = false;
    delete daemonAnswers["plugin.pieces"];
  }
});

const SECTION_IDS = ["setup", "look", "alerts", "machines", "config", "features", "updates", "plugins"];

test("each page opens under a header strip that reads the nav entry's name, with no X", () => {
  const view = new Settings();
  record = true;
  try {
    for (const section of SECTION_IDS) {
      view.section = section;
      const strip = view.headerStrip({});
      const nav = view.navList({}, false);
      expect(control(strip, "st-header-title"), `${section} has a title`).toBeTruthy();
      expect(texts(control(nav, `st-s-${section}`)!), `${section}: the strip says what the nav entry says`).toContain(texts(strip)[0]);
      expect(control(strip, "st-header-close"), "Esc closes Settings; the strip has no X").toBeUndefined();
      expect(Array.from(renderedItems(strip)).some((item) => typeof item !== "string" && item.click), "nothing in the strip clicks").toBe(false);
    }
  } finally {
    record = false;
  }
});

test("group headings are section labels and every page spaces its groups by one gap", () => {
  expect(source).toContain("const GROUP_GAP = 24;");
  expect(source, "no page keeps its own group gap").not.toMatch(/v_flex\(\)\.w_full\(\)\.gap\((26|20)\)/);
  expect(source).not.toMatch(/\.gap\(26\)/);
  record = true;
  try {
    const view = new Settings();
    const heading = view.heading({}, "Theme", 3);
    expect(control(heading, "st-h-theme"), "a group heading is the app's SectionLabel").toBeTruthy();
    expect(texts(heading)).toEqual(["Theme", "3"]);
  } finally {
    record = false;
  }
});

test("Updates lists Ktrlr, herdr-core and the daemon in one Versions card under the Channel card, without repeating their names as headings", () => {
  record = true;
  try {
    const view = new Settings();
    const page = view.updates({});
    const words = texts(page);
    expect(words.filter((w) => w === "Versions")).toHaveLength(1);
    for (const name of ["Ktrlr", "herdr-core", "ktrl daemon"]) expect(words, `${name} is a heading only inside its row`).not.toContain(name);
    expect(words).toEqual(expect.arrayContaining(["Ktrlr 0.2.0", "herdr-core 0.1.22", "ktrl daemon 0.2.0"]));
    expect(Array.from(renderedItems(page)).filter((i) => typeof i !== "string" && typeof i.id === "string" && i.id.startsWith("st-h-")).map((i) => i.id)).toEqual(["st-h-channel", "st-h-versions", "st-h-daily-count"]);
  } finally {
    record = false;
  }
});

test("the Channel row picks stable or dev, and says when this build is ahead of its channel or the channel has no release yet", async () => {
  record = true;
  const shown = updatesState;
  try {
    const view = new Settings();
    Object.assign(view, { person: {}, handle: { focus: () => {} } });
    updatesState = { ...shown, app: { ...shown.app, updates: true }, channel: { name: "stable", version: "0.1.190", missing: false } };
    let page = view.updates({});
    expect(texts(page)).toContain("Channel");
    expect(control(page, "st-channel-chip"), "an unset channel is stable").toBeTruthy();
    expect(control(page, "st-channel-ahead"), "0.2.0 is past stable's 0.1.190").toBeTruthy();
    expect(texts(page).join(" ")).toContain("Ktrlr stays on 0.2.0");
    expect(control(page, "st-channel-missing")).toBeUndefined();

    updatesState = { ...updatesState, channel: { name: "stable", version: null, missing: true } };
    page = view.updates({});
    expect(control(page, "st-channel-missing"), "no stable yet: the app stays put and says so").toBeTruthy();
    expect(control(page, "st-channel-ahead")).toBeUndefined();

    updatesState = { ...updatesState, channel: { name: "stable", version: "0.3.0", missing: false } };
    page = view.updates({});
    expect(control(page, "st-channel-ahead"), "a channel ahead of the build is a plain update").toBeUndefined();

    view.person = { updates: { channel: "dev" } };
    page = view.updates({});
    expect(control(page, "st-channel-ahead"), "the last check looked at stable, not dev: no claim about dev").toBeUndefined();

    updatesState = { ...shown, app: { ...shown.app, updates: false } };
    page = view.updates({});
    expect(control(page, "st-channel")?.click, "a build from source has no channel to pick").toBeUndefined();
  } finally {
    record = false;
    updatesState = shown;
  }
});

test("Updates shows the known issues of the version this install runs, with Show for more than one", () => {
  record = true;
  const shown = updatesState;
  try {
    const view = new Settings();
    Object.assign(view, { person: {}, handle: { focus: () => {} } });
    const issues = [{ task: "t-abc", title: "Drive search misses folders with a space." }, { task: "t-def", title: "A second one." }];
    updatesState = { ...shown, app: { ...shown.app, updates: true }, channel: { name: "stable", version: "0.2.0", missing: false, known_issues: issues.slice(0, 1), withdrawn: [] } };
    let page = view.updates({});
    expect(texts(control(page, "st-channel-issues")!)).toContain("1 in 0.2.0: Drive search misses folders with a space.");
    expect(control(page, "st-channel-issues-show"), "one issue needs no Show").toBeUndefined();

    updatesState = { ...updatesState, channel: { ...updatesState.channel, known_issues: issues } };
    page = view.updates({});
    control(page, "st-channel-issues-show")!.click!({}, plainCx);
    page = view.updates({});
    expect(texts(control(page, "st-channel-issues")!)).toEqual(expect.arrayContaining(["Drive search misses folders with a space. (t-abc)", "A second one. (t-def)"]));

    updatesState = { ...updatesState, channel: { ...updatesState.channel, version: "0.1.190" } };
    expect(control(view.updates({}), "st-channel-issues"), "issues of an older stable are not this build's").toBeUndefined();
  } finally {
    record = false;
    updatesState = shown;
  }
});

test("a withdrawn running version says why, waits for the next stable and turns the Updates dot to the error tone", () => {
  record = true;
  const shown = updatesState;
  try {
    const view = new Settings();
    Object.assign(view, { person: {}, handle: { focus: () => {} } });
    updatesState = { ...shown, app: { ...shown.app, updates: true }, checks: true, checked: 1796860800, channel: { name: "stable", version: "0.1.190", missing: false, known_issues: [], withdrawn: [{ version: "0.2.0", reason: "Remote terminals drop after a reconnect." }] } };
    const page = view.updates({});
    const row = control(page, "st-channel-withdrawn")!;
    expect(texts(row)).toContain("0.2.0 was withdrawn");
    expect(texts(row).join(" ")).toContain("Remote terminals drop after a reconnect.");
    expect(control(page, "st-channel-ahead"), "stable points back at 0.1.190, but the row says withdrawn, not ahead").toBeUndefined();
    expect(texts(page).join(" ")).toContain("Waiting for the next stable.");
    expect(control(view.navList({}, false, true), "st-nav-updates-dot")).toBeTruthy();
    expect(control(view.navList({}, false, false), "st-nav-updates-dot")).toBeUndefined();
  } finally {
    record = false;
    updatesState = shown;
  }
});

test("a setup check's dot sits on its title line and says its state in words on hover", () => {
  record = true;
  try {
    const view = new Settings();
    const dot = (state: string) => {
      const row = view.setupRow({ dim: "d" }, "st-x", "Repo folders", "about", { ok: ["g", "Working"], warn: ["a", "Needs a fix"], fail: ["r", "Needs a fix"], skip: ["d", "Not set"] }[state]!, null);
      return { row, state: control(row, "st-x-state")! };
    };
    const states = ["ok", "warn", "fail", "skip"].map((s) => dot(s).state.tip);
    expect(states).toEqual(["Working", "Needs a fix", "Needs a fix", "Not set"]);
    const { row, state } = dot("ok");
    const titleLine = Array.from(renderedItems(row)).find((n) => typeof n !== "string" && n.items.includes(state) && n.items.some((c) => typeof c !== "string" && c.items.includes("Repo folders"))) as any;
    expect(titleLine, "the dot and the title share one line").toBeTruthy();
  } finally {
    record = false;
  }
});

test("the setup page maps each check state to the words its tooltip shows", () => {
  expect(source).toMatch(/ok: \[t\.ansi2, "Working"\]/);
  expect(source).toMatch(/warn: \[t\.ansi3, "Needs a fix"\]/);
  expect(source).toMatch(/skip: \[t\.dim, "Not set"\]/);
});

test("Installed groups plugins in Folder, Git and Built-in bands, each with its own actions, and the page chip says Folder or Git", async () => {
  const machines = [{ name: "local", state: "connected" }];
  pluginLists([
    pluginRow({ name: "scratch", title: "Scratch", origin: "mine", enabled: true }),
    installedRow({ name: "lab-tools", collection: "lab-tools" }),
    pluginRow({ name: "ktrlr", collection: null, origin: "built-in", can_toggle: false, enabled: true }),
  ], [{ machine: "local", name: "team", path: "/p", own: false, problems: [], plugins: 1 }], machines);
  record = true;
  try {
    const view = pluginsView();
    view.readShownSection(plainCx);
    await drain();
    const tree = view.pluginsSection({}, plainCx);
    expect(texts(control(tree, "st-pband-folder-team")!)).toContain("Folder");
    expect(control(tree, "st-pband-folder-other"), "no second Folder band without a second folder").toBeUndefined();
    expect(texts(control(tree, "st-pband-git")!)).toContain("Git");
    expect(texts(control(tree, "st-pband-git-about")!)).toEqual(["From https://github.com/hay-kot/plugins."]);
    expect(control(control(tree, "st-pband-git")!, "st-pinst-check"), "Check for updates sits in the Git band").toBeDefined();
    expect(control(control(tree, "st-pband-folder-team")!, "st-pinst-check")).toBeUndefined();
    expect(control(control(tree, "st-pband-folder-team")!, "st-pband-folder-team-open")).toBeDefined();
    expect(texts(control(tree, "st-pband-built-in")!)).not.toContain("Git");

    const git = texts(control(pageOf(view.pluginPage({}, "lab-tools", plainCx)), "st-ppage-header")!);
    expect(git).toContain("Git");
    expect(git).not.toContain("Collection");
    const source = texts(control(pageOf(view.pluginPage({}, "lab-tools", plainCx)), "st-ppage-source")!);
    expect(source).toContain("Git");
    expect(source.join(" ")).not.toContain("Collection");
    const mine = texts(control(pageOf(view.pluginPage({}, "scratch", plainCx)), "st-ppage-header")!);
    expect(mine).toContain("Folder");
    const built = texts(control(pageOf(view.pluginPage({}, "ktrlr", plainCx)), "st-ppage-header")!);
    expect(built, "built-in has no chip").not.toContain("Built-in");
    expect(control(pageOf(view.pluginPage({}, "ktrlr", plainCx)), "st-ppage-origin-ktrlr")).toBeUndefined();
  } finally {
    record = false;
    daemonAnswers = {};
  }
});

test("each folder is its own Folder band with its path and one Open folder, and the git pull line shows once", async () => {
  pluginLists([
    pluginRow({ name: "scratch", origin: "mine", collection: "personal", enabled: true }),
    pluginRow({ name: "standup", collection: "acme", enabled: true }),
    pluginRow({ name: "digest", collection: "acme", enabled: true }),
  ], [
    { machine: "local", name: "personal", path: "/home/me/personal", own: true, problems: [], plugins: 1 },
    { machine: "local", name: "acme", path: "/code/acme", own: false, problems: [], plugins: 2 },
  ]);
  record = true;
  try {
    const view = pluginsView();
    view.readShownSection(plainCx);
    await drain();
    const tree = view.pluginsSection({}, plainCx);
    expect(texts(control(tree, "st-pband-folder-personal")!).slice(0, 3)).toEqual(["Folder", "personal", "1"]);
    expect(texts(control(tree, "st-pband-folder-acme")!).slice(0, 3)).toEqual(["Folder", "acme", "2"]);
    expect(texts(control(tree, "st-pband-folder-acme-path")!)).toEqual(["/code/acme"]);
    expect(texts(tree).filter((x) => x.startsWith("Edits apply at once")), "the caption shows once").toHaveLength(1);
    expect(texts(tree).filter((x) => x === "Open folder"), "one Open folder per band").toHaveLength(2);
  } finally {
    record = false;
    daemonAnswers = {};
  }
});
