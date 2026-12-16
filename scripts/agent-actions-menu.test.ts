import { expect, test } from "bun:test";
import { shellStub } from "./shell-stub";
import { readFile } from "node:fs/promises";
import { loadUi } from "./ktrlr-ui";

type Item = { label: string; icon?: string; command?: string; hint?: string; picture?: unknown; disabled?: string; action?: () => void };

async function source(path: string) {
  return (await readFile(new URL(`../defaults/mods/${path}`, import.meta.url), "utf8")).replace(/^import .*;\n/gm, "");
}

async function sidebarMenu(options: Record<string, unknown>) {
  const ran: unknown[] = [];
  const text = (await source("sidebar/menus.js")).replace(/^export /gm, "");
  const bindings: Record<string, unknown> = {
    div: () => ({}), image: () => ({}), svg: () => ({}), shell: () => shellStub(), h_flex: () => ({}), v_flex: () => ({}), ScrollHandle: {},
    agents: () => [], closeOverlay() {}, shared: () => null, daemonCall: async () => ({ ok: true, result: { actions: [] } }), keys: () => [], machines: () => [], props: () => ({}),
    run: (...args: unknown[]) => ran.push(args), openOverlay: (o: unknown) => ran.push(["openOverlay", o]), spaces: () => [], window: () => ({ platform: "linux" }),
    coreMachines: async () => [], PALETTE: [], markFill: () => "",
    formatShortcut: (await loadUi()).formatShortcut,
    moveSection() {}, moveTarget: () => null, sidebarSections: () => [], toggleSection() {},
  };
  const { SidebarMenu } = new Function(...Object.keys(bindings), `${text}\nreturn { SidebarMenu };`)(...Object.values(bindings));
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

test("a session row with one agent lists that agent's actions inline, each naming it, and leaves its notify modes to the agent's own menus", async () => {
  const { menu, ran } = await sidebarMenu({ menu: "space", space: "box/s-1", state: "active", refuses: [], agents: [{ name: "claude", actions: actionsOf("claude") }] });
  const items = menu.spaceItems() as (Item & { heading?: string; separated?: boolean })[];
  const at = items.findIndex(i => i.label === "Conversation View");
  expect(items.slice(at, at + 2).map(i => i.label)).toEqual(["Conversation View", "Switch agent..."]);
  expect(items[at].heading).toBeUndefined();
  expect(items.some(i => i.label === "Mute")).toBe(false);
  items[at + 1].action!();
  expect(ran).toEqual([["session.switch", { session: "box/s-1", agent: "claude" }]]);
});

test("a session row with several agents lists each agent's actions under its name", async () => {
  const { menu, ran } = await sidebarMenu({ menu: "space", space: "box/s-1", state: "active", refuses: [], agents: [{ name: "claude", actions: actionsOf("claude") }, { name: "pi", actions: actionsOf("pi") }] });
  const items = menu.spaceItems() as (Item & { heading?: string })[];
  expect(items.filter(i => i.heading).map(i => [i.heading, i.label])).toEqual([["claude", "Conversation View"], ["pi", "Conversation View"]]);
  items.filter(i => i.label === "Switch agent...")[1].action!();
  expect(ran).toEqual([["session.switch", { session: "box/s-1", agent: "pi" }]]);
});

test("a stopped session's agent actions stay, faded with the app's reason", async () => {
  const { menu } = await sidebarMenu({ menu: "space", space: "box/s-1", state: "stopped", refuses: [], agents: [{ name: "claude", actions: actionsOf("claude", "Start the session first") }] });
  expect((menu.spaceItems() as Item[]).find(i => i.label === "Switch agent...")?.disabled).toBe("Start the session first");
});

test("a session that is still being made lists no agent actions", async () => {
  const { menu } = await sidebarMenu({ menu: "space", space: "s-4", state: "creating", refuses: [], agents: [{ name: "claude", actions: actionsOf("claude") }] });
  expect((menu.spaceItems() as Item[]).some(i => i.label === "Switch agent...")).toBe(false);
});

test("an agent row's menu (the Agents section, an unshown conversation) lists all its actions, notify modes checked", async () => {
  const { menu, ran } = await sidebarMenu({ menu: "agent", session: "box/s-1", agent: "pi", actions: actionsOf("pi") });
  const items = menu.agentItems() as (Item & { checked?: boolean; separated?: boolean })[];
  expect(items.map(i => [i.label, i.checked === true, i.separated === true])).toEqual([["Conversation View", false, false], ["Switch agent...", false, true], ["Mute", true, true]]);
  items[2].action!();
  expect(ran).toEqual([["agent.notify", { session: "box/s-1", agent: "pi", mode: "mute" }]]);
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
