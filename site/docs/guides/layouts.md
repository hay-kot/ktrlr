---
title: Layouts and themes
description: Pick pages, change the theme and fonts, and make a layout of your own from a copy of a shipped one.
---

# Layouts and themes

A layout is a JSON file that arranges the whole window and sets its look. Most of the time you do not touch layouts: you open pages, pick a theme and fonts in **Settings > Look**, and make your own layout only when you want a different window.

## Pages and layouts

A page is a top tab in the page bar, drawn from a layout: Code, Tasks, Runs, Drive, and any page a plugin or you add. You pick pages, not layouts:

- Click **+** at the end of the page bar to open a page. Its menu lists the pages in groups (Work, Docs, Activity, then any a mod adds) and your saved views under their page.
- Code and Tasks open as many tabs as you like, each with its own filter. Runs and Drive have at most one tab.
- Drag a page tab to move it. Double-click it to rename it. Close it with its × or a middle-click.
- <kbd>Cmd</kbd>+<kbd>Shift</kbd>+<kbd>L</kbd> (<kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>L</kbd> on Linux) goes to the next page tab.

A page whose feature is off has no tab and is not in the menu. Turn features on in **Settings > Features**.

ktrlr also ships two layouts that are not pages: **Terminals** (tabs in the title bar, its own dark look) and **Ktrlr 98** (a desktop in the style of an old operating system). `main` is the older window with the spaces sidebar. Open one with `layout.switch`:

```sh
ktrlr do layout.switch '{"name": "terminals"}'
```

## Change the theme and fonts

Open **Settings > Look**:

- **Appearance**: **System** follows your OS, or pick **Light** or **Dark**.
- **Dark** and **Light**: the theme for each appearance. ktrlr ships Hive, Graphite, Ink, Moss and Atom One Dark (dark) and Hive Light and Paper (light).
- **Size and fonts**: zoom, the terminal font and size, its weight, line height, cell width and scroll speed, and the interface font.
- **Markdown text size**: the text size of each view that renders Markdown.

On a page, the theme applies to every page. A layout that brings its own look, such as Terminals or Ktrlr 98, keeps it, and the theme you pick there stays with that layout.

The group at the top of **Look** holds the shown page's own options. On Code: **Session status bar**, **Session marks** (colour or letter) and **Helpers** (shown or folded). They apply to that page only.

To add a theme, put a file in `themes/` in your config home with `background`, `foreground`, `selection`, an `ansi` list of 16 colours and optional `colors` overrides, all `#rrggbb`. It shows in the pickers by itself. To change one colour of any theme, set `colors` in `settings.json`, such as `{"accent": "#ff8800"}`.

## Make your own layout

ktrlr's own layouts and mods are read-only: they are replaced on every start. To change a shipped layout's structure, duplicate it and edit the copy:

1. Open the command palette and run **Duplicate layout**, or run `ktrlr do layout.clone '{"name": "code", "as": "my-code"}'`.
2. ktrlr copies the layout with your clicks and options, saves it as `layouts/my-code.json` and switches to it.
3. Edit the copy. The window reloads it each time you save, and a broken edit keeps the last good version and writes `layout.error`.

A copy is yours and never updates. To get a shipped layout's new version later, duplicate it again.

## Add a page of your own

A layout of your own becomes a page when its root has a `page` object:

```json
{ "id": "root", "type": "row", "page": { "title": "Board", "icon": "board" } }
```

It then opens from the **+** menu, under Mods. Add `"single": true` to allow one tab at most. The icon is one of `code`, `chats`, `tasks`, `board`, `runs`, `drive`, `diff`, `inbox`, `flow` and `conversation`.

A plugin can ship layouts and pages too: its `layouts/<name>.json` loads as `<plugin>:<name>` while the plugin is on (see [Write a plugin](write-a-plugin.md)).

## Ask an agent

Layouts and mods are files, so an agent can make the change for you: "move the Chats section above Sessions", "make a page with only my chats", "make it warmer". The `ktrlr-layouts` and `ktrlr-mods` skills teach agents the format.

The full format, every node and option, and the mod API are in the [App and mod guide](../docs/guide.md#layouts-layoutsnamejson) and [Layouts and mods](../docs/mods.md).

!!! note
    If a layout edit leaves the window unusable, press <kbd>Ctrl</kbd>+<kbd>Alt</kbd>+<kbd>Shift</kbd>+<kbd>Esc</kbd>. It sets the shown layout and `keys.json` aside and goes back to the default layout.

## Settings and files

| Setting or file | What it does |
| --- | --- |
| `layouts/<name>.json` | Your layouts. Applies when you save. |
| `themes/<name>.json` | Your themes. |
| `settings.json` `theme`, `appearance`, `colors` | The theme, light or dark, and colour overrides. |
| `settings.json` `font`, `font_size`, `ui_font`, `zoom` | Fonts and zoom, where the layout sets none. |
| `settings.json` `layouts.<layout>.<option>` | The choices in the options group of **Look**. |

## Related

- [Settings](settings.md)
- [Keys and the palette](keys.md)
- [Plugins](plugins.md)
- [Layouts and mods](../docs/mods.md)
- [App and mod guide](../docs/guide.md)
