import { describe, expect, test } from "bun:test";
import { readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import {
  type Spec,
  STEP,
  clampWidth,
  dragged,
  keptWidth,
  keyed,
  storageKey,
} from "../web/cloud/src/ui/sideWidth";

const tree: Spec = { key: "tree", side: "left", default: 280, min: 200, maxShare: 0.5 };
const rail: Spec = { key: "rail", side: "right", default: 300, min: 240, maxShare: 0.4 };

const stored = (entries: Record<string, string>) => ({
  getItem: (key: string) => entries[key] ?? null,
});

describe("Ktrlr Cloud side panel width", () => {
  test("a width stays between the minimum and the panel's share of the room", () => {
    expect(clampWidth(150, tree, 1200)).toBe(200);
    expect(clampWidth(400, tree, 1200)).toBe(400);
    expect(clampWidth(900, tree, 1200)).toBe(600);
    expect(clampWidth(900, rail, 1000)).toBe(400);
  });

  test("the minimum wins when the room is too small for the share", () => {
    expect(clampWidth(500, tree, 300)).toBe(200);
  });

  test("a kept width comes back, and nothing or junk kept means the default", () => {
    expect(keptWidth(tree, stored({ [storageKey("tree")]: "333" }))).toBe(333);
    expect(keptWidth(tree, stored({}))).toBe(280);
    expect(keptWidth(tree, stored({ [storageKey("tree")]: "wide" }))).toBe(280);
    expect(keptWidth(tree, stored({ [storageKey("tree")]: "-5" }))).toBe(280);
    expect(keptWidth(tree, undefined)).toBe(280);
    expect(storageKey("rail")).toBe("ktrlr-cloud.width.rail");
  });

  test("a drag widens a left panel to the right and a right panel to the left", () => {
    expect(dragged(280, 40, tree, 1200)).toBe(320);
    expect(dragged(300, -40, rail, 1200)).toBe(340);
    expect(dragged(300, 40, rail, 1200)).toBe(260);
    expect(dragged(280, 2000, tree, 1200)).toBe(600);
    expect(dragged(280, -2000, tree, 1200)).toBe(200);
  });

  test("Left and Right move the edge a step that way, and Home resets to the default", () => {
    expect(keyed("ArrowRight", 280, tree, 1200)).toBe(280 + STEP);
    expect(keyed("ArrowLeft", 280, tree, 1200)).toBe(280 - STEP);
    expect(keyed("ArrowLeft", 300, rail, 1200)).toBe(300 + STEP);
    expect(keyed("ArrowLeft", 200, tree, 1200)).toBe(200);
    expect(keyed("Home", 512, tree, 1200)).toBe(280);
    expect(keyed("Enter", 280, tree, 1200)).toBeUndefined();
  });
});

/** Every stylesheet and component under web/cloud/src. */
function sources(dir: string): string[] {
  return readdirSync(dir, { withFileTypes: true }).flatMap((entry) => {
    const path = join(dir, entry.name);
    if (entry.isDirectory()) return sources(path);
    return /\.(css|tsx)$/.test(entry.name) ? [path] : [];
  });
}

/** CSS rule bodies, with the selector before each. Nested blocks (@media, @container) fall out as their own rules. */
function rules(css: string): { selector: string; body: string }[] {
  const found: { selector: string; body: string }[] = [];
  for (const match of css.replace(/\/\*[\s\S]*?\*\//g, "").matchAll(/([^{}]+)\{([^{}]*)\}/g)) {
    found.push({ selector: match[1]!.trim(), body: match[2]! });
  }
  return found;
}

/** A column at least this wide is a panel; narrower fixed columns are icons, guides and table cells. */
const PANEL = 160;

const panelPx = (text: string) =>
  [...text.matchAll(/(?:^|\s)(\d+(?:\.\d+)?)px(?=\s|$)/g)].some((m) => Number(m[1]) >= PANEL);

/** A grid track list with a bare px panel column, such as `280px minmax(0, 1fr)`: a side column that cannot resize. */
function fixedTrack(columns: string): boolean {
  return panelPx(columns.replace(/\([^()]*\)/g, "()").trim());
}

describe("Ktrlr Cloud side columns", () => {
  const root = join(import.meta.dir, "../web/cloud/src");

  test("the fixed-width check catches a fixed side column", () => {
    expect(fixedTrack("280px minmax(0, 1fr)")).toBe(true);
    expect(fixedTrack("minmax(0, 1fr) 300px")).toBe(true);
    expect(fixedTrack("minmax(0, 1fr) var(--rail-width)")).toBe(false);
    expect(fixedTrack("minmax(90px, 0.3fr) minmax(0, 1fr)")).toBe(false);
    expect(fixedTrack("26px minmax(0, 1fr) auto")).toBe(false);
  });

  test("no side column in web/cloud/src is drawn at a fixed width", () => {
    const fixed: string[] = [];
    for (const file of sources(root)) {
      const text = readFileSync(file, "utf8");
      if (file.endsWith(".tsx")) {
        // An inline grid with a px column: the same mistake, written in a component.
        for (const m of text.matchAll(/"grid-template-columns":\s*[`"']([^`"']+)/g)) {
          if (fixedTrack(m[1]!)) fixed.push(`${file}: ${m[1]}`);
        }
        continue;
      }
      for (const { selector, body } of rules(text)) {
        const columns = /grid-template-columns:\s*([^;]+)/.exec(body)?.[1];
        if (columns && fixedTrack(columns)) fixed.push(`${file}: ${selector} { ${columns} }`);
        // A column ruled off on its side at a set width is a side panel that should resize from that edge.
        const sideRule = /border-(left|right)\s*:/.test(body);
        const setWidth = [...body.matchAll(/(?:^|[;\s])(?:width|flex-basis)\s*:\s*([^;]+)/g)].some((m) =>
          panelPx(` ${m[1]!.trim()} `),
        );
        if (sideRule && setWidth) fixed.push(`${file}: ${selector}`);
      }
    }
    expect(fixed).toEqual([]);
  });
});
