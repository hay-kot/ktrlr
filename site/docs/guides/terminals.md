---
title: Terminals and panes
description: Work with tabs, panes, plain and session terminals, helper agents, closed tabs and links in terminal text.
---

# Terminals and panes

Every terminal runs in herdr-core on its own machine. Split a tab into panes to put terminals, views and agents side by side.

![One tab split into three panes of plain terminals in acme/api: git log on the left, the top of src/limits.rs on the right, and a line count of the source files below it.](../assets/shots/shot-terminals-split.webp)

## Tabs, panes and terminals

- A **tab** holds one piece of work.
- A **pane** is one part of a tab's splits: a terminal, or a view such as Diff, Tasks or a Drive document.
- A **terminal** runs a shell, an agent or another program. Its address is `t7` on this computer and `box/t7` on the machine `box`. `ktrlr ls` and `hc ls` list them.

A terminal keeps running when you close the window, quit ktrlr or the app updates. Closing its pane or tab ends it. After a reboot or a core crash, a kept terminal comes back as a shell in its last folder, at the same address.

## Session terminals and plain terminals

A session's terminals (its agent, its shells and any you add) start in the session's folder and stop with the session.

A plain terminal belongs to no session. It lists in the **Terminals** section of the Code page. To start one, click **+** in the Terminals header. You can also press <kbd>Cmd</kbd>+<kbd>T</kbd> (<kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>T</kbd> on Linux) while no session shows. **New terminal on box** in the command palette starts one on that machine.

To add a terminal, agent or view to a session, hover its row and click **+**. The **+** at the end of its tab bar does the same.

## Split, move and close panes

| Action | macOS | Linux |
| --- | --- | --- |
| New tab | <kbd>Cmd</kbd>+<kbd>T</kbd> | <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>T</kbd> |
| Close tab | <kbd>Cmd</kbd>+<kbd>W</kbd> | <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>W</kbd> |
| Split right | <kbd>Cmd</kbd>+<kbd>D</kbd> | <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>O</kbd> |
| Split down | <kbd>Cmd</kbd>+<kbd>Shift</kbd>+<kbd>D</kbd> | <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>E</kbd> |
| Close pane | <kbd>Cmd</kbd>+<kbd>Shift</kbd>+<kbd>W</kbd> | <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>X</kbd> |
| Zoom pane | <kbd>Cmd</kbd>+<kbd>Shift</kbd>+<kbd>Enter</kbd> | <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>Z</kbd> |
| Focus the pane left, right, up or down | <kbd>Cmd</kbd>+<kbd>Alt</kbd>+arrow | <kbd>Alt</kbd>+arrow or <kbd>Alt</kbd>+<kbd>H</kbd>/<kbd>J</kbd>/<kbd>K</kbd>/<kbd>L</kbd> |
| Swap with the pane in that direction | <kbd>Cmd</kbd>+<kbd>Alt</kbd>+<kbd>Shift</kbd>+arrow | <kbd>Alt</kbd>+<kbd>Shift</kbd>+<kbd>H</kbd>/<kbd>J</kbd>/<kbd>K</kbd>/<kbd>L</kbd> |
| Tab 1 to 9 | <kbd>Cmd</kbd>+<kbd>1</kbd> to <kbd>9</kbd> | <kbd>Ctrl</kbd>+<kbd>1</kbd> to <kbd>9</kbd> |
| Move tab left or right | <kbd>Cmd</kbd>+<kbd>Alt</kbd>+<kbd>Shift</kbd>+<kbd>[</kbd> or <kbd>]</kbd> | <kbd>Alt</kbd>+<kbd>Shift</kbd>+<kbd>[</kbd> or <kbd>]</kbd> |

- Drag a tab onto the edge of a pane to join it as a split.
- Drag a pane by its grip onto the tab bar to make it a tab.
- Drag a pane's border to resize it.
- In a session, the split icons in a pane header open a list of a terminal, agents and views.
- To rename a tab, double-click it or press <kbd>F2</kbd>. Double-click a terminal's row in the sidebar to rename the terminal.

## Tab and pane menus

Right-click a tab for:

- **Rename** and **Pin** (a tab with one terminal pins that terminal).
- **New tab** and **Duplicate tab**. A duplicate starts new terminals, and a session's agent starts as a second agent.
- **Close**, **Close other tabs** and **Close tabs to the right**.
- **Reopen closed tab**.

Right-click a pane for **Edit...** (the terminal's name and tags), **Split right**, **Split down**, **Split right with** a view, **Zoom**, **Pin** and **Close pane**. When a program takes the mouse, **Send right-clicks to pane** gives it right-clicks too. <kbd>Shift</kbd>+right-click still opens ktrlr's menu.

## Reopen a closed tab

Press <kbd>Cmd</kbd>+<kbd>Shift</kbd>+<kbd>T</kbd> on macOS. You can also pick **Reopen closed tab** in the right-click menu of a tab, a page tab, a sidebar section or a session row. Each press goes one step further back, through the last 20 closes. They survive a restart.

A reopened tab keeps its splits and views. Its terminals ended, so new ones start in their places. An agent continues its conversation when no running agent holds it. Reopen also brings back a closed pane, a page tab, or a stopped session or chat.

On Linux, <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>T</kbd> is New tab, so Reopen has no key. To add one, bind `tab.reopen` in `keys.json` (see [Keys and the palette](keys.md)).

## Peek at a helper agent

An agent starts helpers with `hc run`. A helper has no pane. The sidebar lists it under its parent. Click it to **peek**: it opens live over your tab. Click **keep** to give it its own tab, or close the peek to leave it running. A kept helper's pane menu has **Send back to** its parent.

To peek at any live terminal, <kbd>Cmd</kbd>-click its address in terminal text (<kbd>Ctrl</kbd>-click on Linux). A bare address such as `t7` is a terminal on the same machine. Write `box/t7` for another machine.

## Go to a session or agent { #go-to }

Clicking a toast, a bell row, a **Go to** row in the command palette, a session chip in Tasks or Inbox, or a row under **Agents** in the sidebar takes you to that session, chat or agent in the page tab that lists it.

ktrlr picks the page tab first:

1. The tab that shows it now or showed it last, if that tab's filter still lists it.
2. Else the open tab whose filter lists it with the narrowest filter. A tie goes to the tab on screen, then the one you saw last.
3. Else a new Code tab with no filter.

Then it shows the session's tab and pane, with the keyboard in it. A session with no open tab opens as a click on its sidebar row would. A notification about an agent that has since ended takes you to its session.

From a script or an agent, run `nav.go` with exactly one target:

```sh
ktrlr do nav.go '{"session": "box/s-1a2b"}'
ktrlr do nav.go '{"terminal": "box/t7"}'
```

To stay in the page tab on screen, use `space.select`, `tab.select` or `pane.focus` instead.

## Select, copy and search

- Drag to select. ktrlr copies the selection when you release the mouse. To stop that, set `copy_on_select` to `false` in `settings.json`. In a program that takes the mouse, hold <kbd>Shift</kbd> while you drag.
- <kbd>Cmd</kbd>+<kbd>C</kbd> and <kbd>Cmd</kbd>+<kbd>V</kbd> copy and paste on macOS. On Linux, use <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>C</kbd> and <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>V</kbd>. <kbd>Ctrl</kbd>+<kbd>V</kbd> pastes an image from the clipboard, also into a terminal on another machine.
- A paste of several lines or control keys into a program that did not ask for bracketed paste (a shell, but not an agent's prompt) asks first and shows what it would send, because the shell runs each line as it arrives. A paste that holds the paste-end sequence always asks. One line never asks; it lands without its line break, so it waits for <kbd>Enter</kbd>. To paste without the question, set `paste_protection` to `false` in `settings.json`.
- On macOS, <kbd>Cmd</kbd>+<kbd>A</kbd> selects the whole screen and scrollback (in vim and other full-screen programs, only that screen). Linux keeps <kbd>Ctrl</kbd>+<kbd>A</kbd> for the shell. To select all, bind `terminal.select_all` in `keys.json`.
- <kbd>Cmd</kbd>+<kbd>F</kbd> (<kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>F</kbd> on Linux) searches the screen and scrollback. <kbd>Enter</kbd> and <kbd>Shift</kbd>+<kbd>Enter</kbd> move between matches. <kbd>Esc</kbd> closes the find bar.

## Open links in terminal text

<kbd>Cmd</kbd>-click (<kbd>Ctrl</kbd>-click on Linux) a link in a terminal:

- A web address opens in your browser. A `localhost` link in a terminal on another machine opens that machine's port through a forward (see [Machines](machines.md#forward-a-port)).
- A file path opens with your system's opener.
- A `ktrlr://file/<machine>/<path>` link opens the file in a Drive reader tab (see [Drive](drive.md#file-links)).
- A terminal address peeks at that terminal.

A mod can handle some links itself: see [Terminal link handlers](../docs/guide.md#terminal-link-handlers).

## From an agent or the CLI

`ktrlr do` runs the window's commands from a terminal. `hc` drives the terminals themselves:

```sh
ktrlr ls
ktrlr do pane.split '{"direction": "right"}'
ktrlr do tab.reopen
hc ls
```

`ktrlr commands` lists every command with its arguments, as does [Commands](../docs/commands.md).

## Settings and files

| Setting or file | What it does |
| --- | --- |
| `keys.json` | Every key above. See [Keys and the palette](keys.md). |
| `settings.json` `copy_on_select` | Copy a selection when you release the mouse (default `true`). |
| `settings.json` `paste_protection` | Ask before a paste that would run lines in a shell (default `true`). |
| `settings.json` `pane_scrollbars` | The scroll thumb at a terminal's right edge (default `true`). |
| **Settings > Look** | Terminal font, weight, line height, cell width and scroll speed. |
| **Settings > Look > Code options > Session status bar** | The bar under a session's panes. |

## Related

- [Sessions](sessions.md)
- [Organize your work](organize.md)
- [Keys and the palette](keys.md)
- [Remote access](remote-access.md)
