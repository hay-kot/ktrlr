import { test, expect } from "bun:test";
import { readFile } from "node:fs/promises";
import { shellStub } from "./shell-stub";
import { loadUi } from "./ktrlr-ui";

function element() {
  const node = { id: "", children: [] as any[] };
  const el: any = new Proxy(node, { get: (_, method) => {
    if (method === "node") return node;
    return (...args: any[]) => {
      if (method === "id") node.id = args[0];
      if (method === "on_click") (node as any).click = args[0];
      if (method === "tooltip") (node as any).tooltip = args[0];
      if (method === "opacity") (node as any).opacity = args[0];
      if (method === "child") node.children.push(args[0]?.node ?? args[0]);
      if (method === "children") node.children.push(...args[0].map((child: any) => child?.node ?? child));
      if (method === "when" && args[0]) args[1](el);
      return el;
    };
  } });
  return el;
}
const textOf = (node: any): string => typeof node === "string" ? node : (node?.children ?? []).map(textOf).join(" ");
const find = (node: any, id: string): any => node?.id === id ? node : (node?.children ?? []).map((c: any) => find(c, id)).find(Boolean);

async function picker(replies: Record<string, any>) {
  const source = (await readFile(new URL("../defaults/mods/history-picker/main.js", import.meta.url), "utf8"))
    .replace(/^import .*;\n/gm, "").replace("export default class HistoryPicker", "class HistoryPicker").replace(/^export function/gm, "function");
  const calls: unknown[][] = [];
  const closed: unknown[] = [];
  const input = { on() {}, focus() {}, value: () => "" };
  const globals = {
    View: class {}, shell: () => shellStub(), theme: () => ({}), relativeTime: (await loadUi()).relativeTime,
    props: () => ({ overlay: "o1", session: "box/s-1", agent: "claude", name: "Claude", machine: "box" }),
    daemonCall: async (method: string, args: unknown) => { calls.push([method, args]); return replies[method]; },
    closeOverlay: (id: unknown) => closed.push(id),
    InputState: { new: () => input }, Input: { new: () => element() },
    div: element, svg: element, h_flex: element, v_flex: element,
  };
  const Picker = new Function(...Object.keys(globals), `${source}; return { HistoryPicker, detailLine, emptyNote };`)(...Object.values(globals));
  const view = new Picker.HistoryPicker();
  const tasks: Promise<void>[] = [];
  const cx = { notify() {}, spawn: (run: (cx: unknown) => Promise<void>) => { tasks.push(run(cx)); } };
  view.init({}, cx);
  await Promise.all(tasks);
  return { view, calls, closed, cx, tasks, Picker, tree: () => view.render(cx).node };
}

const LIST = { listable: ["claude"], conversations: [
  { id: "c-1", title: "Fix the login page", updated_at: Date.now() - 5 * 60000, turns: 3, branch: "feat/login", folder: "/w" },
  { id: "c-2", title: "Held one", updated_at: Date.now() - 3600000, held: "claude-2", folder: "/w" },
] };

test("the picker lists the session machine's conversations and resumes a pick in a new tab", async () => {
  const p = await picker({ "conversation.history": { ok: true, result: LIST }, "session.open": { ok: true, result: {} } });
  expect(p.calls[0]).toEqual(["conversation.history", { session: "box/s-1", agent: "claude", query: "", limit: 100 }]);
  const text = textOf(p.tree());
  expect(text).toContain("Fix the login page");
  expect(text).toContain("feat/login · 3 messages");
  expect(text).toContain("5m");
  find(p.tree(), "history-c-1").click({}, p.cx);
  await Promise.all(p.tasks);
  expect(p.calls[1]).toEqual(["session.open", { session: "box/s-1", terminal: "agent", agent: "claude", resume: "c-1" }]);
  expect(p.closed).toEqual(["o1"]);
});

test("a held conversation stays in place, faded, and a pick does nothing", async () => {
  const p = await picker({ "conversation.history": { ok: true, result: LIST } });
  const held = find(p.tree(), "history-c-2");
  expect(held.opacity).toBe(shellStub().fade.disabled);
  expect(held.tooltip).toContain("claude-2");
  held.click({}, p.cx);
  expect(p.calls.length).toBe(1);
});

test("a machine that can't answer shows one strip at the bottom with the error on hover", async () => {
  const p = await picker({ "conversation.history": { ok: false, error: { message: "link down" } } });
  const strip = find(p.tree(), "history-strip");
  expect(textOf(strip)).toContain("Couldn't connect to box");
  expect(strip.tooltip).toBe("link down");
});

test("empty and unsupported lists say why", async () => {
  const p = await picker({ "conversation.history": { ok: true, result: { listable: [], conversations: [], unsupported: "gemini keeps no history ktrlr can list" } } });
  expect(textOf(p.tree())).toContain("gemini keeps no history");
  expect(p.Picker.emptyNote({ conversations: [] }, "zzz")).toBe("No conversation matches");
  expect(p.Picker.detailLine({ turns: 1 })).toBe("1 message");
});
