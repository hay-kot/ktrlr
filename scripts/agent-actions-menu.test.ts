import { expect, test } from "bun:test";
import { shellStub } from "./shell-stub";
import { readFile } from "node:fs/promises";
import { loadUi } from "./ktrlr-ui";
import { modFunction } from "./mod-function";

type Item = { label: string; icon?: string; command?: string; hint?: string; picture?: unknown; disabled?: string; action?: () => void };

async function source(path: string) {
  return (await readFile(new URL(`../defaults/mods/${path}`, import.meta.url), "utf8")).replace(/^import .*;\n/gm, "");
}

async function sidebarMenu(options: Record<string, unknown>, spaces: unknown[] = []) {
  const ran: unknown[] = [];
  const text = (await source("sidebar/menus.js")).replace(/^export /gm, "");
  const bindings: Record<string, unknown> = {
    div: () => ({}), image: () => ({}), svg: () => ({}), shell: () => shellStub(), h_flex: () => ({}), v_flex: () => ({}), ScrollHandle: {},
    agents: () => [], closeOverlay() {}, shared: () => null, daemonCall: async () => ({ ok: true, result: { actions: [] } }), keys: () => [], machines: () => [], props: () => ({}),
    run: (...args: unknown[]) => ran.push(args), openOverlay: (o: unknown) => ran.push(["openOverlay", o]), spaces: () => spaces, window: () => ({ platform: "linux" }),
    coreMachines: async () => [], PALETTE: [], markFill: () => "",
    formatShortcut: (await loadUi()).formatShortcut, agentMenu: (await loadUi()).agentMenu, agentsMenu: (await loadUi()).agentsMenu,
    moveSection() {}, moveTarget: () => null, sidebarSections: () => [], toggleSection() {},
  };
  const { SidebarMenu } = modFunction(bindings, `${text}\nreturn { SidebarMenu };`);
  const pending: Promise<unknown>[] = [];
  const cx = { focus_handle: () => ({ focus() {} }), notify() {}, spawn: (task: (cx: unknown) => Promise<unknown>) => pending.push(task(cx)) };
  const menu = new SidebarMenu(options, cx);
  await Promise.all(pending);
  return { menu, ran };
}

type Action = { id: string; label: string; icon: string; group: string; command: string; args: Record<string, unknown>; checked: boolean; disabled: string | null };

// What the app's agent_actions gives one agent (src/agent_actions.rs).
const actionsOf = (agent: string, disabled: string | null = null): Action[] => [
  { id: "view", label: "Conversation View", icon: "message-square", group: "conversation", command: "conversation.switch", args: { session: "box/s-1", agent, view: "conversation" }, checked: false, disabled },
  { id: "switch", label: "Switch agent...", icon: "arrow-left-right", group: "agent", command: "session.switch", args: { session: "box/s-1", agent }, checked: false, disabled },
  { id: "notify-mute", label: "Mute", icon: "ban", group: "notify", command: "agent.notify", args: { session: "box/s-1", agent, mode: "mute" }, checked: true, disabled: null },
];

type Row = Item & { heading?: string; separated?: boolean; checked?: boolean; submenu?: string; parent?: string; open?: boolean };

test("a session row with one agent lists its actions under Agent, each naming it, and leaves its notify modes to the agent's own menus", async () => {
  const { menu, ran } = await sidebarMenu({ menu: "space", space: "box/s-1", state: "active", refuses: [], agents: [{ name: "claude", actions: actionsOf("claude") }] });
  const items = menu.spaceItems() as Row[];
  const at = items.findIndex(i => i.label === "Conversation View");
  expect([items[at].heading, items[at].separated, items[at + 1].label]).toEqual(["Agent", true, "Switch agent..."]);
  expect(items.some(i => i.label === "Mute" || i.label === "Notify")).toBe(false);
  items[at + 1].action!();
  expect(ran).toEqual([["session.switch", { session: "box/s-1", agent: "claude" }]]);
});

test("a session row with several agents folds each agent's actions into a submenu under Agents", async () => {
  const { menu, ran } = await sidebarMenu({ menu: "space", space: "box/s-1", state: "active", refuses: [], agents: [{ name: "claude", actions: actionsOf("claude") }, { name: "pi", actions: actionsOf("pi") }] });
  const items = menu.spaceItems() as Row[];
  const subs = items.filter(i => i.submenu);
  expect(subs.map(i => [i.label, i.heading ?? null])).toEqual([["claude", "Agents"], ["pi", null]]);
  expect(items.some(i => i.label === "Switch agent...")).toBe(false);
  let rows = menu.expand(items) as Row[];
  rows.find(r => r.submenu === "pi")!.action!();
  rows = menu.expand(items) as Row[];
  const children = rows.filter(r => r.parent === "pi");
  expect(children.map(r => r.label)).toEqual(["Conversation View", "Switch agent..."]);
  children[1].action!();
  expect(ran).toEqual([["session.switch", { session: "box/s-1", agent: "pi" }]]);
});

// Hayden, t-4z7pi9kk: the + and each agent's own menus cover them.
test("a chat row lists no agent actions, with one agent or several, from the tree and from the spaces list", async () => {
  const one = [{ name: "claude", actions: actionsOf("claude") }];
  const two = [...one, { name: "pi", actions: actionsOf("pi") }];
  const space = { id: "box/s-1", kind: "chat", sessionState: "active", refuses: ["session.recycle"] };
  for (const agents of [one, two]) {
    const menus = [
      await sidebarMenu({ menu: "space", space: "box/s-1", state: "active", chat: true, refuses: ["session.recycle"], agents }),
      await sidebarMenu({ menu: "space", space: "box/s-1" }, [{ ...space, agents }]),
    ];
    for (const { menu } of menus) {
      const items = menu.spaceItems() as Row[];
      expect(items.some(i => i.submenu || i.heading === "Agent" || i.heading === "Agents")).toBe(false);
      expect(items.map(i => i.label)).toEqual(expect.arrayContaining(["Edit...", "Color", "Notify me", "Pin", "Delete"]));
      expect(items.some(i => ["Conversation View", "Switch agent...", "claude", "pi"].includes(i.label))).toBe(false);
    }
  }
});

test("a stopped session's agent actions stay, faded with the app's reason", async () => {
  const { menu } = await sidebarMenu({ menu: "space", space: "box/s-1", state: "stopped", refuses: [], agents: [{ name: "claude", actions: actionsOf("claude", "Start the session first") }] });
  expect((menu.spaceItems() as Item[]).find(i => i.label === "Switch agent...")?.disabled).toBe("Start the session first");
});

test("a session that is still being made lists no agent actions", async () => {
  const { menu } = await sidebarMenu({ menu: "space", space: "s-4", state: "creating", refuses: [], agents: [{ name: "claude", actions: actionsOf("claude") }] });
  expect((menu.spaceItems() as Item[]).some(i => i.label === "Switch agent...")).toBe(false);
});

test("an agent row's menu (the Agents section, an unshown conversation) groups its actions under Agent and folds its notify modes", async () => {
  const { menu, ran } = await sidebarMenu({ menu: "agent", session: "box/s-1", agent: "pi", actions: actionsOf("pi") });
  const items = menu.agentItems() as Row[];
  expect(items.map(i => [i.label, i.heading ?? null, Boolean(i.submenu)])).toEqual([["Conversation View", "Agent", false], ["Switch agent...", null, false], ["Notify", null, true]]);
  (menu.expand(items) as Row[])[2].action!();
  const rows = menu.expand(items) as Row[];
  const mute = rows.find(r => r.parent === "Notify" && r.label === "Mute")!;
  expect(mute.checked).toBe(true);
  mute.action!();
  expect(ran).toEqual([["agent.notify", { session: "box/s-1", agent: "pi", mode: "mute" }]]);
  menu.at = rows.indexOf(rows.find(r => r.parent === "Notify")!);
  menu.side(rows, false);
  expect((menu.expand(items) as Row[]).some(r => r.parent === "Notify")).toBe(false);
  expect(menu.at).toBe(2);
});

test("a session's own items go under Session, and more than three actions fold into one Actions row", async () => {
  const actions = ["a", "b", "c", "d"].map(id => ({ id, label: id.toUpperCase(), inputs: [], type: "shell" }));
  const { menu } = await sidebarMenu({ menu: "space", space: "box/s-1", state: "active", refuses: [] });
  menu.actions = actions;
  const items = menu.spaceItems() as Row[];
  expect(items.find(i => i.label === "Ship settings...")?.heading).toBe("Session");
  const folded = items.find(i => i.submenu === "Actions") as Row & { children: Row[] };
  expect(folded.children.map(c => c.label)).toEqual(["A", "B", "C", "D"]);
  menu.actions = actions.slice(0, 3);
  expect((menu.spaceItems() as Row[]).some(i => i.submenu)).toBe(false);
});

test("the agent menu the app opens runs session.switch with the pick and shows each agent's hint and icon", async () => {
  const items = [
    { label: "Codex", icon: "terminal", picture: { path: "icons/codex.svg", tint: true }, hint: "keeps the conversation", command: "session.switch", args: { session: "box/s-1", to: "codex" } },
    { label: "Gemini", icon: "terminal", picture: null, hint: "sends a summary", command: "session.switch", args: { session: "box/s-1", to: "gemini" } },
  ];
  const { menu, ran } = await sidebarMenu({ menu: "items", items });
  const shown = menu.commandItems() as Item[];
  expect(shown.map(i => [i.label, i.hint])).toEqual([["Codex", "keeps the conversation"], ["Gemini", "sends a summary"]]);
  expect(shown[0].picture).toEqual({ path: "icons/codex.svg", tint: true });
  shown[1].action!();
  expect(ran).toEqual([["session.switch", { session: "box/s-1", to: "gemini" }]]);
});

test("a session's menu offers Ship settings, which opens its dialog; a chat's does not", async () => {
  const { menu, ran } = await sidebarMenu({ menu: "space", space: "box/s-1", state: "stopped", refuses: [] });
  const item = (menu.spaceItems() as Item[]).find(i => i.label === "Ship settings...")!;
  item.action!();
  expect(ran).toEqual([["openOverlay", { mod: "ship-settings", kind: "dialog", props: { session: "box/s-1" } }]]);
  const chat = await sidebarMenu({ menu: "space", space: "s-2", state: "active", chat: true, refuses: ["session.switch"] });
  expect((chat.menu.spaceItems() as Item[]).some(i => i.label === "Ship settings...")).toBe(false);
});
