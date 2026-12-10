---
title: Write a plugin
description: Make a plugin in your own collection, add a workspace, a workflow, skills and commands to it, check it, and share it from git.
---

# Write a plugin

A plugin is a folder of YAML, Markdown and scripts that the daemon reads live: save a file and the change applies, with no restart. This page builds a small example, `acme-release-notes`, which collects merged pull requests in an inbox and gives you an agent that drafts release notes from them.

To install and manage plugins other people wrote, see [Plugins](plugins.md).

## Ask an agent to write it

The built-in **Ktrlr** workspace loads the `ktrlr-plugins` skill, which walks an agent through every step on this page. Open a chat there and say what the plugin should do, for example "make a plugin that collects merged PRs of acme/api in an inbox and has an agent that drafts release notes". The agent makes the plugin, writes its files, checks them and tells you which plugin it made. See [Set up with an agent](../start/setup-with-an-agent.md).

The rest of this page does the same by hand.

## Make the plugin

```sh
ktrl plugin new acme-release-notes --description "Drafts release notes from merged pull requests."
```

This makes the folder `acme-release-notes/` with an empty `workspaces/` in your own collection, adds it to the collection's `ktrlr-plugins.yaml` and switches it on for this machine. `--machine box` makes it on another machine. The answer has the folder's `path`; `ktrl plugin collection list` shows the collection's.

The id takes `a` to `z`, `0` to `9` and `-`. Choose it with care: workspace keys, workflow ids, job switches, inputs and inbox bindings are all keyed by it, and a new id starts over with none of them. To rename what people see, change `title` in the index entry instead.

## The folder

A finished plugin can hold these files. Every one is optional:

```text
acme-release-notes/
  plugin.yaml                   what each machine fills in, and what it needs
  workspaces/
    writer/
      agent-workspace.yaml      the agent: command, MCP servers, skills
      AGENTS.md                 what the agent reads
  workflows/
    merged.yaml                 a workflow: id acme-release-notes:merged
  skills/
    release-notes/SKILL.md
  skills.yml                    skill packages
  mods/
    notes-panel/                a mod: acme-release-notes:notes-panel
  layouts/
  bin/
    release-notes               a command on PATH for its chats and workflows
  scripts/
```

Its entry in the collection's `ktrlr-plugins.yaml` is the plugin's name card:

```yaml
plugins:
  - name: acme-release-notes        # the id
    title: Release notes            # optional: the name Settings shows
    folder: acme-release-notes      # or path: ~/code/release-notes for a folder elsewhere
    description: Drafts release notes from merged pull requests.
    version: 0.1.0                  # optional
```

## Declare what each machine fills in

`plugin.yaml` keeps machine details out of the plugin's files: no inbox ids, no paths and no tokens. Each machine fills them in on its own.

```yaml
schema: 1
requires: { ktrlr: ">=0.1.200" }
inputs:
  repo: { type: string, title: Repository, about: The repo whose pull requests go in the notes, default: acme/api }
  weekday: { type: string, options: [mon, fri], default: fri }
inboxes:
  - { key: merged, title: Merged PRs, folder: Releases }
drive:
  - { key: drafts, project: workspaces/acme-release-notes--writer, path: drafts }
bin: [bin/release-notes]
mcps:
  changelog:
    command: acme-changelog-mcp
    env: { ACME_TOKEN: "${ACME_TOKEN}" }
```

- `requires` sets the ktrlr versions the plugin runs on, and `plugins:` the other plugins it needs. Outside the range, the plugin does not load and installs are refused.
- `inputs` are values each machine sets, of type `string`, `number`, `bool` or `cron`, with an optional `title`, `about`, `options`, `min` and `max`. The plugin's commands and chats read them as `KTRLR_INPUT_<KEY>` (`KTRLR_INPUT_REPO`). A cron node of its workflows can take its schedule from one (`schedule: $inputs.when`).
- `inboxes` are inboxes the plugin delivers to. On each machine the key takes over the inbox with that title in that folder, or makes it. Workflows deliver to `$inbox.merged`, and commands read the id as `KTRLR_INBOX_MERGED`.
- `drive` keys are Drive folders, made under the Drive root. Commands read the path as `KTRLR_DRIVE_DRAFTS`.
- `bin` lists executable files of the plugin that go on PATH for its workflows and chats, and for the chats of any workspace that loads its skills.
- `mcps` defines MCP servers its workspaces can load by name. Other plugins' workspaces load them as `acme-release-notes:changelog`.

There is no secret input. ktrlr keeps no secrets: write a token as `${NAME}` and let it come from the environment you start ktrlr with, such as your shell profile, `op run` or sops.

The plugin's name, description and version go in the index entry, not here.

## Add a workspace

A workspace is a folder under `workspaces/` with an `agent-workspace.yaml` and the `AGENTS.md` its agent reads. `workspaces/writer/agent-workspace.yaml`:

```yaml
version: 6
name: Release notes
command: "claude --strict-mcp-config --mcp-config {{ .MCPConfig | shq }} {{ if .Resume }}--resume{{ else }}--session-id{{ end }} {{ .SessionID }} {{ if .Prompt }}-- {{ .Prompt | shq }}{{ end }}"
mcps: [ktrl, changelog]
skills: [release-notes]
context: You draft release notes for $KTRLR_INPUT_REPO from the Merged PRs inbox.
```

Copy `command` whole from a preset in `ktrl workspace library`: chats resume and schedules pass their prompt through its template. `mcps` and `skills` name the plugin's own pieces bare, and other plugins' as `<plugin>:<name>`, such as `ktrlr:ktrlr`. The workspace loads as `acme-release-notes:writer`, and its chats get the plugin's env plus `KTRLR_WORKSPACE_PATH`.

When the workspace opens, ktrlr writes the agent's files beside it (`AGENTS.gen.md`, `CLAUDE.md`, `.mcp.json`, `.claude/` and others) and a `docs/` folder. Keep those out of git.

A schedule in the file (`schedules:`) starts switched off on each machine until someone switches its job on.

## Add a workflow

A workflow is a file under `workflows/`; its id is `<plugin>:<file name>`. `workflows/merged.yaml` polls GitHub and delivers to the plugin's inbox:

```yaml
name: Merged PRs
description: Pull requests merged into acme/api, for the next release notes.
nodes:
  - id: merged
    type: github
    query: "repo:acme/api is:pr is:merged"
    interval: 10m
  - id: to-inbox
    type: deliver
    inbox: $inbox.merged
wires:
  - { from: merged, to: to-inbox }
```

A workflow file you write by hand starts switched off on every machine. Switch it on where it should run:

```sh
ktrl plugin job set workflow:acme-release-notes:merged --on true
```

`ktrl workflow put acme-release-notes:merged --text "$(cat merged.yaml)"` checks the text before it writes the file and switches the new job on here. An exec node starts in the plugin's folder: call scripts as `'"$KTRLR_PLUGIN_PATH/scripts/check.sh"'`, and keep their state in `$KTRLR_PLUGIN_STATE`, never in the plugin's folder.

## Add skills, mods and layouts

A skill is `skills/<name>/SKILL.md` with `name` and `description` in its front matter. `skills.yml` groups skills into packages:

```yaml
version: 1
packages:
  release:
    title: Release
    description: Skills for writing release notes.
    include: ["release-*"]
```

The plugin's own workspaces name a skill or a package bare (`release-notes`), and other workspaces as `acme-release-notes:release`.

Mods go in `mods/<name>/` and layouts in `layouts/<name>.json`. While the plugin is on, the app loads them as `acme-release-notes:<name>`. See [Layouts and mods](../docs/mods.md) for their format, and run `ktrlr check <plugin folder>/mods/<name>` after each change to a mod.

## Check it

Check after each change. `ktrl plugin list` gives the plugin's `state` and `problems`, and the rest of the plugin still loads when one piece is broken:

```sh
ktrl plugin list --machine local
```

A `bin` file without the executable bit, for example, shows up as:

```text
"state":"problem","problems":[{"kind":"plugin_yaml","message":"plugin.yaml: bin: bin/release-notes is not executable: chmod +x it","section":"source","settings":"app.settings:plugin:acme-release-notes#source@local"}]
```

Then check each piece:

```sh
ktrl plugin pieces acme-release-notes
ktrl workspace show local/workspace/acme-release-notes:writer
ktrl workflow list
ktrl plugin input list --plugin acme-release-notes
ktrl plugin binding list --plugin acme-release-notes
ktrl plugin job list --plugin acme-release-notes
```

`ktrl plugin pieces` lists everything the plugin adds, as its Settings page shows under **What it adds**. `ktrl workspace show` gives the workspace's `problems`, `missing_mcps` and `missing_packages`, and `ktrl workflow list` each workflow's `error`. The bindings show which inbox and Drive folder each key took on this machine.

To try the plugin, open a chat in its workspace, or open its page in **Settings** under **Plugins**.

## Use the JSON Schemas

Every plugin file has a JSON Schema with a description on each key, so an editor with the YAML language server (VS Code, Zed, Neovim) completes and checks it as you type. The daemon writes the schemas for its own version into `built-in/ktrlr/schemas/` in the data folder (`ktrl daemon paths` shows the data folder), and the repo keeps them in [`api/schemas/`](https://github.com/hay-kot/ktrlr/tree/main/api/schemas).

| File | Schema |
| --- | --- |
| `ktrlr-plugins.yaml` | `ktrlr-plugins.schema.json` |
| `plugin.yaml` | `plugin.schema.json` |
| `workspaces/<name>/agent-workspace.yaml` | `agent-workspace.schema.json` |
| `workflows/<name>.yaml` | `workflow.schema.json` |
| `skills.yml` | `skills.schema.json` |
| `mods/<name>/mod.json` | `mod.schema.json` |

Put the schema on the first line of each YAML file:

```yaml
# yaml-language-server: $schema=/Users/demo/.local/share/ktrlr/built-in/ktrlr/schemas/plugin.schema.json
```

In a `mod.json`, make `"$schema"` the first key. To check a file from a terminal, use any JSON Schema validator:

```sh
uvx check-jsonschema --schemafile ~/.local/share/ktrlr/built-in/ktrlr/schemas/plugin.schema.json plugin.yaml
```

A file that passes can still break a rule a schema cannot express, such as an id used twice. `ktrl plugin list` has the last word.

## Share it

To share a plugin, put its collection in a git repository with `ktrlr-plugins.yaml` at the top, and tag each release `<id>-v<version>`:

```sh
git tag acme-release-notes-v0.1.0
git push origin acme-release-notes-v0.1.0
```

One repository can hold many plugins, each with its own tags. Others install it with:

```sh
ktrl plugin install acme-release-notes@github.com/acme/plugins:0.1.0
```

For a plugin you keep editing, such as one that lives in a repo you work in, skip the release: clone the repo on each machine and add the clone as a collection (`ktrl plugin collection add ~/code/acme-plugins --machine box`). Keep the plugin in a subfolder of the repo (`folder: release-notes` in the repo's `ktrlr-plugins.yaml`), so the repo's own `mods/`, `skills/` or `workflows/` never load as part of it.

## Related

- [Plugins](plugins.md)
- [Layouts and mods](../docs/mods.md)
- [Set up with an agent](../start/setup-with-an-agent.md)
- [The ktrl daemon protocol](../docs/ktrl-protocol.md#plugins)
