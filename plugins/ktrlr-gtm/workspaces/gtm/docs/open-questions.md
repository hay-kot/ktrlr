# Open questions

What we have not settled. Each item names who decides and, where there is one, the current recommendation.

## Positioning (Hayden decides)

1. **Decided 2026-12-05: a product for others.** Was: is ktrlr a product for others, or a personal tool in public? The architecture doc says "a personal tool, published as a public repo so CI is free." A site with a landing page implies more. The answer sets the tone of everything else: how much we explain, whether we invite issues, whether we talk about a roadmap.
2. **Decided 2026-12-05: one-liner C** ("A desktop control plane for coding agents..."). The README now leads with it and has a section per pitch pillar.
3. **Decided 2026-12-05 with the stance:** developers who run several coding agents at once, with tool builders second.
4. **Decided 2026-12-05: credit herdr visibly.** A "Built on herdr" section on the landing page names herdr-core and herdr-app and thanks them. Open: whether the hero also says "built on herdr-core".
5. **Decided 2026-12-05 (revised): name Hive, say "I", say "software factory".** The public story is "why ktrlr exists" (`origin.md`), not "why we forked herdr". It names Hive as the precursor. Hayden builds ktrlr alone, so public copy says "I", not "we". "Software factory" can go in public copy.
6. **Decided 2026-12-05: the pitch pillars in `messaging.md`** set the order: control plane, any agent, agents together, many machines, sessions and chats, built on herdr.
8. **Decided 2026-12-05: launch means nothing yet.** ktrlr is a preview. No Hacker News, no announcement. The site carries a preview banner: early, changes fast, built in the open.
9. **When to talk about the inbox and the web UI.** Both are planned. Recommendation: a short "What is next" line only once one of them has a date.
7. **How to talk about overlap with herdr's roadmap.** Herdr has announced Herdr Cloud to link machines, and core gained an unexplained "herdr home" feature on 2026-12-04. ktrlr's daemon and remote machines sit close to both. Recommendation: say nothing about herdr's plans, and describe only what ktrlr ships.

## Facts to confirm (Hayden)

- The reasons in `why-fork.md` under "Why a fork, not a contribution or a plugin". They are inferred from the design docs, not stated by Hayden.
- **Decided 2026-12-05: Linux and Windows apps are wanted soon** (Hayden has friends on Windows). Today only the `ktrl` daemon ships for Linux; the app is macOS only. Tracked as a product task.
- Whether the Approvals mod will ship as a default mod or stay an example.

## Naming and domain

- **Decided 2026-12-05: ktrlr is the name.** Hayden: "ktrlr is what we do." Open for the product: fold the `ktrl` CLI into `ktrlr`. Until then the docs name each command as it is.
- **`ktrl` and `ktrlr` are one letter apart.** `ktrl` is the daemon CLI (sessions, tasks, machines, MCP); `ktrlr` is the app and its window commands (`ktrlr ls`, `ktrlr --skill`). Readers will mix them up. Options: keep both and always say which, or fold the window commands under `ktrl`.


- **Decided 2026-12-05: ktrlr.app**, live on GitHub Pages. See `decisions/hosting.md`.
- "Chats" and "Workspace" are working names in the app guide.
- The name itself: how to say "ktrlr" out loud, and whether the site should say it.

## Product gaps the messaging exposed

These are for the product, not this workspace. Recorded here so they are not lost.

- **The changelog before 0.1.32 is commit subjects,** not release notes. Fine for history, but the site should not link to it as "what's new" without a note.
- **No screenshots in the README.** The landing page mirrors the Code page in HTML. Hayden wants a repeatable way to make real screenshots and GIFs of a demo window (no private repos). Plan in `demo-capture.md`.
