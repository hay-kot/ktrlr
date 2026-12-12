---
name: docs-verify
description: Check a ktrlr.app docs page against the current code and a real run, and list the drift - commands and flags that do not exist, steps that fail, UI labels that changed, settings with wrong names or defaults, stale screenshots, style rule breaks. Use after you write or change a page, before a release, or when asked whether a page is still right. Includes a sandbox that runs ktrl write commands on a made-up demo home.
---

# Verify a docs page

Wrong docs are worse than missing docs. A page is verified when every command on it ran, every UI label matches the app, and every setting matches the code. Mark it `verified` in `site/features.yml` only then.

## 1. Lint it

```sh
node site/sync.mts
bun .claude/skills/docs-verify/scripts/lint.mts site/docs/guides/<page>.md
```

`sync.mts` first, so links into the synced `docs/` pages resolve. The lint checks front matter, dashes, emojis, banned words (the `docs-style` list), sentences over the Simplified Technical English limits (20 words in a numbered step, 25 elsewhere), "here" links, missing alt text, broken relative links, and every `ktrl` command and `--flag` in `sh` blocks against `ktrl ... --help`. Fix everything it prints.

## 2. Run the commands

Run each command on the page, in order, in the sandbox: a scratch daemon on a demo home from `scripts/demo-home`, with its own core session and none of your session's `KTRLR_TOKEN`, `KTRLR_SESSION` or `HC_*`. Write commands are safe there.

```sh
S=.claude/skills/docs-verify/scripts/sandbox
$S ktrl task create "Write the install page"
$S ktrl task list
$S sh 'ktrl memory add "Run cargo through just" --scope global --kind convention'
$S down
```

The sandbox is shared by every session in this checkout. Put back what you change that others read (agent profiles, wiring, features), and delete the records you made. To act as a session (`task next --assign`), set `KTRLR_SESSION` inside `$S sh '...'`.

Never run a write command from a page against the real daemon (plain `ktrl` in your session). Read-only commands (`list`, `show`, `--help`, `doctor`) are fine either way. Commands that need another machine, a GitHub login or an agent login: run what you can, and say in your report what you could not run.

Check that the output matches what the page says it shows. When the page shows output, paste the real output, trimmed.

## 3. Check UI claims

For each UI label, menu path, key and default on the page:

- Labels and menus: search the app source for the exact string (`grep -rnF '"Add machine"' src defaults`; `rg` here is ugrep and can choke on complex patterns). A label that is not in the source is wrong.
- Keys: `defaults/keys.macos.json` and `defaults/keys.json`, or `ktrlr commands`.
- Settings: the key and default in `src/settings.rs` (settings.json), `crates/ktrlr-daemon/src/config.rs` (daemon.json), `defaults/features.json`, or the plugin schemas in `api/schemas/`.
- Feature flags: `defaults/features.json` (`default` per feature).
- When a step depends on what the window shows, look: take a shot with the `docs-screenshots` skill and compare.

## 4. Cross-check the guide

`defaults/AGENTS.md` is what users' agents read. Find the page's topic there (`rg -n '<term>' defaults/AGENTS.md`). If the page and the guide disagree, find out which is right from the code, then fix the wrong one in the same commit (a guide fix is a docs change too). Released changelog lines are history: when one no longer holds (0.1.150 says agents cannot approve a memory; they can now), document today's behaviour and leave the line alone.

## 5. Report

List the drift as `file:line: claim -> what is true (evidence)`. Fix what you can; for a code bug (the docs are right and the app is wrong), create a task instead of changing the docs to match a bug. Then:

- `site/features.yml`: set the rows the page covers to `verified`, or leave them at `page` with a note in your task comment saying what was not run.
- Run `mise run dev-stop` if you started an app, and `$S down`.
