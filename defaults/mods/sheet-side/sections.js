import { layout, nodeEnabled, openOverlay, run } from "ktrlr";
import { findNode } from "./sidebar.js";

// The sidebar's sections are the titled children of this column. A layout or
// a mod adds one by putting a block with a `title` there; nothing else lists them.
export const SECTIONS = "sidebar-lists";
const ICONS = { sessions: "git-branch", terminals: "terminal", agents: "circle-check", spaces: "layers" };

export function sidebarSections(root = layout()) {
  return (findNode(root, SECTIONS)?.children ?? [])
    .filter(node => node.title && nodeEnabled(node.id))
    .map(node => ({ id: node.id, title: node.title, icon: ICONS[node.id] ?? "square", shown: !node.hidden }));
}

// Showing and hiding are layout clicks: each page keeps its own, across restarts.
export const toggleSection = id => run("layout.toggle", { id });

export function openSectionsMenu(at) {
  const rows = Math.max(sidebarSections().length, 1);
  openOverlay({ mod: "sheet-side", kind: "popup", width: 220, height: 10 + 31 * rows, ...(at ? { at } : {}),
    props: { menu: "sections" } });
}
