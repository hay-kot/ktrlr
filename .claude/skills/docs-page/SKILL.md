---
name: docs-page
description: Write or update one ktrlr.app docs page for a feature - research it in the code, the agent guide and the changelog, write it in the house style, add a screenshot, verify every command, wire it into the zensical nav and site/features.yml, build the site, and commit. Use when asked to document a feature, fill a docs gap from `bun site/coverage.mts --gaps`, or when a changelog Features entry ships without a page.
---

# Write a docs page

Input: a feature id from `site/features.yml` (or a feature to add there), or a page path. Output: one commit on main with the page, its nav entry, its `features.yml` rows and its screenshot.

Load `docs-style` first. It sets the voice, the page shape and the templates.

## 1. Find the page and what it covers

```sh
bun site/coverage.mts --gaps
rg -n '<id>|<page path>' site/features.yml
```

Every row with the same `page` (ignoring `#anchor`) belongs on this page, one `##` section each. A new feature gets a row first: area (one of the changelog areas), title, target page, `status: missing`, `media: none`, `since: <version>`.

## 2. Research the feature

Read, in this order, and keep notes of file:line for each fact:

1. The changelog: `rg -n '<keyword>' CHANGELOG.md`. Every Features, Improvements and Fixes line about it, newest first. Newer lines override older ones.
2. The agent guide: `rg -n '<keyword>' defaults/AGENTS.md`, then read the whole section. It is the most complete description and what users' agents read.
3. The ops: `ktrl ops | jq '.ops[] | select(.name | startswith("<ns>.")) | {name, summary, guidance}'`, and `ktrl <ns> --help` with each subcommand's `--help`.
4. The code for UI labels, menus, defaults and flags: `rg -F '"<label>"' src defaults/mods`, `defaults/features.json`, `src/settings.rs`, `crates/ktrlr-daemon/src/config.rs`.
5. Design docs when the why matters: `find .hive/design-docs/ -type f | rg -i '<keyword>'`.

Write down the tasks a person does with the feature, from the UI and from the CLI. Those become the `##` sections. Leave out internals the reader never touches.

## 3. Write it

- Write in Simplified Technical English and keep it short (`docs-style`, "Voice" and "Keep it short"): lead with the task, steps and tables over paragraphs.
- Diagrams are mermaid fences, never ASCII art.
- Path: `site/docs/<section>/<name>.md` as `features.yml` says. Use the feature page template (`docs-style/references/page-types.md`).
- Link the op namespace in the protocol reference (`../docs/ktrl-protocol.md#<anchor>`; check the anchor in the built site) and the matching guide section.
- Screenshot: follow `docs-screenshots`. Until the shot exists, leave the image line out rather than linking a missing file.

## 4. Wire it in

- Nav: add the page to `site/zensical.toml` under its tab and group, in reading order.
- `site/features.yml`: set `status: page` (or `verified` after step 5) and `media` for every row the page covers.
- If the page replaces text elsewhere on the site (`start.md`, `docs/mods.md`), trim that text to a link.

## 5. Verify and build

Run the `docs-verify` steps on the page. Then build:

```sh
cd site && node sync.mts && uv run --locked zensical build --clean
```

The build must print "No issues found". To check the rendering, serve the build (`python3 -m http.server 8765 --directory site/build`, in the background), then in the Playwright browser navigate to `http://127.0.0.1:8765/<section>/<name>/`, take a screenshot without a `filename` (only the repo is writable for it), and call `browser_close`. Run these one at a time, not in parallel, or the close lands first. Stop the server (`pkill -f 'http.server 8765'`) and delete the screenshots the browser left in `.playwright-mcp/`.

## 6. Commit

One commit per page, except that pages which link each other land in one commit, so main never has a broken link. Subject: `docs: <what the reader can now find>`, such as `docs: add the Memories page`. Then `git pull --rebase origin main` and push. Docs pages need no changelog line; a page that documents a whole new area may add one under `### Docs`.
