// Builds the site's release notes page from CHANGELOG.md: one card per
// release, grouped by day, newest first. sync.mts writes the result; the
// filter on the page is assets/javascripts/releases.js.

/** `area` is "" for entries in the old shape, where kinds sit directly under the version. */
export type Section = { area: string; kind: string; items: string[] };

export type Release = {
  version: string;
  date: string;
  sections: Section[];
};

const kindHeadings = new Set(["features", "improvements", "fixes", "fixed"]);

const releaseHeading = /^## \[(\d+\.\d+\.\d+)\] - (\d{4}-\d{2}-\d{2})\s*$/;

/**
 * Every released version in the changelog, newest first. "[Unreleased]" and
 * any heading without a version and date are left out. Two shapes coexist:
 * old entries have "### Kind" under the version, newer ones have "### Area"
 * with "#### Kind" below it. Bare bullets (early releases, or directly under
 * an area) land in a "Changes" section.
 */
export function parseChangelog(text: string): Release[] {
  const releases: Release[] = [];
  let current: Release | null = null;
  let area = "";
  let section: Section | null = null;
  for (const line of text.split("\n")) {
    if (line.startsWith("## ")) {
      const match = releaseHeading.exec(line);
      current = match ? { version: match[1], date: match[2], sections: [] } : null;
      if (current) releases.push(current);
      area = "";
      section = null;
      continue;
    }
    if (!current) continue;
    if (line.startsWith("#### ")) {
      section = { area, kind: line.slice(5).trim(), items: [] };
      current.sections.push(section);
      continue;
    }
    if (line.startsWith("### ")) {
      const title = line.slice(4).trim();
      if (kindHeadings.has(title.toLowerCase())) {
        area = "";
        section = { area, kind: title, items: [] };
        current.sections.push(section);
      } else {
        area = title;
        section = null;
      }
      continue;
    }
    if (/^[-*] /.test(line)) {
      if (!section) {
        section = { area, kind: "Changes", items: [] };
        current.sections.push(section);
      }
      section.items.push(line.slice(2).trim());
    } else if (/^\s+\S/.test(line)) {
      const items = section?.items;
      if (items?.length) items[items.length - 1] += " " + line.trim();
    }
  }
  for (const release of releases) release.sections = release.sections.filter(section => section.items.length > 0);
  return releases.sort((a, b) => compareVersions(b.version, a.version));
}

function compareVersions(a: string, b: string): number {
  const [x, y] = [a, b].map(v => v.split(".").map(Number));
  for (let i = 0; i < 3; i++) if (x[i] !== y[i]) return x[i] - y[i];
  return 0;
}

const slug = (kind: string) => kind.toLowerCase().replace(/[^a-z0-9]+/g, "-");

function dayTitle(date: string): string {
  const day = new Date(`${date}T00:00:00Z`);
  return day.toLocaleDateString("en-GB", { weekday: "long", day: "numeric", month: "long", year: "numeric", timeZone: "UTC" });
}

const plural = (n: number, word: string) => `${n} ${word}${n === 1 ? "" : "s"}`;

/**
 * The page as Markdown with md_in_html blocks. Days are h2 and versions h3,
 * so the theme's table of contents doubles as the sticky jump list, and
 * attr_list gives each version a stable anchor (#v0.1.170).
 */
export function renderReleases(releases: Release[], repoUrl: string): string {
  const kinds = [...new Set(releases.flatMap(release => release.sections.map(section => section.kind)))];
  const days = Map.groupBy(releases, release => release.date);
  const out: string[] = [
    "---",
    "title: Release notes",
    "description: What changed in each ktrlr release, newest first.",
    "---",
    "",
    "# Release notes",
    "",
    `Every ktrlr release, newest first: ${plural(releases.length, "release")} over ${plural(days.size, "day")}. Each version links to its GitHub release, where the downloads are.`,
    "",
    '<div class="rn-filter" id="rn-filter" hidden>',
    '<input type="search" id="rn-query" placeholder="Filter release notes" aria-label="Filter release notes" autocomplete="off">',
    '<div class="rn-kinds" role="group" aria-label="Sections">',
    ...kinds.map(kind => `<label class="rn-kind" data-kind="${slug(kind)}"><input type="checkbox" value="${slug(kind)}" checked> ${kind}</label>`),
    "</div>",
    '<p class="rn-count" id="rn-count" aria-live="polite"></p>',
    "</div>",
    "",
    '<p class="rn-empty" id="rn-empty" hidden>No release notes match the filter.</p>',
    "",
  ];
  for (const [date, group] of days) {
    out.push(`## ${dayTitle(date)} { #${date} .rn-day }`, "");
    out.push(`<p class="rn-day-count">${plural(group.length, "release")}</p>`, "");
    for (const release of group) {
      out.push(`<div class="rn-release" data-day="${date}" markdown>`, "");
      out.push(`### v${release.version} { #v${release.version} }`, "");
      out.push(`<p class="rn-meta"><time datetime="${date}">${date}</time> · <a href="${repoUrl}/releases/tag/v${release.version}">GitHub release</a></p>`, "");
      // Map.groupBy keeps the changelog's area order; old-style sections all
      // share area "" and render without a wrapper.
      for (const [area, sections] of Map.groupBy(release.sections, section => section.area)) {
        if (area) {
          out.push(`<div class="rn-area" data-area="${slug(area)}" markdown>`, "");
          out.push(`<p class="rn-area-title">${area}</p>`, "");
        }
        for (const section of sections) {
          out.push(`<div class="rn-section" data-kind="${slug(section.kind)}" markdown>`, "");
          out.push(`<p class="rn-section-title">${section.kind}</p>`, "");
          out.push(...section.items.map(item => `- ${item}`), "");
          out.push("</div>", "");
        }
        if (area) out.push("</div>", "");
      }
      out.push("</div>", "");
    }
  }
  return out.join("\n");
}
