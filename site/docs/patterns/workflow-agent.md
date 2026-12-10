---
title: Workflow agent
description: Run an agent in its own workspace on schedules and workflows, next to your coding sessions, on this machine or another one.
---

# Workflow agent

A workflow agent is a chat in an agent workspace. A trigger starts it: a cron, a command that prints new items, or a GitHub search. It does one recurring job, such as draft release notes.

The example workspace is `release-notes`. Coding sessions on `acme/api` and `acme/web` run beside it.

## The moving parts

| Part | Job in the pattern | Where it is set |
| --- | --- | --- |
| Agent workspace | The agent's command, tools and standing instructions. | `ktrl workspace create` |
| Schedule | Starts a chat in the workspace on a cron. | `agent-workspace.yaml` |
| Workflow | Polls sources, routes items and starts chats. | `ktrl workflow put` |
| Inbox | Holds what the workflow found, for you and the agent. | `ktrl inbox create` |
| Notification | Tells you when something new arrives. | A `notify` node |
| Drive | Holds the agent's drafts. | `ktrl drive init` |
| Memories | Keep the style rules of the workspace. | `ktrl memory add --scope workspace/release-notes` |

See [Chats and workspaces](../guides/chats.md), [Workflows](../guides/workflows.md) and [Inbox](../guides/inbox.md) for each part.

## How a run goes

```mermaid
flowchart LR
  cron[cron node] -->|starts| chat[chat node]
  exec[exec node] -->|emits PRs to| script[script node]
  script -->|passes items to| deliver[deliver node]
  script -->|passes items to| notify[notify node]
  deliver -->|fills| inbox[Inbox]
  chat -->|starts| agent[Agent in the workspace]
  agent -->|reads| inbox
  agent -->|writes drafts to| drive[Drive]
  notify -->|tells| person[Person]
```

A workflow runs on the machine whose daemon holds it. The chat it starts runs on that machine too, unless the `chat` node names another with `machine`.

## Set it up

The commands use the workspace `release-notes`, the plugin `personal` and the machine `local`. To use another machine, add `--machine box`.

1. Make the workspace.

    ```sh
    ktrl workspace create release-notes --plugin personal --name "Release notes" --command "$(ktrl workspace library | jq -r '.presets[] | select(.id == "claude-ask") | .command')" --mcp ktrl --context "You draft release notes. Read the Release drafts inbox, group the pull requests by area and write the draft to Drive. Then end the chat."
    ```

2. Make the inbox. Note the id it prints, and use it as `<inbox>` below.

    ```sh
    ktrl inbox create "Release drafts"
    ```

3. Make the workflow. Note its id, and use it as `<workflow>`.

    ```sh
    ktrl workflow create "Release notes" --plugin personal
    ```

4. Write the workflow file to a file named `release-notes.yaml`. The `exec` command here prints sample items. Replace it with a command that lists your merged pull requests.

    ```yaml
    name: Release notes
    description: |
      Collects merged pull requests and starts a release-notes chat each weekday.
    nodes:
      - id: merged
        type: exec
        command: |
          echo '{"id": "pr-101", "title": "acme/api: add rate limits", "url": "https://github.com/acme/api/pull/101"}'
        timeout: 30s
        interval: 1h
      - id: keep
        type: script
        code: |
          if (msg.title.indexOf('acme/') !== 0) return null;
          return msg;
      - id: to-drafts
        type: deliver
        inbox: <inbox>
      - id: tell
        type: notify
        title: "Merged: {{ title }}"
      - id: weekday
        type: cron
        schedule: "0 9 * * 1-5"
        missed: skip
      - id: draft
        type: chat
        workspace: personal:release-notes
        prompt: "Draft this week's release notes from the Release drafts inbox."
        max_live: 1
    wires:
      - { from: merged, to: keep }
      - { from: keep, to: to-drafts }
      - { from: keep, to: tell }
      - { from: weekday, to: draft }
    ```

5. Write it into the workflow. The daemon checks it and applies it.

    ```sh
    ktrl workflow put <workflow> --text "$(cat release-notes.yaml)"
    ```

6. Run it without saving anything, to see what each node gets.

    ```sh
    ktrl workflow preview <workflow>
    ```

7. Start the chat now, to test the prompt.

    ```sh
    ktrl workflow run <workflow> draft
    ```

## The loop step by step

On each weekday at 09:00 the workflow does this:

1. The `cron` node sends one message to the `chat` node.
2. The `chat` node starts a chat in `release-notes` with the prompt. At most `max_live` chats of the node run at once.
3. The agent recalls its memories.

    ```sh
    ktrl memory recall
    ```

4. The agent reads the inbox items.

    ```sh
    ktrl inbox item list <inbox>
    ```

5. The agent writes the draft into Drive and opens it for you.

    ```sh
    ktrl drive init
    ktrl drive show plans/release-notes.md
    ```

6. The agent tells you the draft is ready, or asks a question.

    ```sh
    ktrl notify --title "Release notes draft is ready" --level needs
    ```

7. The agent ends its chat.

    ```sh
    ktrl session end
    ```

To start a chat on a schedule with no workflow, add a schedule to the workspace instead (see [Chats and workspaces](../guides/chats.md)). Use `ktrl schedule list` and `ktrl schedule run` to check it.

## Run it on another machine

1. Link the machine (see [Machines](../guides/machines.md)).
2. Make the workspace there: add `--machine box` to `ktrl workspace create`.
3. Make the workflow there: add `--machine box` to `ktrl workflow create`.
4. Switch the workflow on for that machine.

    ```sh
    ktrl plugin job set workflow:<workflow> --on true
    ```

The workflow polls with that machine's `gh` login and programs. Coding sessions on your own machine are not affected.

## Limits

- A workflow starts a chat once for each message `id`, ever. The first poll of a node only records what it sees. A `cron` due time that the machine slept through runs only with `missed: run`.
- A `chat` node starts a new chat each time. The agent does not remember the last one. Put what must last in memories (`--scope workspace/release-notes`) or in Drive.
- A `script` node has no network and no files. Fetch data in the `exec` node.
- An `exec` node needs a `timeout` of 2 minutes or less, and its output must stay under 1 MiB.
- An unattended chat in **Ask** mode stops at each edit and waits. Pick a workspace preset that suits the job, such as **Auto**, or write the draft only to Drive.
- Each fire is a run of kind `unattended.start`. `ktrl run list --kind unattended.start` shows failures.

## Related

- [Workflows](../guides/workflows.md)
- [Chats and workspaces](../guides/chats.md)
- [Inbox](../guides/inbox.md)
- [Plugins](../guides/plugins.md)
- [Drive](../guides/drive.md)
- [Machines](../guides/machines.md)
