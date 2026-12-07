import { expect, test } from "bun:test";
import { readFileSync } from "node:fs";

// The reader's HTML comment script, run without a page: it then only exposes its pure core.
const source = readFileSync(new URL("../src/drive_view/web/comments.js", import.meta.url), "utf8");
const root: Record<string, any> = {};
new Function("window", source)(root);
const { buildIndex, locate, context, CONTEXT } = root.ktrlrCommentsCore;

test("the page's text collapses white space as a selection reads it, across text runs", () => {
  const ix = buildIndex([{ text: "\n  Pro plan\n   " }, { text: " " }, { text: "$20/mo  " }, { text: "per seat" }]);
  expect(ix.text).toBe("Pro plan $20/mo per seat");
});

test("a position maps back to its text run and offset, and forward again", () => {
  const ix = buildIndex([{ text: "  ab  " }, { text: "c\nd" }]);
  expect(ix.text).toBe("ab c d");
  expect(ix.back(0)).toEqual({ piece: 0, offset: 2 });
  expect(ix.back(3)).toEqual({ piece: 1, offset: 0 });
  expect(ix.back(5)).toEqual({ piece: 1, offset: 2 });
  expect(ix.back(6)).toBeNull();
  expect(ix.forward(1, 0)).toBe(3);
  expect(ix.forward(0, 0)).toBe(0);
});

test("a quote found once is taken, and a quote not found is outdated, never guessed", () => {
  const text = "Pricing Pro plan $20/mo per seat";
  expect(locate(text, "Pro  plan\n$20", "", "")).toEqual({ start: 8, end: 20 });
  expect(locate(text, "Pro plan $25", "", "")).toBeNull();
  expect(locate(text, "", "", "")).toBeNull();
});

test("context tells apart a quote that occurs more than once", () => {
  const text = "Basic: per seat. Team: per seat. Enterprise: per seat.";
  const team = text.indexOf("per seat", 10);
  expect(locate(text, "per seat", "Team:", " Enterprise")).toEqual({ start: team, end: team + 8 });
  expect(locate(text, "per seat", "", "")?.start, "no context: the first, as the daemon counts lines").toBe(text.indexOf("per seat"));
  expect(locate(text, "per seat", "Nothing like it", "zzz"), "context that matches none").toBeNull();
});

test("context survives an edit around the quote: the best match wins", () => {
  const before = "Intro. Team plan: per seat, billed monthly. Other plan: per seat, billed yearly.";
  const start = before.indexOf("per seat");
  const { prefix, suffix } = context(before, start, start + 8);
  expect(prefix.length).toBeLessThanOrEqual(CONTEXT);
  const after = "Intro, rewritten. Other plan: per seat, billed yearly. Team plan: per seat, billed monthly.";
  const moved = after.lastIndexOf("per seat");
  expect(locate(after, "per seat", prefix, suffix)).toEqual({ start: moved, end: moved + 8 });
});

test("keep limits the search to the commented element", () => {
  const text = "per seat here and per seat there";
  const second = text.lastIndexOf("per seat");
  expect(locate(text, "per seat", "", "", (i: number) => i > 10)).toEqual({ start: second, end: second + 8 });
  expect(locate(text, "per seat", "", "", () => false)).toBeNull();
});
