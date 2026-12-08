import { describe, expect, test } from "bun:test";
import { paletteKey } from "../web/cloud/src/search/keys";

describe("Ktrlr Cloud search palette keys", () => {
  test("one Esc closes it, with hits or without", () => {
    expect(paletteKey(3, 1, "Escape")).toEqual({ close: true });
    expect(paletteKey(0, 0, "Escape")).toEqual({ close: true });
  });

  test("Up and Down wrap, Enter opens the highlighted hit", () => {
    expect(paletteKey(3, 2, "ArrowDown")).toEqual({ active: 0 });
    expect(paletteKey(3, 0, "ArrowUp")).toEqual({ active: 2 });
    expect(paletteKey(3, 1, "Enter")).toEqual({ open: 1 });
  });

  test("with no hits, or while an IME composes, the field keeps its keys", () => {
    expect(paletteKey(0, 0, "ArrowDown")).toBeUndefined();
    expect(paletteKey(0, 0, "Enter")).toBeUndefined();
    expect(paletteKey(3, 1, "Enter", true)).toBeUndefined();
    expect(paletteKey(3, 1, "a")).toBeUndefined();
  });
});
