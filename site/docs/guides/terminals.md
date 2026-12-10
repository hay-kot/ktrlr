---
title: Terminals and panes
description: Work with tabs, panes and splits, plain and session terminals, peek at helper agents, reopen closed tabs, and open links from terminal text.
---

# Terminals and panes

Every terminal in ktrlr runs in herdr-core, on the machine it belongs to, and the window shows it in a tab. Split a tab into panes to put terminals, views and agents side by side, and close the window without stopping any of them.

![One tab split into three panes of plain terminals in acme/api: git log on the left, the top of src/limits.rs on the right, and a line count of the source files below it.](../assets/shots/shot-terminals-split.webp)

## Tabs, panes and terminals

- A **tab** holds one piece of work. A session has its own tabs, shown in the tab bar above the panes.
- A **pane** is one part of a tab's splits: a terminal, or a view such as Diff, Tasks or a Drive document.
- A **terminal** runs a shell, an agent or any other program. Its address is `t7` on this computer and `box/t7` on the machine `box`. `ktrlr ls` and `hc ls` show the addresses.

A terminal keeps running when you close the window, quit ktrlr or the app updates. Closing its pane or tab ends it. After a reboot or a core crash, a kept terminal comes back as a shell in its last folder, at the same address, and its original command does not run again.

## Session terminals and plain terminals

A session's terminals belong to its checkout: its agent, its shells and any terminal you add to it. They list under the session in the **Sessions** section, start in the session's folder and stop with the session.

A plain terminal belongs to no session. It lists in the **Terminals** section of the Code page. To start one, click **+** in the Terminals header, or press <kbd>Cmd</kbd>+<kbd>T</kbd> (<kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>T</kbd> on Linux) while no session shows. With more than one machine, **New terminal on box** in the command palette starts one on that machine.

To add a terminal, an agent or a view to a session, hover its row and click **+**, or click **+** at the end of its tab bar.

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

In a session, a pane header's split icons open a list (a terminal, the installed agents, then the views) and put your choice beside that pane. Drag a tab down onto the edge of a pane to join it as a split, and drag a pane by its grip onto the tab bar to make it a tab of its own. Drag a pane's border to resize it.

To rename a tab, double-click it or press <kbd>F2</kbd>. Double-click a terminal's row in the sidebar to rename it there.

## Tab and pane menus

Right-click a tab for:

- **Rename** and **Pin** (a tab with one terminal pins that terminal).
- **New tab** and **Duplicate tab**. A duplicate copies the tab's splits and views, and starts new terminals in it: a session's agent starts as a second agent.
- **Close**, **Close other tabs** and **Close tabs to the right**.
- **Reopen closed tab**.

Right-click a pane for **Edit...** (the terminal's name and tags), **Split right**, **Split down**, **Split right with** a view, **Zoom**, **Pin** and **Close pane**. When a program takes the mouse, **Send right-clicks to pane** gives it right-clicks too; <kbd>Shift</kbd>+right-click still opens ktrlr's menu.

## Reopen a closed tab

Press <kbd>Cmd</kbd>+<kbd>Shift</kbd>+<kbd>T</kbd> on macOS, or pick **Reopen closed tab** in the right-click menu of a tab, a page tab, a sidebar section or a session row. Each press goes one step further back, through the last 20 closes, and they survive a restart.

A reopened tab comes back with its splits and views. Its terminals ended when it closed, so new ones start in their places: a session's agent and shells again, and a plain terminal as a shell in its folder. An agent continues its conversation when no running agent holds it. Reopen also brings back a closed pane of a split, a page tab, or a session or chat that you stopped.

On Linux, <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>T</kbd> is New tab, so Reopen has no key; bind `tab.reopen` in `keys.json` if you want one (see [Keys and the palette](keys.md)).

## Peek at a helper agent

An agent can start helpers with `hc run`. A helper belongs to its parent's tab without a pane of its own, and the sidebar lists it under its parent. Click it to **peek**: it opens over your tab, live. Click **keep** at its top to give it a tab of its own, or close the peek to leave it running in the background. A kept helper's pane menu has **Send back to** its parent.

To peek at any live terminal, <kbd>Cmd</kbd>-click its address in terminal text (<kbd>Ctrl</kbd>-click on Linux). A bare address such as `t7` means a terminal on the same machine as the terminal showing it; write `box/t7` for one on another machine.

## Select, copy and search

- Drag to select. ktrlr copies a selection when you release the mouse; set `copy_on_select` to `false` in `settings.json` to stop that. In a program that takes the mouse, hold <kbd>Shift</kbd> while you drag.
- <kbd>Cmd</kbd>+<kbd>C</kbd> and <kbd>Cmd</kbd>+<kbd>V</kbd> copy and paste on macOS; <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>C</kbd> and <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>V</kbd> on Linux. <kbd>Ctrl</kbd>+<kbd>V</kbd> pastes an image from the clipboard, also into a terminal on another machine.
- On macOS, <kbd>Cmd</kbd>+<kbd>A</kbd> selects the whole screen and scrollback (in vim and other full-screen programs, only that screen). Linux keeps <kbd>Ctrl</kbd>+<kbd>A</kbd> for the shell; bind `terminal.select_all` in `keys.json` to get it.
- <kbd>Cmd</kbd>+<kbd>F</kbd> (<kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>F</kbd> on Linux) searches the screen and scrollback. <kbd>Enter</kbd> and <kbd>Shift</kbd>+<kbd>Enter</kbd> move through the matches, and <kbd>Esc</kbd> closes the find bar.

## Open links in terminal text

<kbd>Cmd</kbd>-click (<kbd>Ctrl</kbd>-click on Linux) a link in a terminal:

- A web address opens in your browser. A `localhost` link in a terminal on another machine opens that machine's port through a forward (see [Machines](machines.md#forward-a-port)).
- A file path opens with your system's opener.
- A `ktrlr://file/<machine>/<path>` link opens the file in a Drive reader tab (see [Drive](drive.md#file-links)).
- A terminal address peeks at that terminal.

A mod can handle some links itself, such as opening images in a viewer: see [Terminal link handlers](../docs/guide.md#terminal-link-handlers).

## From an agent or the CLI

The window's commands run from a terminal with `ktrlr do`, and `hc` drives the terminals themselves:

```sh
ktrlr ls
ktrlr do pane.split '{"direction": "right"}'
ktrlr do tab.reopen
hc ls
```

`ktrlr commands` lists every command with its arguments. The [Commands](../docs/commands.md) reference has the same list.

## Settings and files

| Setting or file | What it does |
| --- | --- |
| `keys.json` | Every key above. See [Keys and the palette](keys.md). |
| `settings.json` `copy_on_select` | Copy a selection when you release the mouse (default `true`). |
| `settings.json` `pane_scrollbars` | The scroll thumb at a terminal's right edge (default `true`). |
| **Settings > Look** | Terminal font, weight, line height, cell width and scroll speed. |
| **Settings > Look > Code options > Session status bar** | The bar under a session's panes. |

## Related

- [Sessions](sessions.md)
- [Organize your work](organize.md)
- [Keys and the palette](keys.md)
- [Remote access](remote-access.md)
