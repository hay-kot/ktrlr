import { expect, test } from "bun:test";
import { readFile } from "node:fs/promises";
import { loadUi } from "./ktrlr-ui";

async function load(file: string, names: string[], bindings: Record<string, unknown>) {
  const url = new URL("../defaults/mods/sidebar/" + file, import.meta.url);
  const source = (await readFile(url, "utf8")).replace(/^import .*;\n/gm, "").replace(/^export (default )?/gm, "");
  return new Function(...Object.keys(bindings), source + "\nreturn {" + names.join(",") + "}")(...Object.values(bindings));
}

async function sections(root: unknown, off: string[] = []) {
  const actions: unknown[] = [];
  const overlays: unknown[] = [];
  const heights: number[][] = [];
  const { findNode } = await loadUi();
  const mod = await load("sections.js", ["sidebarSections", "toggleSection", "openSectionsMenu", "moveTarget", "moveSection", "isCollapsed", "toggleCollapsed", "isAuto", "toggleAuto", "canAuto", "SectionHeight", "groupedSections", "footerDrawsRule"], {
    layout: () => root, nodeEnabled: (id: string) => !off.includes(id), findNode,
    run: (...args: unknown[]) => actions.push(args), openOverlay: (spec: unknown) => overlays.push(spec),
    setSectionHeight: (...px: number[]) => heights.push(px),
  });
  return { ...mod, actions, overlays, heights };
}

async function page(name: string) {
  return JSON.parse(await readFile(new URL(`../defaults/layouts/${name}.json`, import.meta.url), "utf8"));
}

test("the Code page's sidebar sections are its titled blocks, without the hidden ones (Tasks is off by default, Workflows, Schedules, Runs and Drive start hidden)", async () => {
  const s = await sections(await page("code"), ["workflows", "tasks", "schedules", "runs", "drive"]);
  expect(s.sidebarSections().map((x: { id: string }) => x.id)).toEqual(["pinned", "agents", "terminals", "sessions", "inbox", "chats"]);
  expect(s.sidebarSections().every((x: { shown: boolean }) => x.shown)).toBe(true);
  expect(s.sidebarSections()[0]).toMatchObject({ id: "pinned", title: "Pinned", icon: "pin" });
});

test("the Sections menu groups sections under headings: Pinned alone, then Work, Planning, Automation, Files, and a mod's section under Other", async () => {
  const s = await sections(await page("code"));
  const ids = ["pinned", "terminals", "drive", "runs", "inbox", "sessions", "workflows", "tasks", "schedules", "agents", "chats", "notes"];
  const all = ids.map((id, index) => ({ id, title: id, icon: "square", shown: true, index }));
  const groups = s.groupedSections(all).map((g: { heading: string | null; sections: { id: string }[] }) => [g.heading, g.sections.map(x => x.id)]);
  expect(groups).toEqual([
    [null, ["pinned"]],
    ["Work", ["terminals", "sessions", "agents", "chats"]],
    ["Planning", ["inbox", "tasks"]],
    ["Automation", ["runs", "workflows", "schedules"]],
    ["Files", ["drive"]],
    ["Other", ["notes"]],
  ]);
  expect(s.groupedSections(all.filter(x => x.id === "drive")).map((g: { heading: string }) => g.heading)).toEqual(["Files"]);
});

test("the footer's hairline: the shipped layouts draw it as their own row, any other layout gets it from the foot part", async () => {
  const foot = { mod: "sidebar", props: { part: "foot" } };
  expect((await sections(await page("code"))).footerDrawsRule()).toBe(false);
  expect((await sections(await page("main"))).footerDrawsRule()).toBe(false);
  const oneBlock = { id: "sidebar", type: "column", children: [{ id: "sidebar-footer", type: "block", content: foot }] };
  expect((await sections(oneBlock)).footerDrawsRule()).toBe(true);
  const renamed = { id: "side", type: "column", children: [{ id: "my-foot", type: "block", content: foot }] };
  expect((await sections(renamed)).footerDrawsRule()).toBe(true);
});

test("Workflows has its own icon, not the Sessions branch", async () => {
  const root = { id: "sidebar-lists", type: "column", children: [
    { id: "sessions", type: "block", title: "Sessions" },
    { id: "workflows", type: "block", title: "Workflows" },
  ] };
  const [sessions, workflows] = (await sections(root)).sidebarSections();
  expect(workflows.icon).toBe("workflow");
  expect(workflows.icon).not.toBe(sessions.icon);
});

test("a hidden section shows unchecked, and toggling it is a layout click", async () => {
  const root = { id: "sidebar-lists", type: "column", children: [
    { id: "agents", type: "block", title: "Agents", hidden: true },
    { id: "untitled", type: "block" },
    { id: "chats", type: "block", title: "Chats" },
  ] };
  const s = await sections(root);
  expect(s.sidebarSections()).toEqual([
    { id: "agents", title: "Agents", icon: "circle-check", shown: false, index: 0 },
    { id: "chats", title: "Chats", icon: "message-square", shown: true, index: 2 },
  ]);
  s.toggleSection("agents");
  expect(s.actions).toEqual([["layout.toggle", { id: "agents" }]]);
  s.openSectionsMenu();
  expect(s.overlays).toEqual([{ mod: "sidebar", kind: "popup", width: 220, props: { menu: "sections" } }]);
});

test("a section moves past the next shown one, and the move is a layout click", async () => {
  const root = { id: "sidebar-lists", type: "column", children: [
    { id: "sessions", type: "block", title: "Sessions" },
    { id: "spaces", type: "block", title: "Spaces", hidden: true },
    { id: "terminals", type: "block", title: "Terminals" },
    { id: "agents", type: "block", title: "Agents" },
  ] };
  const s = await sections(root);
  const all = s.sidebarSections();
  expect(s.moveTarget(all, "terminals", -1)).toBe(0);
  expect(s.moveTarget(all, "terminals", 1)).toBe(3);
  expect(s.moveTarget(all, "sessions", -1)).toBe(null);
  expect(s.moveTarget(all, "agents", 1)).toBe(null);
  expect(s.moveTarget(all, "spaces", 1)).toBe(null);
  s.moveSection("terminals", 0);
  expect(s.actions).toEqual([["layout.move", { id: "terminals", to: 0 }]]);
  s.openSectionsMenu("terminals");
  expect(s.overlays).toEqual([{ mod: "sidebar", kind: "popup", width: 220, props: { menu: "sections", section: "terminals" } }]);
});

test("a folded section reads as folded, and folding is a layout click", async () => {
  const root = { id: "sidebar-lists", type: "column", children: [
    { id: "terminals", type: "block", title: "Terminals", collapsed: true },
    { id: "agents", type: "block", title: "Agents" },
  ] };
  const s = await sections(root);
  expect(s.isCollapsed("terminals")).toBe(true);
  expect(s.isCollapsed("agents")).toBe(false);
  s.toggleCollapsed("agents");
  expect(s.actions).toEqual([["layout.collapse", { id: "agents" }]]);
});

test("the Code page's quiet sections follow their rows and Sessions fills what is left", async () => {
  const root = await page("code");
  const lists = root.children[1].children[0].children.find((n: { id: string }) => n.id === "sidebar-lists");
  const byId = Object.fromEntries(lists.children.map((n: { id: string }) => [n.id, n]));
  expect(lists.children.map((n: { id: string }) => n.id)).toEqual(["pinned", "agents", "terminals", "sessions", "inbox", "workflows", "tasks", "schedules", "runs", "drive", "chats"]);
  expect(["pinned", "agents", "terminals"].map(id => byId[id].auto)).toEqual([true, true, true]);
  expect([byId.sessions.auto, byId.chats.auto]).toEqual([undefined, undefined]);
  expect(byId.chats.collapsed).toBe(true);
});

test("auto height is a checked item on a section's own menu and a layout click", async () => {
  const root = { id: "sidebar-lists", type: "column", children: [
    { id: "terminals", type: "block", title: "Terminals", auto: true },
    { id: "agents", type: "block", title: "Agents" },
  ] };
  const s = await sections(root);
  expect(s.isAuto("terminals")).toBe(true);
  expect(s.isAuto("agents")).toBe(false);
  s.toggleAuto("agents");
  expect(s.actions).toEqual([["layout.auto", { id: "agents" }]]);
  s.openSectionsMenu("agents");
  expect(s.overlays).toEqual([{ mod: "sidebar", kind: "popup", width: 220, props: { menu: "sections", section: "agents" } }]);
  expect(s.canAuto("spaces")).toBe(false);
});

test("a view reports its total height once, from the part above its rows and the rows", async () => {
  const s = await sections({ id: "sidebar-lists", type: "column", children: [] });
  const height = new s.SectionHeight();
  height.setHead({ height: 40 });
  height.setRows({ height: 120.4 });
  height.setRows({ height: 120.2 });
  expect(s.heights).toEqual([[40, 40], [160, 160]]);
});

test("a view's smallest height leaves out the rows past the few it keeps in view", async () => {
  const s = await sections({ id: "sidebar-lists", type: "column", children: [] });
  const height = new s.SectionHeight();
  height.setHead({ height: 40 });
  height.setRows({ height: 400 });
  height.setRest({ height: 250 });
  expect(s.heights.at(-1)).toEqual([440, 190]);
  height.setRest({ height: 0 });
  expect(s.heights.at(-1)).toEqual([440, 440]);
});
