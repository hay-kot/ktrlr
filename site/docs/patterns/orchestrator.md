---
title: Orchestrator loop
description: Run an agent in a chat that starts coding sessions, tracks them with tasks, keeps lessons in memories and asks you when it needs a decision.
---

# Orchestrator loop

An orchestrator is an agent in a chat. It splits a goal into tasks, starts a coding session for each task, waits for the sessions and asks you when it needs a decision.

The orchestrator uses only `ktrl` commands. It needs no plugin.

## The moving parts

| Part | Job in the loop | Command |
| --- | --- | --- |
| Chat in an agent workspace | Runs the orchestrator agent. | `ktrl session create --workspace` |
| Epic and child tasks | The shared ledger of the work. | `ktrl task create` |
| Coding sessions | Do the work, one task each. | `ktrl session create` |
| Task comments | Show who has a task and how far it is. | `ktrl task comment` |
| Memories | Keep lessons for later sessions. | `ktrl memory add`, `ktrl memory recall` |
| Asks and notifications | Reach you. | `ktrl ask create`, `ktrl notify` |

See [Tasks](../guides/tasks.md), [Memories](../guides/memories.md) and [Use ktrlr from an agent](../agents/ktrl.md) for each part.

## How a loop runs

```mermaid
sequenceDiagram
  participant O as Orchestrator chat
  participant D as ktrl daemon
  participant W as Worker session
  participant P as Person
  O->>D: create epic and child tasks
  O->>D: create session with a prompt
  D->>W: start agent in a checkout
  W->>D: claim task with task next --assign
  W->>D: comment CHECKPOINT, then DONE
  O->>D: wait for the session
  D-->>O: session is ready
  O->>D: read session and task comments
  O->>P: ask for a decision
  P-->>O: answer
  O->>D: add memory with the lesson
```

## Set it up

The commands use the example repo `acme/api`. Replace it with your own.

1. Look up the command preset the workspace uses.

    ```sh
    ktrl workspace library
    ```

2. Make the workspace. It gives its agent the `ktrl` MCP tools.

    ```sh
    ktrl workspace create orchestrator --plugin personal --name Orchestrator --command "$(ktrl workspace library | jq -r '.presets[] | select(.id == "claude-ask") | .command')" --mcp ktrl --context "You plan work as tasks and run coding sessions with ktrl. Start one session for each task. Ask the person before you merge or delete anything."
    ```

3. Make the epic and its tasks.

    ```sh
    ktrl task create "Add rate limits to acme/api" --type epic --repo acme/api
    ktrl task create "Limit the login endpoint" --parent-id <epic>
    ktrl task create "Limit the token endpoint" --parent-id <epic>
    ```

    Replace `<epic>` with the epic's id from the first command.

4. Start the chat. Name the epic in the prompt.

    ```sh
    ktrl workspace list
    ktrl session create orchestrator --workspace <workspace> --prompt "Run epic <epic> to done. Follow the loop in your context."
    ```

    Replace `<workspace>` with the workspace's id from `ktrl workspace list`.

Put the loop itself in the workspace's `context`, or in its `AGENTS.md`. The agent reads it at the start of each chat.

## The loop step by step

The orchestrator repeats these steps until the epic is done.

1. Recall what earlier work learned.

    ```sh
    ktrl memory recall --repo acme/api
    ```

2. Read the open tasks of the epic.

    ```sh
    ktrl task list <epic> --status open
    ```

3. Start one coding session for each task. The prompt tells the worker how to claim a task and what to comment.

    ```sh
    ktrl session create api-login --remote git@github.com:acme/api.git --prompt "Work on epic <epic>. Claim a task with ktrl task next and its assign option. Comment CLAIMED, then CHECKPOINT at each step, then DONE." --tag epic-rate-limits
    ```

    To start several in one call, pass a JSON list to `ktrl session create --input -`.

4. Wait for the sessions to finish a turn.

    ```sh
    ktrl session wait api-login api-token --until ready --timeout 600
    ```

    `ready` means idle or done. The call returns when one session matches, or when the timeout ends.

5. Read what a session did.

    ```sh
    ktrl session read api-login --lines 50
    ktrl task show <task>
    ```

6. Steer a session that needs it. `--wait` returns when the agent finishes the turn.

    ```sh
    ktrl session send api-login "Run the tests and fix what fails" --wait
    ```

7. When a choice is yours to make, ask the person.

    ```sh
    ktrl ask create "Merge the login change?" --option "Yes" --option "No::Ask the worker to change it"
    ```

    For news with no question, use `ktrl notify --title "Epic is ready for review" --level needs`.

8. Save a lesson that a later session needs.

    ```sh
    ktrl memory add "Run the API tests with just test-api" --scope repo/acme/api --kind lesson
    ```

9. Mark finished tasks done, and end the chat.

    ```sh
    ktrl task update <task> --status done
    ktrl session end
    ```

### Task comments

The comments on a task are the log of the work. Each starts with one word, so the orchestrator can scan them:

| Start of comment | Who writes it | Meaning |
| --- | --- | --- |
| `CLAIMED` | Worker | The worker has the task. |
| `CHECKPOINT` | Worker | A step is done. The rest follows. |
| `DONE` | Worker | The work is finished and tested. |

ktrlr does not enforce these words. They are a convention that the prompt sets. A worker runs `ktrl task next <epic> --assign`. It claims the next open task that no one blocks, for the calling session.

## React to changes

`ktrl events` prints one JSON line for each change. A script can use it in place of `ktrl session wait`:

```sh
ktrl events --topic sessions --topic tasks
```

## Limits

- A chat starts only on a machine that has the workspace. Start workers on another machine with `--machine box` and a `box/` id.
- `task next --assign` and `task update --assign` work for the local machine only. On another machine, use `ktrl task update <task> --assign-session box/<session>`.
- `session send` waits while a person has an unsent draft, and refuses a blocked agent unless you add `--force`.
- Memories do not make an agent recall. Put `ktrl memory recall` in the workspace context.
- `ktrl ask create` waits until the person answers. The MCP tool `ask_create` returns `pending` after 50 seconds. Call `ask_wait` to keep waiting.
- Agent permissions still apply. In **Ask** mode, a worker stops at each edit and shows as blocked until a person answers.

## Related

- [Use ktrlr from an agent](../agents/ktrl.md)
- [Tasks](../guides/tasks.md)
- [Memories](../guides/memories.md)
- [Chats and workspaces](../guides/chats.md)
- [Inbox](../guides/inbox.md)
