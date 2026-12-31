// The sidebar mod's rows.js for a test that runs another of its files with stand-in elements.
import { readFile } from "node:fs/promises";
import { shellStub } from "./shell-stub";

const source = (await readFile(new URL("../defaults/mods/sidebar/rows.js", import.meta.url), "utf8")).replace(/^import .*;\n/gm, "");
const names = [...source.matchAll(/^export const (\w+)/gm)].map((m) => m[1]);

export function rowsModule(element: () => any): Record<string, unknown> {
  const path: object = new Proxy({}, { get: () => () => path });
  const host = {
    div: element, h_flex: element, shell: () => shellStub(), tint: (color: string, level: string) => `${color}:${level}`,
    PathBuilder: { fill: () => path }, Background: { linear_gradient: (...args: unknown[]) => args },
    window: { paint_path: (_path: unknown, fill: unknown) => element().paint(fill) },
  };
  return new Function(...Object.keys(host), `${source.replace(/^export /gm, "")}\nreturn { ${names.join(", ")} };`)(...Object.values(host));
}
