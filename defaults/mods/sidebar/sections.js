import { layout, nodeEnabled, openOverlay, run, setSectionHeight } from "ktrlr";
import { findNode } from "ktrlr-ui";

// The sidebar's sections are the titled children of this column. A layout or
// a mod adds one by putting a block with a `title` there; nothing else lists them.
export const SECTIONS = "sidebar-lists";
const ICONS = { pinned: "pin", sessions: "git-branch", terminals: "terminal", agents: "circle-check", spaces: "layers", inbox: "inbox", workflows: "workflow", tasks: "check", schedules: "clock", runs: "play", drive: "files", chats: "message-square", "shares-hosting": "monitor", "shares-joined": "globe" };
// The Sections menu's headings, in order (Hayden, t-bf4kgf4q). Pinned stands alone at the top; a
// section a mod adds goes under Other, after these.
const GROUPS = [
  [null, ["pinned"]],
  ["Work", ["agents", "sessions", "terminals", "chats", "spaces"]],
  ["Planning", ["inbox", "tasks"]],
  ["Automation", ["workflows", "schedules", "runs"]],
  ["Files", ["drive"]],
  ["Shares", ["shares-hosting", "shares-joined"]],
];
const OTHER = "Other";

export function sidebarSections(root = layout()) {
  return (findNode(root, SECTIONS)?.children ?? [])
    .map((node, index) => ({ node, index }))
    .filter(({ node }) => node.title && nodeEnabled(node.id))
    .map(({ node, index }) => ({ id: node.id, title: node.title, icon: ICONS[node.id] ?? "square", shown: !node.hidden, index }));
}

// The sections under their menu headings: groups in GROUPS order, sections in sidebar order within one.
export function groupedSections(sections) {
  const groupOf = id => { const group = GROUPS.find(([, ids]) => ids.includes(id)); return group ? group[0] : OTHER; };
  return [...GROUPS.map(([heading]) => heading), OTHER]
    .map(heading => ({ heading, sections: sections.filter(s => groupOf(s.id) === heading) }))
    .filter(group => group.sections.length > 0);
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

// Auto height is a layout click too: the section follows its rows up to a share of the
// sidebar, or keeps the height it has.
export const isAuto = (id, root = layout()) => Boolean(findNode(root, id)?.auto);
export const toggleAuto = id => run("layout.auto", { id });

// Sections whose view cannot say how tall its rows are (the legacy spaces list scrolls by its direct children).
const UNMEASURED = ["spaces"];
export const canAuto = id => !UNMEASURED.includes(id);

// How tall a section is with every row shown, so auto height can follow it. The view marks the
// part above its rows (heading, help line) and the rows inside its scroll area, both at their
// own size, never the box they sit in. Window px, as `on_size_change` gives them. `rest` is the part of the
// rows past the few that stay in view at the section's smallest.
export class SectionHeight {
  constructor() {
    this.head = 0;
    this.rows = 0;
    this.rest = 0;
    this.sent = [];
  }
  setHead(size) { this.head = size.height; this.send(); }
  setRows(size) { this.rows = size.height; this.send(); }
  setRest(size) { this.rest = size.height; this.send(); }
  send() {
    const total = Math.round(this.head + this.rows);
    const smallest = Math.round(this.head + this.rows - this.rest);
    if (total === this.sent[0] && smallest === this.sent[1]) return;
    this.sent = [total, smallest];
    setSectionHeight(total, smallest);
  }
}

// The footer's hairline ends a long list instead of letting it run into the footer. The shipped layouts draw it as
// their own row (`sidebar-footer-rule`) over the whole footer, slot mods included; any other layout, older ones and
// personal ones that put the foot part elsewhere, gets it from the foot part.
export const footerDrawsRule = (root = layout()) => !findNode(root, "sidebar-footer-rule");

// Order is a layout click too: per page, across restarts.
export const moveSection = (id, to) => run("layout.move", { id, to });

// Showing and hiding are layout clicks: each page keeps its own, across restarts.
export const toggleSection = id => run("layout.toggle", { id });

// From a section's header (`section`: its id) the menu also moves that section.
export function openSectionsMenu(section) {
  openOverlay({ mod: "sidebar", kind: "popup", width: 220,
    props: { menu: "sections", ...(section ? { section } : {}) } });
}
