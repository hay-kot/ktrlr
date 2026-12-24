// The extension of the steps, retry, compact and appended checks: scripts/pi-lab up scripts/pi-lab-steps.ts site/docs/guides/pi-extensions.md
//
// look_around calls other tools as any extension can. While the lab's file `offline` exists, this pi reaches no model, so pi's own
// retries run. /squash compacts the conversation, and /fold makes this extension append a compaction of its own when the next turn ends.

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

  let fold = false;
  pi.registerCommand("fold", { description: "Append a compaction when the next turn ends", handler: async () => void (fold = true) });
  pi.on("agent_before_settle", async (event) => {
    if (!fold) return;
    fold = false;
    return { entries: [...event.entries, { type: "compaction", summary: "The extension's own summary.", firstKeptEntryId: null }] };
  });

  pi.registerCommand("squash", { description: "Compact the conversation", handler: async (_args, ctx) => ctx.compact() });
}
