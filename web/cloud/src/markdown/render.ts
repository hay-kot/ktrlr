// Renders a pushed Markdown document to HTML that the reader injects with innerHTML. The text is untrusted (anyone
// with a push token wrote it), so the pipeline is safe by construction rather than sanitized afterwards:
//   - markdown-it parses raw HTML (html: true) only so comments can be told from text; every raw HTML token renders
//     escaped. The details block rule admits exact <details>/<summary> lines and emits those tags itself.
//   - markdown-it's link validator drops javascript:, vbscript: and non-image data: URLs, and the link rule below
//     keeps only web and mail addresses and links to sibling documents.
//   - an image keeps its src only when it is an inline data:image/* URL (see images.ts). Any other src would make
//     every viewer's browser send a request with the viewer's cookie, so the alt text renders as plain text instead.
// The rules follow Hive's githubMarkdown.ts, so a document reads the same as it did there.
import MarkdownIt from "markdown-it";
import type { MarkdownIt as Md, RendererRule, StateBlock, Token } from "markdown-it";
import taskLists from "markdown-it-task-lists";
import { isInlineImage } from "./images";
import { type DocumentLinks, linkTarget, resolveWikilink } from "./links";

/** Highlighted HTML for a fence, or null to keep the escaped `<pre><code>`. */
export type Highlight = (code: string, lang: string) => string | null;

export type Part =
  | { kind: "html"; html: string }
  | { kind: "fence"; lang: string; source: string; lines?: [number, number] };

export type RenderOptions = {
  highlight?: Highlight;
  /** Lines cut off the top before rendering (front matter), so source lines count from the file's first line. */
  lineOffset?: number;
  /** Top-level fences whose lang this accepts become fence parts. */
  isFence?: (lang: string) => boolean;
  links?: DocumentLinks;
};

type Env = {
  sourceLines?: { offset: number; lines: string[] };
  links?: DocumentLinks;
};

const alertTypes = new Map([
  ["NOTE", "Note"],
  ["TIP", "Tip"],
  ["IMPORTANT", "Important"],
  ["WARNING", "Warning"],
  ["CAUTION", "Caution"],
]);

function lineText(state: StateBlock, line: number): string {
  return state.src.slice(state.bMarks[line]! + state.tShift[line]!, state.eMarks[line]).trim();
}

// GitHub allows Markdown inside details. Only the exact, attribute-free tags (plus `open`) pass, and the content
// between them parses as Markdown.
function details(md: Md) {
  md.block.ruler.before(
    "html_block",
    "github_details",
    (state, startLine, endLine, silent) => {
      const opening = lineText(state, startLine).match(/^<details(?:\s+(open))?\s*>$/i);
      if (!opening) return false;

      let depth = 1;
      let closeLine = startLine + 1;
      for (; closeLine < endLine; closeLine++) {
        const line = lineText(state, closeLine);
        if (/^<details(?:\s+open)?\s*>$/i.test(line)) depth++;
        if (/^<\/details\s*>$/i.test(line) && --depth === 0) break;
      }
      if (closeLine >= endLine) return false;
      if (silent) return true;

      const open = state.push("github_details_open", "details", 1);
      open.map = [startLine, closeLine + 1];
      if (opening[1]) open.attrSet("open", "");

      let contentLine = startLine + 1;
      const summary =
        contentLine < closeLine
          ? lineText(state, contentLine).match(/^<summary>(.*?)<\/summary\s*>$/i)
          : null;
      if (summary) {
        state.push("github_summary_open", "summary", 1);
        const inline = state.push("inline", "", 0);
        inline.content = summary[1]!;
        inline.children = [];
        state.push("github_summary_close", "summary", -1);
        contentLine++;
      }

      if (contentLine < closeLine) state.md.block.tokenize(state, contentLine, closeLine);
      state.push("github_details_close", "details", -1);
      state.line = closeLine + 1;
      return true;
    },
    { alt: ["paragraph", "reference", "blockquote", "list"] },
  );
}

function removeHtmlComments(tokens: Token[]) {
  for (let index = tokens.length - 1; index >= 0; index--) {
    const token = tokens[index]!;
    if (
      (token.type === "html_block" || token.type === "html_inline") &&
      /^<!--[\s\S]*-->$/.test(token.content.trim())
    ) {
      tokens.splice(index, 1);
      continue;
    }
    if (token.children) removeHtmlComments(token.children);
  }
}

// CommonMark parses `> [!NOTE]` as a blockquote; this promotes it to GitHub's alert block.
function alertsAndComments(md: Md) {
  details(md);
  md.core.ruler.push("github_alerts_and_comments", (state) => {
    removeHtmlComments(state.tokens);

    for (let index = 0; index < state.tokens.length - 2; index++) {
      const open = state.tokens[index]!;
      const paragraph = state.tokens[index + 1]!;
      const inline = state.tokens[index + 2]!;
      if (
        open.type !== "blockquote_open" ||
        paragraph.type !== "paragraph_open" ||
        inline.type !== "inline"
      )
        continue;

      const match = inline.content.match(/^\[!(NOTE|TIP|IMPORTANT|WARNING|CAUTION)\](?:\n|$)/);
      if (!match) continue;

      const type = match[1]!;
      const label = alertTypes.get(type)!;
      open.tag = "div";
      open.attrSet("class", `markdown-alert markdown-alert-${type.toLowerCase()}`);

      let depth = 1;
      for (let closeIndex = index + 1; closeIndex < state.tokens.length; closeIndex++) {
        const token = state.tokens[closeIndex]!;
        if (token.type === "blockquote_open") depth++;
        if (token.type === "blockquote_close" && --depth === 0) {
          token.tag = "div";
          break;
        }
      }

      const titleOpen = new state.Token("paragraph_open", "p", 1);
      titleOpen.attrSet("class", "markdown-alert-title");
      const title = new state.Token("inline", "", 0);
      title.content = label;
      title.children = [];
      md.inline.parse(label, md, state.env, title.children);
      const titleClose = new state.Token("paragraph_close", "p", -1);
      state.tokens.splice(index + 1, 0, titleOpen, title, titleClose);

      inline.content = inline.content.slice(match[0].length);
      inline.children = [];
      md.inline.parse(inline.content, md, state.env, inline.children);
      index += 3;
    }
  });
}

// A block's map runs past its trailing blank lines; a comment anchored to it should not.
function sourceRange(token: Token, env: Env): [number, number] | null {
  const source = env.sourceLines;
  if (!source || !token.map) return null;
  const [first, last] = token.map;
  let end = last;
  while (end > first + 1 && !source.lines[end - 1]?.trim()) end--;
  return [first + 1 + source.offset, end + source.offset];
}

function sourceAttrs(token: Token, env: Env): string {
  const range = sourceRange(token, env);
  return range ? ` data-source-start="${range[0]}" data-source-end="${range[1]}"` : "";
}

// Every block carries data-source-start/end (1-based, inclusive, counted in the pushed file): comment threads
// anchor to them. Opening tags and rules print token.attrs; code and raw HTML blocks get theirs in their own rules.
function sourceLineAttrs(md: Md) {
  md.core.ruler.push("source_lines", (state) => {
    const env = state.env as Env;
    if (!env.sourceLines) return;
    for (const token of state.tokens) {
      if (token.nesting !== 1 && token.type !== "hr") continue;
      const range = sourceRange(token, env);
      if (!range) continue;
      token.attrSet("data-source-start", String(range[0]));
      token.attrSet("data-source-end", String(range[1]));
    }
  });
}

function inlineImagesOnly(md: Md) {
  const keep = md.renderer.rules.image!;
  md.renderer.rules.image = (tokens, index, options, env, self) => {
    const token = tokens[index]!;
    if (isInlineImage(String(token.attrGet("src") ?? "")))
      return keep(tokens, index, options, env, self);
    const alt = self.renderInlineAsText(token.children ?? [], options, env);
    return md.utils.escapeHtml(alt);
  };
}

function wikilinks(md: Md) {
  md.inline.ruler.before("link", "wikilink", (state, silent) => {
    if (!(state.env as Env).links) return false;
    const start = state.pos;
    const src = state.src;
    if (src.charCodeAt(start) !== 0x5b || src.charCodeAt(start + 1) !== 0x5b) return false;
    const end = src.indexOf("]]", start + 2);
    if (end < 0) return false;
    const inner = src.slice(start + 2, end);
    if (inner.includes("\n") || inner.includes("[")) return false;
    // A table cell has lost the backslash of `\|` by now, and Obsidian writes a bare `|`, so both split.
    const alias = /\\?\|/.exec(inner);
    const target = (alias ? inner.slice(0, alias.index) : inner).trim();
    const label = alias ? inner.slice(alias.index + alias[0].length).trim() : "";
    if (!target) return false;
    if (!silent) {
      const token = state.push("wikilink", "", 0);
      token.content = label || target;
      token.meta = { target };
    }
    state.pos = end + 2;
    return true;
  });
  md.renderer.rules.wikilink = (tokens, index, _options, env) => {
    const token = tokens[index]!;
    const label = md.utils.escapeHtml(token.content);
    const links = (env as Env).links;
    const href = links
      ? resolveWikilink((token.meta as { target: string }).target, links.siblings)
      : null;
    if (!href) return `<span class="wikilink is-broken">${label}</span>`;
    return `<a class="wikilink" href="${md.utils.escapeHtml(href)}" data-document-link>${label}</a>`;
  };
}

// Every link is rewritten: web and mail addresses open in a new tab, a sibling document opens in the reader, and
// anything else (a path in the pushing machine's checkout) keeps its text but loses its href.
function documentLinks(md: Md) {
  md.renderer.rules.link_open = (tokens, index, options, env, self) => {
    const token = tokens[index]!;
    const href = String(token.attrGet("href") ?? "");
    const links = (env as Env).links;
    const target = links
      ? linkTarget(href, links)
      : /^(https?:|mailto:)/i.test(href)
        ? ({ kind: "external", href } as const)
        : null;
    token.attrs = (token.attrs ?? []).filter(([name]) => name !== "href");
    if (target?.kind === "external") {
      token.attrSet("href", target.href);
      token.attrSet("target", "_blank");
      token.attrSet("rel", "noopener noreferrer");
    } else if (target?.kind === "document") {
      token.attrSet("href", target.href);
      token.attrSet("data-document-link", "");
    } else {
      token.attrSet("class", "dead-link");
    }
    return self.renderToken(tokens, index, options);
  };
}

// markdown-it binds its highlight hook once, so the one a render was given is held for that synchronous call.
// An empty string makes markdown-it keep its escaped <pre><code class="language-x">.
let activeHighlight: Highlight | null = null;

function withHighlight<T>(highlight: Highlight | undefined, render: () => T): T {
  const previous = activeHighlight;
  activeHighlight = highlight ?? null;
  try {
    return render();
  } finally {
    activeHighlight = previous;
  }
}

const md = new MarkdownIt({
  html: true,
  linkify: true,
  breaks: true,
  highlight: (code, lang) => activeHighlight?.(code, lang) ?? "",
})
  .use(taskLists)
  .use(alertsAndComments)
  .use(sourceLineAttrs)
  .use(wikilinks)
  .use(documentLinks)
  .use(inlineImagesOnly);

// The reader's click handler finds this button and copies the sibling <pre>'s text.
export const COPY_BUTTON_CLASS = "code-copy";
const copyButton = `<button type="button" class="${COPY_BUTTON_CLASS}" aria-label="Copy code">copy</button>`;

// A fence's range includes its opening line; data-source-code-start names the line its code starts on.
function codeSourceAttrs(token: Token, env: Env): string {
  const range = sourceRange(token, env);
  if (!range) return "";
  const codeStart = token.type === "fence" ? ` data-source-code-start="${range[0] + 1}"` : "";
  return ` data-source-start="${range[0]}" data-source-end="${range[1]}"${codeStart}`;
}

function codeLabel(token: Token): string {
  const lang = fenceLang(token);
  return lang ? `<span class="code-lang">${md.utils.escapeHtml(lang)}</span>` : "";
}

function withCopyButton(rule: RendererRule): RendererRule {
  return (tokens, index, options, env, self) => {
    const token = tokens[index]!;
    return `<div class="code-block"${codeSourceAttrs(token, env as Env)}><div class="code-head">${codeLabel(token)}${copyButton}</div>${rule(tokens, index, options, env, self)}</div>`;
  };
}
md.renderer.rules.fence = withCopyButton(md.renderer.rules.fence!);
md.renderer.rules.code_block = withCopyButton(md.renderer.rules.code_block!);

const escapedHtml = (tokens: Token[], index: number) => md.utils.escapeHtml(tokens[index]!.content);
md.renderer.rules.html_block = (tokens, index, _options, env) => {
  const attrs = sourceAttrs(tokens[index]!, env as Env);
  return attrs ? `<div${attrs}>${escapedHtml(tokens, index)}</div>` : escapedHtml(tokens, index);
};
md.renderer.rules.html_inline = (tokens, index) => {
  const content = tokens[index]!.content;
  // markdown-it-task-lists emits this fixed checkbox as an HTML token; it holds nothing the author controls.
  if (
    /^<input class="task-list-item-checkbox"(?: checked="")? disabled="" type="checkbox">$/.test(
      content,
    )
  )
    return content;
  return escapedHtml(tokens, index);
};

/** The first word of a fence's info string, lowercased. */
function fenceLang(token: Token): string {
  return token.info.trim().split(/\s+/, 1)[0]!.toLowerCase();
}

/**
 * The document body as HTML parts, with each top-level fence that `isFence` accepts split out as its own part so
 * the reader can mount a component there.
 */
export function renderMarkdown(src: string, options: RenderOptions = {}): Part[] {
  if (!src.trim()) return [];
  return withHighlight(options.highlight, () => {
    const env: Env = {
      sourceLines: { offset: options.lineOffset ?? 0, lines: src.split(/\r?\n/) },
    };
    if (options.links) env.links = options.links;
    const tokens = md.parse(src, env);
    const parts: Part[] = [];
    let htmlStart = 0;

    for (let index = 0; index < tokens.length; index++) {
      const token = tokens[index]!;
      if (token.type !== "fence" || token.level !== 0) continue;
      const lang = fenceLang(token);
      if (!lang || !options.isFence?.(lang)) continue;

      const html = md.renderer.render(tokens.slice(htmlStart, index), md.options, env);
      if (html) parts.push({ kind: "html", html });
      const lines = sourceRange(token, env);
      parts.push(
        lines
          ? { kind: "fence", lang, source: token.content, lines }
          : { kind: "fence", lang, source: token.content },
      );
      htmlStart = index + 1;
    }

    const html = md.renderer.render(tokens.slice(htmlStart), md.options, env);
    if (html) parts.push({ kind: "html", html });
    return parts;
  });
}

/** The code block a fence part shows when its component cannot render it: the same markup a code fence gets. */
export function renderFenceSource(
  part: Extract<Part, { kind: "fence" }>,
  highlight?: Highlight,
): string {
  const longestRun = Math.max(0, ...(part.source.match(/`+/g) ?? []).map((run) => run.length));
  const fence = "`".repeat(Math.max(3, longestRun + 1));
  const [html] = renderMarkdown(`${fence}${part.lang}\n${part.source}${fence}\n`, {
    highlight,
    lineOffset: part.lines ? part.lines[0] - 1 : 0,
  });
  return html?.kind === "html" ? html.html : "";
}
