// Zoom and pan for a Mermaid diagram, inline in the reader and in the full-page view. It follows the desktop Drive
// reader's diagram card (src/markdown/mermaid/card.rs): the same zoom steps for the buttons, a percent that resets,
// and edges that never leave the viewport. Plain numbers only, so scripts/cloud-web-diagram.test.ts drives it.

export type Size = { width: number; height: number };
export type Point = { x: number; y: number };

/** `scale` is diagram px to screen px (1 is the diagram's own size). `x` and `y` place its top-left corner in the
 * viewport. */
export type View = { scale: number; x: number; y: number };

/** Space kept between the viewport's edge and a diagram that fits. */
export const PADDING = 24;
/** The button steps. Wheel and pinch zoom between them, within the same limits. */
export const STEPS = [0.1, 0.15, 0.25, 0.33, 0.5, 0.67, 0.8, 1, 1.25, 1.5, 2, 3, 4];
export const MIN_SCALE = STEPS[0];
export const MAX_SCALE = STEPS[STEPS.length - 1];
/** Inline, a wide diagram shrinks to fit the column only this far; past it, it keeps this size and pans. */
export const INLINE_MIN_SCALE = 0.75;
export const INLINE_MIN_HEIGHT = 120;
export const INLINE_MAX_HEIGHT = 520;

const clampScale = (scale: number) => Math.min(MAX_SCALE, Math.max(MIN_SCALE, scale));

function inside(side: number) {
  return Math.max(1, side - 2 * PADDING);
}

function clampAxis(at: number, drawn: number, side: number) {
  if (drawn + 2 * PADDING <= side) return (side - drawn) / 2;
  return Math.min(PADDING, Math.max(side - drawn - PADDING, at));
}

/** Puts the diagram's edges back inside the viewport: centred on an axis where it fits, else no gap at either end
 * beyond the padding. */
export function clamp(view: View, diagram: Size, viewport: Size): View {
  return {
    scale: view.scale,
    x: clampAxis(view.x, diagram.width * view.scale, viewport.width),
    y: clampAxis(view.y, diagram.height * view.scale, viewport.height),
  };
}

/** The whole diagram in the viewport, centred, never enlarged past its own size. */
export function fit(diagram: Size, viewport: Size): View {
  const scale = clampScale(
    Math.min(inside(viewport.width) / diagram.width, inside(viewport.height) / diagram.height, 1),
  );
  return clamp({ scale, x: 0, y: 0 }, diagram, viewport);
}

/** The inline card's first view and height for a column `width` wide: fitted to the width down to
 * INLINE_MIN_SCALE, then left-aligned so a wider diagram pans; the height follows between its limits. */
export function inline(diagram: Size, width: number): { view: View; height: number } {
  const scale = Math.min(1, Math.max(INLINE_MIN_SCALE, inside(width) / diagram.width));
  const height = Math.min(
    INLINE_MAX_HEIGHT,
    Math.max(INLINE_MIN_HEIGHT, diagram.height * scale + 2 * PADDING),
  );
  const viewport = { width, height };
  return { view: clamp({ scale, x: PADDING, y: PADDING }, diagram, viewport), height };
}

/** Whether a drag can move the diagram: it is larger than the viewport on some axis. */
export function canPan(view: View, diagram: Size, viewport: Size): boolean {
  return (
    diagram.width * view.scale + 2 * PADDING > viewport.width ||
    diagram.height * view.scale + 2 * PADDING > viewport.height
  );
}

export function panBy(view: View, by: Point, diagram: Size, viewport: Size): View {
  return clamp({ scale: view.scale, x: view.x + by.x, y: view.y + by.y }, diagram, viewport);
}

/** Zooms to `scale` and keeps the diagram point under `at` (viewport px) where it is. */
export function zoomAt(view: View, scale: number, at: Point, diagram: Size, viewport: Size): View {
  const to = clampScale(scale);
  const ratio = to / view.scale;
  return clamp(
    { scale: to, x: at.x - (at.x - view.x) * ratio, y: at.y - (at.y - view.y) * ratio },
    diagram,
    viewport,
  );
}

/** The next button step above the current scale, or null at the greatest: the button fades. */
export function stepIn(scale: number): number | null {
  return STEPS.find((step) => step > scale * 1.001) ?? null;
}

/** The next button step below the current scale, or null at the least. */
export function stepOut(scale: number): number | null {
  return STEPS.findLast((step) => step < scale / 1.001) ?? null;
}

export function center(viewport: Size): Point {
  return { x: viewport.width / 2, y: viewport.height / 2 };
}

/** The scale a wheel turn leads to: a turn of 100 px (one notch) is about 18%. */
export function wheelScale(scale: number, deltaY: number): number {
  return clampScale(scale * Math.exp(-deltaY * 0.002));
}

/** What a key does in the full-page view, if anything. Escape is the dialog's own. */
export function keyAction(key: string): { zoom: "in" | "out" | "fit" } | { pan: Point } | null {
  switch (key) {
    case "+":
    case "=":
      return { zoom: "in" };
    case "-":
    case "_":
      return { zoom: "out" };
    case "0":
      return { zoom: "fit" };
    case "ArrowLeft":
      return { pan: { x: 48, y: 0 } };
    case "ArrowRight":
      return { pan: { x: -48, y: 0 } };
    case "ArrowUp":
      return { pan: { x: 0, y: 48 } };
    case "ArrowDown":
      return { pan: { x: 0, y: -48 } };
    default:
      return null;
  }
}

/** A press that moved less than this is a click, not a drag. */
export const CLICK_SLOP = 4;

/** The diagram's own size, from the SVG's viewBox (Mermaid always writes one), else its width and height. */
export function svgSize(svg: SVGSVGElement): Size | null {
  const box = svg.viewBox?.baseVal;
  if (box && box.width > 0 && box.height > 0) return { width: box.width, height: box.height };
  const width = parseFloat(svg.getAttribute("width") ?? "");
  const height = parseFloat(svg.getAttribute("height") ?? "");
  return width > 0 && height > 0 ? { width, height } : null;
}
