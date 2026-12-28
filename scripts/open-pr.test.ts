import { expect, test } from "bun:test";
import { readFile } from "node:fs/promises";
import { Element } from "./element-stub";
import { shellStub } from "./shell-stub";
import { loadUi } from "./ktrlr-ui";
import { modFunction } from "./mod-function";

// Renders the open-pr dialog without a window, against a fake daemon.

class FakeField {
  text: string;
  handlers: Record<string, (e: unknown, cx: unknown) => void> = {};
  focused = false;
  constructor(options: { value?: string }) { this.text = options.value ?? ""; }
  static new(options: { value?: string }) { return new FakeField(options); }
  on(event: string, handler: (e: unknown, cx: unknown) => void) { this.handlers[event] = handler; return true; }
  value() { return this.text; }
  set_value(text: string) { this.text = text; }
  focus() { this.focused = true; }
  type(text: string, cx: unknown) { this.text = text; this.handlers.change({}, cx); }
}

type Reply = { ok: true; result: unknown } | { ok: false; error: { kind: string; message: string; hint: string } };

async function dialog(ship: Record<string, unknown> | null, replies: Record<string, Reply> = {}) {
  const calls: [string, unknown][] = [];
  const closed: string[] = [];
  const toasts: unknown[] = [];
  const pending: Promise<void>[] = [];
  let tick: ((cx: unknown) => void) | null = null;
  const fields: FakeField[] = [];
  const space = { id: "box/s-1", session: true, branch: "feat/x", git: { base: "main" }, ship };
  const cx = { notify() {}, timer: { every: (_ms: number, f: (cx: unknown) => void) => { tick = f; } }, spawn: (task: (cx: unknown) => Promise<void>) => { pending.push(task(cx)); } };
  const settle = async () => { while (pending.length) await pending.shift(); };
  const source = (await readFile(new URL("../defaults/mods/open-pr/main.js", import.meta.url), "utf8"))
    .replace(/^import .*;\n/gm, "")
    .replace("export function draftRequest", "function draftRequest")
    .replace("export default class OpenPr", "return class OpenPr");
  const element = () => new Element();
  const make = { new: (o: { value?: string }) => { const f = FakeField.new(o); fields.push(f); return f; } };
  const values: Record<string, unknown> = {
    View: class {}, div: element, h_flex: element, v_flex: element, Input: { new: element }, Textarea: { new: element },
    Switch: { new: element }, SwitchFace: { new: element }, InputState: make, TextareaState: make,
    daemonCall: async (method: string, input: unknown): Promise<Reply> => { calls.push([method, input]); return replies[method] ?? { ok: true, result: { number: 12, url: "https://github.com/o/r/pull/12" } }; },
    closeOverlay: (id: string) => closed.push(id), notify: (toast: unknown) => toasts.push(toast),
    props: () => ({ session: "box/s-1", overlay: "o1" }), spaces: () => [space],
    theme: () => new Proxy({}, { get: (_t, name) => name }), shell: () => shellStub(),
    agentOf: (await loadUi({ focused: () => null, panes: () => [], spaces: () => [{ id: "box/s-1", agent: "claude" }] })).agentOf,
  };
  const Dialog = modFunction(values, source);
  const view = new Dialog();
  view.init(null, cx);
  return { view, calls, closed, toasts, cx, settle, space, title: fields[0], body: fields[1], tick: () => tick!(cx), render: () => view.render(cx) as Element };
}

const click = (el: Element, cx: unknown) => (el.calls.on_click[0] as (e: unknown, cx: unknown) => void)({}, cx);
const SHIP = { checks: "off", reviews: "off", conflicts: "off", max_fix_rounds: 3, fix_rounds: 0 };

test("the fields start from the agent's draft and Open sends pr.open with them", async () => {
  const d = await dialog({ ...SHIP, draft_pr: { title: "Add the widget", body: "Why." } });
  expect([d.title.text, d.body.text]).toEqual(["Add the widget", "Why."]);
  click(d.render().findById("open-pr-open")!, d.cx);
  await d.settle();
  expect(d.calls).toEqual([["pr.open", { session: "box/s-1", title: "Add the widget", body: "Why.", draft: true }]]);
  expect(d.closed).toEqual(["o1"]);
  expect(d.toasts).toEqual([{ title: "Opened pull request #12", body: "https://github.com/o/r/pull/12", level: "success" }]);
});

test("Open takes no accent with no title, and a refusal keeps the dialog and what was typed", async () => {
  const d = await dialog(SHIP, { "pr.open": { ok: false, error: { kind: "conflict", message: "branch feat/x has commits that are not on origin", hint: "push the branch first" } } });
  const look = () => { const { bg, text_color } = d.render().findById("open-pr-open")!.calls; return [bg[0], text_color[0]]; };
  expect(look()).toEqual(["raised", "dim"]);
  d.title.type("Fix it", d.cx);
  expect(look()).toEqual(["primary", "primary_foreground"]);
  click(d.render().findById("open-pr-open")!, d.cx);
  await d.settle();
  expect(d.closed).toEqual([]);
  expect(d.title.text).toBe("Fix it");
  expect(d.render().findById("open-pr-error")!.text()).toBe("branch feat/x has commits that are not on origin: push the branch first");
});

test("Ask agent sends the draft request, and the draft fills the fields when it arrives, until the person types", async () => {
  const d = await dialog(SHIP);
  click(d.render().findById("open-pr-ask")!, d.cx);
  await d.settle();
  expect(d.calls).toEqual([["session.send", { session: "box/s-1", agent: "claude", text: expect.stringContaining("ktrl pr draft box/s-1") }]]);
  expect(d.render().findById("open-pr-ask")!.text()).toContain("waiting for the draft");
  d.space.ship = { ...SHIP, draft_pr: { title: "Drafted", body: "Body" } };
  d.tick();
  expect([d.title.text, d.body.text]).toEqual(["Drafted", "Body"]);
  d.title.type("Mine", d.cx);
  d.space.ship = { ...SHIP, draft_pr: { title: "Second", body: "Other" } };
  d.tick();
  expect(d.title.text).toBe("Mine");
});

test("only the field with the keyboard has the focus edge", async () => {
  const d = await dialog(SHIP);
  const edges = () => {
    const found: unknown[] = [];
    const walk = (el: Element) => { if (el?.calls?.border_color && !el.calls.id) found.push(el.calls.border_color[0]); el?.nodes?.forEach(walk); };
    walk(d.render());
    return found.filter((color) => color === "focus" || color === "field_border");
  };
  expect(edges()).toEqual(["focus", "field_border"]);
  d.title.handlers.blur({}, d.cx);
  d.body.handlers.focus({}, d.cx);
  expect(edges()).toEqual(["field_border", "focus"]);
});

test("the draft switch starts on, and turning it off goes with the call", async () => {
  const d = await dialog({ ...SHIP, draft_pr: { title: "T", body: "" } });
  const toggle = d.render().findById("open-pr-draft")!.nodes[0];
  expect(toggle.calls.checked).toEqual([true]);
  (toggle.calls.on_change[0] as (next: boolean, cx: unknown) => void)(false, d.cx);
  click(d.render().findById("open-pr-open")!, d.cx);
  await d.settle();
  expect(d.calls[0][1]).toMatchObject({ draft: false });
});
