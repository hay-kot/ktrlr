import { expect, test } from "bun:test";
import { readFile } from "node:fs/promises";
import { shellStub } from "./shell-stub";

const source = (await readFile(new URL("../defaults/mods/sheet-side/sort-menu.js", import.meta.url), "utf8"))
  .replace(/^import .*;\n/gm, "").replace(/^export /gm, "");

function element() {
  const node = { id: "", children: [] as any[], click: undefined as undefined | (() => void) };
  const el: any = new Proxy(node, { get: (_, method) => {
    if (method === "node") return node;
    return (...args: any[]) => {
      if (method === "id") node.id = args[0];
      if (method === "on_click") node.click = args[0];
      if (method === "child") node.children.push(args[0]?.node ?? args[0]);
      if (method === "children") node.children.push(...args[0].map((child: any) => child?.node ?? child));
      if (method === "when" && args[0]) args[1](el);
      return el;
    };
  } });
  return el;
}

function open(sortMenu: boolean | string, current: Record<string, unknown> = {}) {
  const ran: unknown[] = [];
  const shared: unknown[] = [];
  const closed: unknown[] = [];
  const bindings: Record<string, unknown> = {
    div: element, svg: (src: string) => { const el = element(); el.node.src = src; return el; }, v_flex: element, h_flex: element,
    closeOverlay: (id: unknown) => closed.push(id), props: () => ({ sortMenu, overlay: "o1" }),
    run: (...args: unknown[]) => ran.push(args), setShared: (...args: unknown[]) => shared.push(args),
    shared: (key: string) => current[key] ?? null, shell: () => shellStub(),
  };
  const { sortMenu: render } = new Function(...Object.keys(bindings), `${source}; return { sortMenu };`)(...Object.values(bindings));
  const root = render(new Proxy({}, { get: () => "#000000" })).node;
  const rows = root.children.filter((c: any) => c?.id?.startsWith("sort-"));
  return { root, rows, ran, shared, closed };
}
const text = (node: any): string => typeof node === "string" ? node : (node?.children ?? []).map(text).join(" ");

test("the Agents sort popup lists Priority and Grouped by session, and writes agents.sort", () => {
  const menu = open(true, { "agents.sort": "grouped" });
  expect(menu.rows.map((r: any) => r.id)).toEqual(["sort-priority", "sort-grouped"]);
  expect(text(menu.root)).toContain("Sort agents");
  expect(text(menu.root)).toContain("Grouped by session");
  menu.rows[0].click();
  expect(menu.shared).toEqual([["agents.sort", "priority"]]);
  expect(menu.closed).toEqual(["o1"]);
});

test("the Sessions sort popup lists the four orders, and picking one runs sessions.sort", () => {
  const menu = open("sessions");
  expect(menu.rows.map((r: any) => r.id)).toEqual(["sort-priority", "sort-repo", "sort-machine", "sort-tag"]);
  expect(text(menu.root)).toContain("Sort sessions");
  menu.rows[2].click();
  expect(menu.ran).toEqual([["sessions.sort", { by: "machine" }]]);
  expect(menu.closed).toEqual(["o1"]);
});

test("the current order is the one with the check", () => {
  const checked = (menu: ReturnType<typeof open>) => menu.rows.filter((r: any) => JSON.stringify(r).includes("check.svg")).map((r: any) => r.id);
  expect(checked(open("sessions"))).toEqual(["sort-repo"]);
  expect(checked(open("sessions", { "sessions.sort": "tag" }))).toEqual(["sort-tag"]);
  expect(checked(open(true))).toEqual(["sort-priority"]);
});
