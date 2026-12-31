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

The names are in [Every colour](#every-colour). A layout can set its own `colors` too.

## See what a colour does

`theme.colors` lists the colours of the shown theme. Give it a name to see one:

```sh
ktrlr do theme.colors '{"name": "badge"}'
```

| Field | What it says |
| --- | --- |
| `value` | The colour now. |
| `source` | Who set it: `layout`, `settings.json` or `theme`. `derived` when nobody did. |
| `follows` | The colour, or the rule, it takes when nobody sets it. |
| `shows` | Where you see it. |

The command changes nothing.

When a theme file, `settings.json` or a layout names a colour that ktrlr does not have, **Settings > Look** says so under the themes, with the name you probably meant. It also names a colour that nothing shows. The other colours apply all the same. `theme.colors` without a name lists the same lines as `problems`.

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
| `accent_text` | Words in the accent, such as links and the keys in Help. It follows `accent`, a step stronger where the accent is too faint to read as a word. |
| `primary`, `primary_foreground` | The filled button of a dialog or form, and its label. They follow `accent` and `accent_foreground`. A label that would be hard to read turns near-black or white, unless you set it. |
| `field_border` | The edge of a field or an outlined button without the keyboard. Quieter than `focus`. A theme that sets `ring`, its old name, gets that colour. |
| `pane_bar` | The bars around a terminal: a session's tabs, a pane's header and the status line. It follows `background`. Set it when your terminal is dark and your panels are light. |
| `row_selected`, `row_cursor` | The selected row of the sidebar, a tree or a list, and the row the keyboard is at. Both are a tint of `focus`, so pick a `focus` you like, or set these with an alpha (`#rrggbbaa`) to keep a tree's lines visible. |
| `focus` | The ring of the field or button that has the keyboard. It follows `accent`, a step stronger where the accent is too faint to see as a ring. |
| `code`, `code_foreground` | Code blocks in Markdown. |
| `working`, `blocked`, `done` | Agent status colours: it runs, it needs you, it finished. Buttons and focus never use them. Pick a `blocked` that stands apart from `accent` and `danger`. `done` follows `accent` unless you set it. |
| `warning` | Cautions. Changed files (`git_modified`) and checks that still run (`ci_pending`) follow it. |
| `syntax_keyword`, `syntax_storage`, `syntax_string`, `syntax_escape`, `syntax_comment`, `syntax_function`, `syntax_type`, `syntax_constant`, `syntax_number`, `syntax_operator`, `syntax_punctuation`, `syntax_tag`, `syntax_attribute`, `syntax_variable` | Code in Drive, diffs and conversations. |

Every shipped theme holds these contrast floors, and they are a good aim for your own:

| Tokens | Least contrast | On |
| --- | --- | --- |
| `foreground`, `muted`, `danger`, `accent_text` | 4.5:1 | `surface` |
| `dim`, `accent`, `blocked`, `working`, `done`, `warning`, `info` | 3:1 | `surface`, `popover` and the sidebar |

`dim` is the quietest text on purpose, for hints and times that nobody needs in order to act. The one exception is the amber `accent` of Hive Light, which is never a word there: words take `accent_text`. ktrlr never changes a colour in a theme you wrote.

### Every colour

**Without it** is what a colour takes when you leave it out. In a theme without `ansi`, `danger`, `warning`, `info` and the status colours can be a step stronger than the colour named here, so that they read on your background.

<!-- Written from src/settings/tokens.rs: KTRLR_UPDATE_GUIDE=1 mise run cargo test -p ktrlr the_theme_guide -->

| Token | Where it shows | Without it |
| --- | --- | --- |
| `background` | The terminals' page, and cards | the theme's `background` |
| `terminal_foreground` | Text in a terminal | the theme's `foreground` |
| `selection` | Selected text | the theme's `selection`, else Graphite's or Paper's |
| `cursor` | The cursor of a terminal | the theme's `cursor`, else its `foreground` |
| `foreground` | Text in the panels | near-white on a dark `background`, near-black on a light one |
| `muted` | Quieter text | `background` moved toward the panels' text |
| `dim` | The quietest text: hints and times | `background` moved toward the panels' text, less than `muted` |
| `surface` | Pages and documents | the theme's `background` |
| `canvas` | Behind cards, and the inside of fields | a step from `background` |
| `chrome` | Sidebars and bars | a longer step from `background` than `canvas` |
| `popover` | Menus, dialogs and setting cards | `background`, a step lighter in a dark theme |
| `popover_hover` | A floating control under the pointer | `hover` laid on `popover` |
| `raised` | Raised fills: quiet buttons, chips, code | a small step from `background` |
| `hover` | A button or menu row under the pointer | a thin white or black |
| `selected` | The picked row of a menu or list | a thin white or black, stronger than `hover` |
| `row_step` | Rows under the pointer in the sidebar and in lists | a thin white or black |
| `row_selected` | The selected row of the sidebar, a tree or a list | a tint of `focus`, stronger in a light theme |
| `row_cursor` | The row the keyboard is at in a tree or list | a fainter tint of `focus` than `row_selected` |
| `row_step_solid` | Behind the buttons of a sidebar row under the pointer | `row_step` laid on `section_body` |
| `row_selected_solid` | Behind the buttons of a selected sidebar row | `row_selected` laid on `section_body` |
| `row_cursor_solid` | Behind the buttons of the sidebar row the keyboard is at | `row_cursor` laid on `section_body` |
| `border` | Dividers and the edges of cards | a thin white or black |
| `panel_border` | The rim of a dialog, a popup and Settings | `border` |
| `input` | Behind the find field, small marks at rest, and fields in plugins | a thin white or black, stronger than `border` |
| `field_border` | The edge of a field or an outlined button without the keyboard | `ring` if you set it, else the quietest gray with 3:1 |
| `ring` | The track of a switch that is off | a strong gray between `background` and the panels' text |
| `focus` | The ring of what has the keyboard | `accent`, stronger where that has less than 3.5:1 |
| `pane_focus` | The border of the focused pane | `accent` at 55% on `surface` |
| `pane_bar` | The bars around a terminal: tabs, a pane's header, the status line | `background` |
| `tab_selected` | The shown page tab or pane tab | `raised` |
| `tab_hover` | A tab under the pointer | `hover` |
| `section_header` | The band over a sidebar section | the lighter one of `chrome` and the page |
| `section_body` | A sidebar section under its band | the darker one of `chrome` and the page |
| `guide` | The lines that indent a tree | `dim` at half strength on `surface` |
| `scrim` | What dims the page under a dialog | a thin black |
| `shadow` | The shadow of a menu or popup | a thin black |
| `accent` | Switches, ticks, dots and what is picked | `ansi4`, the palette's blue |
| `accent_text` | Words in the accent: links, keys, accent chips | `accent`, stronger where that has less than 4.5:1 |
| `accent_foreground` | Text on `accent` | the theme's `background` |
| `drag` | What you drag, its grips, and where it drops | `accent` |
| `primary` | The one filled button of a row, a form or a dialog | `accent` |
| `primary_foreground` | The label on `primary` | `accent_foreground` where it reads on `primary`, else near-black or white |
| `secondary` | The other buttons in plugins | `raised` |
| `secondary_foreground` | The label on `secondary` | `foreground` |
| `solid` | Only in plugins that read it: ink on paper | the panels' text |
| `solid_foreground` | Only in plugins that read it: text on `solid` | white or a dark step from `background` |
| `label` | The heading of a section | `dim` |
| `chip` | A quiet label beside text, such as Recommended | `raised` |
| `chip_foreground` | Text on `chip` | `muted` |
| `badge` | A filled count: something waits for you | `blocked` |
| `badge_foreground` | The number on `badge` | near-black or white, whichever reads on `badge` |
| `working` | An agent that works | Graphite, Ink, Moss and Paper set it, and a theme without `ansi` starts from Graphite's or Paper's; else `ansi3` |
| `blocked` | An agent that needs you | Graphite, Ink, Moss and Paper set it, and a theme without `ansi` starts from Graphite's or Paper's; else `ansi1` |
| `done` | An agent that finished | `accent` |
| `idle` | An idle agent in the folded sidebar and over a terminal you peek at | `background` moved toward the panels' text |
| `unknown` | A session with no agent status in the folded sidebar | `background` moved toward the panels' text |
| `info` | A plain notice | `ansi4` |
| `warning` | Cautions | `ansi3` |
| `danger` | Errors, and what deletes | `ansi1` |
| `git_added` | Added lines | `working` |
| `git_removed` | Removed lines | `danger` |
| `git_modified` | A changed file | `warning` |
| `git_renamed` | A renamed file | `info` |
| `ci_pass` | Checks that passed | `working` |
| `ci_fail` | Checks that failed | `danger` |
| `ci_pending` | Checks that still run | `warning` |
| `diff_added_bg` | Behind an added line in a diff | `git_added` at 16% on `surface` |
| `diff_removed_bg` | Behind a removed line in a diff | `git_removed` at 16% on `surface` |
| `diff_hunk` | The line between two parts of a diff | `info` at 10% on `surface` |
| `search_match` | A search match | `accent` at 35% on `surface` |
| `search_match_current` | The search match you are at | `accent` at 60% on `surface` |
| `comment_mark` | Text with a comment in Drive | `info` at 30% on `surface` |
| `comment_mark_active` | The text of the open comment in Drive | `info` at 55% on `surface` |
| `prose` | The body text of a document | `foreground` at 86% on `surface` |
| `inline_code` | Behind code in a line of text | `foreground` at 12% on `surface` |
| `inline_code_foreground` | Code in a line of text | `foreground`, a third of the way to `accent` |
| `code` | Behind a code block | `raised` |
| `code_foreground` | Text in a code block | `foreground` |
| `syntax_keyword` | Code: keywords | `ansi5` |
| `syntax_storage` | Code: words such as let and pub | `syntax_keyword` |
| `syntax_string` | Code: strings | `ansi2` |
| `syntax_escape` | Code: escapes in a string | `ansi6` |
| `syntax_comment` | Code: comments | `dim` |
| `syntax_function` | Code: functions | `ansi4` |
| `syntax_type` | Code: types | `ansi3` |
| `syntax_constant` | Code: constants | `ansi6` |
| `syntax_number` | Code: numbers | `ansi1` |
| `syntax_operator` | Code: operators | `ansi6` |
| `syntax_punctuation` | Code: punctuation | `muted` |
| `syntax_tag` | Code: tags | `ansi1` |
| `syntax_attribute` | Code: attributes | `ansi3` |
| `syntax_variable` | Code: variables | `code_foreground` |
| `alert_note` | A Note block in Markdown | `info` |
| `alert_tip` | A Tip block in Markdown | `git_added` |
| `alert_important` | An Important block in Markdown | `ansi5` |
| `alert_warning` | A Warning block in Markdown | `warning` |
| `alert_caution` | A Caution block in Markdown | `danger` |
| `chart_grid` | The grid of a chart | `dim` at 22% on `surface` |
| `chart_crosshair` | The line under the pointer in a chart | `dim` at 70% on `surface` |
| `chart_selection` | The range you drag in a chart | `foreground` at 14% on `surface` |
| `chart_threshold` | A limit line in a chart | `foreground` at 55% on `surface` |
| `group_tile` | Nowhere now | a step from `section_body` |
| `group_tile_foreground` | Nowhere now | the panels' text |
| `ansi0` to `ansi15` | The 16 terminal colours, in the order of `ansi` | the theme's `ansi`, else Graphite's or Paper's |
| `swatch_red`, `swatch_orange`, `swatch_yellow`, `swatch_lime`, `swatch_green`, `swatch_teal`, `swatch_cyan`, `swatch_sky`, `swatch_blue`, `swatch_indigo`, `swatch_violet`, `swatch_magenta`, `swatch_pink`, `swatch_slate` | The marks you give a session, a repo or a workspace | one set for dark themes, one for light ones |
| `chart_1` to `chart_8` | The series of a chart, in order | one set for dark themes, one for light ones |

<!-- End of the written table -->

### Start from a shipped theme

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
| `ktrlr do theme.colors` | Each colour of the shown theme: its value, who set it and where it shows. |

## Related

- [Layouts](layouts.md)
- [Settings](settings.md)
- [App and mod guide](../docs/guide.md)
