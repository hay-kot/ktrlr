# Ktrlr GTM workspace

@AGENTS.gen.md

This workspace is for how ktrlr presents itself: who it is for, what we say about it, why it exists as a fork of herdr, and the website and docs that carry that message. It is not for product code. If a messaging question shows a product gap, write it down in `docs/` (or as a ktrl task) and leave the code alone.

The repo root is `../..`. Work happens on a branch, never on `main`.

## Sources of truth

Read these before you write about the product. Do not claim a feature the repo does not have.

- `../../README.md`: the current user-facing pitch and feature tour.
- `../../UPSTREAM.md`: the fork from herdr-app, what we renamed, what we kept, how we track upstream.
- `../../docs/`: commands, mods, labels, security, the ktrl protocol.
- `../../defaults/AGENTS.md`: the full app guide that ships to users.
- `../../CHANGELOG.md`: what shipped and when.
- herdr itself (https://github.com/herdrdev/herdr-app and herdr.dev): to compare honestly, read it rather than recalling it.

## What lives here

- `docs/messaging.md`: positioning and messaging, the working draft. One-liner, audience, problems we solve, differentiators, proof points, words we use and words we avoid.
- `docs/why-fork.md`: the "why we forked herdr" story, with the facts from `UPSTREAM.md` and an honest account of what ktrlr adds.
- `docs/decisions/`: short records of decisions (site tool, domain, naming), one file each.
- `docs/open-questions.md`: what we have not settled yet.
- `../../site/`: the website and docs. It is a placeholder while the message is still moving.

## How to work

- Messaging comes before the site. Change the site only after the message it needs is in `docs/messaging.md`.
- Ask before you treat a positioning choice as settled. Offer two or three options with a short case for each, then a recommendation.
- Ask Hayden questions through orc approvals, not only in chat, so they show in the Approvals pill: `~/.config/ktrlr/workspaces/orchestrator/bin/orc approval request --lane gtm --session "${KTRLR_SESSION#*/}" "<question>" --detail "<why>" --option "Label | meaning" --recommend N --allow-other`. Read answers with `orc approval ls --lane gtm --status decided --json`.
- Write plainly: short sentences, active voice, no hype words, no emojis. Follow the voice of the README.
- Use ktrl tasks (the `ktrl` MCP) to track work that spans chats.
- Use the `playwright` MCP to look at the site when it runs locally.

## First jobs

1. Evaluate a docs site tool and record the choice in `docs/decisions/site-tool.md`. The candidates are Zensical (the Rust-based successor to MkDocs Material), mdBook, Astro Starlight and plain static HTML. Judge them on: Markdown that agents and people can both edit, a good landing page in addition to the docs, build speed and toolchain weight (we already use Rust and bun), search, theming that can match ktrlr, how mature it is and who maintains it, and hosting on GitHub Pages. Note that package installs must pass the 3-day minimum release age.
2. Draft `docs/messaging.md` and `docs/why-fork.md` from the sources above, and list what is still unsettled in `docs/open-questions.md`.
3. Put a placeholder site in `../../site/` with the chosen tool: a landing page with the current one-liner, plus docs pages that point at the README and `docs/`.
