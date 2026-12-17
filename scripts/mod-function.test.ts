import { expect, test } from "bun:test";
import { modFunction } from "./mod-function";

test("a mod under test cannot edit the app's lists, and the test's own rows stay free", () => {
  const rows = [{ id: "s1", tabs: [{ id: "t1" }] }, { id: "s0", tabs: [] }];
  const edit = (code: string) => () => modFunction({ spaces: () => rows }, code);
  expect(edit("spaces().reverse()")).toThrow(TypeError);
  expect(edit("spaces()[0].id = 'x'")).toThrow(TypeError);
  expect(edit("spaces()[0].tabs.push({})")).toThrow(TypeError);
  expect(modFunction({ spaces: () => rows }, "return [...spaces()].map(s => ({ ...s, id: 'x' }))")[0].id).toBe("x");
  rows[0].id = "s2";
  expect(rows[0].id).toBe("s2");
});
