import { createSignal } from "solid-js";
import type { HighlighterCore } from "shiki/core";
import type { Highlight } from "./render";

// Aliases the grammars do not declare themselves. Shiki already knows sh, shell, zsh, ts, js, yml, md, py and rs.
const extraAliases: Record<string, string> = {
  golang: "go",
  jsonc: "json",
  json5: "json",
  patch: "diff",
  htm: "html",
  svg: "xml",
  conf: "ini",
  console: "bash",
};

// Dynamic imports keep about a megabyte of grammars out of the first load: nothing pays for them until a
// document with a code block opens.
function loadLanguages() {
  return Promise.all([
    import("shiki/langs/bash.mjs"),
    import("shiki/langs/go.mjs"),
    import("shiki/langs/typescript.mjs"),
    import("shiki/langs/tsx.mjs"),
    import("shiki/langs/javascript.mjs"),
    import("shiki/langs/jsx.mjs"),
    import("shiki/langs/json.mjs"),
    import("shiki/langs/yaml.mjs"),
    import("shiki/langs/toml.mjs"),
    import("shiki/langs/markdown.mjs"),
    import("shiki/langs/html.mjs"),
    import("shiki/langs/css.mjs"),
    import("shiki/langs/sql.mjs"),
    import("shiki/langs/python.mjs"),
    import("shiki/langs/rust.mjs"),
    import("shiki/langs/diff.mjs"),
    import("shiki/langs/dockerfile.mjs"),
    import("shiki/langs/ini.mjs"),
    import("shiki/langs/xml.mjs"),
    import("shiki/langs/swift.mjs"),
  ]).then((modules) => modules.flatMap((m) => m.default));
}

const CACHE_LIMIT = 200;
const SLICE_MS = 12;
const BUMP_EVERY_MS = 150;

let highlighter: HighlighterCore | null = null;
let loading: Promise<void> | null = null;
const loaded = new Set<string>();
const [ready, setReady] = createSignal(false);
const [version, setVersion] = createSignal(0);

const cache = new Map<string, string | null>();
const queue = new Map<string, { code: string; lang: string }>();
let touched = new Set<string>();
let scheduled = false;
let lastBump = 0;

/**
 * Loads Shiki once. Oniguruma, not Shiki's JavaScript regex engine: Hive found the JavaScript engine backtracks
 * catastrophically on some grammars (a one-line Go struct with a block comment froze the page for seconds).
 * A failed load leaves every block unhighlighted, which still reads.
 */
function load(): Promise<void> {
  loading ??= (async () => {
    const [{ createHighlighterCore }, { createOnigurumaEngine }, dark, light, langs] =
      await Promise.all([
        import("shiki/core"),
        import("shiki/engine/oniguruma"),
        import("shiki/themes/github-dark-default.mjs"),
        import("shiki/themes/github-light-default.mjs"),
        loadLanguages(),
      ]);
    highlighter = await createHighlighterCore({
      themes: [dark.default, light.default],
      langs,
      engine: createOnigurumaEngine(import("shiki/wasm")),
    });
    for (const lang of highlighter.getLoadedLanguages()) loaded.add(lang);
    setReady(true);
  })().catch((error: unknown) => {
    console.warn("syntax highlighting is unavailable", error);
  });
  return loading;
}

function remember(key: string, html: string | null) {
  for (const old of cache.keys()) {
    if (cache.size < CACHE_LIMIT) break;
    if (!touched.has(old)) cache.delete(old);
  }
  cache.set(key, html);
}

function compute(code: string, lang: string): string | null {
  try {
    // Both themes at once, as --shiki-dark and --shiki-light on each token: the stylesheet picks one by the
    // colour scheme, so a switch costs no render. The fence's trailing newline would be a blank last line.
    return highlighter!.codeToHtml(code.replace(/\n$/, ""), {
      lang,
      themes: { dark: "github-dark-default", light: "github-light-default" },
      defaultColor: false,
    });
  } catch {
    return null;
  }
}

function drain(budgetMs: number) {
  const started = performance.now();
  for (const [key, job] of queue) {
    queue.delete(key);
    remember(key, compute(job.code, job.lang));
    if (performance.now() - started >= budgetMs) break;
  }
  const now = performance.now();
  if (queue.size === 0 || now - lastBump >= BUMP_EVERY_MS) {
    lastBump = now;
    touched = new Set();
    setVersion((v) => v + 1);
  }
}

function schedule() {
  if (scheduled) return;
  scheduled = true;
  requestAnimationFrame(() => {
    scheduled = false;
    drain(SLICE_MS);
    if (queue.size) schedule();
  });
}

/**
 * Shiki's HTML for a block the cache holds, or null so the renderer keeps its escaped output. Highlighting never
 * runs inside a render: a miss joins a queue that drains in frame slices, and a memo that called this re-runs as
 * results land, so a document with dozens of blocks never freezes the page.
 */
export const highlight: Highlight = (code, lang) => {
  // Read before any early return, so a memo that asked before the engine loaded hears when it has.
  void version();
  if (!ready() || !highlighter) {
    void load();
    return null;
  }
  const alias = lang.trim().toLowerCase();
  const resolved = extraAliases[alias] ?? alias;
  if (!loaded.has(resolved)) return null;
  const key = `${resolved}\0${code}`;
  touched.add(key);
  const hit = cache.get(key);
  if (hit !== undefined) {
    cache.delete(key);
    cache.set(key, hit);
    return hit;
  }
  if (!queue.has(key)) queue.set(key, { code, lang: resolved });
  schedule();
  return null;
};
