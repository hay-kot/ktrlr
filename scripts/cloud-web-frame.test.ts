import { describe, expect, test } from "bun:test";
import {
  FRAME_MESSAGES_PER_SECOND,
  MAX_FRAME_HEIGHT,
  MIN_FRAME_HEIGHT,
  OFFER_HEIGHT,
  OFFER_WIDTH,
  frameOrigin,
  frameReloaded,
  freshBudget,
  initialFrameHeight,
  nextFrameHeight,
  frameSeen,
  nothingSeen,
  offerPlace,
  parseFrameMessage,
  spendMessage,
} from "../web/cloud/src/comments/frame";

const known = new Set<string>();
const wrap = (message: unknown) => ({ ktrlrComments: JSON.stringify(message) });

describe("the frame's height message", () => {
  test("a finite, non-negative height is read", () => {
    expect(parseFrameMessage(wrap({ type: "height", height: 1834.5 }), known)).toEqual({
      type: "height",
      height: 1834.5,
    });
  });

  test("anything else is dropped", () => {
    for (const height of [-1, "900", null, undefined, [900], { h: 900 }]) {
      expect(parseFrameMessage(wrap({ type: "height", height }), known)).toBeNull();
    }
    // JSON has no Infinity or NaN: they arrive as null.
    expect(parseFrameMessage(wrap({ type: "height", height: Number.POSITIVE_INFINITY }), known)).toBeNull();
    expect(parseFrameMessage({ ktrlrComments: '{"type":"height","height":1e400}' }, known)).toBeNull();
    expect(parseFrameMessage({ height: 900 }, known)).toBeNull();
    expect(parseFrameMessage({ ktrlrComments: "x".repeat(300_000) }, known)).toBeNull();
  });
});

describe("the frame's height", () => {
  const at = (height: number) => nextFrameHeight(initialFrameHeight, height);

  test("the first report sets it, held between the limits", () => {
    expect(at(1200).height).toBe(1200);
    expect(at(10).height).toBe(MIN_FRAME_HEIGHT);
    expect(at(10_000_000).height).toBe(MAX_FRAME_HEIGHT);
    expect(at(1200.4).height).toBe(1200);
  });

  test("a report of zero, a page not laid out yet, changes nothing", () => {
    expect(nextFrameHeight(initialFrameHeight, 0)).toBe(initialFrameHeight);
    const state = at(1200);
    expect(nextFrameHeight(state, 0)).toBe(state);
  });

  test("it follows the page as it grows and shrinks", () => {
    let state = at(1200);
    state = nextFrameHeight(state, 1500);
    expect(state.height).toBe(1500);
    state = nextFrameHeight(state, 2100);
    expect(state.height).toBe(2100);
    state = nextFrameHeight(state, 900);
    expect(state.height).toBe(900);
  });

  test("a page that grows with the frame stops growing it", () => {
    // 100vh plus a 16 px margin: each height the frame takes comes back 16 px taller.
    let state = at(800);
    state = nextFrameHeight(state, 816);
    state = nextFrameHeight(state, 832);
    expect(state.runaway).toBe(false);
    state = nextFrameHeight(state, 848);
    expect(state.runaway).toBe(true);
    expect(state.height).toBe(832);
    state = nextFrameHeight(state, 864);
    expect(state.height).toBe(832);
  });

  test("a shrink ends the guard", () => {
    let state = at(800);
    for (const height of [816, 832, 848]) state = nextFrameHeight(state, height);
    state = nextFrameHeight(state, 600);
    expect(state).toEqual({ height: 600, grewBy: 0, streak: 0, runaway: false });
  });

  test("a reload keeps the height and clears the guard", () => {
    let state = at(800);
    for (const height of [816, 832, 848]) state = nextFrameHeight(state, height);
    expect(frameReloaded(state)).toEqual({ height: 832, grewBy: 0, streak: 0, runaway: false });
  });
});

describe("the frame's message budget", () => {
  test("a second takes the budget's worth and drops the rest", () => {
    let budget = freshBudget;
    let read = 0;
    for (let i = 0; i < FRAME_MESSAGES_PER_SECOND * 3; i++) {
      let ok: boolean;
      [budget, ok] = spendMessage(budget, 5_000 + i);
      if (ok) read++;
    }
    expect(read).toBe(FRAME_MESSAGES_PER_SECOND);
  });

  test("the next second starts a new budget", () => {
    let budget = freshBudget;
    for (let i = 0; i < FRAME_MESSAGES_PER_SECOND; i++) [budget] = spendMessage(budget, 100);
    expect(spendMessage(budget, 999)[1]).toBe(false);
    expect(spendMessage(budget, 1_100)[1]).toBe(true);
  });
});

describe("the Comment button's place", () => {
  const frame = { top: 200, left: 40, width: 600, height: 400 };

  test("it sits under the selection's end, or above it", () => {
    const rect = { x: 100, y: 50, w: 80, h: 18 };
    expect(offerPlace(rect, false, frame, 1000)).toEqual({ top: 200 + 50 + 18 + 6, right: 40 + 180 });
    expect(offerPlace(rect, true, frame, 1000)).toEqual({ top: 200 + 50 - OFFER_HEIGHT - 6, right: 40 + 180 });
  });

  test("a rect outside the frame cannot place it outside the frame", () => {
    for (const rect of [
      { x: -5_000, y: -5_000, w: 0, h: 0 },
      { x: 5_000, y: 5_000, w: 10, h: 10 },
      { x: 1e9, y: -1e9, w: 1e9, h: 1e9 },
    ]) {
      for (const up of [true, false]) {
        const at = offerPlace(rect, up, frame, 1000);
        expect(at.top).toBeGreaterThanOrEqual(frame.top);
        expect(at.top + OFFER_HEIGHT).toBeLessThanOrEqual(frame.top + frame.height);
        expect(at.right - OFFER_WIDTH).toBeGreaterThanOrEqual(frame.left);
        expect(at.right).toBeLessThanOrEqual(frame.left + frame.width);
      }
    }
  });

  test("it stays inside a comments area narrower than the frame", () => {
    const at = offerPlace({ x: 590, y: 10, w: 5, h: 5 }, false, frame, 300);
    expect(at.right).toBe(300);
  });
});

describe("the frame's loads and readies", () => {
  test("one per URL is the page; a second is the page navigating away", () => {
    let seen = frameSeen(nothingSeen, "https://content.test/raw/a");
    expect(seen.navigated).toBe(false);
    seen = frameSeen(seen, "https://content.test/raw/a");
    expect(seen.navigated).toBe(true);
  });

  test("a new URL (a push) starts again, and so does an empty first load", () => {
    let seen = frameSeen(nothingSeen, "");
    seen = frameSeen(seen, "https://content.test/raw/a");
    expect(seen.navigated).toBe(false);
    seen = frameSeen(seen, "https://content.test/raw/b");
    expect(seen.navigated).toBe(false);
  });
});

describe("the frame's origin line", () => {
  test("it names whose page it is and the host it runs on", () => {
    expect(frameOrigin("https://content.example:8443/raw/x", "Ada's page")).toBe(
      "Ada's page, from content.example:8443. Ktrlr Cloud never asks you to sign in inside it.",
    );
    expect(frameOrigin("not a url", "A shared page")).toContain("from another site");
  });
});
