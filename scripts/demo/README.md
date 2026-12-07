# Demo captures

Screenshots and clips of the real app on a made-up world, for the site and the README. Runs on macOS against the installed Ktrlr.app (or `KTRLR_APP_BIN`).

```sh
scripts/demo/run up             # scratch app + demo world under /var/tmp/ktrlr-demo
scripts/demo/run shot out.png   # the window, once status toasts have closed
scripts/demo/run clip out.mp4   # record the scene (11 s); needs a fresh up
scripts/demo/run down           # stop it and delete the scratch home
scripts/demo/render out.mp4 site/docs/assets/demo code-page   # MP4, GIF and WebP poster
```

The scene: the fake agents print the start of their transcripts and wait at their `@go` line. `clip` shows the `web-pricing` session, starts `ktrlr record` and then creates the go file. pi finishes, Codex edits and tests and then asks a question, and Claude finishes. To change the scene, edit `transcripts/` (directives: `@go`, `@sleep`, `@state`, `@pace`, documented in `fake-agent`). Keep Codex's question above the bottom-right toasts. `DEMO_ZOOM` sets the app zoom (default 1.1), `CLIP_SECS` and `CLIP_FPS` the recording.

Nothing touches your real home, daemon or core session. The scratch app gets its own `KTRLR_APP_HOME`, `HC_SESSION` and `XDG_STATE_HOME`, and an unreachable release feed so it never downloads an update.

- `seed` makes three repos (`acme/api`, `acme/web`, `acme/infra`), a session on each and an epic with three tasks.
- `fake-agent` stands in for an agent. It prints a transcript from `transcripts/` and reports a status over OSC 7501, so the sidebar shows real states. `run up` links it as `claude`, `codex` and `pi`, so the sidebar shows those names.

Conversation view captures use `scripts/capture` and the demo home (`scripts/demo-home`) instead. `conversation/make-transcript.py` writes a made-up claude transcript to load, and the demo home's `claude` runs `conversation/stream-claude.py` when the view starts it in stream-json mode: every message gets the same made-up turn, streamed with claude's delays (a thought, a Bash call written in pieces, its result, a Markdown answer). `DEMO_STREAM_SPEED` scales the delays.

`scripts/notes-clips/` is the older Linux-only tool for release-note clips. It drives the pointer through a Weston sandbox.

## Publish

The files do not go in git. They live on the `demo-media` prerelease: the site workflow downloads the MP4 and the poster when it builds, and the README shows the GIF from there. After a new render, replace them and redeploy the site:

```sh
gh release upload demo-media site/docs/assets/demo/code-page.{mp4,webp,gif} --repo hay-kot/ktrlr --clobber
gh workflow run site.yml --repo hay-kot/ktrlr --ref main
```

