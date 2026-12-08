import {
  type Point,
  type Size,
  type View,
  center,
  fit,
  keyAction,
  panBy,
  stepIn,
  stepOut,
  wheelScale,
  zoomAt,
} from "./view";

// The full-page view of one diagram as a reducer: what opens it, what each input does to the view, and where focus
// goes back when it closes. The component in Diagram.tsx only feeds it events and draws the result.

export type FullPage<T> =
  | { open: false }
  | { open: true; returnTo: T; diagram: Size; viewport: Size; view: View };

export type FullPageEvent<T> =
  | { type: "open"; returnTo: T; diagram: Size; viewport: Size }
  | { type: "close" }
  | { type: "resize"; viewport: Size }
  | { type: "zoom"; to: "in" | "out" | "fit" }
  | { type: "key"; key: string }
  | { type: "wheel"; deltaY: number; at: Point }
  | { type: "pinch"; ratio: number; at: Point }
  | { type: "drag"; by: Point };

/** The next state, and the element to focus when the view closed. */
export function fullPage<T>(
  state: FullPage<T>,
  event: FullPageEvent<T>,
): { state: FullPage<T>; focus?: T } {
  if (event.type === "open") {
    const { returnTo, diagram, viewport } = event;
    return { state: { open: true, returnTo, diagram, viewport, view: fit(diagram, viewport) } };
  }
  if (!state.open) return { state };
  const { diagram, viewport, view } = state;
  const next = (to: View, size = viewport) => ({ state: { ...state, viewport: size, view: to } });
  switch (event.type) {
    case "close":
      return { state: { open: false }, focus: state.returnTo };
    case "resize":
      return next(fit(diagram, event.viewport), event.viewport);
    case "zoom":
    case "key": {
      const action = event.type === "zoom" ? { zoom: event.to } : keyAction(event.key);
      if (!action) return { state };
      if ("pan" in action) return next(panBy(view, action.pan, diagram, viewport));
      if (action.zoom === "fit") return next(fit(diagram, viewport));
      const to = action.zoom === "in" ? stepIn(view.scale) : stepOut(view.scale);
      return to === null ? { state } : next(zoomAt(view, to, center(viewport), diagram, viewport));
    }
    case "wheel":
      return next(zoomAt(view, wheelScale(view.scale, event.deltaY), event.at, diagram, viewport));
    case "pinch":
      return next(zoomAt(view, view.scale * event.ratio, event.at, diagram, viewport));
    case "drag":
      return next(panBy(view, event.by, diagram, viewport));
  }
}
