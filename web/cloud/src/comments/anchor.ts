// Between the rendered document and a thread's anchor: which source lines a selection covers, and where a thread's
// quote sits on the page now. Blocks carry data-source-start/end (src/markdown/render.ts); the DOM is never changed,
// highlights are painted from the rectangles this finds.

import type { Anchor } from "../api";

export const MAX_QUOTE_CHARS = 2000;

const BLOCK = "[data-source-start]";

type Point = { node: Text; offset: number };

function textNodes(root: HTMLElement, within?: Range): Text[] {
  const nodes: Text[] = [];
  const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT, {
    acceptNode: (node) => {
      // A code block's language label and copy button are not the document's text.
      if (node.parentElement?.closest(".code-head")) return NodeFilter.FILTER_REJECT;
      if (within && !within.intersectsNode(node)) return NodeFilter.FILTER_REJECT;
      return NodeFilter.FILTER_ACCEPT;
    },
  });
  for (let node = walker.nextNode(); node; node = walker.nextNode()) nodes.push(node as Text);
  return nodes;
}

/** The first and last visible characters a range covers: a triple-click's range ends at the next block. */
function visibleEnds(range: Range, root: HTMLElement): { start: Point; end: Point } | null {
  let start: Point | null = null;
  let end: Point | null = null;
  for (const node of textNodes(root, range)) {
    const from = node === range.startContainer ? range.startOffset : 0;
    const to = node === range.endContainer ? range.endOffset : node.data.length;
    const part = node.data.slice(from, to);
    const first = part.search(/\S/);
    if (first < 0) continue;
    start ??= { node, offset: from + first };
    end = { node, offset: from + part.trimEnd().length };
  }
  return start && end ? { start, end } : null;
}

/** The source line a point is on: its block's first line plus the line breaks before it in the block. */
function lineAt(point: Point, root: HTMLElement): number | null {
  const block = point.node.parentElement?.closest<HTMLElement>(BLOCK);
  if (!block || !root.contains(block)) return null;
  const first = Number(block.dataset.sourceStart);
  const last = Number(block.dataset.sourceEnd);
  // In a fenced code block the code starts on the line after the fence; count from its <pre>.
  const pre = block.dataset.sourceCodeStart ? block.querySelector("pre") : null;
  const from = pre?.contains(point.node) ? pre : block;
  const base = pre?.contains(point.node) ? Number(block.dataset.sourceCodeStart) : first;
  const before = document.createRange();
  before.setStart(from, 0);
  before.setEnd(point.node, point.offset);
  const breaks = before.toString().split("\n").length - 1;
  return Math.min(Math.max(base + breaks, first), last);
}

/** The anchor for the current selection inside `root`, or why there is none. */
export function selectionAnchor(root: HTMLElement): Anchor | { error: string } | null {
  const selection = window.getSelection();
  if (!selection || selection.isCollapsed || !selection.rangeCount) return null;
  const range = selection.getRangeAt(0);
  if (!root.contains(range.commonAncestorContainer)) return null;
  const ends = visibleEnds(range, root);
  if (!ends) return null;
  const start = lineAt(ends.start, root);
  const end = lineAt(ends.end, root);
  if (start === null || end === null) return null;
  const quote = selection.toString().trim();
  if (!quote) return null;
  if ([...quote].length > MAX_QUOTE_CHARS)
    return { error: `Select at most ${MAX_QUOTE_CHARS} characters to comment on.` };
  return { start_line: Math.min(start, end), end_line: Math.max(start, end), quote };
}

/**
 * The server's rule (crates/cloud-server/src/anchor.rs): letters and digits, lowercased, every other run one space.
 * With `points`, also where each output character came from.
 */
function normalize(nodes: Text[]): { text: string; points: Point[] } {
  let text = "";
  const points: Point[] = [];
  for (const node of nodes) {
    let offset = 0;
    for (const ch of node.data) {
      if (/[\p{L}\p{N}]/u.test(ch)) {
        for (const lower of ch.toLowerCase()) {
          text += lower;
          points.push({ node, offset });
        }
      } else if (text && !text.endsWith(" ")) {
        text += " ";
        points.push({ node, offset });
      }
      offset += ch.length;
    }
    if (text && !text.endsWith(" ")) {
      text += " ";
      points.push({ node, offset: node.data.length });
    }
  }
  return { text, points };
}

export function normalizeQuote(quote: string): string {
  return quote
    .toLowerCase()
    .replace(/[^\p{L}\p{N}]+/gu, " ")
    .trim();
}

/** The blocks whose source lines meet the anchor's, outermost first. */
function blocksFor(root: HTMLElement, anchor: Anchor): HTMLElement[] {
  return [...root.querySelectorAll<HTMLElement>(BLOCK)].filter((block) => {
    const start = Number(block.dataset.sourceStart);
    const end = Number(block.dataset.sourceEnd);
    return start <= anchor.end_line && end >= anchor.start_line;
  });
}

/**
 * Where a thread's quote is on the page now, as boxes relative to `frame`: the quote's text inside the blocks on its
 * lines, or those blocks whole when the rendered text does not hold it (a loose match failed).
 */
export function quoteRects(root: HTMLElement, anchor: Anchor, frame: HTMLElement): DOMRect[] {
  const blocks = blocksFor(root, anchor);
  if (!blocks.length) return [];
  const span = document.createRange();
  span.setStartBefore(blocks[0]!);
  span.setEndAfter(blocks[blocks.length - 1]!);
  const quote = normalizeQuote(anchor.quote);
  const { text, points } = normalize(textNodes(root, span));
  const at = quote ? text.indexOf(quote) : -1;
  if (at >= 0) {
    const first = points[at]!;
    const last = points[at + quote.length - 1]!;
    const range = document.createRange();
    range.setStart(first.node, first.offset);
    range.setEnd(last.node, Math.min(last.offset + 1, last.node.data.length));
    const rects = rectsIn(range, frame);
    if (rects.length) return rects;
  }
  const origin = frame.getBoundingClientRect();
  return blocks
    .filter((block) => !blocks.some((other) => other !== block && other.contains(block)))
    .map((block) => {
      const r = block.getBoundingClientRect();
      return new DOMRect(r.left - origin.left, r.top - origin.top, r.width, r.height);
    });
}

/** The line boxes of a range, relative to `frame`, with empty and duplicate boxes dropped. */
function rectsIn(range: Range, frame: HTMLElement): DOMRect[] {
  const origin = frame.getBoundingClientRect();
  const seen = new Set<string>();
  const rects: DOMRect[] = [];
  for (const rect of range.getClientRects()) {
    if (rect.width < 1 || rect.height < 1) continue;
    const key = `${Math.round(rect.top)}:${Math.round(rect.left)}:${Math.round(rect.width)}`;
    if (seen.has(key)) continue;
    seen.add(key);
    rects.push(
      new DOMRect(rect.left - origin.left, rect.top - origin.top, rect.width, rect.height),
    );
  }
  return rects;
}
