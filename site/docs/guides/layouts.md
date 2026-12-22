---
title: Layouts and themes
description: Pick pages, change the theme and fonts, and make a layout of your own from a copy of a shipped one.
---

# Layouts and themes

A layout is a JSON file that arranges the window and sets its look. Most people only open pages and set the theme.

## Pages and layouts

A page is a top tab in the page bar, drawn from a layout: Code, Tasks, Runs, Drive, and pages that plugins add.

- Click **+** at the end of the page bar to open a page.
- Code and Tasks open as many tabs as you like. Runs and Drive have one.
- Drag a tab to move it. Double-click to rename it.
- To keep a tab at the left, right-click it and pick **Pin tab**. Pinned tabs stay together and do not close. Pick **Unpin tab** to close one.
- To slim a tab down, right-click it and pick **Show icon only**. Its name moves to the tooltip. To slim every tab of a saved view, see [Saved views](organize.md#saved-views).
- <kbd>Cmd</kbd>+<kbd>Shift</kbd>+<kbd>L</kbd> (<kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>L</kbd> on Linux) goes to the next page tab.

A page whose feature is off has no tab. Turn features on in **Settings > Features**.

Three layouts are not pages: **Terminals** (tabs in the title bar), **Ktrlr 98** and `main` (the older spaces sidebar). Open one with `layout.switch`:

```sh
ktrlr do layout.switch '{"name": "terminals"}'
```

## Change the theme and fonts

Open **Settings > Look**:

| Option | What it sets |
| --- | --- |
| **Appearance** | **System**, **Light** or **Dark**. |
| **Dark**, **Light** | The theme for each. See [Themes](themes.md). |
| **Size and fonts** | Zoom, terminal font, interface font, and the terminal's line height and cell width. |
| **Markdown text size** | Text size per Markdown view. |

The group at the top holds the shown page's options. On Code: **Session status bar**. The `main` layout offers **Pane gaps**, **Sidebar button**, **Session marks** and **Helpers**.

Terminals and Ktrlr 98 keep their own look.

To add a theme or change one colour, see [Themes](themes.md).

## Make your own layout

Shipped layouts are read-only: every start replaces them. Shipped mods run from the app, so `mods/` holds no copy of them. To change one, duplicate it.

1. Run **Duplicate layout** in the command palette, or `ktrlr do layout.clone '{"name": "code", "as": "my-code"}'`.
2. Edit the copy, `layouts/my-code.json`.

The window reloads the copy on save. A broken edit keeps the last good version and writes `layout.error`. A copy never updates. Duplicate again to get a new shipped version.

## Add a page of your own

A layout becomes a page when its root has a `page` object:

```json
{ "id": "root", "type": "row", "page": { "title": "Board", "icon": "board" } }
```

It opens from the **+** menu, under Mods. Add `"single": true` for one tab at most. The icon is one of `code`, `chats`, `tasks`, `board`, `runs`, `drive`, `diff`, `inbox`, `flow` and `conversation`.

A plugin's `layouts/<name>.json` loads as `<plugin>:<name>` while the plugin is on (see [Write a plugin](write-a-plugin.md)).

The `ktrlr-layouts` and `ktrlr-mods` skills teach agents the format. See the [App and mod guide](../docs/guide.md#layouts-layoutsnamejson) and [Layouts and mods](../docs/mods.md).

!!! note
    If a layout edit leaves the window unusable, press <kbd>Ctrl</kbd>+<kbd>Alt</kbd>+<kbd>Shift</kbd>+<kbd>Esc</kbd>. It sets the shown layout and `keys.json` aside and returns to the default layout.

## Settings and files

| Setting or file | What it does |
| --- | --- |
| `layouts/<name>.json` | Your layouts. |
| `themes/<name>.json` | Your themes. |
| `settings.json` `theme`, `appearance`, `colors` | Theme, light or dark, colour overrides. |
| `settings.json` `font`, `font_size`, `ui_font`, `zoom` | Fonts and zoom, where the layout sets none. |
| `settings.json` `layouts.<layout>.<option>` | The options group of **Look**. |

## Related

- [Themes](themes.md)
- [Settings](settings.md)
- [Keys and the palette](keys.md)
- [Plugins](plugins.md)
- [Layouts and mods](../docs/mods.md)
- [App and mod guide](../docs/guide.md)
