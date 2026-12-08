import type { Anchor, Thread } from "../api";

// What the comment script in a shared HTML page (web/page-comments/comments.js) says to this reader. The page runs
// scripts of its own in the same world as that script, so every message is untrusted: it is checked field by field,
// with the same limits as the Drive view (src/drive_view/web/bridge.rs), and it may only change what this reader
// shows for the document. Nothing here calls the API.

const MAX_MESSAGE = 256 * 1024;
const MAX_QUOTE = 64 * 1024;
const MAX_SELECTOR = 1024;
const MAX_CONTEXT = 64;
const MAX_ID = 128;
const MAX_TAG = 32;

export type FrameRect = { x: number; y: number; w: number; h: number };

export type FrameSelection = {
  anchor: Anchor;
  rect: FrameRect;
  up: boolean;
};

export type FrameMessage =
  | { type: "ready" }
  | { type: "selection"; selection: FrameSelection | null }
  | { type: "placed"; placed: Map<string, number>; outdated: Set<string> }
  | { type: "mark"; id: string }
  | { type: "key" }
  | { type: "height"; height: number }
  | { type: "ignored" };

const isRecord = (v: unknown): v is Record<string, unknown> =>
  typeof v === "object" && v !== null && !Array.isArray(v);

const text = (v: unknown, max: number): string | null =>
  v === undefined ? "" : typeof v === "string" && v.length <= max ? v : null;

const number = (v: unknown): number | null =>
  typeof v === "number" && Number.isFinite(v) ? v : null;

function rectOf(v: unknown): FrameRect | null {
  if (!isRecord(v)) return null;
  const [x, y, w, h] = [number(v.x), number(v.y), number(v.w), number(v.h)];
  return x === null || y === null || w === null || h === null ? null : { x, y, w, h };
}

function selectionOf(m: Record<string, unknown>): FrameSelection | null | undefined {
  const quote = text(m.quote, MAX_QUOTE);
  if (quote === null) return undefined;
  if (!quote.trim()) return null;
  const prefix = text(m.prefix, MAX_CONTEXT * 4);
  const suffix = text(m.suffix, MAX_CONTEXT * 4);
  const selector = text(m.selector, MAX_SELECTOR);
  const tag = text(m.tag, MAX_TAG);
  const rect = rectOf(m.rect);
  if (prefix === null || suffix === null || selector === null || tag === null || !rect) {
    return undefined;
  }
  const anchor: Anchor = { start_line: 0, end_line: 0, quote };
  // The server keeps at most 64 characters of context: the end of a prefix, the start of a suffix.
  if (prefix) anchor.prefix = [...prefix].slice(-MAX_CONTEXT).join("");
  if (suffix) anchor.suffix = [...suffix].slice(0, MAX_CONTEXT).join("");
  if (selector) anchor.selector = selector;
  if (/^[A-Za-z0-9-]+$/.test(tag)) anchor.tag = tag.toLowerCase();
  return { anchor, rect, up: m.up === true };
}

const idOf = (v: unknown, known: ReadonlySet<string>): string | null =>
  typeof v === "string" && v.length <= MAX_ID && known.has(v) ? v : null;

/**
 * Reads one `message` event's data. `known` holds the ids of the threads shown for this document. Returns null for
 * anything that is not a well-formed message from the script.
 */
export function parseFrameMessage(data: unknown, known: ReadonlySet<string>): FrameMessage | null {
  if (!isRecord(data)) return null;
  const raw = data.ktrlrComments;
  if (typeof raw !== "string" || raw.length > MAX_MESSAGE) return null;
  let m: unknown;
  try {
    m = JSON.parse(raw);
  } catch {
    return null;
  }
  if (!isRecord(m)) return null;
  switch (m.type) {
    case "ready":
      return { type: "ready" };
    case "selection": {
      const selection = selectionOf(m);
      return selection === undefined ? null : { type: "selection", selection };
    }
    case "placed": {
      if (!Array.isArray(m.placed) || !Array.isArray(m.outdated)) return null;
      if (m.placed.length > known.size || m.outdated.length > known.size) return null;
      const placed = new Map<string, number>();
      for (const entry of m.placed) {
        if (!isRecord(entry)) return null;
        const id = idOf(entry.id, known);
        const y = number(entry.y);
        if (id === null || y === null) return null;
        placed.set(id, y);
      }
      const outdated = new Set<string>();
      for (const value of m.outdated) {
        const id = idOf(value, known);
        if (id === null) return null;
        outdated.add(id);
      }
      return { type: "placed", placed, outdated };
    }
    case "mark": {
      const id = idOf(m.id, known);
      return id === null ? null : { type: "mark", id };
    }
    case "key":
      return m.key === "c" ? { type: "key" } : null;
    case "height": {
      const height = number(m.height);
      return height === null || height < 0 ? null : { type: "height", height };
    }
    // Pick mode is not offered in the cloud reader.
    case "element":
    case "pickEnd":
      return { type: "ignored" };
    default:
      return null;
  }
}

/** The comments the frame draws: open, anchored threads. */
export function shownComments(threads: Thread[], active: string | null) {
  return threads.map((t) => ({
    id: t.id,
    quote: t.anchor!.quote,
    anchor: {
      selector: t.anchor!.selector ?? "",
      tag: t.anchor!.tag ?? "",
      prefix: t.anchor!.prefix ?? "",
      suffix: t.anchor!.suffix ?? "",
    },
    active: t.id === active,
  }));
}

function themeColor(name: string, fallback: string): string {
  return getComputedStyle(document.documentElement).getPropertyValue(name).trim() || fallback;
}

/** Calls the script in the frame. The frame has an opaque origin, so only "*" reaches it. */
export function callFrame(
  frame: HTMLIFrameElement | null,
  call: "show" | "scrollTo",
  arg: unknown,
) {
  frame?.contentWindow?.postMessage({ ktrlrCommentsCall: call, args: [arg] }, "*");
}

export function showInFrame(
  frame: HTMLIFrameElement | null,
  threads: Thread[],
  active: string | null,
) {
  callFrame(frame, "show", {
    comments: shownComments(threads, active),
    // comments.js draws marks at 0.4 and 0.55 opacity over the page, so it needs opaque colours: --amber-tint is
    // already 13% alpha and came out near invisible. The page is the author's, usually white, in either scheme.
    colors: {
      mark: themeColor("--amber", "currentColor"),
      active: themeColor("--amber-deep", "currentColor"),
    },
  });
}

// The frame's height follows the page (t-mutxnn5x), within limits: a page can ask for any number, so the reader holds
// it between these.
export const MIN_FRAME_HEIGHT = 160;
export const MAX_FRAME_HEIGHT = 50_000;
/** Growths of the same size in a row that mark a page whose height follows the frame's (100vh plus a margin). */
const RUNAWAY_STREAK = 3;

export type FrameHeight = {
  /** What the frame is set to; null until the page reports. */
  height: number | null;
  /** The last growth, and how many growths of that size came in a row. */
  grewBy: number;
  streak: number;
  /** The page grows whenever the frame does: the frame keeps its height and the page scrolls inside it. */
  runaway: boolean;
};

export const initialFrameHeight: FrameHeight = {
  height: null,
  grewBy: 0,
  streak: 0,
  runaway: false,
};

/**
 * The frame's next height for a height the page reported. It clamps the value, and it stops growing once the page
 * grew by the same amount RUNAWAY_STREAK times in a row: each time the frame took the height, the page answered
 * with that much more. A shrink always applies and ends the guard.
 */
export function nextFrameHeight(state: FrameHeight, reported: number): FrameHeight {
  // Zero is a page not laid out yet: it would shrink the frame to its least and back.
  if (reported <= 0) return state;
  const height = Math.round(Math.min(MAX_FRAME_HEIGHT, Math.max(MIN_FRAME_HEIGHT, reported)));
  if (state.height === null || height < state.height) {
    return { height, grewBy: 0, streak: 0, runaway: false };
  }
  if (height === state.height || state.runaway) return state;
  const grewBy = height - state.height;
  const streak = grewBy === state.grewBy ? state.streak + 1 : 1;
  if (streak >= RUNAWAY_STREAK) return { ...state, grewBy, streak, runaway: true };
  return { height, grewBy, streak, runaway: false };
}

/** A reload of the page (a push) keeps the height, so the reader does not jump, and gives the page a fresh guard. */
export function frameReloaded(state: FrameHeight): FrameHeight {
  return { height: state.height, grewBy: 0, streak: 0, runaway: false };
}

// A page's script can post as often as it likes, and every message is parsed and may re-render the reader (audit
// L8). Past this many in one second the rest of that second is dropped. Height reports on a resize come at most once
// a frame, so a page that behaves stays well under it.
export const FRAME_MESSAGES_PER_SECOND = 120;

export type MessageBudget = { start: number; count: number };

export const freshBudget: MessageBudget = { start: Number.NEGATIVE_INFINITY, count: 0 };

/** Spends one message at `now` (ms). Returns the new budget and whether the message may be read. */
export function spendMessage(budget: MessageBudget, now: number): [MessageBudget, boolean] {
  if (now - budget.start >= 1000) return [{ start: now, count: 1 }, true];
  if (budget.count >= FRAME_MESSAGES_PER_SECOND) return [budget, false];
  return [{ start: budget.start, count: budget.count + 1 }, true];
}

/** The Comment button's size (comments.css `.comment-offer`), and how far it sits from the selection. */
export const OFFER_WIDTH = 96;
export const OFFER_HEIGHT = 28;
const OFFER_GAP = 6;

/** A box in the comments area's coordinates. */
export type Box = { top: number; left: number; width: number; height: number };

const clamp = (v: number, low: number, high: number) =>
  Math.max(low, Math.min(v, Math.max(low, high)));

/**
 * Where the Comment button goes for a selection the page reported: above or below the selection's end, held inside
 * the frame's box (`frame`) and the comments area (`areaWidth`) wide. The rect is the page's word, so without the
 * clamp a page could put the button anywhere over the reader (audit L8). Returns the button's top and its right
 * edge, which is where the composer lines up too.
 */
export function offerPlace(
  selection: FrameRect,
  up: boolean,
  frame: Box,
  areaWidth: number,
): { top: number; right: number } {
  const top =
    frame.top +
    (up ? selection.y - OFFER_HEIGHT - OFFER_GAP : selection.y + selection.h + OFFER_GAP);
  const right = frame.left + selection.x + selection.w;
  const maxRight = Math.min(frame.left + frame.width, areaWidth);
  return {
    top: clamp(top, Math.max(0, frame.top), frame.top + frame.height - OFFER_HEIGHT),
    right: clamp(right, Math.max(0, frame.left) + OFFER_WIDTH, maxRight),
  };
}

/**
 * What the frame did since the reader set its URL, counted for one signal: its `load` events, or the `ready` the
 * comment bridge posts once per page. A shared page may navigate its own frame (a sandboxed frame always can), and
 * the next page would sit inside the app under its header (audit M4). The app's CSP lets the frame load only the
 * usercontent origin, so the next page is another shared page, with a bridge of its own: its `ready` comes before its
 * `load`. The reader sets the URL and expects one of each; a second at the same URL is the page going somewhere else,
 * and the reader takes the frame away. A new URL (a push) starts again.
 */
export type FrameSeen = { src: string; count: number; navigated: boolean };

export const nothingSeen: FrameSeen = { src: "", count: 0, navigated: false };

export function frameSeen(state: FrameSeen, src: string): FrameSeen {
  if (src !== state.src) return { src, count: 1, navigated: false };
  return { src, count: state.count + 1, navigated: true };
}

/** Comments sends this on the frame when it sees the page navigate; the reader then takes the frame away. */
export const FRAME_NAVIGATED = "ktrlr-frame-navigated";

/** The line above a shared HTML page that says whose page it is and where it runs, so a sign-in form in it reads as
 * the page's, not the app's. */
export function frameOrigin(frameUrl: string, whose: string): string {
  let host = "another site";
  try {
    host = new URL(frameUrl).host;
  } catch {
    // An unparsable URL never comes from the server; the line still warns.
  }
  return `${whose}, from ${host}. Ktrlr Cloud never asks you to sign in inside it.`;
}
