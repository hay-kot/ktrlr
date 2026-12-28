# Where the shipped themes come from

Each theme takes its colours from the project's published palette. The terminal colours follow the project's own terminal ports, and the `syntax_*` colours follow its Neovim theme, so code in Drive, diffs and conversations looks as it does in Neovim.

| File | Source | Licence |
| --- | --- | --- |
| `atom-one-dark.json` | atom/one-dark-syntax; comment colour from Binaryify/OneDark-Pro | MIT, MIT |
| `gruvbox-dark.json`, `gruvbox-light.json` | Palette from morhetz/gruvbox, Neovim mapping from ellisonleao/gruvbox.nvim | morhetz/gruvbox has no LICENSE file, its README says MIT/X11; gruvbox.nvim is MIT |
| `catppuccin-mocha.json`, `catppuccin-latte.json` | catppuccin/nvim | MIT |
| `tokyo-night.json`, `tokyo-night-day.json` | folke/tokyonight.nvim, from enkia/tokyo-night-vscode-theme | Apache-2.0, MIT |
| `dracula.json` | dracula/dracula-theme | MIT |
| `nord.json` | nordtheme/nord | MIT |
| `rose-pine.json`, `rose-pine-dawn.json` | rose-pine/neovim | MIT |
| `kanagawa.json` | rebelot/kanagawa.nvim (wave) | MIT |
| `solarized-dark.json`, `solarized-light.json` | altercation/solarized | MIT |
| `t3-dark.json` | pingdotgg/t3code at 2b1a47fb: `T3_CODE_DARK_THEME_COLORS` in `packages/shared/src/themePalettes.ts`, the dark ANSI colours from `apps/mobile/src/features/terminal/terminalTheme.ts` | MIT (T3 Tools Inc.) |

Each licence above was read from the upstream repository's LICENSE file. Their texts are in `licenses/themes-*.txt` and in `THIRD-PARTY-NOTICES` (`licenses/inventory.json`).

## Changes from the originals

`every_shipped_theme_reads_on_its_own_surfaces` (`src/settings.rs`) holds every shipped theme to a contrast floor: 4.5:1 for text, 3:1 for muted text and syntax colours, 2.5:1 for comments, on the page, a code block and a diff's raised fill. Where an original colour falls short, it moves toward black (light themes) or white (dark themes) by the least amount that passes, and keeps its hue:

- `every_theme_holds_the_contrast_floors` holds the panel colours of all 22 themes, Windows 98 too: 4.5:1 for `muted` and `danger` on the page, 3:1 for `dim` and for the status and accent marks on the page, a menu and a sidebar section. These moved to the nearest lightness that passes, with their hue: atom-one-dark (`dim`); catppuccin-latte (`muted`, `dim`, `blocked`, `warning`, `working`); gruvbox-dark (`danger`); kanagawa (`danger`); nord (`danger`); rose-pine-dawn (`muted`, `danger`, `dim`, `warning`, `working`, `accent`, `info`); solarized-dark (`danger`, `dim`, `warning`); solarized-light (`muted`, `danger`, `dim`, `blocked`, `working`); tokyo-night-day (`muted`, `danger`, `accent`, `done`, `info`); win98 (`danger`, `dim`, `warning`, `working`).
- Tokyo Night Day's accent goes a little further than its floor, so that white on a filled button reads at 4.5:1.
- Gruvbox light: yellow types and attributes `#b57614` to `#ac7013`.
- Catppuccin Latte: green, pink, yellow, peach and sky darken a step for syntax.
- Tokyo Night night: comments `#565f89` to `#606990`. Day: comments, functions and tags darken a step; code blocks sit a step lighter than the page.
- Nord: comments use `#747f96`, between nord3 and nord4 (nord3 `#4c566a` reads at under 2:1).
- Rosé Pine: pine `#31748f` to `#357791`. Dawn: gold, rose, foam and muted darken for syntax.
- Solarized dark: comments use base00, red and magenta lighten a step. Light: terminal text is base01, and yellow, green, cyan and base1 darken for syntax.
- Needs you (`blocked`) stands apart from the accent and from `danger`: Atom One Dark takes its own orange `#d19a66`, Gruvbox dark its orange `#fe8019` with the darker yellow `#d79921` for `warning`, and Rosé Pine Dawn its gold `#ea9d34` darkened to `#a8620f`.
- Gruvbox: functions are aqua, not green, so they read apart from strings.
- Light themes and Gruvbox dark, Nord and Solarized dark set `group_tile` and `group_tile_foreground`, so the letter on a sidebar group tile reads at 3:1.
- Rose Pine Dawn's sidebars use overlay, a step darker than its menus, so a sidebar section's header band reads lighter than its well.
- Terminal black (`ansi[0]`) is a visible step off the background, as in Atom One Dark, where a theme's own black matched its background.
- T3 Dark: `dim`, `idle`, `unknown` and the ANSI bright black derive or pick a step from T3's neutrals, because T3 Code has no token for them. `info` is T3's `updateForeground`. `syntax_*` takes T3's own ANSI palette (keyword and storage magenta, string green, function blue, escape and attribute cyan, numbers and constants amber, tags red, comments `#818181`), since T3 Code ships no code colours for the dark theme. ANSI colours 1 to 6 repeat in the bright slots 9 to 14, as in T3's mobile dark terminal. Bright black is `muted`, and bright white is `foreground`.
- T3 Dark: terminal black (`ansi[0]`) is lifted from T3's `#141415` to `#45454a`. `#141415` is 1.1:1 on the background, so text in terminal black (a `ls` or `git` colour, a prompt segment) vanished. `#45454a` sits in the range of tokyo-night (`#414868`) and catppuccin-mocha (`#45475a`), so a program that paints black as a background, such as a status bar or a menu, stays a dark slab. White text (`#f5f5f5`) reads at 8.7:1 on it, and bright black (`#818181`) stays lighter for dim text.
- T3 Dark: `accent` is lifted from T3's `#346bf1` to `#507ff3` (a mix with white at 13.6%). Ktrlr draws the accent as text (a finished agent, the "What changed" link), and `#346bf1` reads at 4.06:1 on `raised`. `#507ff3` reads at 4.5:1 or more on every surface, `input` included. `accent_foreground` is `#0a0a0a`: white on the lifted accent reads at 3.7:1, and `#0a0a0a` reads at 5.3:1. `focus` and `ring` take the same blue.
