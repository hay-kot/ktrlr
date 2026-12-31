// The sidebar mod's rows.js for a test that runs another of its files with stand-in elements.
import { readFile } from "node:fs/promises";
import { shellStub } from "./shell-stub";

const source = (await readFile(new URL("../defaults/mods/sidebar/rows.js", import.meta.url), "utf8")).replace(/^import .*;\n/gm, "");
const names = [...source.matchAll(/^export const (\w+)/gm)].map((m) => m[1]);

export function rowsModule(element: unknown): Record<string, unknown> {
  return new Function("div", "h_flex", "shell", `${source.replace(/^export /gm, "")}\nreturn { ${names.join(", ")} };`)(element, element, () => shellStub());
}
