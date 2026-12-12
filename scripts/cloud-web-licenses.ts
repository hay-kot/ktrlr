import { existsSync, readdirSync, readFileSync, realpathSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { pathToFileURL } from "node:url";

const root = resolve(import.meta.dir, "..");
const webDir = join(root, "web/cloud");
process.chdir(webDir);

// Reading the real bundle (not the lockfile) keeps dev tools and unused
// transitive dependencies out of the notices.
const { build } = await import(pathToFileURL(join(webDir, "node_modules/vite/dist/node/index.js")).href);

const used = new Set<string>();
const record = (id: string) => {
  const clean = id.replace(/^\0/, "").split("?")[0];
  if (clean.includes("node_modules/")) used.add(clean);
};
await build({
  configFile: join(webDir, "vite.config.ts"),
  logLevel: "silent",
  build: { write: false },
  plugins: [{
    name: "record-bundled-modules",
    generateBundle(_options: unknown, bundle: Record<string, any>) {
      for (const item of Object.values(bundle)) {
        if (item.type === "chunk") {
          // Modules that rendered no code (re-export shims such as shiki) stay listed: they are still part of what we ship.
          for (const id of Object.keys(item.modules)) record(id);
        } else {
          for (const name of item.originalFileNames ?? []) record(resolve(webDir, name));
        }
      }
    },
  }],
});

function packageRoot(file: string): string | undefined {
  let dir = dirname(realpathSync(file));
  while (dir !== dirname(dir)) {
    const manifest = join(dir, "package.json");
    if (existsSync(manifest) && JSON.parse(readFileSync(manifest, "utf8")).name) return dir;
    dir = dirname(dir);
  }
}

const roots = new Set<string>();
for (const id of used) {
  const dir = existsSync(id) ? packageRoot(id) : undefined;
  if (dir) roots.add(dir);
  else console.warn(`warning: no package found for ${id}`);
}

const LICENSE_FILE = /^(licen[cs]e|copying|notice)(\b|[-_.])/i;
type Entry = { name: string; version: string; license: string; texts: { file: string; text: string }[]; fallback: string };
const entries: Entry[] = [];
const unlicensed: string[] = [];

for (const dir of roots) {
  const pkg = JSON.parse(readFileSync(join(dir, "package.json"), "utf8"));
  const license = typeof pkg.license === "string" ? pkg.license
    : pkg.license?.type ?? pkg.licenses?.map((l: { type: string }) => l.type).join(" OR ") ?? "no SPDX field";
  const texts = readdirSync(dir).filter(f => LICENSE_FILE.test(f)).sort()
    .map(file => ({ file, text: readFileSync(join(dir, file), "utf8").replaceAll("\r\n", "\n").trim() }))
    .filter(t => t.text.length > 0);
  const author = typeof pkg.author === "string" ? pkg.author : pkg.author?.name;
  const fallback = `License: ${license}\nCopyright: ${author ?? "see package.json"}`;
  if (texts.length === 0) unlicensed.push(`${pkg.name}@${pkg.version}`);
  entries.push({ name: pkg.name, version: pkg.version, license, texts, fallback });
}
entries.sort((a, b) => a.name.localeCompare(b.name) || a.version.localeCompare(b.version));

const bar = "-".repeat(70);
let out = "Ktrlr Cloud web app: npm packages bundled into web/cloud/dist\n"
  + "Regenerate with mise run cloud-web-licenses. See licenses/README.md.\n\n";
for (const e of entries) {
  out += `${bar}\n${e.name} ${e.version} (${e.license})\n\n`;
  if (e.texts.length === 0) out += `${e.fallback}\n\n`;
  for (const t of e.texts) out += `--- ${t.file} ---\n${t.text}\n\n`;
}
await Bun.write(join(root, "licenses/cloud-web.txt"), out);

const counts = new Map<string, number>();
for (const e of entries) counts.set(e.license, (counts.get(e.license) ?? 0) + 1);
console.log(`Wrote licenses/cloud-web.txt (${entries.length} packages)`);
console.log([...counts].sort().map(([l, n]) => `  ${l}: ${n}`).join("\n"));
if (unlicensed.length) console.warn(`warning: no license file for ${unlicensed.join(", ")}`);
