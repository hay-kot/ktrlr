/**
 * A side panel's width, the web twin of `ui::side_width::SideWidth` in the app: a default, a minimum and a largest
 * share of the room it stands in, kept per panel in the browser (the browser has no shared.json). The panel resizes
 * from its inner edge (`SideEdge`); this module is the part without a DOM, so the script tests can drive it.
 */
export type Spec = {
  /** The panel's name: its width is kept under `ktrlr-cloud.width.<key>`. */
  key: string;
  /** Which side of its room the panel stands on. The edge is on the other side of the panel. */
  side: "left" | "right";
  default: number;
  min: number;
  /** The largest share of the room the panel may take. */
  maxShare: number;
};

/** How far Left and Right move a focused edge. */
export const STEP = 16;

export const storageKey = (key: string) => `ktrlr-cloud.width.${key}`;

/** Holds the panel within its minimum and its share of the room; the minimum wins when the room is too small. */
export function clampWidth(width: number, spec: Spec, room: number): number {
  const most = Math.max(spec.min, room * spec.maxShare);
  return Math.round(Math.max(spec.min, Math.min(width, most)));
}

/** The kept width, or the default when nothing usable is kept. */
export function keptWidth(spec: Spec, storage: Pick<Storage, "getItem"> | undefined): number {
  const text = storage?.getItem(storageKey(spec.key));
  const width = text == null ? NaN : Number(text);
  return Number.isFinite(width) && width > 0 ? width : spec.default;
}

/** The width after the pointer moved `dx` px from where the drag began. */
export function dragged(start: number, dx: number, spec: Spec, room: number): number {
  return clampWidth(start + (spec.side === "left" ? dx : -dx), spec, room);
}

/**
 * The width after a key on the focused edge, or undefined for a key the edge leaves alone. Left and Right move the
 * edge that way, so on a right-hand panel Left widens it. Home goes back to the default.
 */
export function keyed(key: string, width: number, spec: Spec, room: number): number | undefined {
  if (key === "Home") return clampWidth(spec.default, spec, room);
  if (key !== "ArrowLeft" && key !== "ArrowRight") return undefined;
  const towardRight = key === "ArrowRight" ? 1 : -1;
  return dragged(width, towardRight * STEP, spec, room);
}
