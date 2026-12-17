import { readFile } from "node:fs/promises";
import { modFunction } from "./mod-function";

/** The built-in `ktrlr-ui` module's exports, evaluated with `bindings` standing in for what it imports. */
export async function loadUi(bindings: Record<string, unknown> = {}): Promise<Record<string, any>> {
  const text = await readFile(new URL("../defaults/ktrlr-ui/ktrlr-ui.js", import.meta.url), "utf8");
  const names = [...text.matchAll(/^export (?:function|const|class) (\w+)/gm)].map((m) => m[1]);
  const body = text.replace(/^import .*;\n/gm, "").replace(/^export /gm, "");
  return modFunction(bindings, `${body}\nreturn { ${names.join(", ")} };`);
}
