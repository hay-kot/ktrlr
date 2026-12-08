import { expect, test } from "bun:test";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { parseChangelog, renderReleases } from "../site/releases.mts";

const root = join(import.meta.dir, "..");
const changelog = readFileSync(join(root, "CHANGELOG.md"), "utf8");

test("the release notes page has every released version in CHANGELOG.md, newest first", () => {
  const versions = [...changelog.matchAll(/^## \[(\d+\.\d+\.\d+)\] - \d{4}-\d{2}-\d{2}$/gm)].map(m => m[1]);
  const releases = parseChangelog(changelog);
  expect(releases.length).toBeGreaterThan(170);
  expect(releases.map(r => r.version)).toEqual(versions);
  expect(releases.at(-1)?.version).toBe("0.1.0");
  for (const release of releases) expect(release.sections.length).toBeGreaterThan(0);
});

test("unreleased lines stay off the page, and bare bullets become a Changes section", () => {
  const releases = parseChangelog(`# ktrlr changelog

## [Unreleased]

### Features

- Not shipped yet.

## [0.1.10] - 2026-12-06

### Features

- New thing with \`code\`.
  Continued on the next line.

### Fixes

- A fix.

## [0.1.9] - 2026-12-05

- fix: an early commit-style line
`);
  expect(releases).toEqual([
    {
      version: "0.1.10",
      date: "2026-12-06",
      sections: [
        { area: "", kind: "Features", items: ["New thing with `code`. Continued on the next line."] },
        { area: "", kind: "Fixes", items: ["A fix."] },
      ],
    },
    { version: "0.1.9", date: "2026-12-05", sections: [{ area: "", kind: "Changes", items: ["fix: an early commit-style line"] }] },
  ]);

  const page = renderReleases(releases, "https://github.com/hay-kot/ktrlr");
  expect(page).not.toContain("Not shipped yet");
  expect(page).toContain("## Sunday, 6 December 2026 { #2026-12-06 .rn-day }");
  expect(page).toContain("### v0.1.10 { #v0.1.10 }");
  expect(page).toContain('href="https://github.com/hay-kot/ktrlr/releases/tag/v0.1.10"');
  expect(page).toContain('<div class="rn-section" data-kind="fixes" markdown>');
  expect(page.indexOf("v0.1.10")).toBeLessThan(page.indexOf("v0.1.9"));
});

test("versions sort by number, not as text", () => {
  const releases = parseChangelog("## [0.1.9] - 2026-12-05\n\n- a\n\n## [0.1.10] - 2026-12-06\n\n- b\n");
  expect(releases.map(r => r.version)).toEqual(["0.1.10", "0.1.9"]);
});

test("area sections parse in order, and old-style entries in the same changelog render without an area", () => {
  const releases = parseChangelog(`## [0.1.20] - 2026-12-09

### Plugins

#### Features

- Plugin thing.
  More text.

#### Fixes

- Plugin fix.

### Cloud

- Loose cloud line.

## [0.1.19] - 2026-12-08

### Fixes

- Old fix.
`);
  expect(releases[0].sections).toEqual([
    { area: "Plugins", kind: "Features", items: ["Plugin thing. More text."] },
    { area: "Plugins", kind: "Fixes", items: ["Plugin fix."] },
    { area: "Cloud", kind: "Changes", items: ["Loose cloud line."] },
  ]);
  expect(releases[1].sections).toEqual([{ area: "", kind: "Fixes", items: ["Old fix."] }]);

  const page = renderReleases(releases, "https://github.com/hay-kot/ktrlr");
  const [newer, older] = page.split("### v0.1.19");
  expect(newer).toContain('<div class="rn-area" data-area="plugins" markdown>');
  expect(newer.indexOf('<p class="rn-area-title">Plugins</p>')).toBeLessThan(newer.indexOf('<div class="rn-section" data-kind="features"'));
  expect(newer.indexOf('<p class="rn-area-title">Cloud</p>')).toBeGreaterThan(newer.indexOf('<div class="rn-section" data-kind="fixes"'));
  expect(older).not.toContain("rn-area");
  expect(older).toContain('<div class="rn-section" data-kind="fixes" markdown>');
});
