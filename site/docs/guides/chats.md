---
title: Chats and workspaces
description: Talk to an agent in an agent workspace, with no repo or checkout, and run its prompts on a schedule.
---

# Chats and workspaces

A chat is an agent that works in an agent workspace instead of a repo: a folder with its own command, MCP servers, skills, standing instructions and schedules. Use a chat for work that has no checkout, such as looking after a home lab, drafting release notes or setting up ktrlr itself, and use a [coding session](sessions.md) for work on a repo.

![The Chats section on the Code page with the workspaces Homelab, Ktrlr and Release notes. The disk-check chat in Homelab is open, and its Claude agent reports how full the backup disk is. The stopped cert-renewal and ktrlr chats are dimmed.](../assets/shots/shot-chats-section.webp)

## Chats and coding sessions

| | Coding session | Chat |
| --- | --- | --- |
| Works in | A checkout of a repo | The workspace's folder |
| Terminals | An agent and shells | One agent: when it exits, the chat stops |
| Set up by | The agent you pick in **New session** | The workspace's command, MCP servers, skills and context |
| Sidebar section | **Sessions**, by repo | **Chats**, by workspace |

Every workspace belongs to a [plugin](plugins.md), and a workspace's id names its machine and its plugin: `local/workspace/personal:homelab` is the workspace `homelab` of the plugin `personal` on this computer. Each machine runs the chats of its own workspaces.

## Turn it on

Chats are on by default. To hide them, open **Settings > Features** and turn off **Chats**. That removes the **Chats** section and the workspace editor from the window; `ktrl` and agents can still use workspaces and chats.

## Find your chats

On the **Code** page, the **Chats** section sits at the bottom of the sidebar and starts folded. Click its header to open it.

- Chats group under their workspace. With a linked machine that has workspaces, the workspaces group under their machine first.
- A workspace lists its running chats and the chats used in the last 7 days. Older stopped chats fold into an **N older** row at the end. Click it to open them in place.
- A stopped chat is dimmed. Click it to start it again: the agent resumes its conversation when it still has it, else it starts a new one and the row says **Started fresh**, with the reason in its tooltip.
- A chat that a schedule started has a clock on its row.
- A workspace with no chats has no row here. Start its first chat from the **Chats** header or the command palette.

Right-click a chat, or click its **...** button, for its menu: **Edit...** (name and tags), **Color**, **Notify me**, **Pin** or **Unpin**, **End** (stops the agent and keeps the chat), **Start** and **Delete**. A pinned chat also shows in the **Pinned** section at the top of the sidebar.

## Start a chat

To start a chat with a name or a first prompt:

1. On the **Code** page, click **+** in the **Chats** header.

    The **New chat** dialog opens. It is the **New session** dialog with **Chats** picked at the top.

2. Optional: with more than one machine linked, pick one in **Machine**.
3. In **Workspace**, pick a workspace on that machine. A workspace whose manifest is broken shows faded, with the reason.
4. Optional: type a **Chat name**. Left empty, the chat takes its name from the first line of the prompt, else from the workspace.
5. Optional: write a **Prompt**. It becomes the agent's first message.
6. Optional: turn on **Pin** to keep the chat in the **Pinned** section.
7. Click **Start chat**, or press <kbd>Cmd</kbd>+<kbd>Enter</kbd> (<kbd>Ctrl</kbd>+<kbd>Enter</kbd> on Linux).

To start one with no dialog, use one of these. The chat takes the workspace's name, with a number when that name is taken:

- Click **+** on a workspace's row in the **Chats** section.
- Open the command palette and pick **New chat in &lt;workspace&gt;**. A workspace on another machine reads **New chat in &lt;workspace&gt; on &lt;machine&gt;**.

From a terminal, `ktrl session create --workspace` starts a chat on the workspace's machine. Replace `<workspace>` with an id from `ktrl workspace list`:

```sh
ktrl workspace list
ktrl session create disk-check --workspace <workspace> --prompt "How full is the backup disk?"
```

A chat takes no `--remote`, `--path`, `--branch`, `--agent` or `--terminal`: the workspace decides those. `ktrl session stop`, `start` and `delete` work on a chat as on a session. Deleting a chat never touches the workspace folder.

## Use the Conversation View in a chat

A claude, codex or pi chat can show as a conversation instead of its terminal, as a session can (see [Conversation View](conversation-view.md)). A Codex chat keeps the thread Codex picks, and its terminal resumes that thread when you switch back. A chat cannot switch to another agent: change the workspace's command instead.

## Edit a workspace

The workspace editor opens as a tab. To open it, click a workspace's name in the **Chats** section, or pick **Open settings** in the workspace row's menu. It has these sections:

- **Workspace**: the **Name**, the **Agent** (one of the machine's command presets, such as Claude's Ask, Auto or Full, or **Custom**) and the **Command** it fills in.
- **Tools**: the **MCP servers** and **Skill packages** its agent gets, from that machine's library. A name the machine does not have stays checked, marked **Not on this machine**.
- **Instructions**: the **Context**, standing instructions the agent reads in every chat.
- **Schedules**: see [Run a prompt on a schedule](#run-a-prompt-on-a-schedule).
- **Problems**: why the manifest does not load as written, when it does not.

Click **Save**. The editor sends only the fields you changed, and shows the daemon's error in the form when it refuses one.

The workspace row's menu also has **Edit...** (name and tags), **Move to plugin...**, **Copy to plugin...** and **Delete workspace**. Moving a workspace takes its chats, schedules, memories and Drive folder with it, and is refused while a chat could still be resumed. Delete moves the folder to the Trash on its machine and deletes its chats, after you confirm.

A workspace listed from a folder outside your collection is read-only here: its fields fade with the reason. The daemon also refuses edits to a workspace of an installed plugin and to the built-in Ktrlr workspace.

## Create a workspace

1. In the **Chats** section header, click the folder button and pick **New workspace**.
2. In **Plugin**, pick one of the machine's own plugins. The form starts on the plugin you used last on that machine.
3. Type a **Folder name**, such as `homelab`. The workspace's key becomes `<plugin>:<folder name>`.
4. Type a **Name**, pick an **Agent** preset, and tick the MCP servers and skill packages it needs.
5. Click **Create**. The editor shows the new workspace.

To list a folder that already has an `agent-workspace.yaml`, pick **Add existing folder** instead and give its path. ktrlr adds it as a plugin, and its workspace is `<plugin>:<plugin>`.

From a terminal, `--plugin` is required. Copy `--command` from a preset whole, so chats can resume and schedules can pass their prompt:

```sh
ktrl workspace library
ktrl workspace create homelab --plugin personal --name Homelab --command "$(ktrl workspace library | jq -r '.presets[] | select(.id == "claude-ask") | .command')" --mcp ktrl --context "You look after the home lab."
```

`ktrl workspace library` lists the MCP servers, skill packages and command presets a machine offers. `--machine box` makes the workspace on another machine. `ktrl workspace update <workspace>` changes the name, command, MCP servers, skills or context; a list you give replaces the whole list.

For the files in a workspace folder, see [Write a plugin](write-a-plugin.md).

## Use the Ktrlr workspace

Every machine has the **Ktrlr** workspace, `ktrlr:ktrlr`, from the built-in `ktrlr` plugin. Its agent runs Claude Code in ask mode with the `ktrl` tools and the guide to ktrlr's config, so you can ask it to change a setting, a layout or a key, or to draft a plugin. Type `/setup` in it for a guided first run (see [Set up with an agent](../start/setup-with-an-agent.md)).

The daemon writes the Ktrlr workspace again at each start, so it cannot be edited in place. To change it, copy it into a plugin of yours:

```sh
ktrl plugin copy workspace ktrlr:ktrlr --to personal
```

Deleting it on a machine adds it to `built_in.removed` in that machine's `plugins.json`, and it stays gone until you take the entry out.

## Run a prompt on a schedule

A schedule starts a chat in its workspace on a cron, with a prompt. The chat runs unattended and ends itself when its work is done.

To add one:

1. Open the workspace editor.
2. Under **Schedules**, click **Add schedule**.
3. Fill in **ID** (lowercase letters, digits and hyphens, fixed once saved), an optional **Name**, **Cron** (five fields, such as `0 9 * * 1-5`) and **Prompt**.
4. Optional: set **On missed** to **Run** to fire once for the newest time the machine missed while it was off, or **Skip** to wait for the next one.
5. Click **Save**.

Each schedule row shows its cron, its next time, its last fire and a state when it does not fire, and these buttons:

- **Pause** and **Resume**. Times that pass while it is paused are dropped, not made up. The pause belongs to that machine.
- **Run here** and **Stop here** flip the schedule's switch on the workspace's machine. A schedule fires only on a machine where its switch is on.
- **Run now** starts the chat at once, even when the schedule is paused or off.

A schedule you save in the editor is on where you saved it. One that arrives by a sync or a hand edit of `agent-workspace.yaml` starts off and reads **New: off on this machine** until you turn it on. Two machines that share a workspace folder each fire only the schedules switched on there.

A schedule also skips a due time while the chat of its previous fire is still active, and while its manifest has `disabled: true`.

From a terminal, replace `<workspace>` with the workspace's id:

```sh
ktrl schedule list
ktrl schedule pause --workspace <workspace> --schedule daily-review
ktrl schedule resume --workspace <workspace> --schedule daily-review
ktrl schedule run --workspace <workspace> --schedule daily-review
ktrl plugin job set schedule:personal:homelab#daily-review --on true
```

`ktrl schedule list` shows each schedule's next three times, its last fire with the chat it started, `on`, `new` and why it is `stopped`. Each fire is also a run of kind `unattended.start` on the Runs page. Schedules live in `agent-workspace.yaml` under `schedules:`; to set them from a terminal, edit that file.

## Tag workspaces and schedules

A workspace's tags reach its chats and schedules, so a Code tab filtered on `tag:project/home` shows them all. Pick **Edit...** in a workspace row's menu, or from a terminal:

```sh
ktrl tag edit workspace <workspace> --add project/home
```

A schedule takes tags of its own as `ktrl tag edit schedule <workspace>#<schedule> --add <tag>`. The **Schedules** sidebar section, which you show from the Sections menu (the layers button at the top of the sidebar), lists every schedule the tab's filter lets through, with **Edit...** and **Open workspace** in each row's menu.

## From an agent or the CLI

| Command | What it does |
| --- | --- |
| `ktrl workspace list` | Every machine's workspaces with their command, MCP servers, skills, schedules, problems and chat count. |
| `ktrl workspace show <workspace>` | One workspace, with its context and what it names that the machine lacks. |
| `ktrl workspace library` | The MCP servers, skill packages and command presets of a machine. |
| `ktrl workspace create <dir> --plugin <plugin>` | Make a workspace in one of the machine's own plugins. |
| `ktrl workspace update <workspace>` | Change its name, command, MCP servers, skills or context. |
| `ktrl workspace delete <workspace> --confirmed` | Delete its chats and move its folder to the Trash. Without `--confirmed` it says what it would do. |
| `ktrl session create <name> --workspace <workspace>` | Start a chat. |
| `ktrl session end` | End the calling chat from inside it, as a scheduled chat does when it is done. |
| `ktrl schedule list` | Every schedule with its next times and last fire. |
| `ktrl schedule pause` / `resume` / `run` | Pause, resume or fire a schedule now. |
| `ktrl piece rename workspace <from> <to>` | Rename a workspace's folder and move its chats, schedule state, tags, memories and Drive project with it. |

The full input of each op is in the [protocol reference](../docs/ktrl-protocol.md#agent-workspaces).

## Settings and files

| Setting or file | What it does |
| --- | --- |
| **Settings > Features > Chats** (`features.json` `chats`) | Shows the **Chats** section and the workspace editor. On by default. |
| `agent-workspace.yaml` | A workspace's manifest: `name`, `command`, `mcps`, `skills`, `context` and `schedules`. |
| `AGENTS.md` in the workspace folder | Your own notes for the agent. ktrlr generates `AGENTS.gen.md`, `CLAUDE.md`, `.mcp.json` and the agents' config folders beside it at each start, and links `AGENTS.gen.md` from `AGENTS.md`. |
| `plugins.json` | Each machine's switches for plugins, workflows and schedules, its command overrides and `built_in.removed`. |

## Related

- [Plugins](plugins.md)
- [Write a plugin](write-a-plugin.md)
- [Sessions](sessions.md)
- [Conversation View](conversation-view.md)
- [Set up with an agent](../start/setup-with-an-agent.md)
