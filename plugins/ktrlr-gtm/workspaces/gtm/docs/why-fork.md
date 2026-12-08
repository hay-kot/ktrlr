# Why ktrlr forked herdr

Status: internal fact notes. The public story is `origin.md` (why ktrlr exists), not this one. Hayden removed the "Built on herdr" blog draft on 2026-12-05; nothing public tells this story yet. Hayden first decided to leave Hive out of public copy, then on 2026-12-05 decided to name it (see `origin.md`).

## The short version

ktrlr wanted a native desktop app for coding agents with sessions, tasks and remote machines built in. herdr-app already had the hard parts: a GPU-drawn window in Rust, a terminal engine, layouts and mods, and herdr-core to keep terminals alive outside the window. herdr-app is Apache-2.0, so we forked it and built on top. We still run herdr-core unchanged.

## What we started from

- **herdr-app**, Apache-2.0, Rust on GPUI, with a ghostty-based terminal, layouts, mods on QuickJS and an agent-facing guide.
- **herdr-core** (`hc`), which runs every terminal and agent, keeps them across window restarts, and reaches other machines over SSH.

The fork point is herdr-app commit `a5b0c75` (2026-12-04). `NOTICE` credits herdr-app and keeps its license terms.

## herdr today

Checked on herdr.dev and the herdrdev GitHub org on 2026-12-05. Re-check before you publish, because herdr moves fast.

- Herdr, Inc. is a funded company (Y Combinator F26, a $6M seed in September 2026). Its founder writes nearly all the commits.
- Five repos, all Apache-2.0: herdr-app (desktop), herdr-core, the herdr TUI (the original product, 54k stars), layout examples and a nix package. The phone app (iPhone, iPad, Android) is free and closed source.
- herdr-app already has the agents sidebar (Working, Blocked, Done, Idle), SSH machines, layouts and mods, and terminals that outlive the window. These are herdr's features, and ktrlr inherits them. Do not present them as ktrlr's.
- herdr-app ships installers for macOS, Linux and Windows. Usage telemetry is on by default in its releases, with an off switch.
- A "Herdr Cloud" to link machines is announced and on a waitlist, with no price yet.
- herdr publishes no trademark or naming policy that we could find. ktrlr renamed everything anyway, so the name is not a question for us. Keep herdr's name out of ktrlr's own branding.

What this means for the story: herdr is active and well funded, so "we forked because upstream stalled" is false and we must not say it. The honest story is a different product direction on a shared base.

## Why a fork, not a contribution or a plugin

Draft reasons. Hayden to confirm or correct each before this goes on the site.

- **The scope is different.** ktrlr adds a daemon with tasks, coding sessions as git checkouts, runs, agent workspaces and schedules. That is a product direction, not a patch herdr-app would be expected to take.
- **It replaces an earlier tool.** ktrlr replaces Hive, Hayden's earlier agent workspace tool, which ran on tmux. Moving to herdr-core removed tmux and the screen scraping Hive used to guess agent status. Claude Code and Codex now report status to core directly.
- **Breaking changes are allowed.** ktrlr renames identifiers, config paths and the mod API global (`herdr` to `ktrlr`) so it can install beside herdr-app without sharing state. A fork can do that; a plugin cannot.
- **Mods were not enough.** Sessions, tasks and the daemon need Rust views, a socket protocol and process management that the mod runtime does not offer.

## What we changed

- Renamed the app, crates, config home (`~/.config/ktrlr`), env vars (`KTRLR_*`), bundle id (`dev.ktrlr.app`) and terminal labels (`ktrlr.*`). `UPSTREAM.md` has the full table.
- New icon art, not herdr's ram.
- Installs its own pinned herdr-core under `~/.local/share/ktrlr/` and runs it in its own core session (`HC_SESSION=ktrlr`), so ktrlr and herdr-app do not share a core version or see each other's terminals.
- Updates come from ktrlr's GitHub releases, never herdr's feeds.
- Removed herdr's feedback feature. Telemetry sends nothing unless `KTRLR_TELEMETRY_URL` names a server, and ktrlr has no server.
- Added the `ktrl` daemon and CLI, coding sessions, tasks, runs, pages, chats and agent workspaces, schedules and pins.

## What we kept, on purpose

- herdr-core, `hc`, the `HC_*` variables and the OSC protocols (7501, 7577). ktrlr runs stock core and would fork it only if a protocol break, abandonment or a refused feature forced it.
- macOS permission prompts for terminal programs still name "Herdr Core.app". Core's bundle carries Herdr's signature, and repackaging it would break that signature and the grants tied to it.
- `herdr.dev` URLs for core releases, and every `github.com/herdrdev/*` link.
- `vendor/` and its patch ledger.

## How we track upstream

After the rename commit, `git merge` from upstream no longer works. We review upstream by hand from the last reviewed commit, port fixes, and record them in `UPSTREAM.md`. Nothing is ported yet.

## What we owe herdr

Credit, plainly and early: on the site's landing page, not only in NOTICE. herdr built the window, the terminal engine and the core that ktrlr stands on. ktrlr's work is the layer above.

## Not for the public version

- Internal plans, ticket ids and Drive paths.
- Any claim about herdr's plans, team or business we have not read on their own pages.
