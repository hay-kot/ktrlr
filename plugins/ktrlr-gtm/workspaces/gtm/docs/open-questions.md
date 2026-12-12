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
9. **Decided 2026-12-11: the inbox shows as shipped; the conversation view carries an "experimental" badge.** Was: when to talk about the inbox and the web UI, both then planned. Hayden does not treat the inbox as experimental, though the app guide still calls its feature flag experimental. The sync server left the site: its scope was never defined. Ktrlr Cloud, on a server you run, shares Drive documents; it is not the planned web UI that connects to a daemon. Open: whether that browser view of a daemon is still planned (Hayden).
7. **How to talk about overlap with herdr's roadmap.** Herdr has announced Herdr Cloud to link machines, and core gained an unexplained "herdr home" feature on 2026-12-04. ktrlr's daemon and remote machines sit close to both. Recommendation: describe only what ktrlr ships. The comparison section (item 10) may name Herdr Cloud as announced, as herdr's own pages say, and nothing more about herdr's plans.
10. **Decided 2026-12-11: the landing page compares herdr and ktrlr.** This reverses the 2026-12-05 stance (the Audience note and the Differentiators section in `messaging.md`) of not inviting the comparison. A "herdr or ktrlr?" section says ktrlr is opinionated (sessions as checkouts, tasks, the review loop, memory, workflows, plugins), that herdr is a funded company and ktrlr is a smaller project built in the open, and where herdr is ahead. Honest and warm, never an attack. Open: the feature comparison table in `messaging.md`, which needs herdr facts checked on herdr.dev before it goes on the site.
11. **Decided 2026-12-11: drop the release count.** The changelog's release count is no longer a proof point anywhere.
12. **Decided 2026-12-11: pillar 3 is the loop.** Work comes in, agents pick it up, they write plans to Drive and reviews on diffs, you comment and Send returns the comments, and memory keeps what they learned. The site shows it as a live data-flow diagram.
13. **Decided 2026-12-11: plugins get more space, not a pillar yet.** They go in the agent workspaces pillar ("build one, share it as a plugin") and as a strong point for tool builders.

## Facts to confirm (Hayden)

- The reasons in `why-fork.md` under "Why a fork, not a contribution or a plugin". They are inferred from the design docs, not stated by Hayden.
- **Decided 2026-12-05: Linux and Windows apps are wanted soon** (Hayden has friends on Windows). Both shipped. Linux in 0.1.80: install.sh installs the app on x86_64 and aarch64 with glibc 2.35 or newer. Windows x64 in 0.1.221: `install.ps1` installs an unsigned app that updates itself, and the `ktrl` daemon runs there. Gaps left on Windows: no desktop notifications, and agents do not come back after a core crash. Open: whether to show the PowerShell install command on the landing page beside the curl one.
- Whether the Approvals mod will ship as a default mod or stay an example.

## Naming and domain

- **Decided 2026-12-05: ktrlr is the name.** Hayden: "ktrlr is what we do." Open for the product: fold the `ktrl` CLI into `ktrlr`. Until then the docs name each command as it is.
- **`ktrl` and `ktrlr` are one letter apart.** `ktrl` is the daemon CLI (sessions, tasks, machines, MCP); `ktrlr` is the app and its window commands (`ktrlr ls`, `ktrlr --skill`). Readers will mix them up. Options: keep both and always say which, or fold the window commands under `ktrl`.


- **Decided 2026-12-05: ktrlr.app**, live on GitHub Pages. See `decisions/hosting.md`.
- "Chats" and "Workspace" are working names in the app guide.
- The name itself: how to say "ktrlr" out loud, and whether the site should say it.

## Product gaps the messaging exposed

These are for the product, not this workspace. Recorded here so they are not lost.

- **Settled 2026-12-11: release notes on the site.** Was: the changelog before 0.1.32 is commit subjects, so the site should not link to it as "what's new" without a note. Since 0.1.171 the site has a Release notes page built from the changelog at each deploy, and the old Changelog page sends readers there.
- **Stale product docs found on 2026-12-11.** `docs/ktrl-protocol.md` (line 30) still says the daemon reports `unavailable` on Windows, though it runs there. The comment at the top of `.github/workflows/release-platforms.yml` says the Ktrlr Cloud image is not pushed to ghcr.io, though each release publishes it. `defaults/features.json` describes the conversation view as claude, codex or pi only, though gemini, copilot and opencode have it through ACP.
- **Settled: real screenshots and clips.** Was: no screenshots in the README, and an HTML mirror of the Code page on the landing page. `scripts/demo` now makes them from the real app on a made-up world. The README shows `code-page.gif`, and the landing page has a slider of four clips (Agents, Drive reviews, Tasks, Conversation). See `demo-capture.md`.
