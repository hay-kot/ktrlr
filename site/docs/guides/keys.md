---
title: Keys and the palette
description: Find any command in the command palette, see the default keys on macOS and Linux, and rebind them in keys.json.
---

# Keys and the palette

Every action is a command. The command palette finds it by name, with its key beside it.

![The command palette: scopes All, Go to, Actions and Keys across the top, a search field, the tabs of the session login-limit, then the Tab commands with their keys.](../assets/shots/shot-keys-palette.webp)

## Use the command palette

Press <kbd>Cmd</kbd>+<kbd>Shift</kbd>+<kbd>P</kbd> (<kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>P</kbd> on Linux) and type. Letters match in order, so `spr` finds **Split right**. <kbd>Tab</kbd> or <kbd>Shift</kbd>+<kbd>Tab</kbd> switches scope. Or type a scope's prefix first:

| Scope | Prefix | Lists |
| --- | --- | --- |
| **All** | | Everything. |
| **Go to** | `@` | Sessions, chats, tabs, and new work. <kbd>Ctrl</kbd>+<kbd>D</kbd> closes the highlighted tab. |
| **Actions** | `>` | Commands. A command that needs a name asks for one. |
| **Mods** | `+` | Entries that mods add. |
| **Keys** | `?` | Every command that has a key. |

<kbd>Cmd</kbd>+<kbd>P</kbd> (<kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>K</kbd> on Linux) opens **Go to**. <kbd>Cmd</kbd>+<kbd>/</kbd> (<kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>/</kbd> on Linux) opens the **Keyboard Shortcuts** dialog.

## The default keys

The **Keys** scope lists all keys for your version.

| Action | macOS | Linux |
| --- | --- | --- |
| Command palette | <kbd>Cmd</kbd>+<kbd>Shift</kbd>+<kbd>P</kbd> | <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>P</kbd> |
| Go to | <kbd>Cmd</kbd>+<kbd>P</kbd> | <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>K</kbd> |
| Settings | <kbd>Cmd</kbd>+<kbd>,</kbd> | <kbd>Ctrl</kbd>+<kbd>,</kbd> |
| New session | <kbd>Cmd</kbd>+<kbd>N</kbd> | <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>N</kbd> |
| New tab | <kbd>Cmd</kbd>+<kbd>T</kbd> | <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>T</kbd> |
| Reopen closed tab | <kbd>Cmd</kbd>+<kbd>Shift</kbd>+<kbd>T</kbd> | none |
| Next or previous tab | <kbd>Ctrl</kbd>+<kbd>Tab</kbd>, <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>Tab</kbd> | the same |
| Next or previous session | <kbd>Cmd</kbd>+<kbd>Alt</kbd>+<kbd>]</kbd> or <kbd>[</kbd> | <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>PageDown</kbd> or <kbd>PageUp</kbd> |
| Next or previous agent | <kbd>Cmd</kbd>+<kbd>]</kbd> or <kbd>[</kbd> | <kbd>Alt</kbd>+<kbd>Down</kbd> or <kbd>Up</kbd> |
| Back and forward | <kbd>Cmd</kbd>+<kbd>Ctrl</kbd>+<kbd>[</kbd> or <kbd>]</kbd> | <kbd>Ctrl</kbd>+<kbd>Alt</kbd>+<kbd>[</kbd> or <kbd>]</kbd> |
| Next page | <kbd>Cmd</kbd>+<kbd>Shift</kbd>+<kbd>L</kbd> | <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>L</kbd> |
| Show or hide the sidebar | <kbd>Cmd</kbd>+<kbd>B</kbd> | <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>B</kbd> |
| Focus the sessions tree | <kbd>Cmd</kbd>+<kbd>Shift</kbd>+<kbd>E</kbd> | <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>S</kbd> |
| Inbox | <kbd>Cmd</kbd>+<kbd>Shift</kbd>+<kbd>I</kbd> | <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>I</kbd> |
| Zoom in, out, reset | <kbd>Cmd</kbd>+<kbd>=</kbd>, <kbd>Cmd</kbd>+<kbd>-</kbd>, <kbd>Cmd</kbd>+<kbd>0</kbd> | <kbd>Ctrl</kbd>+<kbd>=</kbd>, <kbd>Ctrl</kbd>+<kbd>-</kbd>, <kbd>Ctrl</kbd>+<kbd>0</kbd> |
| Rename tab, rename session | <kbd>F2</kbd>, <kbd>Shift</kbd>+<kbd>F2</kbd> | the same |

Keys for panes, copy, paste and search are in [Terminals and panes](terminals.md#split-move-and-close-panes).

## Change a key

`keys.json` is in `~/.config/ktrlr/`. It starts from `defaults/keys.json` on Linux and `keys.macos.json` on macOS, both in the [ktrlr repo](https://github.com/hay-kot/ktrlr/tree/main/defaults). Each section maps a key to an action:

```json
{
  "global": { "ctrl-shift-t": "tab.new", "ctrl-shift-o": "pane.split:right", "alt-1": "space.select:1" },
  "terminal": { "ctrl-shift-c": "terminal.copy", "ctrl-left": "send:\u001bb", "ctrl-1": "terminal" },
  "layout:terminals": { "ctrl-shift-pagedown": "space.next" },
  "view:diff": { "j": "diff.next_file" }
}
```

| Section | Applies |
| --- | --- |
| `global` | Anywhere in the window. |
| `terminal` | While a terminal has the keyboard. |
| `layout:<name>` | While that layout shows. |
| `view:<kind>` | While a view of that kind has the keyboard. |
| `mod:<name>` | While that mod has the keyboard. |

The more specific section wins: `terminal`, then `layout:<name>`, then `global`.

An action is one of:

- A command, such as `tab.new`. `name:value` sets its first argument: `pane.split:right`, `tab.select:2`.
- `send:<text>`: types the text into the terminal.
- `terminal`: gives the key to the program.
- `<mod>.<command>`: goes to that mod.

For named arguments, write an object:

```json
"ctrl-shift-r": { "command": "layout.resize", "args": { "id": "sidebar", "px": 240 } }
```

!!! warning
    Plain <kbd>Ctrl</kbd>+letter keys go to the program unless you bind them. Shells and editors use many of them. If you bind one, no terminal gets it.

After you edit `keys.json`, updates never replace it: add new default keys by hand. If it does not parse, ktrlr keeps the last good keys and writes `keys.error`.

## From an agent or the CLI

```sh
ktrlr commands
ktrlr do app.palette '{"scope": "keys"}'
```

See [Commands](../docs/commands.md) and the [keys section of the App and mod guide](../docs/guide.md#keys-keysjson).

## Settings and files

| Setting or file | What it does |
| --- | --- |
| `keys.json` | Your keys. |
| `keys.error` | Why the last edit was refused. |
| **Settings > Keyboard** | macOS: Option as Alt (`option_as_alt`). |
| `settings.json` `launchers` | Popup terminals, each a command `launcher.<id>`. |

## Related

- [Terminals and panes](terminals.md)
- [Settings](settings.md)
- [Layouts and themes](layouts.md)
- [Commands](../docs/commands.md)
