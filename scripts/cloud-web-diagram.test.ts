import { describe, expect, test } from "bun:test";
import { type FullPage, fullPage } from "../web/cloud/src/diagram/fullpage";
import {
  INLINE_MAX_HEIGHT,
  INLINE_MIN_SCALE,
  MAX_SCALE,
  MIN_SCALE,
  PADDING,
  canPan,
  clamp,
  fit,
  inline,
  panBy,
  stepIn,
  stepOut,
  zoomAt,
} from "../web/cloud/src/diagram/view";

const wide = { width: 2400, height: 300 };
const small = { width: 200, height: 100 };
const window = { width: 1280, height: 800 };

describe("diagram view", () => {
  test("fit shows the whole diagram centred and never enlarges a small one", () => {
    const view = fit(wide, window);
    expect(view.scale).toBeCloseTo((1280 - 2 * PADDING) / 2400);
    expect(view.x).toBeCloseTo(PADDING);
    expect(view.y).toBeCloseTo((800 - 300 * view.scale) / 2);
    expect(fit(small, window)).toEqual({ scale: 1, x: 540, y: 350 });
  });

  test("inline, a wide diagram stops shrinking at the least scale and pans instead", () => {
    const { view, height } = inline(wide, 700);
    expect(view.scale).toBe(INLINE_MIN_SCALE);
    expect(view.x).toBe(PADDING);
    expect(canPan(view, wide, { width: 700, height })).toBe(true);
    const tall = inline({ width: 400, height: 3000 }, 700);
    expect(tall.height).toBe(INLINE_MAX_HEIGHT);
  });

  test("a drag pans and stops at the diagram's edge", () => {
    const viewport = { width: 700, height: 300 };
    const start = inline(wide, 700).view;
    const right = panBy(start, { x: 500, y: 0 }, wide, viewport);
    expect(right.x).toBe(PADDING);
    const far = panBy(start, { x: -100000, y: 0 }, wide, viewport);
    expect(far.x).toBe(700 - wide.width * start.scale - PADDING);
  });

  test("a diagram that fits does not move when dragged", () => {
    const view = fit(small, window);
    expect(canPan(view, small, window)).toBe(false);
    expect(panBy(view, { x: 80, y: 80 }, small, window)).toEqual(view);
  });

  test("zooming keeps the point under the pointer in place", () => {
    const view = { scale: 1, x: -400, y: -100 };
    const at = { x: 300, y: 200 };
    const zoomed = zoomAt(view, 2, at, { width: 4000, height: 3000 }, window);
    const before = { x: (at.x - view.x) / view.scale, y: (at.y - view.y) / view.scale };
    const after = { x: (at.x - zoomed.x) / zoomed.scale, y: (at.y - zoomed.y) / zoomed.scale };
    expect(after.x).toBeCloseTo(before.x);
    expect(after.y).toBeCloseTo(before.y);
  });

  test("zoom holds its limits and the buttons stop at both ends", () => {
    expect(zoomAt(fit(small, window), 100, { x: 0, y: 0 }, small, window).scale).toBe(MAX_SCALE);
    expect(stepIn(1)).toBe(1.25);
    expect(stepOut(1)).toBe(0.8);
    expect(stepIn(0.6)).toBe(0.67);
    expect(stepIn(MAX_SCALE)).toBeNull();
    expect(stepOut(MIN_SCALE)).toBeNull();
  });

  test("clamp centres an axis that fits", () => {
    expect(clamp({ scale: 1, x: -999, y: 5 }, small, window)).toEqual({ scale: 1, x: 540, y: 350 });
  });
});

describe("full-page diagram", () => {
  const closed: FullPage<string> = { open: false };
  const open = (diagram = wide) =>
    fullPage(closed, { type: "open", returnTo: "card-1", diagram, viewport: window }).state;

  test("opens fitted to the window", () => {
    const state = open();
    expect(state.open).toBe(true);
    if (state.open) expect(state.view).toEqual(fit(wide, window));
  });

  test("closing returns focus to the diagram it opened from", () => {
    const result = fullPage(open(), { type: "close" });
    expect(result.state.open).toBe(false);
    expect(result.focus).toBe("card-1");
  });

  test("input does nothing while closed", () => {
    expect(fullPage(closed, { type: "drag", by: { x: 10, y: 0 } }).state).toEqual(closed);
    expect(fullPage(closed, { type: "close" }).focus).toBeUndefined();
  });

  test("keys zoom, fit and pan", () => {
    let state = open({ width: 4000, height: 3000 });
    const fitted = state.open ? state.view.scale : 0;
    state = fullPage(state, { type: "key", key: "+" }).state;
    expect(state.open && state.view.scale).toBe(stepIn(fitted));
    state = fullPage(state, { type: "key", key: "+" }).state;
    const zoomed = state.open ? state.view : null;
    state = fullPage(state, { type: "key", key: "ArrowLeft" }).state;
    expect(state.open && zoomed && state.view.x).toBe(zoomed!.x + 48);
    state = fullPage(state, { type: "key", key: "0" }).state;
    expect(state.open && state.view.scale).toBeCloseTo(fitted);
    expect(fullPage(state, { type: "key", key: "q" }).state).toBe(state);
  });

  test("the wheel and a pinch zoom about the pointer, a drag pans", () => {
    let state = open({ width: 4000, height: 3000 });
    const fitted = state.open ? state.view.scale : 0;
    state = fullPage(state, { type: "wheel", deltaY: -100, at: { x: 640, y: 400 } }).state;
    expect(state.open && state.view.scale).toBeGreaterThan(fitted);
    state = fullPage(state, { type: "pinch", ratio: 2, at: { x: 640, y: 400 } }).state;
    const before = state.open ? state.view.x : 0;
    state = fullPage(state, { type: "drag", by: { x: -30, y: 0 } }).state;
    expect(state.open && state.view.x).toBe(before - 30);
  });

  test("a resize fits the diagram to the new window", () => {
    const state = fullPage(open(), { type: "resize", viewport: { width: 600, height: 400 } }).state;
    expect(state.open && state.view).toEqual(fit(wide, { width: 600, height: 400 }));
  });
});
