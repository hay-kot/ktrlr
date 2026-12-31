---
title: Chats and workspaces
description: Talk to an agent in an agent workspace, with no repo or checkout, and run its prompts on a schedule.
---

# Chats and workspaces

A chat is an agent that works in an agent workspace, a folder with its own command, MCP servers, skills, instructions and schedules. Use a chat for work with no checkout. Use a [coding session](sessions.md) for work on a repo.

![The Chats section on the Code page with the workspaces Homelab, Ktrlr and Release notes. The disk-check chat in Homelab is open, and its Claude agent reports how full the backup disk is. The stopped cert-renewal and ktrlr chats are dimmed.](../assets/shots/shot-chats-section.webp)

A workspace belongs to a [plugin](plugins.md). Its id names its machine and plugin: `local/workspace/personal:homelab`. Each machine runs the chats of its own workspaces. A chat has one agent. When the agent exits, the chat stops.

## Turn it on

Chats are on by default. To hide them, turn off **Chats** in **Settings > Features**. `ktrl` and agents can still use chats.

## Find your chats

On the **Code** page, open the **Chats** section at the bottom of the sidebar.

- Chats group under their workspace, and under their machine when more than one machine has workspaces.
- A workspace lists its running chats. Ended chats go under the **N ended** row at the end; click it to see them. The palette finds them too.
- Click a dimmed, stopped chat to read its conversation. Opening it does not start it, from the sidebar, the palette or a notification.
- To start it again, send a message from its conversation, or click **Start** on its row. It resumes its conversation if it can. Otherwise the row says **Started fresh**, with the reason in its tooltip.
- A clock on a row means a schedule started the chat.

The chat's menu has **Edit...** (name and tags), **Color**, **Notify me**, **Pin**, **Unpin**, **End**, **Start** and **Delete**. **End** keeps the chat and stops its agent.

## Start a chat

1. On the **Code** page, click **+** in the **Chats** header.
2. Optional: pick a **Machine**.
3. In **Workspace**, pick a workspace. Type to search by name or folder, as in the repository picker. A faded one has a broken manifest.
4. Optional: type a **Chat name**.
5. Optional: write a **Prompt**, the agent's first message.
6. Optional: turn on **Pin**.
7. Click **Start chat**, or press <kbd>Cmd</kbd>+<kbd>Enter</kbd> (<kbd>Ctrl</kbd>+<kbd>Enter</kbd> on Linux).

To start with no dialog, click **+** on a workspace's row. Or pick **New chat in &lt;workspace&gt;** in the command palette. The chat takes the workspace's name.

From a terminal. Replace `<workspace>` with an id from `ktrl workspace list`:

```sh
ktrl workspace list
ktrl session create disk-check --workspace <workspace> --prompt "How full is the backup disk?"
```

A chat takes no `--remote`, `--path`, `--branch` or `--terminal`. `--agent <name>` picks the chat's agent. Without it the chat runs the machine's default agent (see [Agents](agents.md)). `ktrl session stop`, `start` and `delete` work on a chat. Deleting a chat never touches the workspace folder.

A claude, codex or pi chat can show as a conversation (see [Conversation View](conversation-view.md)). A chat can hold several agents, and each one has **Switch agent...** (see [Agents](agents.md#switch-a-sessions-agent)).

## Edit a workspace

Click a workspace's name in the **Chats** section, or pick **Open settings** in its menu. The editor opens as a tab named after the workspace, such as **Homelab settings**, next to its chats. Its header shows where you are (**Chats › Homelab › Settings**), the workspace's plugin, and its folder with a copy button. The editor has these sections:

- **Chats**: the workspace's chats. Click one to open it, or click **New chat**.
- **Workspace**: **Name** and **Permissions**. **Permissions** says how much the agent may do without asking: **Agent's own setting**, **Ask**, **Auto** or **Full**. A workspace does not name an agent. The machine that runs a chat picks it.
- **Tools**: the **MCP servers** and **Skill packages** from the machine's library, grouped by plugin, with how many are on. Type in **Filter tools** to narrow both lists. **Not on this machine** marks a missing one.
- **Instructions**: the **Context** the agent reads in every chat.
- **Schedules**: see [Run a prompt on a schedule](#run-a-prompt-on-a-schedule).
- **Delete workspace**: deletes it after you confirm.
- **Problems**: why the manifest does not load.

An edit shows **Unsaved changes** in the header. Click **Save** there, or press Cmd+Enter. **Discard** puts back what is saved.

The workspace row's menu also has **Edit...** (name and tags), **Move to plugin...**, **Copy to plugin...** and **Delete workspace**.

- A move takes the chats, schedules, memories and Drive folder with it. It is refused while a chat could still resume.
- Delete asks first. It moves the folder to the Trash and deletes its chats.
- A workspace outside your collection is read-only. The daemon refuses edits to a workspace of an installed plugin and to the Ktrlr workspace.

## Create a workspace

1. In the **Chats** header, click the folder button and pick **New workspace**.
2. In **Plugin**, pick one of the machine's own plugins.
3. Type a **Folder name**, such as `homelab`. The key becomes `<plugin>:<folder name>`.
4. Type a **Name**, pick **Permissions**, and tick the MCP servers and skill packages.
5. Click **Create**.

To use a folder that has an `agent-workspace.yaml`, pick **Add existing folder** and give its path. ktrlr adds it as a plugin. Its workspace is `<plugin>:<plugin>`.

From a terminal, `--plugin` is required:

```sh
ktrl workspace library
ktrl workspace create homelab --plugin personal --name Homelab --permission ask --mcp ktrl --context "You look after the home lab."
```

`ktrl workspace library` lists the MCP servers, skill packages, permission levels and agents of a machine. `--machine box` uses another machine. `ktrl workspace update <workspace>` changes the name, permission level, MCP servers, skills or context. A list you give replaces the whole list. For the files in a workspace folder, see [Write a plugin](write-a-plugin.md).

## Use the Ktrlr workspace

Every machine has the **Ktrlr** workspace, `ktrlr:ktrlr`. Its agent has the `ktrl` tools and the guide to ktrlr's config. Ask it to change a setting, a layout or a key, or to draft a plugin. Type `/setup` for a guided first run (see [Set up with an agent](../start/setup-with-an-agent.md)).

The daemon rewrites it at each start. To change it, copy it into a plugin of yours:

```sh
ktrl plugin copy workspace ktrlr:ktrlr --to personal
```

Deleting it adds it to `built_in.removed` in the machine's `plugins.json`. It stays gone until you remove the entry.

## Run a prompt on a schedule

A schedule starts an unattended chat in its workspace on a cron. The chat ends itself when done.

1. Open the workspace editor.
2. Under **Schedules**, click **Add schedule**.
3. Type a **Name**.
4. Under **When**, pick **Hourly**, **Daily**, **Weekdays**, **Weekly** or **Monthly** and set the time. Or pick **Custom** and type a cron with five fields, such as `0 9 * * 1-5`. The next three times show under it, from the workspace's machine.
5. Type the **Prompt**.
6. Optional: under **If it was due while this computer was off or asleep**, pick **Run it once when back** or **Skip it**.
7. Click **Save**.

The list shows each schedule's name, when it runs in words (**Weekdays at 9:00**), the next time and the last run. Its switch turns it on or off in the manifest, and waits for **Save** like every other edit. Click a row to open it.

The schedule's **ID** comes from its name. To change it, open **Advanced** before the first save. It has lowercase letters, digits and hyphens, and cannot change after a save.

An open schedule has these controls:

- **Pause** and **Resume**. Times that pass during a pause are dropped. The pause belongs to that machine.
- The **Run on this computer** switch turns the schedule on or off on the workspace's machine. For another machine it reads **Run on box**, with that machine's name. A schedule fires only where its switch is on.
- **Run now** starts the chat at once, even when the schedule is paused or off.
- **Remove** drops it from the list. **Save** writes the change.

A schedule you save in the editor is on there. A schedule that arrives by a sync or a hand edit of `agent-workspace.yaml` starts off, and reads **New: off until you turn it on**. A schedule skips a due time while its previous chat is active, and while its manifest has `disabled: true`.

From a terminal. Replace `<workspace>` with the workspace's id:

```sh
ktrl schedule list
ktrl schedule pause --workspace <workspace> --schedule daily-review
ktrl schedule resume --workspace <workspace> --schedule daily-review
ktrl schedule run --workspace <workspace> --schedule daily-review
ktrl plugin job set schedule:personal:homelab#daily-review --on true
```

`ktrl schedule list` shows the next three times, the last fire, `on`, `new` and why it is `stopped`. `ktrl schedule preview --cron "0 9 * * 1-5"` checks a cron and lists its next three times on a machine (`--machine box`). Each fire is a run of kind `unattended.start` on the Runs page. Schedules live in `agent-workspace.yaml` under `schedules:`.

## Tag workspaces and schedules

A workspace's tags reach its chats and schedules. Pick **Edit...** in the workspace's menu, or run:

```sh
ktrl tag edit workspace <workspace> --add project/home
```

A schedule has its own tags: `ktrl tag edit schedule <workspace>#<schedule> --add <tag>`. The **Schedules** sidebar section lists schedules. Show it from the Sections menu (the layers button at the top of the sidebar). A faded schedule is off. If its switch on that machine is why, the tooltip says so.

## From an agent or the CLI

For the input of each op, see the [protocol reference](../docs/ktrl-protocol.md#agent-workspaces).

| Command | What it does |
| --- | --- |
| `ktrl workspace list` | Workspaces of every machine. |
| `ktrl workspace show <workspace>` | One workspace, with its context. |
| `ktrl workspace library` | MCP servers, skill packages, permission levels and agents. |
| `ktrl workspace create <dir> --plugin <plugin>` | Make a workspace. |
| `ktrl workspace update <workspace>` | Change name, permission level, MCP servers, skills or context. |
| `ktrl workspace delete <workspace> --confirmed` | Delete its chats, trash its folder. Without `--confirmed` it only says what it would do. |
| `ktrl session create <name> --workspace <workspace>` | Start a chat. |
| `ktrl session end` | End the calling chat from inside it. |
| `ktrl schedule list` | Schedules with next times and last fire. |
| `ktrl schedule pause` / `resume` / `run` | Pause, resume or fire a schedule. |
| `ktrl piece rename workspace <from> <to>` | Rename a workspace folder, with its chats, tags, memories and Drive project. |

## Settings and files

| Setting or file | What it does |
| --- | --- |
| **Settings > Features > Chats** (`features.json` `chats`) | Shows the **Chats** section and the editor. On by default. |
| `agent-workspace.yaml` | The manifest: `name`, `permission`, `agent`, `mcps`, `skills`, `context`, `schedules`. |
| `AGENTS.md` in the workspace folder | Your notes for the agent. ktrlr generates `AGENTS.gen.md`, `CLAUDE.md`, `.mcp.json` and the agents' config folders at each start, and links `AGENTS.gen.md` from `AGENTS.md`. |
| `plugins.json` | Switches for plugins, workflows and schedules, and `built_in.removed`. |

## Related

- [Plugins](plugins.md)
- [Write a plugin](write-a-plugin.md)
- [Sessions](sessions.md)
- [Conversation View](conversation-view.md)
- [Set up with an agent](../start/setup-with-an-agent.md)
