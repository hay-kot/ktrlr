import { expect, test } from "bun:test";
import { resolve } from "node:path";
import { draftPages, placeholders } from "../site/drafts.mts";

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

test("a draft is not in the site's menu", async () => {
  const config = await Bun.file(resolve(root, "site/zensical.toml")).text();
  for (const page of draftPages) {
    if (await Bun.file(resolve(root, "site/drafts", page)).exists()) expect(config).not.toContain(`"${page}"`);
  }
});
