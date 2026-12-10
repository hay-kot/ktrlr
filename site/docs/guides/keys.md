---
title: Keys and the palette
description: Find any command in the command palette, see the default keys on macOS and Linux, and rebind them in keys.json.
---

# Keys and the palette

Every action in ktrlr is a command, and the command palette finds any of them by name, with its key beside it. To change a key, edit `keys.json` in your config home; the window picks up the change as you save.

![The command palette: scopes All, Go to, Actions and Keys across the top, a search field, the tabs of the session login-limit, then the Tab commands with their keys.](../assets/shots/shot-keys-palette.webp)

## Use the command palette

Press <kbd>Cmd</kbd>+<kbd>Shift</kbd>+<kbd>P</kbd> (<kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>P</kbd> on Linux) and type. Letters match in order, so `spr` finds **Split right**. <kbd>Enter</kbd> runs the highlighted row, the arrow keys move, and <kbd>Esc</kbd> closes. With nothing typed, your recent picks come first.

The scopes across the top narrow the list. Press <kbd>Tab</kbd> or <kbd>Shift</kbd>+<kbd>Tab</kbd> to switch, or type the scope's prefix first:

| Scope | Prefix | Lists |
| --- | --- | --- |
| **All** | | Everything below. |
| **Go to** | `@` | Sessions, chats and their tabs by name, plus new work: **New session...**, **New terminal**, a new view tab, a new terminal on another machine, a new chat in each workspace. <kbd>Ctrl</kbd>+<kbd>D</kbd> closes the highlighted tab. |
| **Actions** | `>` | Commands, such as **Split right**, **Duplicate layout** or **What's new**. A command that needs a name asks for it. |
| **Mods** | `+` | Entries that mods add. Shows only when a mod adds some. |
| **Keys** | `?` | Every command that has a key. |

<kbd>Cmd</kbd>+<kbd>P</kbd> (<kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>K</kbd> on Linux) opens the palette on **Go to**. <kbd>Cmd</kbd>+<kbd>/</kbd> (<kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>/</kbd> on Linux) opens **Keys**, a sheet of every bound key.

## The default keys

The keys you use most, per platform. The palette's **Keys** scope lists all of them for your version.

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

The keys for tabs, panes, copy, paste and search are in [Terminals and panes](terminals.md#split-move-and-close-panes). The Diff and Inbox views have their own single-letter keys while they have the keyboard.

On macOS the menu bar runs the same commands and shows the key `keys.json` binds to each.

## Change a key

`keys.json` sits in your config home (`~/.config/ktrlr/keys.json`). On Linux ktrlr starts from `defaults/keys.json`, on macOS from `keys.macos.json`, both in the [ktrlr repo](https://github.com/hay-kot/ktrlr/tree/main/defaults). The file has sections, and each maps a key to an action:

```json
{
  "global": { "ctrl-shift-t": "tab.new", "ctrl-shift-o": "pane.split:right", "alt-1": "space.select:1" },
  "terminal": { "ctrl-shift-c": "terminal.copy", "ctrl-left": "send:\u001bb", "ctrl-1": "terminal" },
  "layout:terminals": { "ctrl-shift-pagedown": "space.next" },
  "view:diff": { "j": "diff.next_file" }
}
```

Sections:

- `global`: anywhere in the window.
- `terminal`: while a terminal has the keyboard.
- `layout:<name>`: while that layout shows.
- `view:<kind>`: while a view of that kind has the keyboard, such as `view:diff`.
- `mod:<name>`: while that mod has the keyboard.

The more specific section wins: `terminal` over `layout:<name>` over `global`.

An action is one of:

- A command, such as `tab.new`. `name:value` fills the command's first argument: `pane.split:right`, `tab.select:2`, `tab.move:-1`.
- `send:<text>`, which types the text into the terminal.
- `terminal`, which hands the key to the program.
- `<mod>.<command>`, which goes to that mod.

For named or typed arguments, write an object instead of a string:

```json
"ctrl-shift-r": { "command": "layout.resize", "args": { "id": "sidebar", "px": 240 } }
```

A binding the command refuses shows an error toast when you press it, and the key does not reach the program.

!!! warning
    Plain <kbd>Ctrl</kbd>+letter keys go to the program unless you bind them, and shells and editors rely on many of them (<kbd>Ctrl</kbd>+<kbd>C</kbd>, <kbd>D</kbd>, <kbd>R</kbd>, <kbd>W</kbd>, <kbd>A</kbd>, <kbd>E</kbd> and more). Binding one takes it from every terminal.

### Your file and new defaults

While your `keys.json` matches a shipped default byte for byte, ktrlr upgrades it to the new defaults on each update. Once you edit it, even whitespace, the file is yours: ktrlr never replaces it, and you add new default keys by hand. A file that does not parse keeps the last good keys and writes why to `keys.error`.

## From an agent or the CLI

`ktrlr commands` prints every command with its arguments and what it does, and `ktrlr do` runs one:

```sh
ktrlr commands
ktrlr do app.palette '{"scope": "keys"}'
```

The [Commands](../docs/commands.md) reference has the same list, and the [keys section of the App and mod guide](../docs/guide.md#keys-keysjson) the full format.

## Settings and files

| Setting or file | What it does |
| --- | --- |
| `keys.json` | Your keys. Applies when you save. |
| `keys.error` | Why the last edit to `keys.json` was refused. |
| **Settings > Keyboard** | macOS only: whether Option acts as Alt in terminals (`option_as_alt` in `settings.json`). |
| `settings.json` `launchers` | Popup terminals for TUIs, each a command `launcher.<id>` you can bind. |

## Related

- [Terminals and panes](terminals.md)
- [Settings](settings.md)
- [Layouts and themes](layouts.md)
- [Commands](../docs/commands.md)
