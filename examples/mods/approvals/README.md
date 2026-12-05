# Approvals

The orchestrator's pending approvals in ktrlr's page bar. A pill in the status slot shows how many wait, polls every 20 s and toasts each new request once. A click on it (or "Show orchestrator approvals" in the palette) opens the list: approve, deny, pick an answer (keys 1-9), write your own, or reply with a note. Cmd+Enter submits the row the keys are on and moves to the next; Cmd+Shift+Enter denies.

orc owns every approval. The mod only runs `orc approval ls` and `orc approval decide` and keeps a small cache so it paints at once.

## Install

Link or copy this folder to `~/.config/ktrlr/mods/approvals`:

```sh
ln -s "$PWD/examples/mods/approvals" ~/.config/ktrlr/mods/approvals
```

The pill shows on the pages with a page bar: Code, Chats, Inbox, Runs and Tasks.

orc must be on your shell's PATH, or named in `config.json` beside `mod.json`:

```json
{ "orc": "/path/to/orchestrator/bin/orc" }
```

Icons are from Lucide (ISC license).
