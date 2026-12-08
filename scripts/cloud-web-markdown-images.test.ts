import { describe, expect, test } from "bun:test";
import { isInlineImage } from "../web/cloud/src/markdown/images";
import { renderMarkdown } from "../web/cloud/src/markdown/render";

function html(src: string): string {
  return renderMarkdown(src)
    .map((part) => (part.kind === "html" ? part.html : ""))
    .join("");
}

const PIXEL =
  "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==";

describe("markdown images", () => {
  test("a data:image src is kept", () => {
    const out = html(`![dot](${PIXEL})`);
    expect(out).toContain("<img");
    expect(out).toContain(`src="${PIXEL}"`);
  });

  test("the scheme is case-insensitive", () => {
    expect(isInlineImage("DATA:IMAGE/PNG;base64,AAAA")).toBe(true);
  });

  for (const src of [
    "/api/v1/me",
    "https://example.com/x.png",
    "//evil.example/x.png",
    "x.png",
    "http://example.com/x.png",
  ]) {
    test(`${src} renders no img and shows the alt text`, () => {
      const out = html(`![a <b> alt](${src})`);
      expect(out).not.toContain("<img");
      expect(out).not.toContain(src);
      expect(out).toContain("a &lt;b&gt; alt");
    });
  }
});
