import { expect, test } from "bun:test";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { draftPages, placeDrafts, placeholders } from "../site/drafts.mts";

const root = resolve(import.meta.dir, "..");

test("no published page holds a draft's placeholder", async () => {
  const listed = Bun.spawnSync(["git", "ls-files", "site/docs", "docs/security.md"], { cwd: root }).stdout.toString();
  const pages = listed.split("\n").filter(path => path.endsWith(".md"));
  expect(pages).toContain("site/docs/index.md");
  for (const path of pages) {
    const text = await Bun.file(resolve(root, path)).text();
    for (const placeholder of placeholders) expect(`${path}: ${text.includes(placeholder)}`).toBe(`${path}: false`);
  }
});

test("only a build with drafts has them, and the next normal build removes them", () => {
  const dir = mkdtempSync(join(tmpdir(), "site-drafts-"));
  try {
    const [drafts, docs] = [join(dir, "drafts"), join(dir, "docs")];
    mkdirSync(drafts);
    mkdirSync(docs);
    const pages = ["draft.md", "published.md"];
    const [draft, published] = pages;
    writeFileSync(join(drafts, draft), "draft");
    writeFileSync(join(docs, published), "published");

    placeDrafts(drafts, docs, false, pages);
    expect(existsSync(join(docs, draft))).toBe(false);
    placeDrafts(drafts, docs, true, pages);
    expect(readFileSync(join(docs, draft), "utf8")).toBe("draft");
    placeDrafts(drafts, docs, false, pages);
    expect(existsSync(join(docs, draft))).toBe(false);
    expect(readFileSync(join(docs, published), "utf8")).toBe("published");
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test("the site's build includes drafts only when asked", async () => {
  const sync = await Bun.file(resolve(root, "site/sync.mts")).text();
  expect(sync).toContain('placeDrafts(join(import.meta.dirname, "drafts"), out, process.argv.includes("--drafts"));');
  const deploy = await Bun.file(resolve(root, ".github/workflows/site.yml")).text();
  expect(deploy).toContain("sync.mts");
  expect(deploy).not.toContain("--drafts");
});

test("a draft is not in the site's menu", async () => {
  const config = await Bun.file(resolve(root, "site/zensical.toml")).text();
  for (const page of draftPages) {
    if (await Bun.file(resolve(root, "site/drafts", page)).exists()) expect(config).not.toContain(`"${page}"`);
  }
});
