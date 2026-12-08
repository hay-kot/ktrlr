# Demo capture: real screenshots and GIFs, on demand

Status: spike done 2026-12-05. `scripts/demo/` (run, seed, fake-agent) makes a clean screenshot of the real app on a made-up world. Hayden chose `scripts/` for the folder.

## Spike findings

- A plain bash script that sends `ESC ] 7501 ; state=<word>:app=<name> ESC \` is enough. The sidebar, the agent icon, "Needs you" and "Done" all show real states. `ktrl session create --agent` runs it as the session's agent.
- The sidebar names a terminal after its process, so `run up` links `fake-agent` as `claude`, `codex` and `pi`.
- The dev build (`scripts/capture`) fails today in the `libghostty-vt` zig build, so the spike runs the installed Ktrlr.app on a scratch home instead. That also makes it usable from this workspace with no Rust toolchain.
- Noise to suppress, and how: the welcome dialog (`frame.welcomed` in `shared.json`), the "update ready" toast and the update download (an unreachable `KTRLR_RELEASES_URL`), the "Updated to" pill (`update-notes.json` with the running version), and status toasts (`shot` waits about 5 s until they close; `overlay.close` does not reach them).
- The first spike run, before the release feed was blocked, downloaded 0.1.50, and the next launch installed it into the shared /Applications/Ktrlr.app. That was an early update, not damage, but it is why the feed block matters.
- The first clip works (2026-12-05): `run clip` records 11 s of the Code page, and `render` makes a 140 KB MP4 for the site and a 375 KB GIF for the README. Zoom 1.35 keeps the text readable. Status toasts are part of the story, so the clip keeps them, and the transcript keeps Codex's question above them.
- Hayden's notes on the first take, all done: a smaller font (zoom 1.1), a sharper encode (full 2560 px, CRF 18), macOS traffic lights and rounded corners, and only Sessions in the sidebar.
- Decided 2026-12-05: no media in git. The MP4, the WebP poster and the GIF live on the `demo-media` prerelease. The site workflow downloads them at build time, and the README shows the GIF from there. Both release workflows run only for `v*` tags, so the prerelease starts neither.
- The landing hero now shows the clip in place of the HTML stand-in. The poster paints first (61 KB); the video (183 KB) loads after the page, never with reduced motion, and pauses out of view.
- Next: more scenes (the Tasks view, agents handing work on, a chat in the Ktrlr workspace).

## Goal

Hayden wants the site and README to show the real app, not an HTML stand-in, and to be able to make those pictures again at any time as the app changes. One command should produce a fresh set of screenshots and short looping clips of a demo window. The demo shows no private repos or real work.

## What the repo already has

- `ktrlr shot [file.png]` and `ktrlr record <secs> [file.mp4] --fps n` read frames back from the app's own rendering. They need no screen-recording permission and work while the window is covered.
- `scripts/capture up|shot|record|down` runs a scratch app under `/var/tmp/ktrlr-<id>` with its own home, daemon and core session. It never touches your real window by accident. `KTRLR_APP_HOME` points it at another running app on purpose.
- `ktrlr do <action>` drives the window (spaces, tabs, panes, sessions, launchers, the Tasks view and more; see `docs/commands.md`).
- `ktrl` creates tasks, sessions and machines in that scratch daemon.
- ffmpeg is installed. vhs is installed too, but it records a terminal, not the app.

So the capture side exists. What is missing is a repeatable demo world and scripted scenes.

## Plan

A GTM workspace skill, `demo-capture`, plus scripts under `plugins/ktrlr-gtm/workspaces/gtm/demo/`:

1. **World.** `demo/seed.sh` fills a scratch home: two or three made-up repos (`acme/api`, `acme/web`, `acme/infra`) as small local git repos, an epic with tasks and comments, and sessions on those repos. Names match the landing page's stand-in, so the copy stays true.
2. **Fake agents.** `demo/fake-agent` is a small script that the demo sessions run instead of a real agent. It prints a scripted transcript at a human pace and sends real OSC 7501 status (working, then blocked or done), so the sidebar, badges and Tasks view show real states. No model calls, no cost, the same result every run. Real agents stay an option for a one-off take.
3. **Scenes.** `demo/scenes/*.sh`, one per picture: for example "the Code page with three agents", "an agent hands a task to another", "a chat in the Ktrlr workspace". Each scene runs `ktrlr do` steps with pauses while `ktrlr record` runs, or takes one `ktrlr shot`.
4. **Output.** `demo/render.sh` turns each recording into a looping clip for the site (an MP4 with a poster frame, which is much smaller than a GIF and plays as `<video autoplay muted loop playsinline>`) and a GIF for the README and GitHub, which cannot autoplay video. Files go to `site/docs/assets/demo/`.
5. **One command.** `just demo` (or `mi demo`) runs up, seed, every scene, render, down. The skill tells an agent how to add a scene and how to check the frames before it commits them.

Default is always the scratch app. Capturing your real window needs an explicit flag, because it shows whatever you have open.

## Steps

1. A spike: start the scratch app, seed one repo and one fake agent, take one shot. This shows whether OSC 7501 from a plain script is enough for the sidebar states, and the window size and scale to use.
2. Seed and fake agents for the full world.
3. The first two scenes: a still of the Code page and a clip of agents through tasks. Swap the landing page's stand-in for them, and drop the "stand-in" note.
4. The skill and `just demo`.

## Open questions for Hayden

- Fake agents (repeatable, free) or real agents (truer, costs tokens, differs each run)? Recommendation: fake by default.
- A fixed window size for all captures, e.g. 1440x900 at 2x?
- Should the demo world live in the GTM workspace (`plugins/ktrlr-gtm/workspaces/gtm/demo/`) or in `scripts/` beside `capture`, so the product's own UI tests can reuse it?
