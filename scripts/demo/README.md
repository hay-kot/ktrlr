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

Conversation view captures use `scripts/capture` and the demo home (`scripts/demo-home`) instead. `conversation/make-transcript.py` writes a made-up claude transcript to load, and the demo home's `claude` runs `conversation/stream-claude.py` when the view starts it in stream-json mode: every message gets the same made-up turn, streamed with claude's delays (a thought, a Bash call written in pieces, its result, a Markdown answer). `DEMO_STREAM_SPEED` scales the delays. The demo home's `pi` runs `conversation/stream-pi.py` in rpc mode: a message that contains "questions" asks three questions in one `ktrl ask`, and one that contains "stack" asks them as three asks at once.

## Real input

`drive.swift` plays a steps file against the window with real macOS input (CGEvent): eased cursor moves, clicks, right-clicks, drags that select text or move cards, keys and typed text. A recording then shows the real cursor, hover states and live selections. It needs the Accessibility permission on the app that hosts the terminal; agent sessions in ktrlr have it when Herdr Core.app has it.

```sh
pid=$(cat /var/tmp/ktrlr-demo/pid)
swift scripts/demo/record.swift "$pid" out.mov 60 /tmp/stop &     # this window only, 60 fps, real cursor
swift scripts/demo/drive.swift scripts/demo/steps/drive-real.json "$pid" events.jsonl
touch /tmp/stop
scripts/demo/zoom out.mov events.jsonl zoomed.mov                   # ease in on each action
RENDER_LIGHTS=0 scripts/demo/render zoomed.mov <dir> <name>         # the window already has its lights
```

A steps file names its points in `targets` (window points from the top-left corner: `ktrlr shot` pixels times the window width over the shot width), so a new layout means one table to fix. Steps: `move`, `click`, `right-click`, `drag`, `key`, `type`, `wait` and `run`, a shell command for what the scene's agents do (`"background": true` does not wait for it). Any step takes `pause`, and `frame` or `"zoom": false` for the zoom pass. `swift scripts/demo/drive.swift --check <steps.json>` finds unknown targets, keys and steps before anything moves.

The script owns the real mouse while it runs. It brings the target app forward itself (no click) and stops at once when the cursor is not where it left it, another app is in front, another window covers a target, or the run passes `max_seconds`. Run it only when nobody uses the machine.

`scripts/demo/take <scene> <out-dir>` runs the whole thing for one homepage scene (agents, tasks, drive, conversation): `run up`, the scene's world from `scenes/<scene>`, the recorder, `steps/<scene>-real.json`, `run down`, the zoom pass and `render`, which writes `home-<scene>` (zoomed) and `home-<scene>-flat`. `take <scene> --setup` only brings the world up, so a `ktrlr shot` can measure the targets; `take --down` stops it. `KTRLR_APP_BIN` picks another build.

`record.swift` captures the app's window through ScreenCaptureKit, so a notification or another window that passes over it stays out of the clip, and writes `<clip>.json` with the clock time of its first frame. The event log's first line has the driver's start time, which is how `zoom` lines the two up. `zoom` groups actions that are close together into one shot, eases in, holds, pans to the next and eases out after a pause; Core Image moves the picture by sub-pixel steps, so a slow pan does not jitter.

`scripts/notes-clips/` is the older Linux-only tool for release-note clips. It drives the pointer through a Weston sandbox.

## Publish

The files do not go in git. They live on the `demo-media` prerelease: the site workflow downloads the homepage clips (`home-*.mp4` and their `home-*.webp` posters) when it builds, and the README shows `code-page.gif` from there.

The homepage slider has four clips, rendered with `render <clip> <dir> home-<name> steps/<name>.json`. The steps file gives each scripted step its time and target in recording pixels, and `pointer.py` draws a cursor that glides there, a ring on a click and a key caption on a keyboard step, because `ktrlr record` captures the app's own frame, which has no pointer. Re-measure the targets from the clip's frames after a new recording. In Agents and Tasks the agents do the work, so the cursor only points at what changes.

- `home-agents`: `run up`, then `run clip`.
- `home-drive`: the same world after `run clip`, with the Drive feature on, a plan and a mockup image in the `acme/web` Drive project, then `ktrlr record` while `drive.comment`, `ktrl drive comment --region`, `drive.send_comments` (to an idle agent: core does not type into one that waits on a question) and a rewrite of the plan run.
- `home-tasks`: the same world on the Tasks board, with `ktrl task update --status ... --assign-session` moving the epic's tasks.
- `home-conversation`: `scripts/capture up`, a new claude session on its terminal (the demo home's claude draws `conversation/terminal-claude.py` there), `pane.menu` and `conversation.switch` to the Conversation View, the stub at `DEMO_STREAM_SPEED=2.5`, then an "ask" message, the answer (`conversation.question`), a "propose" message and its approval (`ktrl conversation answer --allow --mode acceptEdits`), then `pane.menu` and the switch back to the terminal, which resumes the conversation.

After a new render, replace them and redeploy the site:

```sh
gh release upload demo-media <dir>/home-<name>.{mp4,webp} --repo hay-kot/ktrlr --clobber
gh workflow run site.yml --repo hay-kot/ktrlr --ref main
```

