import { parse } from "yaml";

export type FrontMatterValue =
  | string
  | number
  | boolean
  | null
  | FrontMatterValue[]
  | { [key: string]: FrontMatterValue };

export type Split = {
  /** The parsed properties, or null when there is no front matter. */
  properties: Record<string, FrontMatterValue> | null;
  /** Why the front matter did not parse, when it did not. The block then reads as text in the body. */
  error?: string;
  body: string;
  /** Lines cut off the top, so the body's source lines still count from the file's first line. */
  lineOffset: number;
};

const pattern = /^---\r?\n([\s\S]*?)\r?\n---[ \t]*(?:\r?\n|$)/;

export function splitFrontMatter(source: string): Split {
  const match = pattern.exec(source);
  if (!match) return { properties: null, body: source, lineOffset: 0 };
  let parsed: unknown;
  try {
    parsed = parse(match[1]!, { schema: "core" });
  } catch (error) {
    return {
      properties: null,
      error: error instanceof Error ? error.message.split("\n", 1)[0] : String(error),
      body: source,
      lineOffset: 0,
    };
  }
  const properties =
    parsed && typeof parsed === "object" && !Array.isArray(parsed)
      ? (parsed as Record<string, FrontMatterValue>)
      : {};
  return {
    properties,
    body: source.slice(match[0].length),
    lineOffset: match[0].split("\n").length - 1,
  };
}
