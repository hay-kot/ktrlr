/** What a key in the search palette's field does: move the highlight, open a hit, or close the palette. */
export type PaletteMove = { active: number } | { open: number } | { close: true };

/**
 * The palette's keys over `count` hits with `active` highlighted. Esc closes the palette at once, text or not: the
 * field is `type=search`, and Chrome's own first Esc would only clear its text, so a person pressed it twice.
 */
export function paletteKey(
  count: number,
  active: number,
  key: string,
  composing = false,
): PaletteMove | undefined {
  if (key === "Escape") return { close: true };
  if (!count) return undefined;
  if (key === "ArrowDown") return { active: (active + 1) % count };
  if (key === "ArrowUp") return { active: (active - 1 + count) % count };
  if (key === "Enter" && !composing) return { open: active };
  return undefined;
}
