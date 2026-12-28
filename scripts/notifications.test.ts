import { test, expect } from "bun:test";
import { readFile } from "node:fs/promises";
import { shellStub } from "./shell-stub";
import { loadUi } from "./ktrlr-ui";
import { Element } from "./element-stub";

// The bell's filters are segments in the app's segmented box, not filled pills (UI audit item 19).
const element = () => new Element();
const source = (await readFile(new URL("../defaults/mods/notifications/main.js", import.meta.url), "utf8"))
  .replace(/^import .*;\n/gm, "").replace("export default class Notifications", "class Notifications");
const theme = new Proxy({}, { get: (_, key) => `#${String(key)}` });
const stored: Record<string, unknown> = {};
let features = ["needs-you"];
const ran: unknown[][] = [];
let daemonCall = async (_method: string, _params: unknown): Promise<any> => ({ ok: true, result: { notifications: [] } });
let scrollState = { offset: 0, viewport: 300, content: 300 };
const scrollHandle = {
  offset: () => ({ x: 0, y: scrollState.offset }), viewport_size: () => ({ width: 360, height: scrollState.viewport }),
  content_size: () => ({ width: 360, height: scrollState.content }),
};
const pathBuilder: any = new Proxy({}, { get: (_, key) => key === "build" ? () => "path" : () => pathBuilder });
const { relativeTime } = await loadUi();
const timed: string[] = [];
const globals = {
  window: { paint_path: (_path: unknown, background: unknown) => Object.assign(element(), { background }) },
  PathBuilder: { fill: () => pathBuilder }, ScrollHandle: { new: () => scrollHandle },
  Background: { linear_gradient: (angle: number, from: string, to: string) => ({ angle, from, to }) },
  relativeTime: (at: Date, now: Date) => { timed.push(at.toISOString()); return relativeTime(at, now); },
  tint: (color: string, level: string) => `${color}/${level}`, shell: () => shellStub(), View: class {}, div: element, svg: element, image: element, v_flex: element, h_flex: element,
  InputState: { new: () => ({ on() {}, value: () => "" }) }, Input: { new: element }, Switch: { new: element }, SwitchFace: { new: element },
  featureEnabled: (id: string) => features.includes(id),
  notifications: () => ({ changed: 0, unread: 0 }), terminals: () => [], daemonCall: (method: string, params: unknown) => daemonCall(method, params),
  run: (...args: unknown[]) => { ran.push(args); }, theme: () => theme, closeOverlay() {}, props: () => ({}), shared: (k: string) => stored[k], setShared: (k: string, v: unknown) => { stored[k] = v; },
};
const cx0 = { spawn() {}, focus_handle: () => ({ focus() {} }) };
const Notifications = new Function(...Object.keys(globals), `${source}\nreturn Notifications;`)(...Object.values(globals));

function find(root: any, id: string): any {
  if (root?.calls?.id?.[0] === id) return root;
  for (const child of root?.nodes ?? []) {
    const found = find(child, id);
    if (found) return found;
  }
}

test("the bell's filters sit in the segmented box, the chosen one raised, not a filled accent pill", () => {
  const view = new Notifications();
  view.init({}, cx0);
  view.rows = [{ id: "1", at: "2026-12-08T10:00:00Z", event: "finished", title: "a", body: "", source: "x", read_at: null }];
  const tree = view.render({ notify() {} });
  const box = find(tree, "notif-filters");
  expect(box).toBeDefined();
  expect(box.calls.rounded).toEqual([shellStub().radius.lg]);
  expect(box.calls.border_1).toBeDefined();
  expect(box.nodes.map((n: any) => n.calls.id[0])).toEqual(["notif-segment-all", "notif-segment-finished", "notif-segment-other"]);
  const [all, finished] = box.nodes;
  expect(all.calls.bg).toEqual(["#raised"]);
  expect(all.calls.rounded).toEqual([shellStub().radius.md]);
  expect(finished.calls.bg).toBeUndefined();
  expect(find(tree, "notif-pill-all")).toBeUndefined();
});

const needsRow = { id: "2", at: "2026-12-08T11:00:00Z", event: "needs_you", level: "needs", title: "b", body: "", source: "x", read_at: null };
const finishedRow = { id: "1", at: "2026-12-08T10:00:00Z", event: "finished", title: "a", body: "", source: "x", read_at: null };

function draw(rows: any[], hovered: string | null = null) {
  const view = new Notifications();
  view.init({}, cx0);
  view.rows = rows;
  view.hovered = hovered;
  return view.render({ notify() {} });
}

const inset = shellStub().radius.dialog;

test("every edge of the popup sits on one inset on both sides, and the unread bar stays out of the row's content", () => {
  scrollState = { offset: 0, viewport: 300, content: 300 };
  const tree = draw([needsRow, finishedRow]);
  const list = find(tree, "notif-list");
  const rows = list.nodes.filter((n: any) => n.calls.id[0].startsWith("notif-") && !n.calls.id[0].startsWith("notif-day"));
  expect(rows).toHaveLength(2);
  for (const row of rows) expect(row.calls.px).toEqual([inset]);
  for (const day of list.nodes.filter((n: any) => n.calls.id[0].startsWith("notif-day"))) expect(day.calls.px).toEqual([inset]);
  expect(rows[0].calls.border_l).toBeUndefined();
  expect(find(rows[0], "notif-bar-2").calls.absolute).toBeDefined();
  expect(find(rows[1], "notif-bar-1")).toBeUndefined();
  const [header, filters, search] = tree.nodes;
  for (const part of [header, filters, search]) expect(part.calls.px).toEqual([inset]);
});

test("the dismiss X replaces the time on hover and both end on the row's right edge", () => {
  const rest = find(draw([finishedRow]), "notif-when-1");
  const [time, dismiss] = rest.nodes;
  expect(time.calls.opacity).toEqual([1]);
  expect(dismiss.calls.opacity).toEqual([0]);
  expect(dismiss.calls.absolute).toBeDefined();
  expect(dismiss.calls.right).toEqual([0]);
  const hovered = find(draw([finishedRow], "1"), "notif-when-1");
  expect(hovered.nodes[0].calls.opacity).toEqual([0]);
  expect(hovered.nodes[1].calls.opacity).toEqual([1]);
});

test("the list fades into the popup's bottom edge only while more rows wait below", () => {
  scrollState = { offset: 0, viewport: 300, content: 300 };
  expect(find(draw([finishedRow]), "notif-fade")).toBeUndefined();
  scrollState = { offset: 0, viewport: 300, content: 900 };
  const fade = find(draw([finishedRow]), "notif-fade");
  expect(fade.calls.bottom).toEqual([0]);
  expect(fade.nodes[0].background).toEqual({ angle: 180, from: "#popove00", to: "#popover" });
  scrollState = { offset: 600, viewport: 300, content: 900 };
  expect(find(draw([finishedRow]), "notif-fade")).toBeUndefined();
});

test("an unread ask row offers its options in place, and a click answers a pick-one ask", () => {
  const calls: any[] = [];
  daemonCall = async (method: string, params: unknown) => { calls.push([method, params]); return { ok: true, result: {} }; };
  const askRow = { id: "3", at: "2026-12-08T12:00:00Z", event: "raised", level: "needs", title: "fix asks: Storage", body: "How?", source: "ask", machine: "box", session: "s-1", read_at: null };
  const view = new Notifications();
  view.init({}, cx0);
  view.rows = [askRow];
  view.asks = [
    { id: "box/ask-2", machine: "box", session: "box/s-1", questions: [{ question: "Other?", options: [{ label: "No" }] }] },
    { id: "box/ask-1", machine: "box", session: "box/s-1", questions: [{ question: "How?", options: [{ label: "Join table" }, { label: "JSON column" }] }] },
  ];
  const tree = view.render({ notify() {} });
  const choices = find(tree, "ask-box/ask-1");
  expect(choices.nodes.map((n: any) => n.calls.id[0])).toEqual(["ask-box/ask-1-0", "ask-box/ask-1-1", "ask-box/ask-1-more", "ask-box/ask-1-foot"]);
  for (const row of choices.nodes.slice(0, 3)) {
    expect(row.calls.w_full).toBeDefined();
    expect(row.calls.border_b_1).toBeDefined();
    expect(row.calls.border_color).toEqual(["foreground/fill"]);
  }
  expect(find(tree, "ask-box/ask-1-decline")).toBeDefined();
  let spawned: any;
  choices.nodes[1].calls.on_click[0](null, { stop_propagation() {}, spawn: (f: any) => { spawned = f; }, notify() {} });
  spawned({ spawn() {}, notify() {} });
  expect(calls[0]).toEqual(["ask.answer", { id: "box/ask-1", answer: ["JSON column"] }]);
  calls.length = 0;
  find(tree, "ask-box/ask-1-decline").calls.on_click[0](null, { stop_propagation() {}, spawn: (f: any) => { spawned = f; }, notify() {} });
  spawned({ spawn() {}, notify() {} });
  expect(calls).toEqual([["ask.cancel", { id: "box/ask-1" }]]);
  const cx = { stop_propagation() {}, spawn: (f: any) => { spawned = f; }, notify() {} };
  spawned = undefined;
  view.searching = true;
  view.key({ key: "1" }, cx);
  expect(spawned).toBeUndefined();
  view.searching = false;
  view.key({ key: "1" }, cx);
  spawned({ spawn() {}, notify() {} });
  expect(calls.at(-1)).toEqual(["ask.answer", { id: "box/ask-1", answer: ["Join table"] }]);
  ran.length = 0;
  view.key({ key: "3" }, cx);
  expect(ran).toEqual([["needs_you.open", { ask: "box/ask-1" }]]);
  expect(calls.some(([method]) => method === "notification.read")).toBe(false);
  view.rows = [{ ...askRow, read_at: "2026-12-08T12:01:00Z" }];
  expect(find(view.render({ notify() {} }), "ask-box/ask-1")).toBeUndefined();
});

const askRowOf = (id: string, minute: string, body: string, more = {}) => ({ id, at: `2026-12-08T12:${minute}:00.000Z`, event: "raised", level: "needs", title: `fix asks: ${body}`, body, source: "ask", machine: "box", session: "s-1", read_at: null, ...more });
const askWith = (id: string, question: string) => ({ id: `box/${id}`, machine: "box", session: "box/s-1", questions: [{ question, options: [{ label: "Yes" }] }] });
const older = askRowOf("8", "00", "Older?");
const newer = askRowOf("9", "05", "Newer?");
const build = askRowOf("9", "05", "Build failed", { source: "ktrl", level: "error", terminal: "t9" });
function drawn(rows: any[], asks: any[]) {
  const view = new Notifications();
  view.init({}, cx0);
  view.rows = rows;
  view.asks = asks;
  timed.length = 0;
  return view.render({ notify() {} });
}

test("an entry shows the session's question that is still open, not the newer row that hides it", () => {
  const hiddenBy = {
    "an answered question": { ...newer, read_at: "2026-12-08T12:06:00Z" },
    "a question whose row is not read yet": newer,
    "a plain notification": build,
  };
  for (const [what, latest] of Object.entries(hiddenBy)) {
    const tree = drawn([latest, older], [askWith("ask-8", "Older?")]);
    const entry = find(tree, "notif-9-8");
    expect(find(entry, "ask-box/ask-8"), what).toBeDefined();
    expect(words(entry), what).toContain("fix asks: Older?");
    expect(words(entry), what).toContain("Older? · ask · box");
    expect(words(entry).join(), what).not.toContain(latest.body);
    expect(timed, what).toEqual([older.at]);
    ran.length = 0;
    entry.calls.on_click[0]();
    expect(ran, what).toEqual([["nav.go", { session: "box/s-1" }]]);
  }
  const both = drawn([newer, older], [askWith("ask-8", "Older?"), askWith("ask-9", "Newer?")]);
  expect(find(both, "ask-box/ask-9")).toBeDefined();
  expect(find(both, "ask-box/ask-8")).toBeUndefined();
  const none = drawn([{ ...newer, read_at: "x" }, { ...older, read_at: "x" }], []);
  expect(words(find(none, "notif-9-8"))).toContain("fix asks: Newer?");
});

test("an entry with no question to offer shows its latest row, and never answers under another question's words", () => {
  const withoutAsk = {
    "no ask waits": [],
    "an older ktrl lists no questions": [{ id: "box/ask-8", machine: "box", session: "box/s-1", question: "Older?" }],
    "only another question of the session waits": [askWith("ask-7", "Unseen?")],
  };
  for (const [what, asks] of Object.entries(withoutAsk)) {
    const entry = find(drawn([build, older], asks), "notif-9-8");
    expect(words(entry), what).toContain("fix asks: Build failed");
    expect(words(entry), what).not.toContain("Yes");
    expect(timed, what).toEqual([build.at]);
  }
});

test("a question that a linked machine cut to its start still offers its answers", () => {
  const long = "é".repeat(150) + "?".repeat(100);
  const row = askRowOf("8", "00", [...long].slice(0, 200).join(""));
  expect(find(drawn([row], [askWith("ask-8", long)]), "ask-box/ask-8")).toBeDefined();
  const short = askRowOf("8", "00", "Older?");
  expect(find(drawn([short], [askWith("ask-8", "Older? Or newer?")]), "ask-box/ask-8")).toBeUndefined();
});

test("an ask of several questions is not answered from its row, which opens Needs you instead", () => {
  const view = new Notifications();
  view.init({}, cx0);
  view.rows = [{ id: "4", at: "2026-12-08T12:00:00Z", event: "raised", level: "needs", title: "fix asks asks 2 questions", body: "How?", source: "ask", machine: "box", session: "s-1", read_at: null }];
  view.asks = [{ id: "box/ask-3", machine: "box", session: "box/s-1", questions: [{ question: "How?", options: [{ label: "A" }] }, { question: "When?", options: [{ label: "B" }] }] }];
  const choices = find(view.render({ notify() {} }), "ask-box/ask-3");
  expect(choices.nodes.map((n: any) => n.calls.id[0])).toEqual(["ask-box/ask-3-open", "ask-box/ask-3-foot"]);
  ran.length = 0;
  view.key({ key: "1" }, { stop_propagation() {}, notify() {}, spawn() { throw new Error("a number key answered one of several questions"); } });
  choices.nodes[0].calls.on_click[0](null, { stop_propagation() {}, notify() {} });
  expect(ran).toEqual([["needs_you.open", { ask: "box/ask-3" }]]);
});

const words = (el: any): string[] => typeof el === "string" ? [el] : (el?.nodes ?? []).flatMap(words);

test("the flag marks the recommended answer, its label stays as it came, and the last row names what Needs you has", () => {
  const view = new Notifications();
  view.init({}, cx0);
  view.rows = [{ id: "6", at: "2026-12-08T12:00:00Z", event: "raised", level: "needs", title: "fix asks", body: "How?", source: "ask", machine: "box", session: "s-1", read_at: null }];
  const options = [{ label: "A", recommended: true }, { label: "B (Recommended)" }];
  const ask = { id: "box/ask-6", machine: "box", session: "box/s-1", body: "Why", links: [{ url: "https://x" }], questions: [{ question: "How?", other: false, options }] };
  view.asks = [ask];
  const [first, second, more] = find(view.render({ notify() {} }), "ask-box/ask-6").nodes;
  expect(words(first)).toEqual(["A", "Recommended", "1"]);
  expect(words(second)).toEqual(["B (Recommended)", "2"]);
  expect(words(more)).toEqual(["More in Needs you", "Details, 1 link, note, reply", "3"]);
  view.asks = [{ ...ask, body: undefined, links: [] }];
  expect(words(find(view.render({ notify() {} }), "ask-box/ask-6-more"))).toEqual(["More in Needs you", "Note, reply", "3"]);
});

test("with Needs you off, a question's last row goes to the session that asked", () => {
  const view = new Notifications();
  view.init({}, cx0);
  view.rows = [{ id: "7", at: "2026-12-08T12:00:00Z", event: "raised", level: "needs", title: "fix asks", body: "How?", source: "ask", machine: "local", session: "s-1", read_at: null }];
  const ask = { id: "local/ask-7", machine: "local", session: "local/s-1", questions: [{ question: "How?", options: [{ label: "A" }] }] };
  const drawn = (ask: any) => {
    view.asks = [ask];
    return find(view.render({ notify() {} }), "ask-local/ask-7");
  };
  features = [];
  try {
    ran.length = 0;
    const more = drawn(ask).nodes[1];
    expect(words(more)).toEqual(["More where it was asked", "Note, reply", "2"]);
    more.calls.on_click[0](null, { stop_propagation() {}, notify() {} });
    drawn({ ...ask, questions: [...ask.questions, ...ask.questions] }).nodes[0].calls.on_click[0](null, { stop_propagation() {}, notify() {} });
    expect(ran).toEqual([["nav.go", { session: "s-1" }], ["nav.go", { session: "s-1" }]]);
  } finally {
    features = ["needs-you"];
  }
});

test("an ask without questions, from a machine with an older ktrl, leaves the bell and the other asks working", () => {
  const view = new Notifications();
  view.init({}, cx0);
  view.rows = [{ id: "5", at: "2026-12-08T12:00:00Z", event: "raised", level: "needs", title: "fix asks asks", body: "How?", source: "ask", machine: "box", session: "s-1", read_at: null }];
  const old = { id: "box/ask-4", machine: "box", session: "box/s-1", question: "How?", options: [{ label: "A" }] };
  view.asks = [old];
  expect(find(view.render({ notify() {} }), "notif-5")).toBeTruthy();
  expect(find(view.render({ notify() {} }), "ask-box/ask-4")).toBeFalsy();
  view.asks = [old, { id: "box/ask-5", machine: "box", session: "box/s-1", questions: [{ question: "How?", options: [{ label: "A" }] }] }];
  expect(find(view.render({ notify() {} }), "ask-box/ask-5")).toBeTruthy();
});

test("a bell row goes to its agent or session through nav.go, which picks the page tab", () => {
  const view = new Notifications();
  view.init({}, cx0);
  ran.length = 0;
  view.open({ latest: { terminal: "t9", machine: "local" }, rows: [] });
  view.open({ latest: { session: "s-2", machine: "box" }, rows: [] });
  expect(ran).toEqual([["nav.go", { terminal: "t9" }], ["nav.go", { session: "box/s-2" }]]);
});
