---
title: Write a plugin
description: Make a plugin, add a workspace, a workflow, skills and commands, check it, and share it from git.
---

# Write a plugin

A plugin is a folder of YAML, Markdown and scripts. The daemon reads it live, so a saved change applies with no restart. This page builds `acme-release-notes`: it collects merged pull requests in an inbox and gives you an agent that drafts release notes. To install plugins that other people wrote, see [Plugins](plugins.md).

## Ask an agent to write it

The built-in **Ktrlr** workspace loads the `ktrlr-plugins` skill, which guides an agent through this page. Open a chat there and say what the plugin does. See [Set up with an agent](../start/setup-with-an-agent.md).

The rest of this page does the same by hand.

## Make the plugin

```sh
ktrl plugin new acme-release-notes --description "Drafts release notes from merged pull requests."
```

This makes the folder `acme-release-notes/` in your own collection, adds it to the collection's `ktrlr-plugins.yaml` and switches it on for this machine. `--machine box` makes it on another machine. The answer has the folder's `path`.

The id takes `a` to `z`, `0` to `9` and `-`. Choose it with care. Workspace keys, workflow ids, job switches, inputs and inbox bindings all use it, and a new id starts with none of them. To rename what people see, change `title` in the index entry.

## The folder

Every file is optional:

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

The plugin's entry in the collection's `ktrlr-plugins.yaml`:

```yaml
plugins:
  - name: acme-release-notes        # the id
    title: Release notes            # optional: the name Settings shows
    folder: acme-release-notes      # or path: ~/code/release-notes for a folder elsewhere
    description: Drafts release notes from merged pull requests.
    version: 0.1.0                  # optional
```

## Declare what each machine fills in

`plugin.yaml` keeps machine details (inbox ids, paths, tokens) out of the plugin's files. Each machine fills them in.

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

- `requires` sets the ktrlr versions the plugin runs on. `plugins:` lists the other plugins it needs. Outside the range, the plugin does not load and installs are refused.
- `inputs` are values each machine sets, of type `string`, `number`, `bool` or `cron`. They take an optional `title`, `about`, `options`, `min` and `max`. The plugin's commands and chats read them as `KTRLR_INPUT_<KEY>` (`KTRLR_INPUT_REPO`). A cron node can take its schedule from one (`schedule: $inputs.when`).
- `inboxes` are inboxes the plugin delivers to. On each machine the key takes over the inbox with that title in that folder, or makes it. Workflows deliver to `$inbox.merged`. Commands read the id as `KTRLR_INBOX_MERGED`.
- `drive` keys are Drive folders, made under the Drive root. Commands read the path as `KTRLR_DRIVE_DRAFTS`.
- `bin` lists executable files that go on PATH for the plugin's workflows and chats, and for the chats of any workspace that loads its skills.
- `mcps` defines MCP servers that its workspaces load by name. Other plugins' workspaces load them as `acme-release-notes:changelog`.

There is no secret input. ktrlr keeps no secrets. Write a token as `${NAME}`. It comes from the environment you start ktrlr with, such as your shell profile, `op run` or sops.

To read a token only when an agent connects, see [Read a remote server's secret from a command](#read-a-remote-servers-secret-from-a-command).

The name, description and version go in the index entry, not here.

### Read a remote server's secret from a command

A remote server can take its headers from a command, such as a password manager. Use `type: http`: pi does not take `sse` servers. The token is then in no file and not in the agent's environment. Set `headers_helper` in `mcps`, or in `mcp_servers` of one workspace:

```yaml
mcps:
  tracker:
    type: http
    url: https://tracker.example.com/mcp
    headers_helper: op read op://Private/tracker/mcp-headers
```

The command prints a JSON object of headers, such as `{"Authorization": "Bearer <token>"}`. When your store holds only the token, make the JSON in the command. Keep the `&&`, or a failed read sends an empty token:

```yaml
    headers_helper: t=$(op read op://Private/tracker/token) && printf '{"Authorization":"Bearer %s"}' "$t"
```

ktrlr writes the command into the agents' files, never its output. The agent runs it in a shell each time it connects, on the machine that runs the chat. In pi, `ktrl mcp-header` runs it for the agent.

| | Claude Code | Codex | pi |
| --- | --- | --- | --- |
| Headers it can print | Any | Any | `Authorization` only |
| Time limit | 10 seconds | 10 seconds | 9 seconds |
| Environment of the command | The agent's | `PATH`, `HOME` and a few more | The agent's |
| When the command fails | Connects without the headers, then tries OAuth | The server fails | The server fails |

- Put what the command needs in the command, such as `op read --account <account>`. Codex does not pass your variables on.
- To use a script, put it on `PATH` or write its full path. The agents choose the working folder.
- `headers` can hold other headers beside it. ktrlr refuses `Authorization` there. In Claude Code and Codex, a header from the command wins over the same one in `headers`.
- In Codex, sign out of an earlier OAuth sign-in for the server. It wins over the command.
- The agents hide the command's own error. Run the command in a terminal to see it.
- After you change the token, reconnect the server in pi with `/mcp`. Claude Code and Codex read it again when the server answers 401.
- On Windows, pi does not get a server that has `headers_helper`. The workspace shows the problem.

The same trust applies as for a server's `command`: a chat runs what the workspace file says, without a question.

## Add a workspace

A workspace is a folder under `workspaces/` with an `agent-workspace.yaml` and an `AGENTS.md` for its agent. `workspaces/writer/agent-workspace.yaml`:

```yaml
version: 7
name: Release notes
permission: ask
mcps: [ktrl, changelog]
skills: [release-notes]
context: You draft release notes for $KTRLR_INPUT_REPO from the Merged PRs inbox.
```

`permission` is `ask`, `auto` or `full`: how much the agent may do without asking. Leave it out to keep the agent's own setting. A workspace does not name its agent: the machine that runs a chat picks it. To give one agent extra arguments, add `agent: { extras: { claude: { args: ["--settings", "hooks.json"] } } }`. `agent: { requires: [claude] }` refuses chats with any other agent. A version 6 file with a `command` still loads, converted each time, and stays version 6 on disk until you edit the workspace in ktrlr, which saves it as version 7. `mcps` and `skills` name the plugin's own pieces bare, and other plugins' as `<plugin>:<name>`, such as `ktrlr:ktrlr`. The workspace loads as `acme-release-notes:writer`. Its chats get the plugin's env plus `KTRLR_WORKSPACE_PATH`.

When the workspace opens, ktrlr writes the agent's files beside it (`AGENTS.gen.md`, `CLAUDE.md`, `.mcp.json`, `.claude/` and others) and a `docs/` folder. Keep those out of git. A schedule (`schedules:`) is off on each machine until someone switches its job on.

## Add a workflow

A workflow is a file under `workflows/`. Its id is `<plugin>:<file name>`. `workflows/merged.yaml` polls GitHub and delivers to the plugin's inbox:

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

A workflow file that you write by hand is off on every machine. Switch it on where it must run:

```sh
ktrl plugin job set workflow:acme-release-notes:merged --on true
```

`ktrl workflow put acme-release-notes:merged --text "$(cat merged.yaml)"` checks the text, writes the file and switches the new job on here. An exec node starts in the plugin's folder. Call scripts as `'"$KTRLR_PLUGIN_PATH/scripts/check.sh"'`. Keep their state in `$KTRLR_PLUGIN_STATE`, never in the plugin's folder.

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

The plugin's own workspaces name a skill or a package bare (`release-notes`). Other workspaces use `acme-release-notes:release`.

Mods go in `mods/<name>/` and layouts in `layouts/<name>.json`. While the plugin is on, the app loads them as `acme-release-notes:<name>`. For their format, see [Layouts and mods](../docs/mods.md). After each change to a mod, run `ktrlr check <plugin folder>/mods/<name>`.

To fade a button that an older machine cannot use, a mod calls `supports(op, { on, field })`. It returns `{ supported, reason? }`.

## Check it

Check after each change. `ktrl plugin list` gives the plugin's `state` and `problems`. If one piece is broken, the rest still loads:

```sh
ktrl plugin list --machine local
```

A `bin` file without the executable bit shows as:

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

- `ktrl plugin pieces` lists everything the plugin adds, as its Settings page shows under **What it adds**.
- `ktrl workspace show` gives the workspace's `problems`, `missing_mcps` and `missing_packages`.
- `ktrl workflow list` gives each workflow's `error`.
- The bindings show which inbox and Drive folder each key took on this machine.

To try the plugin, open a chat in its workspace.

## Use the JSON Schemas

Every plugin file has a JSON Schema with a description on each key. An editor with the YAML language server (VS Code, Zed, Neovim) completes and checks the file as you type. The daemon writes the schemas for its version into `built-in/ktrlr/schemas/` in the data folder (`ktrl daemon paths` shows it). The repo keeps them in [`api/schemas/`](https://github.com/hay-kot/ktrlr/tree/main/api/schemas).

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

In a `mod.json`, make `"$schema"` the first key. To check a file in a terminal, use any JSON Schema validator:

```sh
uvx check-jsonschema --schemafile ~/.local/share/ktrlr/built-in/ktrlr/schemas/plugin.schema.json plugin.yaml
```

A file that passes can still break a rule that a schema cannot express, such as an id used twice. `ktrl plugin list` has the last word.

## Share it

To share a plugin, put its collection in a git repository with `ktrlr-plugins.yaml` at the top. Tag each release `<id>-v<version>`:

```sh
git tag acme-release-notes-v0.1.0
git push origin acme-release-notes-v0.1.0
```

One repository can hold many plugins, each with its own tags. Others install the plugin with:

```sh
ktrl plugin install acme-release-notes@github.com/acme/plugins:0.1.0
```

For a plugin you keep editing, skip the release. Clone the repo on each machine and add the clone as a collection (`ktrl plugin collection add ~/code/acme-plugins --machine box`). Keep the plugin in a subfolder of the repo (`folder: release-notes` in the repo's `ktrlr-plugins.yaml`). Then the repo's own `mods/`, `skills/` and `workflows/` never load as part of it.

## Related

- [Plugins](plugins.md)
- [Layouts and mods](../docs/mods.md)
- [Set up with an agent](../start/setup-with-an-agent.md)
- [The ktrl daemon protocol](../docs/ktrl-protocol.md#plugins)
