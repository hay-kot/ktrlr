/**
 * The Drive tree's model, without a DOM: the rows one project's documents make, the keyboard cursor's walk, the
 * Recent list and the project picker's groups. It follows the desktop Drive (`src/drive_view/data.rs`): folders
 * first at each level, then documents, by file name; a row shows the document's title, else its file name.
 */
import type { ListedDocument, ProjectKind, ProjectSummary } from "../api";

/** Where documents come from. The same project on two machines is two sources, never merged. */
export type Source = { machine: string; project: string };

export const sameSource = (a: Source | undefined, b: Source | undefined) =>
  !!a && !!b && a.machine === b.machine && a.project === b.project;

export type FolderRow = {
  kind: "folder";
  path: string;
  name: string;
  depth: number;
  open: boolean;
};
export type DocumentRow = {
  kind: "document";
  path: string;
  name: string;
  label: string;
  depth: number;
  document: ListedDocument;
};
export type Row = FolderRow | DocumentRow;

/** How far PageUp and PageDown move the cursor, as `list_nav::PAGE` in the app. */
export const PAGE = 10;

/** How many documents the tree's Recent section lists, as on the desktop. */
export const RECENT = 8;

export const fileName = (path: string) => path.slice(path.lastIndexOf("/") + 1);

/** The folders a path sits in, outermost first: `a/b/c.md` is in `a` and `a/b`. */
export function ancestors(path: string): string[] {
  const found: string[] = [];
  for (let at = path.indexOf("/"); at !== -1; at = path.indexOf("/", at + 1))
    found.push(path.slice(0, at));
  return found;
}

/** Each segment as (is a document, lowercase name), so a folder sorts before a document beside it. */
function sortKey(path: string, isDocument: boolean): [boolean, string][] {
  const parts = path.split("/");
  return parts.map((part, i) => [isDocument && i === parts.length - 1, part.toLowerCase()]);
}

function compareKeys(a: [boolean, string][], b: [boolean, string][]): number {
  for (let i = 0; i < Math.min(a.length, b.length); i++) {
    const [aDoc, aName] = a[i]!;
    const [bDoc, bName] = b[i]!;
    if (aDoc !== bDoc) return aDoc ? 1 : -1;
    if (aName !== bName) return aName < bName ? -1 : 1;
  }
  return a.length - b.length;
}

/** The rows the tree shows: every folder the paths imply, then nothing under a folded one. */
export function treeRows(documents: ListedDocument[], folded: ReadonlySet<string>): Row[] {
  const folders = new Set<string>();
  for (const doc of documents) for (const dir of ancestors(doc.path)) folders.add(dir);
  const all: { row: Row; key: [boolean, string][] }[] = [
    ...[...folders].map((path) => ({
      key: sortKey(path, false),
      row: {
        kind: "folder",
        path,
        name: fileName(path),
        depth: ancestors(path).length,
        open: !folded.has(path),
      } satisfies FolderRow,
    })),
    ...documents.map((document) => ({
      key: sortKey(document.path, true),
      row: {
        kind: "document",
        path: document.path,
        name: fileName(document.path),
        label: document.title || fileName(document.path),
        depth: ancestors(document.path).length,
        document,
      } satisfies DocumentRow,
    })),
  ];
  all.sort((a, b) => compareKeys(a.key, b.key));
  return all
    .map((entry) => entry.row)
    .filter((row) => !ancestors(row.path).some((dir) => folded.has(dir)));
}

/** The project's documents that changed last, newest first; the path breaks ties so the order holds still. */
export function recent(documents: ListedDocument[], n = RECENT): ListedDocument[] {
  return documents
    .toSorted((a, b) => b.updated_at.localeCompare(a.updated_at) || a.path.localeCompare(b.path))
    .slice(0, n);
}

/** What a key on the tree does: move the cursor, fold or unfold a folder, or open the row under the cursor. */
export type TreeMove = { cursor: number } | { fold: string; open: boolean } | { activate: number };

/**
 * The APG tree keys over the visible rows, with `at` the cursor (-1 for none: the first key lands on the first row).
 * Up and Down stop at the ends. Right opens a folded folder, then enters it; Left folds an open folder, else goes to
 * the parent. Enter and Space open the row. Undefined for a key the tree leaves alone or one with nowhere to go.
 */
export function treeKey(rows: readonly Row[], at: number, key: string): TreeMove | undefined {
  if (!rows.length) return undefined;
  const last = rows.length - 1;
  if (at < 0 || at > last) {
    if (key === "End") return { cursor: last };
    return [
      "ArrowDown",
      "ArrowUp",
      "Home",
      "PageDown",
      "PageUp",
      "ArrowRight",
      "ArrowLeft",
    ].includes(key)
      ? { cursor: 0 }
      : undefined;
  }
  const row = rows[at]!;
  switch (key) {
    case "ArrowDown":
      return { cursor: Math.min(at + 1, last) };
    case "ArrowUp":
      return { cursor: Math.max(at - 1, 0) };
    case "Home":
      return { cursor: 0 };
    case "End":
      return { cursor: last };
    case "PageDown":
      return { cursor: Math.min(at + PAGE, last) };
    case "PageUp":
      return { cursor: Math.max(at - PAGE, 0) };
    case "ArrowRight":
      if (row.kind !== "folder") return undefined;
      if (!row.open) return { fold: row.path, open: true };
      return rows[at + 1] && rows[at + 1]!.depth > row.depth ? { cursor: at + 1 } : undefined;
    case "ArrowLeft": {
      if (row.kind === "folder" && row.open) return { fold: row.path, open: false };
      for (let i = at - 1; i >= 0; i--) if (rows[i]!.depth < row.depth) return { cursor: i };
      return undefined;
    }
    case "Enter":
    case " ":
      return { activate: at };
    default:
      return undefined;
  }
}

/** "now", "4m", "2h", "3d", then the date: the age beside a Recent row. */
export function shortAge(at: string, now = Date.now()): string {
  const minutes = Math.floor((now - Date.parse(at)) / 60_000);
  if (minutes < 1) return "now";
  if (minutes < 60) return `${minutes}m`;
  const hours = Math.floor(minutes / 60);
  if (hours < 24) return `${hours}h`;
  const days = Math.floor(hours / 24);
  if (days < 7) return `${days}d`;
  return new Date(at).toLocaleDateString(undefined, { month: "short", day: "numeric" });
}

export type PickerGroup = { name: string; projects: ProjectSummary[] };

const byName = (list: ProjectSummary[]) =>
  list.toSorted((a, b) => a.project.localeCompare(b.project) || a.machine.localeCompare(b.machine));

/** The picker's groups in the desktop Drive's order (`grouped` in src/drive_view/data.rs), with its labels. */
const KIND_GROUPS: [ProjectKind, string][] = [
  ["repo", "Repos"],
  ["workspace", "Workspaces"],
  ["shared", "Shared"],
  ["personal", "Personal"],
];

/**
 * The picker's entries, grouped by kind as on the desktop: Repos, Workspaces, Shared, Personal. A project no push
 * named a kind for groups under its machine, after them, machines by name. Within a group, projects go by name, then
 * machine. `query` keeps the entries whose project or machine holds it, case ignored; a group left empty goes.
 */
export function pickerGroups(projects: readonly ProjectSummary[], query = ""): PickerGroup[] {
  const needle = query.trim().toLowerCase();
  const byKind = new Map<ProjectKind, ProjectSummary[]>();
  const byMachine = new Map<string, ProjectSummary[]>();
  for (const project of projects) {
    if (
      needle &&
      !project.project.toLowerCase().includes(needle) &&
      !project.machine.toLowerCase().includes(needle)
    )
      continue;
    const [groups, key] = project.kind
      ? [byKind as Map<string, ProjectSummary[]>, project.kind]
      : [byMachine, project.machine];
    const list = groups.get(key) ?? [];
    list.push(project);
    groups.set(key, list);
  }
  const kinds = KIND_GROUPS.flatMap(([kind, name]) => {
    const list = byKind.get(kind);
    return list ? [{ name, projects: byName(list) }] : [];
  });
  const machines = [...byMachine.entries()]
    .toSorted(([a], [b]) => a.localeCompare(b))
    .map(([name, list]) => ({ name, projects: byName(list) }));
  return [...kinds, ...machines];
}

/** A project's name in the picker: a workspace by its folder's name, as the desktop Drive shows it. */
export function projectName(project: Pick<ProjectSummary, "project" | "kind">): string {
  return project.kind === "workspace"
    ? project.project.replace(/^workspaces\//, "")
    : project.project;
}

/** The kind for a project's header line, or nothing where the name already says it (`shared`, `personal`). */
export function kindWord(project: Pick<ProjectSummary, "project" | "kind">): string | undefined {
  if (!project.kind || project.kind === project.project) return undefined;
  return project.kind;
}

/**
 * The source the tree shows: the one picked or opened in this page, else the one kept from last time while the
 * account still has it, else the first in picker order. Undefined while the account has no projects. A picked source
 * wins even when the project list does not hold it yet: an open document's source is real, and the list may be older.
 */
export function chooseSource(
  projects: readonly ProjectSummary[],
  picked: Source | undefined,
  kept: Source | undefined,
): Source | undefined {
  if (picked) return picked;
  if (kept && projects.some((p) => sameSource(p, kept))) return kept;
  const first = pickerGroups(projects)[0]?.projects[0];
  return first && { machine: first.machine, project: first.project };
}

/** The server drops words shorter than this (`MIN_TERM_CHARS` in crates/cloud-server/src/search.rs). */
const MIN_TERM_CHARS = 2;

/**
 * What the project search sends for what was typed, or undefined when the server would find nothing to search: no
 * word of two characters or more. Each request spends the account's search budget (60 a minute), so a query the
 * server would drop is never sent.
 */
export function searchable(text: string): string | undefined {
  const query = text.trim();
  const words = query.split(/[^\p{L}\p{N}]+/u);
  return words.some((w) => [...w].length >= MIN_TERM_CHARS) ? query : undefined;
}

/** What a key in the project search field does to the hits: move the highlight, open one, or end the search. */
export type HitMove = { active: number } | { open: number } | { clear: true };

/**
 * Up and Down move the highlight over `count` hits and stop at the ends; Enter opens the highlighted hit; Esc ends
 * the search, bringing the tree back. Undefined for a key the field keeps (typing, Home and End in the text).
 */
export function hitKey(count: number, at: number, key: string): HitMove | undefined {
  if (key === "Escape") return { clear: true };
  if (!count) return undefined;
  const has = at >= 0 && at < count;
  switch (key) {
    case "ArrowDown":
      return { active: has ? Math.min(at + 1, count - 1) : 0 };
    case "ArrowUp":
      return { active: has ? Math.max(at - 1, 0) : 0 };
    case "Enter":
      return { open: has ? at : 0 };
    default:
      return undefined;
  }
}
