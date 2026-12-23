import { copyFileSync, existsSync, rmSync } from "node:fs";
import { join } from "node:path";

// Pages in site/drafts that wait for an answer before they go live.
// docs/app-store.md has the steps to publish them.
export const draftPages: string[] = ["privacy.md", "support.md"];

/** What a draft holds in place of an answer. No published page may have one. */
export const placeholders = ["CONTACT-ADDRESS", "PUBLISH-DATE"];

/**
 * Copies the drafts into the site's pages, or removes the copies an earlier
 * run left there. A page with no draft is published: it is left alone.
 */
export function placeDrafts(drafts: string, docs: string, include: boolean, pages = draftPages) {
  for (const page of pages) {
    const draft = join(drafts, page);
    if (!existsSync(draft)) continue;
    if (include) copyFileSync(draft, join(docs, page));
    else rmSync(join(docs, page), { force: true });
  }
}
