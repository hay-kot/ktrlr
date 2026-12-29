import { expect, test } from "bun:test";
import { chmodSync, copyFileSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, statSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, relative, resolve } from "node:path";

const root = resolve(import.meta.dir, "..");

/** A scratch repo with scripts/green, an input folder `app` and a file outside it. */
function repo() {
  const dir = mkdtempSync(join(tmpdir(), "green-"));
  mkdirSync(join(dir, "scripts"));
  copyFileSync(join(root, "scripts/green"), join(dir, "scripts/green"));
  chmodSync(join(dir, "scripts/green"), 0o755);
  const env: Record<string, string | undefined> = { ...process.env, KTRLR_GREEN_INPUTS: "app", KTRLR_GREEN_DIR: join(dir, ".green"), GIT_CONFIG_GLOBAL: "/dev/null", GIT_CONFIG_NOSYSTEM: "1" };
  const sh = (...args: string[]) => {
    const done = Bun.spawnSync(args, { cwd: dir, env });
    return { code: done.exitCode, out: done.stdout.toString().trim() };
  };
  const put = (path: string, text: string) => {
    mkdirSync(dirname(join(dir, path)), { recursive: true });
    writeFileSync(join(dir, path), text);
  };
  const commit = (message: string) => {
    sh("git", "add", "-A");
    sh("git", "-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false", "commit", "-qm", message);
    return sh("git", "rev-parse", "HEAD").out;
  };
  const green = (...args: string[]) => sh("sh", "scripts/green", "ios", ...args);
  const full = (...args: string[]) => {
    const done = Bun.spawnSync(["sh", "scripts/green", "full", ...args], { cwd: dir, env: { ...env, KTRLR_GREEN_INPUTS: "" } });
    return { code: done.exitCode, out: done.stdout.toString().trim() };
  };
  sh("git", "init", "-q");
  writeFileSync(join(dir, ".gitignore"), ".green\n");
  put("app/main.swift", "1");
  put("README.md", "1");
  put("Cargo.toml", '[package]\nversion = "0.1.1"\nedition = "2024"\n');
  return { put, commit, green, full, sh, first: commit("first") };
}

test("with nothing recorded no commit is green", () => {
  const { green } = repo();
  expect(green("base").code).toBe(1);
});

test("a recorded commit stays the base while only other files change", () => {
  const { put, commit, green, first } = repo();
  expect(green("head").out).toBe(first);
  green("record", first);
  put("README.md", "2");
  commit("docs");
  expect(green("base").out).toBe(first);
});

test("a committed or uncommitted change to an input needs a new run", () => {
  const { put, commit, green, first } = repo();
  green("record", first);
  put("app/main.swift", "2");
  expect(green("base").code).toBe(1);
  expect(green("head").code).toBe(1);
  commit("app");
  expect(green("base").code).toBe(1);
  put("app/new.swift", "untracked");
  expect(green("base").code).toBe(1);
});

test("the last release counts as green", () => {
  const { put, commit, green, sh, first } = repo();
  sh("git", "tag", "v0.1.0");
  put("README.md", "2");
  commit("docs");
  expect(green("base").out).toBe(first);
});

test("a release's version bump and its notes leave the full run green", () => {
  const { put, commit, full, first } = repo();
  full("record", first);
  put("Cargo.toml", '[package]\nversion = "0.1.2"\nedition = "2024"\n');
  put("CHANGELOG.md", "## [0.1.2]");
  put("docs/page.md", "new words");
  commit("chore: release v0.1.2");
  expect(full("base").out).toBe(first);
});

test("any other change needs a new full run", () => {
  const { put, commit, full, first } = repo();
  full("record", first);
  put("Cargo.toml", '[package]\nversion = "0.1.1"\nedition = "2021"\n');
  commit("edition");
  expect(full("base").code).toBe(1);
});

test("every file the iPhone core includes from outside its crates is an input", () => {
  const listed = Bun.spawnSync(["sh", join(root, "scripts/ios-inputs")]);
  expect(listed.exitCode).toBe(0);
  const inputs = listed.stdout.toString().trim().split("\n");
  const crates = inputs.filter(path => path.startsWith("crates/"));
  expect(crates).toContain("crates/ktrlr-mobile");
  const covered = (path: string) => inputs.some(input => path === input || path.startsWith(input + "/"));
  const files = (dir: string): string[] =>
    readdirSync(dir).flatMap(name => {
      const path = join(dir, name);
      if (name === "target") return [];
      return statSync(path).isDirectory() ? files(path) : path.endsWith(".rs") ? [path] : [];
    });
  const missing: string[] = [];
  for (const crate of crates) {
    for (const file of files(join(root, crate))) {
      for (const [, included] of readFileSync(file, "utf8").matchAll(/(?:include_(?:str|bytes)!\(|#\[path = )"([^"]+)"/g)) {
        const path = relative(root, resolve(dirname(file), included));
        if (!covered(path)) missing.push(`${relative(root, file)} includes ${path}`);
      }
    }
  }
  expect(missing).toEqual([]);
});
