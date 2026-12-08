import { describe, expect, test } from "bun:test";
import {
  MAX_FRAME_HEIGHT,
  MIN_FRAME_HEIGHT,
  frameReloaded,
  initialFrameHeight,
  nextFrameHeight,
  parseFrameMessage,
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
