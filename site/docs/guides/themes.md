---
title: Themes
description: Pick a dark and a light theme, use a shipped Neovim theme such as Gruvbox or Catppuccin, change one colour, or write a theme file of your own.
---

# Themes

A theme sets the colours of the terminals, the panels and the code in Drive, diffs and conversations.

![Settings > Look with Gruvbox Dark picked: the Dark row has Hive, Graphite, Ink, Moss, Atom One Dark, Catppuccin Mocha, Dracula, Gruvbox Dark, Kanagawa, Nord, Rose Pine, Solarized Dark and Tokyo Night, and the Light row has their light themes.](../assets/shots/shot-themes-settings.webp)

## Pick a theme

ktrlr keeps one theme for dark mode and one for light mode.

1. Open **Settings > Look**.
2. Under **Dark**, click a theme.
3. Under **Light**, click a theme.
4. Optional: set **Appearance** to **Light** or **Dark** to keep one mode always. **System** follows the system.

In the command palette, **Theme: <name>** sets the theme for the current mode.

## Shipped themes

| Dark | Light |
| --- | --- |
| Hive, Graphite, Ink, Moss | Hive Light, Paper |
| T3 Dark | |
| Atom One Dark | |
| Gruvbox Dark | Gruvbox Light |
| Catppuccin Mocha | Catppuccin Latte |
| Tokyo Night | Tokyo Night Day |
| Dracula | |
| Nord | |
| Rose Pine | Rose Pine Dawn |
| Kanagawa | |
| Solarized Dark | Solarized Light |

![The same Rust code block in a Drive document in eight dark themes: Gruvbox Dark, Catppuccin Mocha, Tokyo Night, Dracula, Nord, Rose Pine, Kanagawa and Solarized Dark.](../assets/shots/shot-themes-code.webp)

The files from Atom One Dark down, and T3 Dark, are in `themes/` in your config home. Their code colours follow each theme's Neovim version, except in T3 Dark, where they come from T3 Code's neutral and terminal colours. ktrlr changes a colour only where it falls under a contrast floor: 4.5:1 for text, 3:1 for code colours, 2.5:1 for comments.

## Change one colour

To change a colour in every theme, set `colors` in `settings.json`:

```json
{ "colors": { "accent": "#ff8800", "syntax_comment": "#8a8f98" } }
```

The names are the theme tokens in the [App and mod guide](../docs/guide.md). A layout can set its own `colors` too.

## Write a theme

A theme is a JSON file, `themes/<name>.json` in your config home. `<name>` is the name Settings shows, with each word capitalized. Settings puts it under **Dark** or **Light** from its `background`.

Three colours are enough:

```json
{
  "background": "#282a36",
  "foreground": "#f8f8f2",
  "colors": { "accent": "#ff79c6" }
}
```

The terminal colours and the selection then come from Graphite, or from Paper on a light background. ktrlr moves the borrowed text and status colours until they read on your background. Colours you set stay as they are.

To set more, add the keys you want:

```json
{
  "background": "#282828",
  "foreground": "#ebdbb2",
  "selection": "#504945",
  "cursor": "#ebdbb2",
  "ansi": [
    "#504945", "#cc241d", "#98971a", "#d79921", "#458588", "#b16286", "#689d6a", "#a89984",
    "#928374", "#fb4934", "#b8bb26", "#fabd2f", "#83a598", "#d3869b", "#8ec07c", "#ebdbb2"
  ],
  "colors": {
    "accent": "#fabd2f",
    "chrome": "#1d2021",
    "syntax_keyword": "#fb4934",
    "syntax_string": "#b8bb26"
  }
}
```

| Key | What it sets |
| --- | --- |
| `background`, `foreground` | The terminal's page and text. |
| `selection`, `cursor` | Optional. Selected text and the cursor. Without them, `selection` comes from Graphite or Paper and `cursor` is the `foreground`. |
| `ansi` | Optional, all 16 or none. The terminal colours: black, red, green, yellow, blue, magenta, cyan, white, then the bright ones. |
| `colors` | Optional. Any theme token, as `#rrggbb` or `#rrggbbaa`. |

ktrlr derives the panel colours from the palette. `colors` sets the ones you want to choose yourself. These tokens change the most:

| Token | Where it shows |
| --- | --- |
| `foreground`, `muted`, `dim` | Panel text, quieter text, the quietest text. |
| `surface`, `chrome`, `canvas` | Pages, the sidebars and bars, behind cards. |
| `raised`, `popover`, `border`, `input` | Raised fills, menus and dialogs, dividers, small marks at rest. |
| `accent`, `accent_foreground` | Buttons, focus, selected rows, switches, ticks, and the text on them. |
| `primary`, `primary_foreground` | The filled button of a dialog or form, and its label. They follow `accent` and `accent_foreground`. A label that would be hard to read turns near-black or white, unless you set it. |
| `field_border` | The edge of a field or an outlined button without the keyboard. Quieter than `focus`. A theme that sets `ring`, its old name, gets that colour. |
| `pane_bar` | The bars around a terminal: a session's tabs, a pane's header and the status line. It follows `background`. Set it when your terminal is dark and your panels are light. |
| `focus` | The ring of the field or button that has the keyboard, and the bar on a selected row. It follows `accent`, a step stronger where the accent is too faint to see as a ring. |
| `code`, `code_foreground` | Code blocks in Markdown. |
| `working`, `blocked`, `done` | Agent status colours: it runs, it needs you, it finished. Buttons and focus never use them. Pick a `blocked` that stands apart from `accent` and `danger`. `done` follows `accent` unless you set it. |
| `warning` | Cautions. Changed files (`git_modified`) and checks that still run (`ci_pending`) follow it. |
| `syntax_keyword`, `syntax_storage`, `syntax_string`, `syntax_escape`, `syntax_comment`, `syntax_function`, `syntax_type`, `syntax_constant`, `syntax_number`, `syntax_operator`, `syntax_punctuation`, `syntax_tag`, `syntax_attribute`, `syntax_variable` | Code in Drive, diffs and conversations. |

Every shipped theme holds these contrast floors, and they are a good aim for your own:

| Tokens | Least contrast | On |
| --- | --- | --- |
| `foreground`, `muted`, `danger` | 4.5:1 | `surface` |
| `dim`, `accent`, `blocked`, `working`, `done`, `warning`, `info` | 3:1 | `surface`, `popover` and the sidebar |

`dim` is the quietest text on purpose, for hints and times that nobody needs in order to act. The one exception is the amber `accent` of Hive Light. ktrlr never changes a colour in a theme you wrote.

To start from a shipped theme, copy its file to a new name and edit the copy. ktrlr replaces a shipped file that you did not edit when a new version ships, and keeps a file that you edited.

The window applies a saved theme file at once. A file that does not parse does not show in Settings. If the theme in use breaks, `layout.error` in your config home says why.

## From an agent or the CLI

```sh
ktrlr do app.theme '{"name": "gruvbox-dark"}'
```

`app.theme` sets the theme for the mode that matches the theme: a dark theme for dark mode, a light theme for light mode.

## Settings and files

| Setting or file | What it does |
| --- | --- |
| `themes/<name>.json` | A theme. |
| `settings.json` `theme` | A theme name, or `{"light": "<name>", "dark": "<name>"}`. |
| `settings.json` `appearance` | `light` or `dark` always. Absent, the system's. |
| `settings.json` `colors` | Colour overrides for every theme. |

## Related

- [Layouts](layouts.md)
- [Settings](settings.md)
- [App and mod guide](../docs/guide.md)
