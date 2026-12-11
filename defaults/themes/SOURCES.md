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

Each licence above was read from the upstream repository's LICENSE file. Their texts are in `licenses/themes-*.txt` and in `THIRD-PARTY-NOTICES` (`licenses/inventory.json`).

## Changes from the originals

`every_shipped_theme_reads_on_its_own_surfaces` (`src/settings.rs`) holds every shipped theme to a contrast floor: 4.5:1 for text, 3:1 for muted text and syntax colours, 2.5:1 for comments, on the page, a code block and a diff's raised fill. Where an original colour falls short, it moves toward black (light themes) or white (dark themes) by the least amount that passes, and keeps its hue:

- Gruvbox light: yellow types and attributes `#b57614` to `#ac7013`.
- Catppuccin Latte: green, pink, yellow, peach and sky darken a step for syntax.
- Tokyo Night night: comments `#565f89` to `#606990`. Day: comments, functions and tags darken a step; code blocks sit a step lighter than the page.
- Nord: comments use `#747f96`, between nord3 and nord4 (nord3 `#4c566a` reads at under 2:1).
- Rosé Pine: pine `#31748f` to `#357791`. Dawn: gold, rose, foam and muted darken for syntax.
- Solarized dark: comments use base00, red and magenta lighten a step. Light: terminal text is base01, and yellow, green, cyan and base1 darken for syntax.
- Gruvbox: functions are aqua, not green, so they read apart from strings.
- Light themes and Gruvbox dark, Nord and Solarized dark set `group_tile` and `group_tile_foreground`, so the letter on a sidebar group tile reads at 3:1.
- Rose Pine Dawn's sidebars use overlay, a step darker than its menus, so a sidebar section's header band reads lighter than its well.
- Terminal black (`ansi[0]`) is a visible step off the background, as in Atom One Dark, where a theme's own black matched its background.
