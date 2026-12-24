---
title: Plugins
description: Install, update, configure and switch plugins on each machine, from Settings or the ktrl command line.
---

# Plugins

A plugin is a folder of agent workspaces, workflows, mods, layouts, skills, MCP servers and commands. You install it from git or a folder, and switch it on or off per machine.

![Settings > Plugins: the installed plugins, each with a switch for this computer.](../assets/shots/shot-plugins-all.webp)

## What a plugin holds

| Piece | What it adds |
| --- | --- |
| `workspaces/` | Agent workspaces, with schedules |
| `workflows/` | Workflows |
| `mods/` and `layouts/` | Panes, sidebar sections, pages |
| `skills/` and `skills.yml` | Skills and skill packages |
| `mcps:` in `plugin.yaml` | MCP servers |
| `bin:` in `plugin.yaml` | Commands on PATH for its workflows and chats |

A plugin names what it adds: the workspace `writer` of `acme-release-notes` is `acme-release-notes:writer`. To make a plugin, see [Write a plugin](write-a-plugin.md). To use its workspaces, see [Chats and workspaces](chats.md).

## Collections and sources

A collection is a folder with a `ktrlr-plugins.yaml` that lists its plugins. Each machine reads its own collections:

- **Yours**: by default `plugins/personal` in the config folder, with the `personal` plugin. New workspaces and workflows go here. `ktrl plugin new` adds plugins to it.
- **Collection**: a folder you added.
- **Installed**: a read-only copy of one plugin from a source. A source is a git repository, `github.com/<owner>/<repo>`, or a folder. The source holds a collection, or it is one plugin: no `ktrlr-plugins.yaml`, but `plugin.yaml`, `workspaces/`, `workflows/`, `skills/`, `mods/` or `layouts/` at its top.
- **Built-in**: the `ktrlr` plugin, always on (see [The built-in ktrlr plugin](#the-built-in-ktrlr-plugin)).

## See your plugins

Open **Settings > Plugins**. With more than one machine, a picker in the header sets the machine the switches speak for. **Add plugin...** opens the Add plugin dialog.

- **Needs you**: problems, plugins that wait for your answer, and new plugins and jobs that stay off. Each item has one button: **Open** or **Show** goes to its plugin's page on that machine, and **Review...** opens the Add plugin dialog with the source's waiting plugins. The list is gone when nothing waits.
- **Installed**: every plugin, in bands by where it lives, each with a switch for the picked machine. **Folder** has one band per collection: edits apply at once, and you run `git pull` in the folder yourself. Each band names its folder, shows the path and has **Open folder** on this computer. **Git** holds installed copies: its head names the sources and has **Check for updates** or **Update all**. **Built-in** has no actions. A plugin that machine lacks stays in its band, faded. The gear opens its page, where the chip says Folder or Git.

The CLI and the files still say `mine`, `collection` and `installed`.

To rename a plugin of yours, click its title on its page. Type the new title and press Enter, or Esc to cancel. Clear the field to show the id again. Installed plugins and other collections keep their title. When you make a plugin from the New workflow dialog (**New plugin...**), you type a title and the id under the field is made from it.

A machine that does not answer shows in a line at the bottom of the page, with the error on hover.

From a terminal:

```sh
ktrl plugin list
ktrl plugin pieces acme-release-notes
```

Each row of `ktrl plugin list` has `origin`, `enabled`, `state` (`ok`, `disabled` or `problem`) and `problems`.

## Install a plugin

1. In **Settings > Plugins**, click **Add plugin...**.
2. With more than one machine, pick the machine.
3. Paste a git URL (https or ssh), `github.com/<owner>/<repo>` or a folder on that machine.
4. Optional: type a branch, tag or commit in **Ref**.
5. Click **Read**. If the source has no index or the ref does not exist, the error shows in the dialog and what you typed stays.
6. Switch on each plugin you want. Each one lists what it adds: workspaces and their agent, workflows, schedules, MCP servers, mods, skills and commands, and warns about what matters for trust: an agent that runs without asking, a job that starts on its own, a workflow that runs commands, a command put on PATH. **Details** shows each workspace's launch command.
7. Click **Install**. For a source the machine does not trust, the button reads **Trust and install**: one click trusts the source and installs the plugins you switched on.

For a folder, **Follow edits in this folder** adds it as a collection instead of installing copies (see [Add a collection](#add-a-collection)).

The install switches the plugin and its jobs on for that machine. Nothing from the source runs before you trust it. To install on another machine, pick it in the machine picker. Private repositories use your own git and ssh login on that machine.

From a terminal:

```sh
ktrl plugin install acme-release-notes@github.com/acme/plugins:0.2.0
ktrl plugin install git@github.com:acme/release-notes.git --ref main
```

- `:<version>` fetches the tag `<plugin>-v<version>`. `#<ref>` or `--ref` fetches a branch, tag or commit. With neither, the plugin follows the default branch.
- A git URL alone installs the repo when it is one plugin, or the one plugin its collection lists. For a collection of several plugins, the error names the specs to use.
- `--machine box` installs on another machine.
- `--as <id>` sets another id when one of your plugins has the name.

An untrusted source answers `needs_trust`. To trust it and run the waiting install:

```sh
ktrl plugin source trust github.com/acme/plugins
```

This installs the commit the request was read from. If the source has other files by now, nothing is trusted or installed, and the request shows what it would add now. Read it and trust the source again. A plugin that cannot be installed any more does not hold up the others: it is named as failed and waits until you dismiss it.

`ktrl plugin install <plugin>@<source> --trust` trusts the source and installs that one plugin. Other plugins that wait on the source keep waiting, in **Needs you** too. To drop a request and leave the trust as it is, use **Dismiss** in the dialog or run:

```sh
ktrl plugin source dismiss github.com/acme/plugins --plugin acme-release-notes
```

Trust is per machine and per source. The https and ssh URLs of a repository are one source. An `http://` or `git://` URL asks on its own. `ktrl plugin catalog <source> [--ref <ref>]` lists what a source offers and what each plugin adds. Update and remove use the URL and ref that the install recorded.

## Update or roll back a plugin

Each machine checks sources one minute after its daemon starts, then every 6 hours. A newer version shows on the plugin's row. To check now, click **Check for updates**.

To move a plugin to another version:

1. Open the plugin's page and go to **Version and source**.
2. Click **Version** and pick a version.

The plugin stays pinned there. **Update** fetches the newest version. An update that would stop running chats asks first.

```sh
ktrl plugin check_updates
ktrl plugin versions acme-release-notes
ktrl plugin update acme-release-notes --version 0.1.0
```

`ktrl plugin update` refuses in two cases:

- The plugin has live chats. `--stop` stops them first.
- Someone edited the installed copy. `--force` replaces the edited files.

When the machine no longer trusts the plugin's source, an update changes nothing until you trust it again. That happens after `ktrl plugin source untrust`, or to a plugin installed over `http://` or `git://` when you trusted only the https URL. The plugin shows **Source not trusted**, and its page has **Review update** in place of **Update**. It shows what the update adds. **Trust and update** trusts the source and updates to that copy. On the command line, `ktrl plugin update <plugin> --review` answers `needs_trust` with the same request, and `--trust --digest <digest>` trusts and updates.

`ktrl plugin pin <plugin> --on false` lets a pinned plugin follow its default branch again.

**Remove** on the plugin's page deletes the installed copy, its switches and its inputs. Inboxes, items, runs and Drive folders stay. `ktrl plugin remove <plugin> --purge` also deletes the plugin's state folder.

## Add a collection

1. In **Settings > Plugins**, click **Add plugin...**.
2. Pick the machine, then type the folder that holds `ktrlr-plugins.yaml`.
3. Click **Read**, then switch on **Follow edits in this folder**.
4. Click **Add folder**.

```sh
ktrl plugin collection add ~/code/acme-plugins --machine box
```

The machine runs what the folder holds. Run `git pull` there to get changes. Plugins of a new collection start on. A plugin that appears later starts off and waits in **Needs you**.

## Turn a plugin on or off

Use the switch in the header of the plugin's page, or a terminal. The page shows one machine at a time: pick it next to the switch when more than one machine has the plugin. A plugin that did not load has its switch faded, with "Not loaded: fix the problem first".

```sh
ktrl plugin disable acme-release-notes --machine box
ktrl plugin enable acme-release-notes --machine box
```

When a plugin is off, nothing new starts on that machine, and its jobs stop too. Running chats finish.

A workflow or workspace schedule is a job, with its own switch per machine. A job that arrives by a sync or a pull starts off. Switch jobs in **Jobs** on the plugin's page: one row per job, with the switch for the machine the page shows. Or use a command:

```sh
ktrl plugin job list --plugin acme-release-notes
ktrl plugin job set workflow:acme-release-notes:merged --on true
```

## Fix a problem

A plugin's page lists its problems at the top, each with a dot and the button that fixes it. **Open plugin.yaml** opens the file in your editor on that machine. **Set input** and **Pick inbox** scroll to the input or the inbox key. **Show** scrolls to the section the problem is about.

## Set inputs

An input is a value each machine sets for a plugin, such as a repository. On the plugin's page, **Inputs** has **Edit**, a switch for yes or no inputs, and **Use default**.

```sh
ktrl plugin input list --plugin acme-release-notes
ktrl plugin input set acme-release-notes repo acme/web --machine box
```

**Inboxes and Drive** shows what each key of the plugin points at. Pick another inbox from the key's picker. `ktrl plugin binding list` and `ktrl plugin binding set` do the same.

ktrlr keeps no secrets. Plugin files name tokens as `${NAME}`. They read the environment you start ktrlr with.

## The built-in ktrlr plugin

Every machine has the `ktrlr` plugin, always on. It holds:

- The **Ktrlr** workspace, where a chat sets up ktrlr. Type `/setup` for a guided first run (see [Set up with an agent](../start/setup-with-an-agent.md)).
- The skill packages `ktrlr:ktrlr` and `ktrlr:ktrlr-mcp-only`.
- `schemas/`, the JSON Schemas of every plugin file.

The daemon rewrites `built-in/ktrlr` in the data folder at each start. To change the Ktrlr workspace, copy it into a plugin of yours:

```sh
ktrl plugin copy workspace ktrlr:ktrlr --to personal
```

## From an agent or the CLI

Agents get the same commands as MCP tools. Each takes `--machine box` for another machine. For the input of each op, see the [protocol reference](../docs/ktrl-protocol.md#plugins).

| Command | What it does |
| --- | --- |
| `ktrl plugin list [--machine box]` | Plugins with state and problems. |
| `ktrl plugin show <plugin>` | Index entry and `plugin.yaml`. |
| `ktrl plugin pieces <plugin>` | What it adds. |
| `ktrl plugin install <plugin>@<source>[:<version>]` | Install. |
| `ktrl plugin install <git URL> [--ref <ref>]` | Install the plugin a repo holds. |
| `ktrl plugin catalog <source> [--ref <ref>]` | What a source offers, and what each plugin adds. |
| `ktrl plugin source trust <source>` | Trust a source. |
| `ktrl plugin update <plugin> [--version X]` | Update, or change version. |
| `ktrl plugin check_updates` | Check sources. |
| `ktrl plugin remove <plugin>` | Remove. |
| `ktrl plugin enable <plugin>` / `disable` | Switch on one machine. |
| `ktrl plugin job set <job> --on true` | Switch a job. |
| `ktrl plugin input set <plugin> <key> <value>` | Set an input. |
| `ktrl plugin collection add <path>` | Add a collection. |
| `ktrl plugin new <name>` | Make a plugin in your collection. |

## Settings and files

| Setting or file | What it does |
| --- | --- |
| `plugins.json` in the config folder | Switches, job switches and inputs. A bad edit keeps the last good copy and writes `plugins.error`. |
| `plugins.collections` in `daemon.json` | The collections, in order. The first is yours. |
| `plugins.installed` in `daemon.json` | Where installed copies go. Default: `plugins` in the data folder. |
| `plugins/personal/ktrlr-plugins.yaml` in the config folder | Your collection's index. |

## Related

- [Write a plugin](write-a-plugin.md)
- [Layouts and mods](../docs/mods.md)
- [Machines](machines.md)
- [Set up with an agent](../start/setup-with-an-agent.md)
