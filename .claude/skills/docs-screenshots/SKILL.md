---
name: docs-screenshots
description: Make screenshots and short clips of ktrlr for ktrlr.app docs pages - run the app on a made-up demo home, seed demo data, drive the window to the feature, capture from the app's own frame, convert to WebP, and publish to the demo-media release. Never shows real data. Use when a docs page needs an image or clip, or when a page's screenshot is stale.
---

# Docs screenshots

Every image on the site is public. It shows a scratch app on a demo home (`scripts/demo-home`) with made-up repos (`acme/api`, `acme/web`, `acme/infra`), the user `demo` and the machine `demo-mac`. Never capture your own window, a real repo or a real host. `scripts/capture` refuses an app that is not on a demo home; do not work around it.

## 1. Start the scratch app

Use the installed app unless the feature is newer than it (then `mise run build` and drop `KTRLR_APP_BIN`):

```sh
export KTRLR_APP_BIN=/Applications/Ktrlr.app/Contents/MacOS/Ktrlr
scripts/capture up
```

It prints `KTRLR_APP_HOME=...`. If it says the scratch app died, an earlier one was still exiting: run it again. The app gets an unreachable release feed, so no "update is ready" toast shows. Export the home. Every `ktrlr` and `ktrl` call below goes to that scratch app and its daemon. Drop your session's credentials so `ktrl` cannot reach the real daemon:

```sh
export KTRLR_APP_HOME=<printed home>
unset KTRLR_TOKEN KTRLR_SESSION HC_SESSION HC_TERMINAL_ID HC_TERMINAL_SOCKET HC_SCOPE
```

The scratch home under `/var/tmp/ktrlr-<id>` survives `down`, with the sessions, tasks and `features.json` of earlier captures. For a clean scene (the welcome, an empty list), run `scripts/capture down`, delete `/var/tmp/ktrlr-<id>` (the id is the first 8 hex of `printf %s "$PWD" | shasum`), then `up` again.

The first start shows the welcome. Close it: `$KTRLR_APP_BIN do overlay.close`. Check `$KTRLR_APP_BIN status` for `overlays: []`.

## 2. Set the scene

- Turn on the feature: `$KTRLR_APP_BIN do feature.set '{"id": "drive", "enabled": true}'`.
- Seed data with `ktrl` (tasks, memories, inboxes). For Drive documents, `ktrl drive path --project local/drive/acme/api` makes the repo's project folder and prints it; write Markdown files there. Keep your own `HOME`: tools such as mise break under the demo home, and the app already runs on it. Make it look like real work on the acme repos, never lorem ipsum. `scripts/demo/seed` makes sessions and an epic.
- Agents: the demo home's `claude`, `codex` and `pi` are stubs. For an agent that looks alive, use the fake agent and transcripts from `scripts/demo/` (its README: `fake-agent`, `transcripts/`, directives `@go`, `@state`, `@pace`).
- Pages: `$KTRLR_APP_BIN do page.open '{"kind": "code"}'` (or `drive`, `tasks`, `inbox`) switches page; `space.select` alone stays on the page that shows.
- Menus opened with `do` (`session.menu`, `session.switch`) show at the window's top-left, not at the row. For a shot of a row menu, crop around it or prefer the dialog the menu opens.
- A session made with `ktrl session create` opens only its shell tab. Click its agent row in the sidebar (or `do` the row's open command) to open the agent, also in the Conversation View.
- Drive the window with `ktrlr do <command>` (`ktrlr commands` lists them; `src/SKILL.md` is the manual). `ktrlr status` and `ktrlr ls` show where you are.
- Dark theme, always: the site has only a dark scheme, and a light shot glares on it. Before the first shot, set `"appearance": "dark"` in the scratch home's `settings.json` (`$KTRLR_APP_HOME/settings.json`; the app reloads it live), and check that the window shows the dark `hive` theme.

## 3. Capture

```sh
scripts/capture shot /tmp/shot.png
scripts/capture record 8 /tmp/clip.mp4 10
```

HTML documents render in a web view, which comes out blank in a capture. `$KTRLR_APP_BIN do drive.snapshot` renders the open page the same way; composite it into the blank area (`magick shot.png snapshot.png -geometry +X+Y -composite out.png`) only when it matches the area's size and position exactly, and say so in your report. The reader cannot be scrolled from a script: pick content near the top of a document for a shot.

Read the PNG back and look at it: no welcome or toast in the way, the feature in view, nothing real on screen (paths, names, hosts). Crop to the part that matters with `magick /tmp/shot.png -crop WxH+X+Y +repage /tmp/crop.png`. The site's text column is about 760 CSS px wide, so a full 2560 px window reads too small: drop the page bar and sidebars unless the page is about them, and cut empty space at the bottom.

Convert for the site, 1600 px wide at most:

```sh
mkdir -p site/docs/assets/shots
magick /tmp/crop.png -resize '1600x>' -quality 85 site/docs/assets/shots/shot-<page>-<what>.webp
```

Name files `shot-<page>-<what>.webp` (`shot-memories-page.webp`). Clips: `scripts/demo/render` makes the MP4 and a WebP poster; name them `clip-<page>-<what>.mp4`.

## 4. Use it on the page

```markdown
![The Memories page for acme/api: a list of memories with one open, showing its body, score and history.](../assets/shots/shot-memories-page.webp)
```

Alt text says what the image shows, not "screenshot".

## 5. Publish

Media stays out of git, as the README's demo does: `site/docs/assets/shots/` is ignored, and the files live on the `demo-media` prerelease. The site workflow downloads every `shot-*` and `clip-*` file from it when it builds.

```sh
gh release upload demo-media site/docs/assets/shots/shot-<page>-<what>.webp --repo hay-kot/ktrlr --clobber
```

To build the site locally with every published shot:

```sh
gh release download demo-media --repo hay-kot/ktrlr --dir site/docs/assets/shots --pattern 'shot-*' --pattern 'clip-*' --clobber
```

## 6. Clean up

```sh
scripts/capture down
```

Also close the Playwright browser if you used it (`browser_close`). Nothing you started may keep running.
