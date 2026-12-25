---
title: Show a pi extension's subagents
description: Report the subagents of your own pi extension, so ktrlr shows each one in the conversation view.
---

# Show a pi extension's subagents

pi has no subagents of its own, so ktrlr knows only those that an extension reports. This page is for extension authors. Add one object to your tool's `details`, and each subagent shows in the [Conversation View](conversation-view.md#follow-subagents). In a terminal, pi looks the same as before.

## Report subagents

Put a `ktrlr` object in the `details` of your tool:

```json
{
  "ktrlr": {
    "version": 1,
    "subagents": [
      { "id": "0", "title": "Find the limiter", "kind": "scout", "status": "running", "last": "grep: rate_limit", "tokens": 1200 },
      { "id": "1", "title": "Map the tests", "kind": "scout", "status": "failed", "error": "No API key" }
    ]
  }
}
```

1. Send it with `onUpdate` each time a subagent starts, changes or ends.
2. Send it again in the result that your tool returns. List every subagent there, with every field that its row needs.

ktrlr reads the object, not the name of the tool. Other keys in `details` can stay as they are.

## Fields of a subagent

| Field | Type | What it is |
| --- | --- | --- |
| `id` | string, required | Tells this subagent from the others of the same call. Keep it the same in every report. 1024 bytes at most. |
| `status` | string, required | `queued`, `running`, `done`, `failed` or `stopped`. |
| `title` | string | What the subagent does, in a few words. Without it the row says "Subagent". |
| `kind` | string | The profile it runs, such as `scout`. |
| `last` | string | Its last step, such as `bash: cargo test`. |
| `error` | string | Why it failed. ktrlr shows the first line, and only with the status `failed`. |
| `tokens` | whole number | The tokens it used until now. |
| `model` | string | Its model as `provider/id`. ktrlr shows it when it is not the model of the conversation. |
| `session_file` | string | The full path of its pi session file. ktrlr can then [open its transcript](#let-ktrlr-open-a-transcript). |

- In an update, a field that you leave out keeps its last value. A subagent that you leave out stays in the list as it was.
- pi saves only the result. When ktrlr opens an old conversation, it shows only what the result has.
- ktrlr ignores a field of the wrong type. It ignores a subagent without a usable `id` or `status`.
- ktrlr shortens long text and shows 256 subagents of one call at most.
- ktrlr ignores a `version` that it does not know. This page describes version 1.

## Example

This extension gives each task to a pi of its own and reports them all. Save it as `~/.pi/agent/extensions/ask-helpers.ts`:

```ts
import type { ExtensionAPI } from "@earendil-works/pi-coding-agent";
import { Type } from "typebox";

export default function (pi: ExtensionAPI) {
  pi.registerTool({
    name: "ask_helpers",
    label: "Ask helpers",
    description: "Give each task to a helper agent of its own. Returns their answers.",
    parameters: Type.Object({ tasks: Type.Array(Type.String()) }),
    async execute(_id, { tasks }, signal, onUpdate) {
      const subagents = tasks.map((title, at) => ({ id: String(at), title, kind: "helper", status: "running", error: "" }));
      const result = (text: string) => ({ content: [{ type: "text" as const, text }], details: { ktrlr: { version: 1, subagents } } });
      onUpdate?.(result("Working..."));
      const answers = await Promise.all(tasks.map(async (task, at) => {
        // Without "Task: ", pi reads a task that starts with - as an option, and one that starts with @ as a file.
        const run = await pi.exec("pi", ["--print", "--no-session", "--no-extensions", `Task: ${task}`], { signal });
        subagents[at].status = signal?.aborted ? "stopped" : run.code === 0 ? "done" : "failed";
        subagents[at].error = run.stderr;
        onUpdate?.(result("Working..."));
        return run.stdout;
      }));
      return result(answers.join("\n\n"));
    },
  });
}
```

To try it, start a pi session in the conversation view and send "Ask two helpers: what is 2 + 2, and what is 3 + 3?".

## When the call ends

ktrlr ends every subagent that is still `queued` or `running` when the tool call ends, unless your extension [goes on reporting it](#report-after-the-call):

| The call | The subagent shows as |
| --- | --- |
| Stopped with **Stop** | Stopped |
| Failed | Failed, with the first line of the tool's output |
| Ended without an error | Stopped, because nothing told ktrlr how it ended |

- pi drops the `details` of a tool that throws. To keep the last report, return a result with `isError: true`.
- You cannot stop one subagent from ktrlr. **Stop** ends the turn, and your tool gets the `signal`.

## Report after the call

A subagent can go on in the background after your tool has returned. Report it with a widget that has the key `ktrlr-subagents`. ktrlr reads this widget and does not draw it.

```ts
import type { ExtensionContext } from "@earendil-works/pi-coding-agent";

type Subagent = { id: string; status: string; title?: string; last?: string; error?: string };

/** `atWork` has the subagents of each call, by the id of the call. */
export function report(ctx: ExtensionContext, atWork: Map<string, Subagent[]>) {
  const lines = [...atWork].map(([call, subagents]) => `KTRLR_SUBAGENTS_JSON:${JSON.stringify({ version: 1, call, subagents })}`);
  ctx.ui.setWidget("ktrlr-subagents", lines.length ? lines : undefined);
}
```

- The widget has one line for each call that still has subagents at work. `call` is the id that pi gives your tool as the first argument of `execute`.
- The fields of a subagent are the same as in `details`.
- Send the widget before your tool returns, and again after each change.
- When a subagent ends, send its last status. Then remove its call from the widget.
- When a call is not in the widget any more, ktrlr shows its open subagents as stopped. It does the same when pi ends.
- pi does not save the widget. When you start pi again on an old conversation, a subagent has the status from the result of your tool. One that was still at work there shows as stopped.

## Let ktrlr stop a subagent

ktrlr shows **Stop** for a subagent when your extension has a slash command that stops one. Name it in `stop_command`, beside `subagents`:

```json
{
  "ktrlr": {
    "version": 1,
    "stop_command": "helpers-stop",
    "subagents": [{ "id": "a1", "title": "Find the limiter", "status": "running" }]
  }
}
```

Register the command in the same extension. `stop` is your own function that ends the subagent:

```ts
pi.registerCommand("helpers-stop", {
  description: "Stop a helper",
  handler: async (args, ctx) => {
    if (!stop(args.trim())) ctx.ui.notify("No such helper runs", "error");
  },
});
```

- ktrlr runs `/helpers-stop <id>` with the `id` of the subagent. For all subagents of a call, it runs the command once for each open one.
- The command does not say which call. Use ids that are different in every call.
- Write the name without `/`. The name and the ids must have no spaces.
- You can also send `stop_command` in a line of the widget.
- After the stop, report the subagent as `stopped`. ktrlr does not change the row before that.
- When the command cannot stop the subagent, throw an error or send an `error` notice before the handler returns. The person can then click **Stop** again at once. Otherwise they can after 15 seconds.

## Let ktrlr open a transcript

A person can read a subagent's messages and tool calls when it is a pi of its own that keeps a session file. Name that file in `session_file`:

```json
{ "id": "a1", "title": "Find the limiter", "status": "running", "session_file": "/Users/me/.pi/agent/sessions/helpers/a1.jsonl" }
```

- Start the subagent's pi with `--session <file>`, not with `--no-session` as the example above does.
- Put the file in pi's sessions folder. ktrlr opens no file outside it, also not through a symlink.
- Send `session_file` in the result of your tool too. ktrlr then finds the file when it opens an old conversation.
- The path stays on the machine of the session. ktrlr does not show it.

## Related

- [Conversation View](conversation-view.md#pi-subagents)
- [Agents](agents.md)
- [Write a plugin](write-a-plugin.md)
