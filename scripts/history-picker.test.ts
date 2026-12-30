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
      if (method === "bg") (node as any).fill = args[0];
      if (method === "hover") (node as any).hovers = true;
      if (method === "absolute") (node as any).floats = true;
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

async function picker(replies: Record<string, any>, { settle = true } = {}) {
  const source = (await readFile(new URL("../defaults/mods/history-picker/main.js", import.meta.url), "utf8"))
    .replace(/^import .*;\n/gm, "").replace("export default class HistoryPicker", "class HistoryPicker").replace(/^export function/gm, "function");
  const calls: unknown[][] = [];
  const closed: unknown[] = [];
  const runs: unknown[][] = [];
  const input = { on() {}, focus() {}, value: () => "" };
  const globals = {
    View: class {}, shell: () => shellStub(), theme: () => ({ row_selected: "tint" }), relativeTime: (await loadUi()).relativeTime,
    props: () => ({ overlay: "o1", session: "box/s-1", agent: "claude", name: "Claude", machine: "box", repo: "globex/billing", folder: "/w", icon: "c.svg", tint: true }),
    run: (name: string, args: unknown) => runs.push([name, args]),
    image: element,
    daemonCall: async (method: string, args: unknown) => { calls.push([method, args]); return replies[method]; },
    closeOverlay: (id: unknown) => closed.push(id),
    InputState: { new: () => input }, Input: { new: () => element() }, ScrollHandle: { new: () => ({ scroll_to_item() {} }) },
    div: element, svg: element, h_flex: element, v_flex: element,
  };
  const Picker = new Function(...Object.keys(globals), `${source}; return { HistoryPicker, detailParts, emptyNote, listState, dayGroup, groupRows, timeLabel, scrollTarget };`)(...Object.values(globals));
  const view = new Picker.HistoryPicker();
  const tasks: Promise<void>[] = [];
  const cx = { notify() {}, spawn: (run: (cx: unknown) => Promise<void>) => { tasks.push(run(cx)); } };
  view.init({}, cx);
  if (settle) await Promise.all(tasks);
  return { view, calls, closed, runs, cx, tasks, Picker, tree: () => view.render(cx).node };
}

const today = new Date();
const at = (daysAgo: number, hour = 12, minute = 5) => new Date(today.getFullYear(), today.getMonth(), today.getDate() - daysAgo, hour, minute).getTime();
const LIST = { listable: ["claude"], conversations: [
  { id: "c-1", title: "Fix the login page", updated_at: at(0, 9, 5), turns: 3, branch: "feat/login", folder: "/w" },
  { id: "c-2", title: "Held one", updated_at: at(0, 8, 30), held: "claude-2", held_terminal: "t9", folder: "/w" },
  { id: "c-3", title: "Older work", updated_at: at(8), turns: 1, folder: "/w-checkout" },
] };

test("the picker lists the session machine's conversations and resumes a pick in a new tab", async () => {
  const p = await picker({ "conversation.history": { ok: true, result: LIST }, "session.open": { ok: true, result: {} } });
  expect(p.calls[0]).toEqual(["conversation.history", { session: "box/s-1", agent: "claude", query: "", limit: 100 }]);
  const text = textOf(p.tree());
  expect(text).toContain("Claude conversations");
  expect(text).toContain("globex/billing");
  expect(text).toContain("Fix the login page");
  expect(text).toContain("feat/login");
  expect(text).toContain("3 messages");
  expect(text).toContain("09:05");
  find(p.tree(), "history-c-1").click({}, p.cx);
  expect(p.calls.length).toBe(1);
  expect(p.runs).toEqual([["session.open", { id: "box/s-1", terminal: "agent", agent: "claude", resume: "c-1" }]]);
  expect(p.closed).toEqual(["o1"]);
});

test("rows fall under day groups, empty groups are left out and the cursor runs across them", async () => {
  const p = await picker({ "conversation.history": { ok: true, result: LIST } });
  const tree = p.tree();
  expect(find(tree, "history-group-Today")).toBeTruthy();
  expect(find(tree, "history-group-Earlier")).toBeTruthy();
  expect(find(tree, "history-group-Yesterday")).toBeUndefined();
  expect(find(tree, "history-group-This week")).toBeUndefined();
  const now = new Date();
  const groups = p.Picker.groupRows(LIST.conversations, now);
  expect(groups.map((g: any) => [g.label, g.rows.map((r: any) => r.index)])).toEqual([["Today", [0, 1]], ["Earlier", [2]]]);
});

test("This week ends six days back and a day is a calendar day", async () => {
  const p = await picker({ "conversation.history": { ok: true, result: LIST } });
  const now = new Date(2026, 11, 12, 0, 10);
  const group = (d: Date) => p.Picker.dayGroup(d.getTime(), now);
  expect(group(new Date(2026, 11, 12, 0, 1))).toBe("Today");
  expect(group(new Date(2026, 11, 11, 23, 50))).toBe("Yesterday");
  expect(group(new Date(2026, 11, 10, 23, 50))).toBe("This week");
  expect(group(new Date(2026, 11, 6, 0, 0))).toBe("This week");
  expect(group(new Date(2026, 11, 5, 23, 59))).toBe("Earlier");
});

test("today and yesterday show a clock time, older rows a date", async () => {
  const p = await picker({ "conversation.history": { ok: true, result: LIST } });
  const now = new Date(2026, 11, 12, 15, 0);
  expect(p.Picker.timeLabel(new Date(2026, 11, 12, 9, 5).getTime(), now)).toBe("09:05");
  expect(p.Picker.timeLabel(new Date(2026, 11, 11, 17, 18).getTime(), now)).toBe("17:18");
  expect(p.Picker.timeLabel(new Date(2026, 11, 8, 10, 0).getTime(), now)).toBe("Dec 8");
});

test("the second line names the checkout folder only when it is not the session's own", async () => {
  const p = await picker({ "conversation.history": { ok: true, result: LIST } });
  const text = (row: unknown, own = "/w") => p.Picker.detailParts(row, own).map((part: any) => part.text);
  expect(text({ branch: "main", turns: 1, folder: "/w" })).toEqual(["main", "1 message"]);
  expect(text({ branch: "main", turns: 4, folder: "/w/" })).toEqual(["main", "4 messages"]);
  expect(text({ turns: 2, folder: "/code/billing-retries" })).toEqual(["2 messages", "billing-retries"]);
  expect(text({ turns: 2, folder: "/code/billing-retries" }, "")).toEqual(["2 messages"]);
  expect(textOf(find(p.tree(), "history-c-3"))).toContain("w-checkout");
  expect(find(p.tree(), "history-c-1").tooltip).toBeUndefined();
});

test("a held row looks like any other and a pick shows the terminal that runs it", async () => {
  const p = await picker({ "conversation.history": { ok: true, result: LIST } });
  const held = find(p.tree(), "history-c-2");
  expect(held.opacity).toBeUndefined();
  expect(held.tooltip).toBeUndefined();
  expect(textOf(held)).toContain("Open in claude-2");
  held.click({}, p.cx);
  expect(p.calls.length).toBe(1);
  expect(p.runs).toEqual([["pane.focus", { terminal: "t9" }]]);
  expect(p.closed).toEqual(["o1"]);
});

test("a row a conversation view holds opens through session.open, which shows that view", async () => {
  const list = { ...LIST, conversations: [{ ...LIST.conversations[1], held_terminal: undefined }] };
  const p = await picker({ "conversation.history": { ok: true, result: list } });
  find(p.tree(), "history-c-2").click({}, p.cx);
  expect(p.runs).toEqual([["session.open", { id: "box/s-1", terminal: "agent", agent: "claude", resume: "c-2" }]]);
  expect(p.calls.length).toBe(1);
  expect(p.closed).toEqual(["o1"]);
});

test("the scroll target is the cursor row, or its group's heading for a group's first row", async () => {
  const p = await picker({ "conversation.history": { ok: true, result: LIST } });
  const rows = LIST.conversations;
  // Today: heading 0, c-1 at 1, c-2 at 2; Earlier: heading 3, c-3 at 4.
  expect(p.Picker.scrollTarget(rows, today, 0)).toBe(0);
  expect(p.Picker.scrollTarget(rows, today, 1)).toBe(2);
  expect(p.Picker.scrollTarget(rows, today, 2)).toBe(3);
});

test("a machine that can't answer swaps the key hints for one strip, with the error on hover", async () => {
  const ok = await picker({ "conversation.history": { ok: true, result: LIST } });
  expect(find(ok.tree(), "history-footer")).toBeTruthy();
  expect(find(ok.tree(), "history-strip")).toBeUndefined();
  expect(textOf(find(ok.tree(), "history-footer"))).toContain("Resume in a new tab");

  const p = await picker({ "conversation.history": { ok: false, error: { message: "link down" } } });
  const strip = find(p.tree(), "history-strip");
  expect(textOf(strip)).toContain("Couldn't connect to box");
  expect(strip.tooltip).toBe("link down");
  expect(find(p.tree(), "history-footer")).toBeUndefined();
});

test("a failed read keeps the last list, dimmed", async () => {
  const p = await picker({ "conversation.history": { ok: true, result: LIST } });
  p.view.failed = "link down";
  expect(find(p.tree(), "history-rows").opacity).toBe(shellStub().fade.inactive);
  expect(find(p.tree(), "history-c-1")).toBeTruthy();
});

test("empty and unsupported lists say why", async () => {
  const p = await picker({ "conversation.history": { ok: true, result: { listable: [], conversations: [], unsupported: "gemini keeps no history ktrlr can list" } } });
  expect(textOf(p.tree())).toContain("gemini keeps no history");
  expect(p.Picker.emptyNote({ conversations: [] }, "zzz")).toBe("No conversation matches");
  expect(p.Picker.emptyNote({ conversations: [] }, "", "Claude conversations in globex/billing")).toBe("No past Claude conversations in globex/billing yet");
});

test("the picker opens with a loading row and skeleton rows until the first answer", async () => {
  let answer: (reply: unknown) => void = () => {};
  const reply = new Promise((resolve) => { answer = resolve; });
  const p = await picker({ "conversation.history": reply }, { settle: false });
  const loading = p.tree();
  expect(textOf(find(loading, "history-loading"))).toContain("Reading conversations");
  expect(find(loading, "history-loading-spinner")).toBeTruthy();
  expect(find(loading, "history-skeleton-0")).toBeTruthy();
  expect(find(loading, "history-searching")).toBeUndefined();
  expect(find(loading, "history-empty")).toBeUndefined();
  expect(find(loading, "history-footer")).toBeTruthy();
  answer({ ok: true, result: LIST });
  await Promise.all(p.tasks);
  const ready = p.tree();
  expect(find(ready, "history-loading")).toBeUndefined();
  expect(find(ready, "history-skeleton-0")).toBeUndefined();
  expect(find(ready, "history-c-1")).toBeTruthy();
});

test("a search in flight keeps the rows and spins in the search field", async () => {
  const p = await picker({ "conversation.history": { ok: true, result: LIST } });
  expect(find(p.tree(), "history-searching")).toBeUndefined();
  p.view.pending = true;
  const tree = p.tree();
  expect(find(tree, "history-searching")).toBeTruthy();
  expect(find(tree, "history-c-1")).toBeTruthy();
  expect(find(tree, "history-loading")).toBeUndefined();
});

test("a first read that fails says so in the list and offers to try again", async () => {
  const replies: Record<string, any> = { "conversation.history": { ok: false, error: { message: "link down" } } };
  const p = await picker(replies);
  const error = find(p.tree(), "history-error");
  expect(textOf(error)).toContain("Couldn't read the conversations");
  expect(error.tooltip).toBe("link down");
  expect(find(p.tree(), "history-loading")).toBeUndefined();
  expect(find(p.tree(), "history-empty")).toBeUndefined();
  replies["conversation.history"] = { ok: true, result: LIST };
  find(p.tree(), "history-retry").click({}, p.cx);
  expect(find(p.tree(), "history-loading")).toBeTruthy();
  await Promise.all(p.tasks);
  expect(p.calls.length).toBe(2);
  expect(find(p.tree(), "history-error")).toBeUndefined();
  expect(find(p.tree(), "history-c-1")).toBeTruthy();
});

test("an empty history says so once loaded, with no loading row", async () => {
  const p = await picker({ "conversation.history": { ok: true, result: { listable: ["claude"], conversations: [] } } });
  const tree = p.tree();
  expect(textOf(find(tree, "history-empty"))).toBe("No past Claude conversations in globex/billing yet");
  expect(find(tree, "history-loading")).toBeUndefined();
  expect(find(tree, "history-error")).toBeUndefined();
});

test("the list is loading, failed or ready", async () => {
  const p = await picker({ "conversation.history": { ok: true, result: LIST } });
  expect(p.Picker.listState(null, null)).toBe("loading");
  expect(p.Picker.listState(null, "down")).toBe("failed");
  expect(p.Picker.listState(LIST, "down")).toBe("ready");
  expect(p.Picker.listState(LIST, null)).toBe("ready");
});

test("the row under the cursor has the selection tint, no bar, and keeps the tint under the pointer", async () => {
  const { tree } = await picker({ "conversation.history": { ok: true, result: LIST } });
  const [selected, other] = ["history-c-1", "history-c-2"].map((id) => find(tree(), id));
  expect([selected.fill, selected.hovers]).toEqual(["tint", undefined]);
  expect(selected.children.some((c: any) => c.floats)).toBe(false);
  expect([other.fill, other.hovers]).toEqual([undefined, true]);
});
