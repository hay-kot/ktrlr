import { describe, expect, test } from "bun:test";
import type { ListedDocument, ProjectSummary } from "../web/cloud/src/api";
import {
  DEFAULT_SORT,
  type Entry,
  folderEntries,
  folderHolds,
  homeRows,
  homeSummary,
  lastPush,
  linkWords,
  nearestFolder,
  nextSort,
  pushedWords,
  tableKey,
} from "../web/cloud/src/drive/model";
import { documentHref, driveHref, redirectFor, routeFrom } from "../web/cloud/src/routes";
import { menuKey, placeMenu, type MenuItem } from "../web/cloud/src/ui/menuModel";

let made = 0;
function doc(path: string, extra: Partial<ListedDocument> = {}): ListedDocument {
  made += 1;
  return {
    id: `d-${made}`,
    machine: "demo-mac",
    project: "acme/harbour",
    path,
    kind: "markdown",
    sha256: "",
    size: 1,
    version: 1,
    created_at: "2026-12-01T00:00:00Z",
    updated_at: "2026-12-01T00:00:00Z",
    link: null,
    ...extra,
  };
}

const names = (entries: Entry[]) =>
  entries.map((e) => (e.kind === "folder" ? `${e.name}/` : e.document.path.split("/").pop()));

describe("routes", () => {
  test("every view has a path that reads back to it", () => {
    const source = { machine: "demo-mac", project: "acme/harbour" };
    expect(routeFrom("/")).toEqual({ kind: "home" });
    expect(routeFrom("/shared")).toEqual({ kind: "shared" });
    expect(routeFrom(documentHref("doc 1"))).toEqual({ kind: "document", id: "doc 1" });
    expect(driveHref(source)).toBe("/drive/demo-mac/acme%2Fharbour");
    expect(routeFrom(driveHref(source))).toEqual({ kind: "drive", source, folder: "" });
    expect(driveHref(source, "plans/old ones")).toBe("/drive/demo-mac/acme%2Fharbour/plans/old%20ones");
    expect(routeFrom(driveHref(source, "plans/old ones"))).toEqual({
      kind: "drive",
      source,
      folder: "plans/old ones",
    });
  });

  test("a path that names no view is not a route", () => {
    expect(routeFrom("/drive/demo-mac")).toBeUndefined();
    expect(routeFrom("/drive/demo-mac/p/%E0%A4%A")).toBeUndefined();
    expect(routeFrom("/drive/demo-mac/p/a%2Fb")).toBeUndefined();
    expect(routeFrom("/documents/a/b")).toBeUndefined();
    expect(routeFrom("/nowhere")).toBeUndefined();
  });

  test("old ?view= links move to the pages that replaced them", () => {
    expect(redirectFor("/", new URLSearchParams("view=shared"))).toBe("/shared");
    expect(redirectFor("/", new URLSearchParams("view=recent"))).toBe("/");
    expect(redirectFor("/documents/d-1", new URLSearchParams("view=shared"))).toBe("/documents/d-1");
    expect(redirectFor("/", new URLSearchParams("q=x"))).toBeUndefined();
  });
});

describe("folder entries", () => {
  const docs = [
    doc("README.md", { updated_at: "2026-12-03T00:00:00Z" }),
    doc("plans/tide-alerts.md", { updated_at: "2026-12-05T00:00:00Z", version: 3 }),
    doc("plans/berth-booking.md", { updated_at: "2026-12-04T00:00:00Z", version: 7 }),
    doc("plans/old/notes.md", { updated_at: "2026-12-06T00:00:00Z" }),
    doc("design-docs/a.md", { updated_at: "2026-12-02T00:00:00Z" }),
    doc("Zeta.md", { updated_at: "2026-12-01T00:00:00Z" }),
  ];

  test("a folder lists its folders first, then its documents, by name", () => {
    expect(names(folderEntries(docs, ""))).toEqual(["design-docs/", "plans/", "README.md", "Zeta.md"]);
    expect(names(folderEntries(docs, "plans"))).toEqual(["old/", "berth-booking.md", "tide-alerts.md"]);
  });

  test("a folder entry counts every document under it and its newest push", () => {
    const plans = folderEntries(docs, "").find((e) => e.kind === "folder" && e.name === "plans");
    expect(plans).toMatchObject({ path: "plans", documents: 3, updated_at: "2026-12-06T00:00:00Z" });
  });

  test("a sort column orders the documents and keeps folders first", () => {
    const pushed = nextSort(DEFAULT_SORT, "pushed");
    expect(pushed).toEqual({ column: "pushed", desc: true });
    expect(names(folderEntries(docs, "plans", pushed))).toEqual(["old/", "tide-alerts.md", "berth-booking.md"]);
    expect(nextSort(pushed, "pushed")).toEqual({ column: "pushed", desc: false });
    expect(nextSort(DEFAULT_SORT, "name")).toEqual({ column: "name", desc: true });
    expect(names(folderEntries(docs, "plans", { column: "version", desc: false }))).toEqual([
      "old/",
      "tide-alerts.md",
      "berth-booking.md",
    ]);
  });

  test("the link column puts no link first and a link that never expires last", () => {
    const linked = [
      doc("x/never.md", { link: {} }),
      doc("x/none.md"),
      doc("x/soon.md", { link: { expires_at: "2026-12-10T00:00:00Z" } }),
    ];
    expect(names(folderEntries(linked, "x", { column: "link", desc: false }))).toEqual([
      "none.md",
      "soon.md",
      "never.md",
    ]);
  });

  test("a stale folder link points at the nearest folder that still holds documents", () => {
    expect(folderHolds(docs, "plans/old")).toBe(true);
    expect(folderHolds(docs, "plans/gone/deeper")).toBe(false);
    expect(nearestFolder(docs, "plans/gone/deeper")).toBe("plans");
    expect(nearestFolder(docs, "gone")).toBe("");
    expect(nearestFolder([], "gone")).toBeUndefined();
  });

  test("the last push is the newest document's", () => {
    expect(lastPush(docs)).toBe("2026-12-06T00:00:00Z");
    expect(lastPush([])).toBeUndefined();
  });
});

describe("words", () => {
  const now = Date.parse("2026-12-08T12:00:00Z");
  test("a push reads as an age, then a date after a week", () => {
    expect(pushedWords("2026-12-08T11:59:40Z", now)).toBe("just now");
    expect(pushedWords("2026-12-08T11:56:00Z", now)).toBe("4 min ago");
    expect(pushedWords("2026-12-08T10:00:00Z", now)).toBe("2 h ago");
    expect(pushedWords("2026-12-05T12:00:00Z", now)).toBe("3 d ago");
    expect(pushedWords("2026-11-20T12:00:00Z", now)).not.toContain("ago");
  });
  test("a link reads as its expiry", () => {
    expect(linkWords(null, now)).toBe("-");
    expect(linkWords({}, now)).toBe("never expires");
    expect(linkWords({ expires_at: "2026-12-15T12:00:00Z" }, now)).toStartWith("until ");
  });
});

describe("drive home", () => {
  const project = (machine: string, name: string, updated_at: string, documents = 2): ProjectSummary => ({
    machine,
    project: name,
    documents,
    updated_at,
    links: 0,
  });
  const list = [
    project("build-box", "acme/harbour", "2026-12-05T00:00:00Z", 6),
    project("demo-mac", "acme/harbour", "2026-12-08T00:00:00Z", 18),
    project("demo-mac", "notes", "2026-12-07T00:00:00Z", 9),
  ];

  test("projects list by last push, and a second machine's copy says where else it lives", () => {
    const rows = homeRows(list);
    expect(rows.map((r) => `${r.project.machine}:${r.project.project}`)).toEqual([
      "demo-mac:acme/harbour",
      "demo-mac:notes",
      "build-box:acme/harbour",
    ]);
    expect(rows.map((r) => r.alsoOn)).toEqual([[], [], ["demo-mac"]]);
  });

  test("the summary counts projects, machines and documents", () => {
    expect(homeSummary(list)).toBe("3 projects on 2 machines · 33 documents");
  });
});

describe("folder table keys", () => {
  test("arrows move and clamp, Enter opens, the menu key and Shift+F10 open the menu", () => {
    expect(tableKey(3, -1, "ArrowDown")).toEqual({ select: 0 });
    expect(tableKey(3, 2, "ArrowDown")).toEqual({ select: 2 });
    expect(tableKey(3, 0, "ArrowUp")).toEqual({ select: 0 });
    expect(tableKey(3, 1, "End")).toEqual({ select: 2 });
    expect(tableKey(3, 1, "Enter")).toEqual({ open: 1 });
    expect(tableKey(3, -1, "Enter")).toBeUndefined();
    expect(tableKey(3, 1, "ContextMenu")).toEqual({ menu: 1 });
    expect(tableKey(3, 1, "F10", true)).toEqual({ menu: 1 });
    expect(tableKey(3, 1, "F10")).toBeUndefined();
    expect(tableKey(0, -1, "ArrowDown")).toBeUndefined();
  });
});

describe("menu", () => {
  const run = () => {};
  const items: MenuItem[] = [
    { label: "Open", run },
    { label: "Open in new tab", run },
    "divider",
    { label: "Share...", run },
    { label: "Stop sharing...", run, disabled: "This document has no live link" },
  ];

  test("Up and Down wrap past dividers; a faded item can be highlighted", () => {
    expect(menuKey(items, -1, "ArrowDown")).toEqual({ active: 0 });
    expect(menuKey(items, 1, "ArrowDown")).toEqual({ active: 3 });
    expect(menuKey(items, 4, "ArrowDown")).toEqual({ active: 0 });
    expect(menuKey(items, 0, "ArrowUp")).toEqual({ active: 4 });
    expect(menuKey(items, 3, "End")).toEqual({ active: 4 });
  });

  test("a letter jumps to the next item with that initial, wrapping", () => {
    expect(menuKey(items, -1, "o")).toEqual({ active: 0 });
    expect(menuKey(items, 0, "o")).toEqual({ active: 1 });
    expect(menuKey(items, 1, "O")).toEqual({ active: 0 });
    expect(menuKey(items, 0, "s")).toEqual({ active: 3 });
    expect(menuKey(items, 0, "x")).toBeUndefined();
  });

  test("Enter picks the highlighted item and Esc closes", () => {
    expect(menuKey(items, 3, "Enter")).toEqual({ pick: 3 });
    expect(menuKey(items, -1, "Enter")).toBeUndefined();
    expect(menuKey(items, 0, "Escape")).toEqual({ close: true });
  });

  const view = { width: 1000, height: 800 };
  const size = { width: 200, height: 160 };
  const button = (left: number, top: number) => ({ left, top, bottom: top + 26 });

  test("a menu hangs below its button and flips above near the window's bottom", () => {
    expect(placeMenu({ below: button(100, 100) }, size, view)).toEqual({ left: 100, top: 130 });
    expect(placeMenu({ below: button(100, 700) }, size, view)).toEqual({ left: 100, top: 536 });
    expect(placeMenu({ below: button(950, 100) }, size, view).left).toBe(792);
  });

  test("a right-click menu opens at the pointer and stays inside the window", () => {
    expect(placeMenu({ pointer: { x: 300, y: 200 } }, size, view)).toEqual({ left: 300, top: 200 });
    expect(placeMenu({ pointer: { x: 950, y: 750 } }, size, view)).toEqual({ left: 792, top: 590 });
  });
});
