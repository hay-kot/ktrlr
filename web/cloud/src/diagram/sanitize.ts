import DOMPurify, { type Config } from "dompurify";

// Mermaid already sanitizes at securityLevel "strict"; this is a second pass so a gap in one layer is not the whole
// defence. Scripts and `on*` attributes go in DOMPurify's default pass. foreignObject and style are forbidden in the
// markup: foreignObject embeds HTML, and a style element in inline SVG is a page-wide stylesheet.
const SANITIZE: Config = {
  USE_PROFILES: { svg: true, svgFilters: true },
  FORBID_TAGS: ["style", "foreignObject"],
  RETURN_DOM_FRAGMENT: true,
};

// Mermaid draws fills, fonts and strokes from the CSS in its style element, so dropping it outright would leave
// black shapes. The CSS moves into a shadow root instead, where it cannot reach the page. Only fragment references
// (url(#marker)) stay: a url() to anything else is a request the viewer's browser would send with its cookie, and
// @import and image-set() are the same. Backslashes go first: CSS escapes (u\72l, @\69mport) would spell those
// names past the patterns, and mermaid's own CSS has no use for them.
const BASE_CSS = "svg{display:block;max-width:none}";

function safeCss(css: string): string {
  return css
    .replace(/\\/g, "")
    .replace(/@import[^;]*;?/gi, "")
    .replace(/(?:-webkit-)?image-set\(/gi, "none(")
    .replace(/url\(\s*(?!['"]?#)[^)]*\)/gi, "none");
}

function stylesOf(markup: string): string {
  const template = document.createElement("template");
  template.innerHTML = markup;
  return [...template.content.querySelectorAll("style")]
    .map((style) => safeCss(style.textContent ?? ""))
    .join("\n");
}

/** Puts mermaid's SVG into `host` through a second sanitize pass, with its CSS confined to a shadow root. */
export function mountDiagram(host: HTMLElement, markup: string): void {
  const root = host.shadowRoot ?? host.attachShadow({ mode: "open" });
  const style = document.createElement("style");
  style.textContent = `${BASE_CSS}\n${stylesOf(markup)}`;
  root.replaceChildren(style, DOMPurify.sanitize(markup, SANITIZE));
}

/** The SVG that `mountDiagram` put in `host`. */
export function mountedSvg(host: HTMLElement): SVGSVGElement | null {
  return host.shadowRoot?.querySelector("svg") ?? null;
}
