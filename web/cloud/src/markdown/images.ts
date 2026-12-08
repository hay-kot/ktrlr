// An <img> in a rendered document makes the viewer's browser fetch its src with the viewer's cookie, so any URL a
// document author controls (including a same-origin /api/v1 path) would let a document act as the viewer. Only
// inline data:image/* sources load nothing, so only those are kept.
const INLINE_IMAGE = /^data:image\/[a-z0-9.+-]+[;,]/i;

/** True when `src` is an inline image the page can show without any request. */
export function isInlineImage(src: string): boolean {
  return INLINE_IMAGE.test(src.trim());
}
