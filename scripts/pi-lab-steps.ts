// The extension of the steps, nestedlate, later, beside, besidequiet, outlivespaused, retry, compact, appended, screen, form and expiry checks: scripts/pi-lab up scripts/pi-lab-steps.ts site/docs/guides/pi-extensions.md
//
// look_around calls other tools as any extension can, keep_looking does so for a quarter of a minute, and send_helpers reports two helpers after its call has ended. While the lab's file `offline` exists, this pi reaches no model, so pi's own
// retries run. /squash compacts the conversation, and /fold makes this extension append a compaction of its own when the next turn ends.
// /screen shows a status, two widgets and a notice, and /blank takes them away. /form asks two dialogs at once, and /brief one with a time;
// both say in a notice what they got. /rpc asks pi-subagents for a method of its extension RPC, as another extension would: it starts
// runs that no call and no slash command names.

import { existsSync } from "node:fs";
import { join } from "node:path";
import type { ExtensionAPI } from "@earendil-works/pi-coding-agent";
import { Type } from "typebox";

const offline = () => existsSync(join(process.env.PI_CODING_AGENT_DIR!, "offline"));

export default function (pi: ExtensionAPI) {
  const { fetch, WebSocket } = globalThis;
  globalThis.fetch = ((...args: Parameters<typeof fetch>) => (offline() ? Promise.reject(new TypeError("fetch failed")) : fetch(...args))) as typeof fetch;
  globalThis.WebSocket = new Proxy(WebSocket, {
    construct(target, args) {
      if (offline()) throw new Error("fetch failed");
      return Reflect.construct(target, args);
    },
  });

  pi.registerTool({
    name: "look_around",
    label: "Look around",
    description: "Lists and reads files of the folder, and asks a helper.",
    parameters: Type.Object({}),
    async execute(_id, _args, signal, _onUpdate, ctx) {
      const steps: [string, Record<string, unknown>][] = [
        ["ls", {}],
        ["find", { pattern: "*.none" }],
        ["read", { path: "gone.txt" }],
        ...Array.from({ length: 5 }, (_, at): [string, Record<string, unknown>] => ["bash", { command: `echo ${at}` }]),
        ["ask_helpers", { tasks: ["Reply with only the word one."] }],
      ];
      for (const [name, args] of steps) await ctx.executeTool(name, args, { signal });
      return { content: [{ type: "text", text: `${steps.length} calls` }], details: {} };
    },
  });

  pi.registerTool({
    name: "keep_looking",
    label: "Keep looking",
    description: "Looks at the folder again and again for a while.",
    parameters: Type.Object({}),
    async execute(_id, _args, signal, _onUpdate, ctx) {
      for (let at = 0; at < 15; at++) await ctx.executeTool("bash", { command: `sleep 1; echo ${at}` }, { signal });
      return { content: [{ type: "text", text: "15 calls" }], details: {} };
    },
  });

  pi.registerTool({
    name: "send_helpers",
    label: "Send helpers",
    description: "Sends two helpers off and does not wait for them.",
    parameters: Type.Object({}),
    async execute(call, _args, _signal, _onUpdate, ctx) {
      const subagents = [{ id: "a", title: "Look it up", status: "running" }, { id: "b", title: "Never said", status: "running" }];
      const show = (rows: typeof subagents) => ctx.ui.setWidget("ktrlr-subagents", [`KTRLR_SUBAGENTS_JSON:${JSON.stringify({ version: 1, call, subagents: rows })}`]);
      show(subagents);
      setTimeout(() => show([{ ...subagents[0], status: "done" }]), 25_000);
      setTimeout(() => ctx.ui.setWidget("ktrlr-subagents", undefined), 28_000);
      return { content: [{ type: "text", text: "Two helpers are at work." }], details: { ktrlr: { version: 1, subagents } } };
    },
  });

  let fold = false;
  pi.registerCommand("fold", { description: "Append a compaction when the next turn ends", handler: async () => void (fold = true) });
  pi.on("agent_before_settle", async (event) => {
    if (!fold) return;
    fold = false;
    return { entries: [...event.entries, { type: "compaction", summary: "The extension's own summary.", firstKeptEntryId: null }] };
  });

  pi.registerCommand("screen", {
    description: "Show a status, widgets and a notice",
    handler: async (_args, ctx) => {
      ctx.ui.setStatus("lab", "\u001b[32mlab\u001b[0m is up");
      ctx.ui.setWidget("lab-list", ["\u001b[1m[x]\u001b[0m read", "[ ] write"]);
      ctx.ui.setWidget("ktrlr-subagents", ['{"v":1}']);
      ctx.ui.setTitle("lab");
      ctx.ui.setEditorText("not yours");
      ctx.ui.notify("the lab says hello", "warning");
    },
  });
  pi.registerCommand("blank", {
    description: "Take the status and the widgets away",
    handler: async (_args, ctx) => {
      ctx.ui.setStatus("lab", undefined);
      ctx.ui.setWidget("lab-list", undefined);
    },
  });
  const said = (value: unknown) => `got ${JSON.stringify(value ?? null)}`;
  pi.registerCommand("form", {
    description: "Ask two dialogs at once",
    handler: async (_args, ctx) => ctx.ui.notify(said(await Promise.all([ctx.ui.editor("Edit the plan", "one\ntwo"), ctx.ui.select("Which?", ["A", "B"])]))),
  });
  pi.registerCommand("brief", {
    description: "Ask a dialog that expires",
    handler: async (_args, ctx) => ctx.ui.notify(said(await ctx.ui.select("Quick?", ["A", "B"], { timeout: 3000 }))),
  });

  pi.registerCommand("rpc", {
    description: "Ask pi-subagents: <method> <json params>",
    handler: async (args, ctx) => {
      const [, method, params] = args.match(/^(\w+) (.+)$/s)!;
      const requestId = crypto.randomUUID();
      const reply = new Promise((done) => pi.events.on(`subagents:rpc:v1:reply:${requestId}`, done));
      pi.events.emit("subagents:rpc:v1:request", { version: 1, requestId, method, params: JSON.parse(params) });
      ctx.ui.notify(said(await reply));
    },
  });

  pi.registerCommand("squash", { description: "Compact the conversation", handler: async (_args, ctx) => ctx.compact() });
}
