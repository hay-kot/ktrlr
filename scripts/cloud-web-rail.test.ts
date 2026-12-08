import { describe, expect, test } from "bun:test";
import { railShown } from "../web/cloud/src/comments/rail";

const base = { loaded: true, threads: 0, writingOnDocument: false, notice: false };

describe("Ktrlr Cloud comments column", () => {
  test("a document with no threads shows no column", () => {
    expect(railShown(base)).toBe(false);
  });

  test("the first thread brings the column in", () => {
    expect(railShown({ ...base, threads: 1 })).toBe(true);
  });

  test("a comment on the whole document opens the column while it is written", () => {
    expect(railShown({ ...base, writingOnDocument: true })).toBe(true);
  });

  test("the column stays hidden while the threads load", () => {
    expect(railShown({ ...base, loaded: false })).toBe(false);
    expect(railShown({ ...base, loaded: false, threads: 3 })).toBe(false);
  });

  test("a load error or a closed link shows the column to say so", () => {
    expect(railShown({ ...base, loaded: false, notice: true })).toBe(true);
  });
});
