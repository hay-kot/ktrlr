/** The menu's placement and keys, without a DOM (the app's `ui::popover::place` and `ui::menu` keys). */

/** `disabled` says why the item can't act; the item then stays in the menu, faded, with that as its tooltip. */
export type MenuItem =
  | { label: string; run: () => void; hint?: string; disabled?: string; danger?: boolean }
  | "divider";

/** Below a button's box, or at a right-click's pointer. */
export type MenuPlace =
  | { below: { left: number; top: number; bottom: number } }
  | { pointer: { x: number; y: number } };

type Size = { width: number; height: number };

/** The gap between a button and its menu, and the room the menu keeps from the window's edges. */
export const GAP = 4;
export const MARGIN = 8;

/**
 * Where a menu of `size` goes in a window of `view`: below its button, left edges aligned, or above it when the
 * window has no room below; at the pointer for a right-click, moved up or left to stay inside the window. A menu
 * never covers its button.
 */
export function placeMenu(at: MenuPlace, size: Size, view: Size): { left: number; top: number } {
  const clampLeft = (left: number) =>
    Math.max(MARGIN, Math.min(left, view.width - size.width - MARGIN));
  if ("pointer" in at) {
    const { x, y } = at.pointer;
    const top = y + size.height + MARGIN > view.height ? y - size.height : y;
    return { left: clampLeft(x), top: Math.max(MARGIN, top) };
  }
  const button = at.below;
  const below = button.bottom + GAP;
  const fits = below + size.height + MARGIN <= view.height;
  const roomAbove = button.top - GAP - size.height >= MARGIN;
  return {
    left: clampLeft(button.left),
    top: fits || !roomAbove ? below : button.top - GAP - size.height,
  };
}

export type MenuMove = { active: number } | { pick: number } | { close: true };

/**
 * The APG menu keys with `at` the highlighted item (-1 for none). Up and Down wrap and skip dividers; Home and End
 * go to the first and last item; a letter goes to the next item that starts with it, wrapping; Enter and Space pick;
 * Esc closes. A faded item can be highlighted, so its tooltip is reachable, but a pick on it does nothing.
 */
export function menuKey(items: readonly MenuItem[], at: number, key: string): MenuMove | undefined {
  const real = items.flatMap((item, i) => (item === "divider" ? [] : [i]));
  if (key === "Escape") return { close: true };
  if (!real.length) return undefined;
  const here = real.indexOf(at);
  switch (key) {
    case "ArrowDown":
      return { active: real[(here + 1) % real.length]! };
    case "ArrowUp":
      return { active: real[here <= 0 ? real.length - 1 : here - 1]! };
    case "Home":
      return { active: real[0]! };
    case "End":
      return { active: real.at(-1)! };
    case "Enter":
    case " ":
      return here >= 0 ? { pick: at } : undefined;
  }
  if (key.length !== 1 || !/\S/.test(key)) return undefined;
  const letter = key.toLowerCase();
  for (let step = 1; step <= real.length; step++) {
    const i = real[(Math.max(here, -1) + step + real.length) % real.length]!;
    const item = items[i];
    if (item !== "divider" && item?.label.toLowerCase().startsWith(letter)) return { active: i };
  }
  return undefined;
}
