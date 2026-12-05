import { layout, nodeEnabled, openOverlay, run } from "ktrlr";
import { findNode } from "./sidebar.js";

// The sidebar's sections are the titled children of this column. A layout or
// a mod adds one by putting a block with a `title` there; nothing else lists them.
export const SECTIONS = "sidebar-lists";
const ICONS = { pinned: "pin", sessions: "git-branch", terminals: "terminal", agents: "circle-check", spaces: "layers", chats: "message-square" };

export function sidebarSections(root = layout()) {
  return (findNode(root, SECTIONS)?.children ?? [])
    .map((node, index) => ({ node, index }))
    .filter(({ node }) => node.title && nodeEnabled(node.id))
    .map(({ node, index }) => ({ id: node.id, title: node.title, icon: ICONS[node.id] ?? "square", shown: !node.hidden, index }));
}

// Where `id` goes to swap places with the next shown section above (by -1) or
// below (by 1); null at that end. Hidden sections in between don't count, so
// every move is one the person can see.
export function moveTarget(sections, id, by) {
  const shown = sections.filter(s => s.shown);
  const at = shown.findIndex(s => s.id === id);
  const other = at < 0 ? undefined : shown[at + by];
  return other ? other.index : null;
}

export const isCollapsed = (id, root = layout()) => Boolean(findNode(root, id)?.collapsed);
// Folding is a layout click too: the section keeps only its header row.
export const toggleCollapsed = id => run("layout.collapse", { id });

// Order is a layout click too: per page, across restarts.
export const moveSection = (id, to) => run("layout.move", { id, to });

// Showing and hiding are layout clicks: each page keeps its own, across restarts.
export const toggleSection = id => run("layout.toggle", { id });

// From a section's header (`section`: its id) the menu also moves that section.
export function openSectionsMenu(section) {
  const sections = sidebarSections();
  const moves = section ? [-1, 1].filter(by => moveTarget(sections, section, by) !== null).length : 0;
  const rows = Math.max(sections.length, 1) + moves;
  openOverlay({ mod: "sheet-side", kind: "popup", width: 220, height: 10 + 31 * rows + (moves ? 9 : 0),
    props: { menu: "sections", ...(section ? { section } : {}) } });
}
