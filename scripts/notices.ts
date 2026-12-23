// Writes the third-party notices of the app, the cloud image and the iPhone app
// with cargo-about. `--check` builds nothing and needs no cargo-about: it checks
// that each file carries the hash of every input and every component's license text, as
// tests/notices.rs does, so the pre-push hook can run it.
//
// Usage: bun scripts/notices.ts [--check]

import { createHash } from "node:crypto";
import { resolve } from "node:path";

const root = resolve(import.meta.dir, "..");

// Keep in step with NOTICES in tests/notices.rs.
export const NOTICES = [
  {
    title: "Ktrlr third-party notices",
    inventory: "licenses/inventory.json",
    about: ["scripts/notices.hbs"],
    output: "THIRD-PARTY-NOTICES",
  },
  {
    // The container image ships only the ktrlr-cloud binary, so its notices cover
    // that binary's Linux dependency graph, not the whole workspace.
    title: "Ktrlr Cloud image third-party notices",
    inventory: "licenses/cloud-inventory.json",
    about: [
      "--manifest-path", "crates/cloud-server/Cargo.toml",
      "--config", "licenses/cloud-about.toml",
      "scripts/cloud-notices.hbs",
    ],
    output: "deploy/cloud/THIRD-PARTY-NOTICES",
  },
  {
    // The iPhone app's core has its own lockfile, and Settings > About > Licences shows this file.
    title: "Ktrlr for iPhone third-party notices",
    inventory: "licenses/ios-inventory.json",
    about: [
      "--manifest-path", "crates/ktrlr-mobile/Cargo.toml",
      "--config", "licenses/ios-about.toml",
      "scripts/ios-notices.hbs",
    ],
    output: "ios/Ktrlr/THIRD-PARTY-NOTICES.txt",
  },
];

type Inventory = { inputs: string[]; components: { name: string; source: string; files: string[] }[] };

export function lockInputs(content: string, workspaceNames: Set<string>): string {
  const lock = Bun.TOML.parse(content) as {
    package: { name: string; version: string; source?: string; checksum?: string }[];
  };
  return lock.package
    .filter(pkg => pkg.source !== undefined || !workspaceNames.has(pkg.name))
    .map(pkg => [pkg.name, pkg.version, pkg.source ?? "", pkg.checksum ?? ""].join("\t"))
    .sort().join("\n");
}

export function manifestInputs(content: string): string {
  let inPackage = false;
  return content.split("\n").map(line => {
    if (line.startsWith("[")) inPackage = line === "[package]";
    return inPackage && line.startsWith("version = ") ? 'version = "<workspace version>"' : line;
  }).join("\n");
}

function workspaceNames(): Set<string> {
  const metadata = Bun.spawnSync(["scripts/cargo", "metadata", "--no-deps", "--format-version", "1", "--locked"], { cwd: root });
  if (metadata.exitCode !== 0) throw new Error(metadata.stderr.toString());
  const workspace = JSON.parse(metadata.stdout.toString());
  return new Set(workspace.packages
    .filter((pkg: { id: string }) => workspace.workspace_members.includes(pkg.id))
    .map((pkg: { name: string }) => pkg.name));
}

// Normalize checkout line endings so the same hashes come out on Windows.
async function read(path: string): Promise<string> {
  return (await Bun.file(resolve(root, path)).text()).replaceAll("\r\n", "\n");
}

async function readInventory(path: string): Promise<Inventory> {
  return Bun.file(resolve(root, path)).json();
}

/** Every file whose change can change a notices file: its inventory's inputs and component files. */
export async function noticesInputs(): Promise<Set<string>> {
  const paths = new Set<string>();
  for (const { inventory } of NOTICES) {
    const { inputs, components } = await readInventory(inventory);
    for (const path of [inventory, ...inputs, ...components.flatMap(c => c.files)]) paths.add(path);
  }
  return paths;
}

async function inputHashLines(inventory: Inventory, names: Set<string>): Promise<string[]> {
  const inputs = [...new Set([...inventory.inputs, ...inventory.components.flatMap(c => c.files)])].sort();
  const lines = [];
  for (const path of inputs) {
    const content = await read(path);
    const input = path.endsWith("Cargo.lock") ? lockInputs(content, names) : path === "Cargo.toml" ? manifestInputs(content) : content;
    lines.push(`Input-SHA256: ${createHash("sha256").update(input).digest("hex")} ${path}`);
  }
  return lines;
}

/** The problems that tests/notices.rs would report, without cargo-about or a cargo build. */
export async function checkNotices(): Promise<string[]> {
  const names = workspaceNames();
  const problems: string[] = [];
  for (const { inventory: inventoryPath, output } of NOTICES) {
    const inventory = await readInventory(inventoryPath);
    const notices = await read(output);
    const lines = new Set(notices.split("\n"));
    for (const line of await inputHashLines(inventory, names)) {
      if (!lines.has(line)) problems.push(`${line.split(" ").at(-1)} changed; review licenses and run mise run notices (${output})`);
    }
    for (const path of inventory.components.flatMap(c => c.files)) {
      if (!notices.includes((await read(path)).trim())) problems.push(`${path} missing from ${output}; run mise run notices`);
    }
  }
  return problems;
}

async function generate() {
  const tool = process.env.CARGO_ABOUT ?? "cargo-about";
  const version = Bun.spawnSync([tool, "--version"]);
  if (version.exitCode !== 0 || version.stdout.toString().trim() !== "cargo-about 0.9.3") {
    throw new Error("Install cargo-about 0.9.3 (see licenses/README.md)");
  }
  const names = workspaceNames();
  for (const { title, inventory: inventoryPath, about, output } of NOTICES) {
    const inventory = await readInventory(inventoryPath);
    const generated = Bun.spawnSync([tool, "generate", "--locked", "--fail", ...about],
      { cwd: root, stdout: "pipe", stderr: "inherit" });
    if (generated.exitCode !== 0) throw new Error(`cargo-about failed for ${output}`);

    let text = `${title}\n${"=".repeat(title.length)}\n`
      + "Regenerate with mise run notices. See licenses/README.md.\n\n";
    text += (await inputHashLines(inventory, names)).map(line => `${line}\n`).join("");
    text += "\n" + generated.stdout.toString().replaceAll("\r\n", "\n");
    for (const component of inventory.components) {
      text += `\n----------------------------------------------------------------------\n${component.name}\n${component.source}\n\n`;
      for (const path of component.files) {
        text += `--- ${path} ---\n${(await read(path)).trim()}\n\n`;
      }
    }
    await Bun.write(resolve(root, output), text);
    console.log(`Wrote ${output}`);
  }
}

if (import.meta.main) {
  if (process.argv.includes("--check")) {
    const problems = await checkNotices();
    for (const problem of problems) console.error(problem);
    process.exit(problems.length ? 1 : 0);
  }
  await generate();
}
