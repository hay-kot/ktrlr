import { expect, test } from "bun:test";
import { readFile } from "node:fs/promises";

async function load(file: string, names: string[], bindings: Record<string, unknown>) {
  const url = new URL("../defaults/mods/sheet-side/" + file, import.meta.url);
  const source = (await readFile(url, "utf8")).replace(/^import .*;\n/gm, "").replace(/^export (default )?/gm, "");
  return new Function(...Object.keys(bindings), source + "\nreturn {" + names.join(",") + "}")(...Object.values(bindings));
}

async function sections(root: unknown, off: string[] = []) {
  const actions: unknown[] = [];
  const overlays: unknown[] = [];
  const { findNode } = await load("sidebar.js", ["findNode"], {
    layout: () => root, layoutOptions: () => ({}), run() {}, setShared() {}, shared() {}, window: () => null,
  });
  const mod = await load("sections.js", ["sidebarSections", "toggleSection", "openSectionsMenu"], {
    layout: () => root, nodeEnabled: (id: string) => !off.includes(id), findNode,
    run: (...args: unknown[]) => actions.push(args), openOverlay: (spec: unknown) => overlays.push(spec),
  });
  return { ...mod, actions, overlays };
}

async function page(name: string) {
  return JSON.parse(await readFile(new URL(`../defaults/layouts/${name}.json`, import.meta.url), "utf8"));
}

test("the Code page's sidebar sections are its titled blocks, without the ones a feature hides", async () => {
  const s = await sections(await page("code"), ["spaces"]);
  expect(s.sidebarSections().map((x: { id: string }) => x.id)).toEqual(["sessions", "terminals", "agents"]);
  expect(s.sidebarSections().every((x: { shown: boolean }) => x.shown)).toBe(true);
});

test("a hidden section shows unchecked, and toggling it is a layout click", async () => {
  const root = { id: "sidebar-lists", type: "column", children: [
    { id: "agents", type: "block", title: "Agents", hidden: true },
    { id: "untitled", type: "block" },
    { id: "chats", type: "block", title: "Chats" },
  ] };
  const s = await sections(root);
  expect(s.sidebarSections()).toEqual([
    { id: "agents", title: "Agents", icon: "circle-check", shown: false },
    { id: "chats", title: "Chats", icon: "square", shown: true },
  ]);
  s.toggleSection("agents");
  expect(s.actions).toEqual([["layout.toggle", { id: "agents" }]]);
  s.openSectionsMenu();
  expect(s.overlays).toEqual([{ mod: "sheet-side", kind: "popup", width: 220, height: 72, props: { menu: "sections" } }]);
});
