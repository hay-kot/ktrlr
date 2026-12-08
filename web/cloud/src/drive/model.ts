/**
 * The main pane's model, without a DOM: what a folder view lists and in what order, where a stale folder link
 * points instead, the Drive home's project rows, and the words for ages and links.
 */
import type { DocumentLink, ListedDocument, ProjectSummary } from "../api";
import { ancestors, fileName } from "../tree/model";

export type Column = "name" | "kind" | "pushed" | "version" | "link";
export type Sort = { column: Column; desc: boolean };

/** Name first, as on the desktop. */
export const DEFAULT_SORT: Sort = { column: "name", desc: false };

export const COLUMNS: readonly Column[] = ["name", "kind", "pushed", "version", "link"];

/** A header click: the same column turns its order round; another starts newest first for Pushed, else A to Z. */
export function nextSort(current: Sort, column: Column): Sort {
  if (current.column === column) return { column, desc: !current.desc };
  return { column, desc: column === "pushed" };
}

export type FolderEntry = {
  kind: "folder";
  path: string;
  name: string;
  /** Documents anywhere under it. */
  documents: number;
  updated_at: string;
};
export type DocumentEntry = { kind: "document"; document: ListedDocument };
export type Entry = FolderEntry | DocumentEntry;

const parentOf = (path: string) => path.slice(0, Math.max(0, path.lastIndexOf("/")));
const under = (path: string, folder: string) => !folder || path.startsWith(`${folder}/`);

/** Whether a folder (the root when empty) still holds any document. */
export const folderHolds = (documents: readonly ListedDocument[], folder: string) =>
  documents.some((d) => under(d.path, folder));

/** A link's sort key: no link first, then the soonest expiry, then a link that never expires. */
function linkKey(link: DocumentLink | null): number {
  if (!link) return -1;
  return link.expires_at ? Date.parse(link.expires_at) : Number.MAX_SAFE_INTEGER;
}

function compareDocuments(a: ListedDocument, b: ListedDocument, column: Column): number {
  switch (column) {
    case "kind":
      return a.kind.localeCompare(b.kind);
    case "pushed":
      return a.updated_at.localeCompare(b.updated_at);
    case "version":
      return a.version - b.version;
    case "link":
      return linkKey(a.link) - linkKey(b.link);
    case "name":
      return fileName(a.path).toLowerCase().localeCompare(fileName(b.path).toLowerCase());
  }
}

/**
 * One folder's entries (the project root when `folder` is empty): its folders first, then its documents, each in
 * the sort's order. Folders have no kind, version or link, so under those columns they keep A to Z. The path breaks
 * ties, so the order holds still between reads.
 */
export function folderEntries(
  documents: readonly ListedDocument[],
  folder: string,
  sort: Sort = DEFAULT_SORT,
): Entry[] {
  const folders = new Map<string, FolderEntry>();
  const here: ListedDocument[] = [];
  for (const doc of documents) {
    if (!under(doc.path, folder)) continue;
    if (parentOf(doc.path) === folder) {
      here.push(doc);
      continue;
    }
    const child = ancestors(doc.path)[folder ? ancestors(folder).length + 1 : 0]!;
    const entry = folders.get(child);
    if (!entry)
      folders.set(child, {
        kind: "folder",
        path: child,
        name: fileName(child),
        documents: 1,
        updated_at: doc.updated_at,
      });
    else {
      entry.documents += 1;
      if (doc.updated_at > entry.updated_at) entry.updated_at = doc.updated_at;
    }
  }
  const turn = sort.desc ? -1 : 1;
  const byName = (a: FolderEntry, b: FolderEntry) =>
    a.name.toLowerCase().localeCompare(b.name.toLowerCase()) || a.path.localeCompare(b.path);
  const folderOrder = (a: FolderEntry, b: FolderEntry) => {
    if (sort.column === "name") return turn * byName(a, b);
    if (sort.column === "pushed")
      return turn * a.updated_at.localeCompare(b.updated_at) || byName(a, b);
    return byName(a, b);
  };
  return [
    ...[...folders.values()].toSorted(folderOrder),
    ...here
      .toSorted(
        (a, b) => turn * compareDocuments(a, b, sort.column) || a.path.localeCompare(b.path),
      )
      .map((document): DocumentEntry => ({ kind: "document", document })),
  ];
}

/**
 * Where a folder link that holds nothing now should send people: the nearest folder above it that still holds a
 * document, the project root (`""`) when only that does, undefined when the project has no documents left.
 */
export function nearestFolder(
  documents: readonly ListedDocument[],
  folder: string,
): string | undefined {
  for (const dir of ancestors(folder).toReversed()) if (folderHolds(documents, dir)) return dir;
  return documents.length ? "" : undefined;
}

/** The newest push among some documents. */
export const lastPush = (documents: readonly ListedDocument[]) =>
  documents.reduce<string | undefined>(
    (at, d) => (!at || d.updated_at > at ? d.updated_at : at),
    undefined,
  );

export type HomeRow = { project: ProjectSummary; alsoOn: string[] };

/**
 * The Drive home's projects, the latest push first. A project that also lives on another machine says so on its
 * later rows ("also on demo-mac"): the two stay two sources, and the note keeps them from reading as a mistake.
 */
export function homeRows(projects: readonly ProjectSummary[]): HomeRow[] {
  const sorted = projects.toSorted(
    (a, b) =>
      b.updated_at.localeCompare(a.updated_at) ||
      a.project.localeCompare(b.project) ||
      a.machine.localeCompare(b.machine),
  );
  const seen = new Map<string, string[]>();
  return sorted.map((project) => {
    const before = seen.get(project.project) ?? [];
    seen.set(project.project, [...before, project.machine]);
    return { project, alsoOn: before };
  });
}

/** "4 projects on 2 machines · 41 documents". */
export function homeSummary(projects: readonly ProjectSummary[]): string {
  const machines = new Set(projects.map((p) => p.machine)).size;
  const documents = projects.reduce((n, p) => n + p.documents, 0);
  return `${plural(projects.length, "project")} on ${plural(machines, "machine")} · ${plural(documents, "document")}`;
}

export const plural = (n: number, one: string) => `${n} ${one}${n === 1 ? "" : "s"}`;

/** "just now", "4 min ago", "2 h ago", "3 d ago", then the date after a week. */
export function pushedWords(at: string, now = Date.now()): string {
  const minutes = Math.floor((now - Date.parse(at)) / 60_000);
  if (minutes < 1) return "just now";
  if (minutes < 60) return `${minutes} min ago`;
  const hours = Math.floor(minutes / 60);
  if (hours < 24) return `${hours} h ago`;
  const days = Math.floor(hours / 24);
  if (days < 7) return `${days} d ago`;
  return shortDate(at, now);
}

export function shortDate(at: string, now = Date.now()): string {
  const date = new Date(at);
  const sameYear = date.getFullYear() === new Date(now).getFullYear();
  return date.toLocaleDateString(undefined, {
    month: "short",
    day: "numeric",
    year: sameYear ? undefined : "numeric",
  });
}

/** The Link column: "-" without a link, "never expires", or "until Dec 15". */
export function linkWords(link: DocumentLink | null, now = Date.now()): string {
  if (!link) return "-";
  return link.expires_at ? `until ${shortDate(link.expires_at, now)}` : "never expires";
}

/** What a key on a folder table does: move the selection, open the selected row, or open its menu. */
export type TableMove = { select: number } | { open: number } | { menu: number };

/**
 * The flat-list keys over `count` rows with `at` selected (-1 for none: the first move lands on the first row). Up
 * and Down stop at the ends; Enter opens; the menu key or Shift+F10 opens the row's menu.
 */
export function tableKey(
  count: number,
  at: number,
  key: string,
  shift = false,
): TableMove | undefined {
  if (!count) return undefined;
  const last = count - 1;
  const has = at >= 0 && at <= last;
  switch (key) {
    case "ArrowDown":
      return { select: has ? Math.min(at + 1, last) : 0 };
    case "ArrowUp":
      return { select: has ? Math.max(at - 1, 0) : 0 };
    case "Home":
      return { select: 0 };
    case "End":
      return { select: last };
    case "Enter":
      return has ? { open: at } : undefined;
    case "ContextMenu":
      return has ? { menu: at } : undefined;
    case "F10":
      return has && shift ? { menu: at } : undefined;
    default:
      return undefined;
  }
}
