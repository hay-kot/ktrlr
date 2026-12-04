import { describe, expect, test } from "bun:test";
import { checkExample, checkMarkdown, commandPage, type Reference } from "./docs";

const ref: Reference = {
  help: "Usage:\n  ktrlr status\n  ktrlr ls\n  ktrlr do <command> [args]\n  ktrlr commands\n  ktrlr --skill\n  ktrlr --version\n",
  commands: [{ name: "pane.split", about: "Split a pane.", args: [{ name: "direction", required: true }] }],
};

describe("CLI examples", () => {
  test("validates commands and named arguments without executing examples", () => {
    for (const source of ["ktrlr", "ktrlr ls", "ktrlr --help", "ktrlr --skill", "ktrlr do pane.split --direction right", `ktrlr do pane.split '{"direction":"right"}'`]) {
      expect(checkExample(source, ref)).toEqual([]);
    }
    expect(checkExample("ktrlr wat", ref)).toEqual(["unknown command or flag: wat"]);
    expect(checkExample("ktrlr ls && ktrlr wat", ref)).toEqual(["unknown command or flag: wat"]);
    expect(checkExample("ktrlr --wat", ref)).toHaveLength(1);
    expect(checkExample("ktrlr ls --wat", ref)).toHaveLength(1);
    expect(checkExample("ktrlr do pane.wat", ref)).toHaveLength(1);
    expect(checkExample("ktrlr do pane.split --wat right", ref)).toHaveLength(1);
    expect(checkExample("ktrlr do pane.split --direction=right", ref)).toContain("unknown flag for do: --direction=right");
    expect(checkExample("ktrlr do pane.split --direction='right'", ref)).toContain("unknown flag for do: --direction=right");
    expect(checkExample('ktrlr ls "--wat"', ref)).toEqual(["unknown flag for ls: --wat"]);
    expect(checkExample('ktrlr do pane.split "--wat" right', ref)).toEqual(["unknown flag for do: --wat"]);
    expect(checkExample('ktrlr do pane.split "--direction" "right"', ref)).toEqual([]);
    expect(checkExample("ktrlr do pane.split --direction", ref)).toEqual(["missing value for --direction"]);
  });

  test("ignores flags inside quotes and comments, and other programs", () => {
    expect(checkExample(`ktrlr do pane.split --direction '--not-a-flag' # --comment`, ref)).toEqual([]);
    expect(checkExample("curl --not-our-flag https://example.org", ref)).toEqual([]);
    expect(checkExample("ktrlr ls | other --not-our-flag", ref)).toEqual([]);
    expect(checkExample("ktrlr do pane.split --direction ktrlr", ref)).toEqual([]);
  });

  test("reports inline and fenced examples with file and line", () => {
    expect(checkMarkdown("README.md", "Text `ktrlr wat`.\n\n```sh\nktrlr ls --wat\n```", ref)).toEqual([
      "README.md:1: unknown command or flag: wat",
      "README.md:4: unknown flag for ls: --wat",
    ]);
    expect(checkMarkdown("docs/example.md", "~~~sh\nktrlr do pane.split \\\n  --wat right\n~~~", ref)).toEqual(["docs/example.md:2: unknown flag for do: --wat"]);
    expect(checkMarkdown("README.md", "Plain prose ktrlr wat is not code.", ref)).toEqual([]);
  });
});

test("command reference comes from the catalog", () => {
  const page = commandPage(ref.commands);
  expect(page).toContain("## `pane.split`");
  expect(page).toContain("| `direction` | yes |");
  expect(page).toContain("Split a pane.");
  expect(checkMarkdown("docs/commands.md", page, ref)).toEqual([]);
});

