---
title: Plugins
description: Install, update, configure and switch plugins on each machine, from Settings or the ktrl command line.
---

# Plugins

A plugin is a folder that bundles agent workspaces, workflows, mods, layouts, skills, MCP servers and commands, so one idea (a release process, a homelab, a project's agents) lives in one place. You install plugins from git or a folder, and switch each one on or off per machine.

![Settings > All plugins: an empty Needs you list, the installed plugins personal and the built-in ktrlr, each with a green dot for this computer, and Jobs by machine listing the Failing builds workflow switched on.](../assets/shots/shot-plugins-all.webp)

## What a plugin holds

A plugin can hold any of these, each in its own folder:

| Piece | What it adds |
| --- | --- |
| `workspaces/` | Agent workspaces you chat with, with their schedules |
| `workflows/` | Workflows that fill inboxes and start chats or sessions |
| `mods/` and `layouts/` | Panes, sidebar sections and pages in the window |
| `skills/` and `skills.yml` | Skills and skill packages for its workspaces and others |
| `mcps:` in `plugin.yaml` | MCP servers its workspaces can load |
| `bin:` in `plugin.yaml` | Commands its workflows and chats find on PATH |

Everything a plugin adds is named after it: the workspace `writer` of the plugin `acme-release-notes` is `acme-release-notes:writer`. To make one, see [Write a plugin](write-a-plugin.md).

## Collections and sources

Plugins come in collections. A collection is a folder with a `ktrlr-plugins.yaml` that lists its plugins. Each machine reads its own collections:

- **Yours**: your own collection, by default `plugins/personal` in the config folder, with the `personal` plugin. New workspaces and workflows go here, and `ktrl plugin new` adds plugins to it.
- **Collection**: a folder you added, such as a clone of a repo you work in or a folder you share with other people.
- **Installed**: a read-only copy of one plugin, fetched from a source. A source is a git repository, `github.com/<owner>/<repo>`, or a folder.
- **Built-in**: the `ktrlr` plugin, always on (see [The built-in ktrlr plugin](#the-built-in-ktrlr-plugin)).

## See your plugins

Open **Settings > All plugins**. It has four sections:

- **Needs you**: plugin problems, sources that wait for your trust, and plugins and jobs that arrived and stay off until you switch them on. Each row names its machine. **Open** goes to the fix. It says "Nothing needs you." when all is well.
- **Installed**: every plugin under **Yours**, **Collection**, **Installed** or **Built-in**, with a dot per machine: on, off (a ring) or a problem. Click a row to open the plugin's page.
- **Jobs by machine**: every workflow and schedule, with a switch per machine.
- **Sources**: your collections and install sources, and where each one is trusted.

Each plugin also has its own page under **Plugins** in the Settings list. It shows one machine at a time, with a picker of the machines that have it. The page has the plugin's problems, **On this machine** (its switch here, and where it is on elsewhere), **Inputs**, **Inboxes and Drive**, **Jobs**, **What it adds** and **Version and source**.

From a terminal:

```sh
ktrl plugin list
ktrl plugin pieces acme-release-notes
```

`ktrl plugin list` merges every machine. Each row has `origin` (`mine`, `collection`, `installed` or `built-in`), `enabled`, `state` (`ok`, `disabled` or `problem`) and `problems`. A problem has a `message` and a `settings` target that opens the plugin's page at the section that fixes it. `ktrl plugin pieces` lists what the plugin adds, as **What it adds** does.

## Install a plugin

1. In **Settings > All plugins**, click **Browse sources** under **Sources**.
2. Type a git URL, `github.com/<owner>/<repo>` or a folder, and click **Read**. Or pick a source the machine already knows.

   The page lists the plugins the source offers.

3. Click **Install** beside the plugin.
4. The first time you install from a source, the install waits under **Waiting for trust** with what the plugin adds: workspaces and their commands, workflows, schedules, MCP servers, mods, skills and commands. Read it, then click **Trust and install**. **Dismiss** drops it.

The install fetches only that plugin's folder and switches the plugin and its jobs on for that machine. To install on another machine, pick it in the machine picker on **Browse sources**.

From a terminal, name the plugin, its source and optionally a version:

```sh
ktrl plugin install acme-release-notes@github.com/acme/plugins:0.2.0
```

`:<version>` fetches the tag `<plugin>-v<version>`, and `#<ref>` a branch or commit. With neither, the plugin follows the source's default branch. `--machine box` installs on another machine, and `--as <id>` gives it another id when one of your plugins already has its name. An untrusted source answers `needs_trust` with what the plugin adds. To trust it and run the waiting install:

```sh
ktrl plugin source trust github.com/acme/plugins
```

Trust is per machine and per source. `ktrl plugin catalog <source>` lists what a source offers without installing anything.

## Update or roll back a plugin

Each machine checks its installed plugins' sources a minute after its daemon starts and every 6 hours. A newer version shows on the plugin's row in **Installed** as "0.2.0 available". To check now, click **Check for updates** in **Installed**.

To move a plugin to another version:

1. Open the plugin's page and go to **Version and source**.
2. Click **Version** and pick a version, older or newer.

   The plugin moves to it and stays pinned there.

**Update** fetches the newest version (the newest tag, or the default branch's newest commit for a plugin that follows it). An update or a version pick that would stop running chats asks first.

From a terminal:

```sh
ktrl plugin check_updates
ktrl plugin versions acme-release-notes
ktrl plugin update acme-release-notes --version 0.1.0
```

`ktrl plugin update` refuses while the plugin has live chats (`--stop` stops them first) and when someone edited the installed copy by hand (`--force` replaces the edited files). Switches, inputs, inbox bindings and the plugin's state stay, so ended chats still resume. `ktrl plugin pin <plugin> --on false` lets a pinned plugin follow its default branch again.

**Remove** on the plugin's page deletes the installed copy, its switches and its inputs, after it asks. Inboxes, their items, runs and Drive folders stay. `ktrl plugin remove <plugin> --purge` also deletes the plugin's state folder.

## Add a collection

Use a collection for plugins you edit, such as a plugin that lives in a repo you work in:

1. In **Settings > All plugins**, click **Add collection...** under **Sources**.
2. Pick the machine.
3. Type the folder that holds the `ktrlr-plugins.yaml`, or click **Choose...** on this computer.
4. Click **Add collection**.

From a terminal:

```sh
ktrl plugin collection add ~/code/acme-plugins --machine box
```

A collection is a working copy: that machine runs whatever its folder holds, and `git pull` there is how it gets changes. Plugins of a collection you add start on. A plugin that shows up later in a collection the machine already knew (after a pull or a sync) starts off and waits in **Needs you** until you switch it on.

## Turn a plugin on or off

Each machine has its own switch for each plugin. Use the switch under **On this machine** on the plugin's page, or from a terminal:

```sh
ktrl plugin disable acme-release-notes --machine box
ktrl plugin enable acme-release-notes --machine box
```

When a plugin is off on a machine, nothing new of it starts there: its workflows and schedules stop, its workspaces and mods do not load, and chats that already run finish.

Workflows and workspace schedules also have their own switch per machine, called a job, so a plugin that two machines share runs each job only where you want it. A job that arrives by a sync or a pull, or that someone wrote by hand, starts off. Switch jobs in **Jobs** on the plugin's page, in **Jobs by machine**, or with `ktrl plugin job set`:

```sh
ktrl plugin job list --plugin acme-release-notes
ktrl plugin job set workflow:acme-release-notes:merged --on true
```

## Set inputs

A plugin's inputs are the values each machine fills in for it, such as a repository or a cron schedule. On the plugin's page, **Inputs** lists each one with its value or default: **Edit** sets a value, a switch flips a yes or no input, and **Use default** drops this machine's value.

```sh
ktrl plugin input list --plugin acme-release-notes
ktrl plugin input set acme-release-notes repo acme/web --machine box
```

**Inboxes and Drive** shows what each of the plugin's inbox and Drive keys points at on the machine. Pick another inbox from the key's picker, or a new one. `ktrl plugin binding list` and `ktrl plugin binding set` do the same from a terminal.

ktrlr keeps no secrets. A plugin's MCP servers and commands read tokens from the environment you start ktrlr with: your shell profile, `op run` or sops. Its files name them as `${NAME}`, never as values.

## The built-in ktrlr plugin

Every machine has the `ktrlr` plugin, and it is always on. It gives each machine:

- The **Ktrlr** workspace, where a chat sets up ktrlr itself. Type `/setup` there for a guided first run, or ask it to change a setting, a layout or a key, or to draft a plugin (see [Set up with an agent](../start/setup-with-an-agent.md)).
- The skill packages `ktrlr:ktrlr` (every `ktrlr-*` skill) and `ktrlr:ktrlr-mcp-only` (only the map of the MCP tools), which any workspace can load.
- `schemas/`, the JSON Schemas of every plugin file.

The daemon writes the plugin into `built-in/ktrlr` in the data folder at each start, so an edit there does not last. To change the Ktrlr workspace, copy it into a plugin of yours:

```sh
ktrl plugin copy workspace ktrlr:ktrlr --to personal
```

## From an agent or the CLI

Agents get the same `ktrl plugin` commands, also as MCP tools. They may make plugins, install, update and remove them, trust sources and switch plugins and jobs; they say what they changed.

| Command | What it does |
| --- | --- |
| `ktrl plugin list [--machine box]` | Every machine's plugins with their state and problems. |
| `ktrl plugin show <plugin>` | One plugin with its index entry and `plugin.yaml`. |
| `ktrl plugin pieces <plugin>` | What it adds. |
| `ktrl plugin install <plugin>@<source>[:<version>]` | Install from git or a folder. |
| `ktrl plugin catalog <source>` | What a source offers. |
| `ktrl plugin source trust <source>` | Trust a source and run its waiting installs. |
| `ktrl plugin update <plugin> [--version X]` | Update, or move to another version. |
| `ktrl plugin check_updates` | Ask the sources for newer versions. |
| `ktrl plugin remove <plugin>` | Remove an installed plugin. |
| `ktrl plugin enable <plugin>` / `disable` | Switch it on one machine. |
| `ktrl plugin job set <job> --on true` | Switch a workflow or schedule on one machine. |
| `ktrl plugin input set <plugin> <key> <value>` | Set an input on one machine. |
| `ktrl plugin collection add <path>` | Add a collection. |
| `ktrl plugin new <name>` | Make a plugin in your own collection. |

Each takes `--machine box` for another machine. The full input of each op is in the [protocol reference](../docs/ktrl-protocol.md#plugins).

## Settings and files

| Setting or file | What it does |
| --- | --- |
| `plugins.json` in the config folder | Each machine's switches, job switches and input values. A hand edit applies live; a bad one keeps the last good copy and writes `plugins.error`. |
| `plugins.collections` in `daemon.json` | The machine's collections, in order. The first is your own. |
| `plugins.installed` in `daemon.json` | Where installed copies go. Default: `plugins` in the data folder. |
| `plugins/personal/ktrlr-plugins.yaml` in the config folder | Your own collection's index. |

## Related

- [Write a plugin](write-a-plugin.md)
- [Layouts and mods](../docs/mods.md)
- [Machines](machines.md)
- [Set up with an agent](../start/setup-with-an-agent.md)
