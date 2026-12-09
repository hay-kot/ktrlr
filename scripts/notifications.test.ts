import { test, expect } from "bun:test";
import { readFile } from "node:fs/promises";
import { shellStub } from "./shell-stub";

// The bell's filters are segments in the app's segmented box, not filled pills (UI audit item 19).
class Element {
  nodes: any[] = [];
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
const element = () => new Element();
const source = (await readFile(new URL("../defaults/mods/notifications/main.js", import.meta.url), "utf8"))
  .replace(/^import .*;\n/gm, "").replace("export default class Notifications", "class Notifications");
const theme = new Proxy({}, { get: (_, key) => `#${String(key)}` });
const stored: Record<string, unknown> = {};
const globals = {
  shell: () => shellStub(), View: class {}, div: element, svg: element, image: element, v_flex: element, h_flex: element,
  InputState: { new: () => ({ on() {}, value: () => "" }) }, Input: { new: element }, Switch: { new: element }, SwitchFace: { new: element },
  notifications: () => ({ changed: 0, unread: 0 }), terminals: () => [], daemonCall: async () => ({ ok: true, result: { notifications: [] } }),
  run() {}, theme: () => theme, closeOverlay() {}, props: () => ({}), shared: (k: string) => stored[k], setShared: (k: string, v: unknown) => { stored[k] = v; },
};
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
  view.init({}, { spawn() {} });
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
