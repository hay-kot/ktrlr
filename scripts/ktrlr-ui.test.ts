import { expect, test } from "bun:test";
import { readdirSync, readFileSync } from "node:fs";
import { join, relative } from "node:path";
import { loadUi } from "./ktrlr-ui";

const root = new URL("..", import.meta.url).pathname;
const SHIPPED = ["defaults/mods", "defaults/frame"];
// Helpers that live in `ktrlr-ui`: a mod that ships its own copy drifts from the others.
const MOVED_FILES = ["rename.js", "reorder.js", "sidebar.js"];
const MOVED_FUNCTIONS = /^\s*(?:export\s+)?(?:function|const|let|class)\s+(formatShortcut|findNode)\b/m;

function files(dir: string): string[] {
  return readdirSync(dir, { withFileTypes: true }).flatMap((entry) =>
    entry.isDirectory() ? files(join(dir, entry.name)) : [join(dir, entry.name)],
  );
}

const shipped = SHIPPED.flatMap((dir) => files(join(root, dir))).filter((file) => file.endsWith(".js"));

test("no shipped mod or frame carries its own copy of a ktrlr-ui helper", () => {
  const copies = shipped.flatMap((file) => {
    const name = relative(root, file);
    const found: string[] = [];
    if (MOVED_FILES.some((moved) => file.endsWith(`/${moved}`))) found.push(`${name} is a ktrlr-ui helper file`);
    const defined = readFileSync(file, "utf8").match(MOVED_FUNCTIONS);
    if (defined) found.push(`${name} defines ${defined[1]}`);
    return found;
  });
  expect(copies, "import these from \"ktrlr-ui\" (defaults/ktrlr-ui/ktrlr-ui.js)").toEqual([]);
});

test("every name a shipped mod imports from ktrlr-ui is exported by it", async () => {
  const exported = new Set(Object.keys(await loadUi()));
  const missing = shipped.flatMap((file) =>
    [...readFileSync(file, "utf8").matchAll(/import \{([^}]*)\} from "ktrlr-ui";/g)]
      .flatMap((match) => match[1].split(",").map((name) => name.trim()).filter(Boolean))
      .filter((name) => !exported.has(name))
      .map((name) => `${relative(root, file)} imports ${name}`),
  );
  expect(missing).toEqual([]);
});
