import { expect, test } from "bun:test";
import { readFile } from "node:fs/promises";
import { shellStub } from "./shell-stub";
import { loadUi } from "./ktrlr-ui";

type Item = { label: string; separated?: boolean; action: () => void };

// The sheet-side menu of a repo or workspace group, built without a window.
async function groupMenu(options: Record<string, unknown>) {
  const ran: unknown[] = [];
  const closed: unknown[] = [];
  const text = (await readFile(new URL("../defaults/mods/sheet-side/menus.js", import.meta.url), "utf8")).replace(/^import .*;\n/gm, "").replace(/^export /gm, "");
  const bindings: Record<string, unknown> = {
    div: () => ({}), svg: () => ({}), shell: () => shellStub(), h_flex: () => ({}), v_flex: () => ({}), ScrollHandle: {},
    agents: () => [], closeOverlay: (id: unknown) => closed.push(id), daemonCall: async () => ({ ok: true, result: {} }), keys: () => [], machines: () => [], props: () => ({ overlay: "o1" }),
    run: (...args: unknown[]) => ran.push(args), spaces: () => [], window: () => ({ platform: "linux" }),
    coreMachines: async () => [], PALETTE: [["swatch_red", "Red"], ["swatch_blue", "Blue"]], markFill: () => "",
    formatShortcut: (await loadUi()).formatShortcut,
    moveSection() {}, moveTarget: () => null, sidebarSections: () => [], toggleSection() {},
  };
  const { SidebarMenu } = new Function(...Object.keys(bindings), `${text}\nreturn { SidebarMenu };`)(...Object.values(bindings));
  const cx = { focus_handle: () => ({ focus() {} }), notify() {}, spawn() {} };
  const menu = new SidebarMenu({ menu: "group", ...options }, cx);
  return { menu, items: menu.groupItems() as Item[], ran, closed };
}

const workspaceItems = [
  { label: "Edit...", icon: "square-pen", command: "workspace.edit", args: { id: "box/workspace/homelab" } },
  { label: "Delete", icon: "x", command: "workspace.delete", args: { id: "box/workspace/homelab" }, separated: true },
];

test("a workspace group's menu keeps its entries, with the Color row above Delete", async () => {
  const { items } = await groupMenu({ kind: "workspace", id: "box/workspace/homelab", machine: "box", items: workspaceItems });
  expect(items.map(i => i.label)).toEqual(["Edit...", "Color", "Delete"]);
  expect(items[2].separated).toBe(true);
});

test("a repo group's menu is the Color row alone", async () => {
  const { items } = await groupMenu({ kind: "repo", id: "acme/api", items: [] });
  expect(items.map(i => i.label)).toEqual(["Color"]);
});

test("a swatch runs group.color with the group's kind, id and machine, and No color sends an empty color", async () => {
  const { menu, ran, closed } = await groupMenu({ kind: "repo", id: "acme/api", machine: "box", color: "swatch_blue", items: [] });
  menu.chooseColor("swatch_red");
  menu.chooseColor(null);
  expect(ran).toEqual([
    ["group.color", { kind: "repo", id: "acme/api", machine: "box", color: "swatch_red" }],
    ["group.color", { kind: "repo", id: "acme/api", machine: "box", color: "" }],
  ]);
  expect(closed).toEqual(["o1", "o1"]);
});

test("the machine is left out for this computer", async () => {
  const { menu, ran } = await groupMenu({ kind: "workspace", id: "local/workspace/homelab", machine: null, items: [] });
  menu.chooseColor("swatch_red");
  expect(ran).toEqual([["group.color", { kind: "workspace", id: "local/workspace/homelab", color: "swatch_red" }]]);
});
