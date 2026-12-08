import { describe, expect, test } from "bun:test";
import type { ListedDocument, ProjectSummary } from "../web/cloud/src/api";
import {
  PAGE,
  type Row,
  ancestors,
  chooseSource,
  hitKey,
  kindWord,
  pickerGroups,
  projectName,
  recent,
  searchable,
  shortAge,
  treeKey,
  treeRows,
} from "../web/cloud/src/tree/model";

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

const shape = (rows: Row[]) =>
  rows.map((r) => `${"  ".repeat(r.depth)}${r.kind === "folder" ? `${r.name}/` : r.label}`);

const project = (machine: string, name: string, documents = 1): ProjectSummary => ({
  machine,
  project: name,
  documents,
  updated_at: "2026-12-01T00:00:00Z",
  links: 0,
});

describe("Ktrlr Cloud tree rows", () => {
  const docs = [
    doc("README.md"),
    doc("plans/tide-alerts.md", { title: "Tide alerts" }),
    doc("plans/berth-booking.md"),
    doc("Archive/old.md"),
    doc("plans/2027/q1.md"),
    doc("a.md"),
  ];

  test("folders come first at each level, then documents, by file name with case ignored", () => {
    expect(shape(treeRows(docs, new Set()))).toEqual([
      "Archive/",
      "  old.md",
      "plans/",
      "  2027/",
      "    q1.md",
      "  berth-booking.md",
      "  Tide alerts",
      "a.md",
      "README.md",
    ]);
  });

  test("a row shows the title, else the file name, and sorts by file name either way", () => {
    const rows = treeRows(docs, new Set());
    const tide = rows.find((r) => r.path === "plans/tide-alerts.md")!;
    expect(tide.kind === "document" && tide.label).toBe("Tide alerts");
    expect(tide.name).toBe("tide-alerts.md");
  });

  test("a folded folder keeps its row and hides everything under it", () => {
    expect(shape(treeRows(docs, new Set(["plans"])))).toEqual([
      "Archive/",
      "  old.md",
      "plans/",
      "a.md",
      "README.md",
    ]);
    const nested = treeRows(docs, new Set(["plans/2027"]));
    expect(shape(nested)).toContain("  2027/");
    expect(shape(nested)).not.toContain("    q1.md");
    expect(nested.find((r) => r.path === "plans/2027")).toMatchObject({ open: false });
  });

  test("ancestors lists every folder a path sits in, outermost first", () => {
    expect(ancestors("a/b/c.md")).toEqual(["a", "a/b"]);
    expect(ancestors("c.md")).toEqual([]);
  });

  test("Recent is the newest first, cut to its size, the path breaking ties", () => {
    const list = [
      doc("b.md", { updated_at: "2026-12-02T00:00:00Z" }),
      doc("a.md", { updated_at: "2026-12-02T00:00:00Z" }),
      doc("new.md", { updated_at: "2026-12-05T00:00:00Z" }),
      doc("old.md", { updated_at: "2026-11-01T00:00:00Z" }),
    ];
    expect(recent(list, 3).map((d) => d.path)).toEqual(["new.md", "a.md", "b.md"]);
  });
});

describe("Ktrlr Cloud tree keys", () => {
  const rows = treeRows(
    [doc("plans/a.md"), doc("plans/b.md"), doc("research/x.md"), doc("z.md")],
    new Set(["research"]),
  );
  // plans/, a.md, b.md, research/ (folded), z.md
  const at = (path: string) => rows.findIndex((r) => r.path === path);

  test("Up and Down walk the visible rows and stop at the ends", () => {
    expect(treeKey(rows, 0, "ArrowDown")).toEqual({ cursor: 1 });
    expect(treeKey(rows, at("plans/b.md"), "ArrowDown")).toEqual({ cursor: at("research") });
    expect(treeKey(rows, rows.length - 1, "ArrowDown")).toEqual({ cursor: rows.length - 1 });
    expect(treeKey(rows, 0, "ArrowUp")).toEqual({ cursor: 0 });
  });

  test("Home, End and the page keys jump and clamp", () => {
    expect(treeKey(rows, 2, "Home")).toEqual({ cursor: 0 });
    expect(treeKey(rows, 2, "End")).toEqual({ cursor: rows.length - 1 });
    expect(treeKey(rows, 0, "PageDown")).toEqual({ cursor: Math.min(PAGE, rows.length - 1) });
    expect(treeKey(rows, 3, "PageUp")).toEqual({ cursor: 0 });
  });

  test("with no cursor the first key lands on the first row, End on the last", () => {
    expect(treeKey(rows, -1, "ArrowDown")).toEqual({ cursor: 0 });
    expect(treeKey(rows, -1, "End")).toEqual({ cursor: rows.length - 1 });
    expect(treeKey(rows, -1, "Enter")).toBeUndefined();
    expect(treeKey([], -1, "ArrowDown")).toBeUndefined();
  });

  test("Right opens a folded folder, then enters it; on a document it does nothing", () => {
    expect(treeKey(rows, at("research"), "ArrowRight")).toEqual({ fold: "research", open: true });
    expect(treeKey(rows, at("plans"), "ArrowRight")).toEqual({ cursor: at("plans/a.md") });
    expect(treeKey(rows, at("z.md"), "ArrowRight")).toBeUndefined();
  });

  test("Left folds an open folder, else goes to the parent", () => {
    expect(treeKey(rows, at("plans"), "ArrowLeft")).toEqual({ fold: "plans", open: false });
    expect(treeKey(rows, at("plans/b.md"), "ArrowLeft")).toEqual({ cursor: at("plans") });
    expect(treeKey(rows, at("research"), "ArrowLeft")).toBeUndefined();
  });

  test("Enter and Space open the row under the cursor", () => {
    expect(treeKey(rows, 2, "Enter")).toEqual({ activate: 2 });
    expect(treeKey(rows, 2, " ")).toEqual({ activate: 2 });
    expect(treeKey(rows, 2, "a")).toBeUndefined();
  });
});

describe("Ktrlr Cloud project picker", () => {
  const projects = [
    project("demo-mac", "notes", 9),
    project("build-box", "acme/harbour", 6),
    project("demo-mac", "acme/harbour", 18),
  ];

  test("projects no push named a kind for group by machine, machines and projects by name", () => {
    expect(
      pickerGroups(projects).map((g) => [g.name, g.projects.map((p) => p.project)]),
    ).toEqual([
      ["build-box", ["acme/harbour"]],
      ["demo-mac", ["acme/harbour", "notes"]],
    ]);
  });

  test("kinds group as the desktop does, then kind-less projects under their machine", () => {
    const kinded = [
      { ...project("demo-mac", "personal"), kind: "personal" as const },
      { ...project("build-box", "shared"), kind: "shared" as const },
      { ...project("demo-mac", "acme/harbour"), kind: "repo" as const },
      { ...project("build-box", "acme/harbour"), kind: "repo" as const },
      { ...project("demo-mac", "workspaces/home"), kind: "workspace" as const },
      { ...project("demo-mac", "aaa/zed"), kind: "repo" as const },
      project("old-box", "notes"),
    ];
    expect(
      pickerGroups(kinded).map((g) => [g.name, g.projects.map((p) => `${p.machine}:${p.project}`)]),
    ).toEqual([
      ["Repos", ["demo-mac:aaa/zed", "build-box:acme/harbour", "demo-mac:acme/harbour"]],
      ["Workspaces", ["demo-mac:workspaces/home"]],
      ["Shared", ["build-box:shared"]],
      ["Personal", ["demo-mac:personal"]],
      ["old-box", ["old-box:notes"]],
    ]);
    expect(pickerGroups(kinded, "old").map((g) => g.name)).toEqual(["old-box"]);
    expect(chooseSource(kinded, undefined, undefined)).toEqual({
      machine: "demo-mac",
      project: "aaa/zed",
    });
  });

  test("the header names the kind unless the project's name already does", () => {
    expect(kindWord({ project: "acme/harbour", kind: "repo" })).toBe("repo");
    expect(kindWord({ project: "workspaces/home", kind: "workspace" })).toBe("workspace");
    expect(kindWord({ project: "shared", kind: "shared" })).toBeUndefined();
    expect(kindWord({ project: "notes" })).toBeUndefined();
    expect(projectName({ project: "workspaces/home", kind: "workspace" })).toBe("home");
    expect(projectName({ project: "workspaces/home" })).toBe("workspaces/home");
    expect(projectName({ project: "acme/harbour", kind: "repo" })).toBe("acme/harbour");
  });

  test("a query keeps projects or machines that hold it, and drops empty groups", () => {
    expect(pickerGroups(projects, "NOT").map((g) => g.name)).toEqual(["demo-mac"]);
    expect(pickerGroups(projects, "build").map((g) => g.projects.length)).toEqual([1]);
    expect(pickerGroups(projects, "nothing")).toEqual([]);
  });

  test("the tree shows the picked source, else the kept one it still has, else the first", () => {
    const kept = { machine: "demo-mac", project: "notes" };
    const picked = { machine: "laptop", project: "new" };
    expect(chooseSource(projects, picked, kept)).toEqual(picked);
    expect(chooseSource(projects, undefined, kept)).toEqual(kept);
    expect(chooseSource(projects, undefined, { machine: "gone", project: "x" })).toEqual({
      machine: "build-box",
      project: "acme/harbour",
    });
    expect(chooseSource([], undefined, kept)).toBeUndefined();
  });
});

test("a Recent row's age is short", () => {
  const now = Date.parse("2026-12-08T12:00:00Z");
  expect(shortAge("2026-12-08T11:59:40Z", now)).toBe("now");
  expect(shortAge("2026-12-08T11:56:00Z", now)).toBe("4m");
  expect(shortAge("2026-12-08T09:30:00Z", now)).toBe("2h");
  expect(shortAge("2026-12-05T12:00:00Z", now)).toBe("3d");
  expect(shortAge("2026-11-01T12:00:00Z", now)).toMatch(/Nov/);
});

describe("project search", () => {
  test("a query goes out only when it has a word the server keeps", () => {
    expect(searchable("")).toBeUndefined();
    expect(searchable("  a ")).toBeUndefined();
    expect(searchable("a b c")).toBeUndefined();
    expect(searchable("ti")).toBe("ti");
    expect(searchable("  tide alerts ")).toBe("tide alerts");
    expect(searchable("a/éé")).toBe("a/éé");
    expect(searchable("a.1")).toBeUndefined();
    expect(searchable("v2")).toBe("v2");
  });

  test("Up and Down move over the hits and stop at the ends", () => {
    expect(hitKey(3, -1, "ArrowDown")).toEqual({ active: 0 });
    expect(hitKey(3, 0, "ArrowDown")).toEqual({ active: 1 });
    expect(hitKey(3, 2, "ArrowDown")).toEqual({ active: 2 });
    expect(hitKey(3, 0, "ArrowUp")).toEqual({ active: 0 });
    expect(hitKey(3, -1, "ArrowUp")).toEqual({ active: 0 });
    expect(hitKey(0, -1, "ArrowDown")).toBeUndefined();
  });

  test("Enter opens the highlighted hit, else the first; Esc ends the search even without hits", () => {
    expect(hitKey(3, 2, "Enter")).toEqual({ open: 2 });
    expect(hitKey(3, -1, "Enter")).toEqual({ open: 0 });
    expect(hitKey(0, -1, "Enter")).toBeUndefined();
    expect(hitKey(0, -1, "Escape")).toEqual({ clear: true });
    expect(hitKey(3, 1, "a")).toBeUndefined();
  });
});
