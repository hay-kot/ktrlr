// Comments on an HTML document: in the Drive reader (t-s2kdqdor) and in Ktrlr Cloud's reader (t-yoor4hn8). It only
// reports and draws; its host decides what to call.
//
// In the Drive reader it runs in a content world of ktrlr's own (`ktrlr-comments`), never in the page's: the page's
// scripts share the DOM with it but cannot see `ktrlrComments` or the message handler, so a page cannot post to ktrlr.
// In Ktrlr Cloud it runs in the page's own world, inside a sandboxed frame, after `cloud-bridge.js` set
// `ktrlrCommentsTransport`: there the page can post the same messages, and the cloud reader treats them as untrusted.
//
// To the host, as JSON strings on `window.webkit.messageHandlers.ktrlrComments` (or through `ktrlrCommentsTransport`):
//   {type: "ready"}                                       the script started: the page (re)loaded and shows no marks
//   {type: "selection"}                                   nothing is selected
//   {type: "selection", quote, prefix, suffix, selector, tag, rect: {x, y, w, h}, up}
//   {type: "placed", placed: [{id, y}], outdated: [id]}   after show(), and when the page changes
//   {type: "mark", id}                                    a click on a comment's mark
//   {type: "element", selector, tag, quote, rect}         a click on an element in pick mode, which ends it
//   {type: "pickEnd"}                                     Escape in pick mode, which ends it
//   {type: "key", key: "c"}                               `c` with a selection: the web view has the keyboard, not ktrlr
// From ktrlr: ktrlrComments.show({comments: [{id, quote, anchor, active}], colors: {mark, active}}), scrollTo(id),
// pick(on). In pick mode the element under the pointer is outlined and a click picks it instead of reaching the page.
// A comment with a selector and no quote is on that element: its mark is an outline, and it is outdated when the
// selector matches nothing. Rects are in client pixels, as the selection's.
//
// Text is matched with its white space collapsed, as a selection reads it, and with a space between blocks. The
// approach is plannotator's (Apache-2.0 OR MIT): a unique selector for the element and the quote, found again by the
// selector first and the quote in the whole page second; here the quote also keeps 32 characters of text on each side,
// which tell apart a quote that occurs more than once. A comment that is not found is reported as outdated, never
// guessed.
(function (root) {
  "use strict";

  const CONTEXT = 32;

  // `pieces` are the page's text runs in order, as {text}. Returns the collapsed text and its map back to the pieces.
  function buildIndex(pieces) {
    let text = "";
    const pieceOf = [];
    const offsetOf = [];
    const pieceStart = [];
    let space = true;
    pieces.forEach((piece, p) => {
      pieceStart.push(text.length);
      const s = piece.text;
      for (let i = 0; i < s.length; i++) {
        const blank = /\s/.test(s[i]);
        if (blank && space) continue;
        text += blank ? " " : s[i];
        space = blank;
        pieceOf.push(p);
        offsetOf.push(i);
      }
    });
    // The position in `text` of `offset` in piece `p`: the first character kept at or after it.
    function forward(p, offset) {
      let k = pieceStart[p];
      while (k < text.length && pieceOf[k] === p && offsetOf[k] < offset) k++;
      return k;
    }
    function back(k) {
      return k < 0 || k >= text.length ? null : { piece: pieceOf[k], offset: offsetOf[k] };
    }
    return { text, forward, back };
  }

  function collapse(s) {
    return String(s || "").replace(/\s+/g, " ").trim();
  }

  function commonTail(a, b) {
    let n = 0;
    while (n < a.length && n < b.length && a[a.length - 1 - n] === b[b.length - 1 - n]) n++;
    return n;
  }

  function commonHead(a, b) {
    let n = 0;
    while (n < a.length && n < b.length && a[n] === b[n]) n++;
    return n;
  }

  // Where `quote` is in `text`, as {start, end}, or null. One occurrence is taken as is. With several, the one whose
  // surroundings match `prefix` and `suffix` best wins; a tie or no match at all is null. With no context at all, the
  // first one, as the daemon counts a quote's lines. `keep(start)`, when given, drops occurrences first.
  function locate(text, quote, prefix, suffix, keep) {
    const q = collapse(quote);
    if (!q) return null;
    const at = [];
    for (let i = text.indexOf(q); i !== -1; i = text.indexOf(q, i + 1)) if (!keep || keep(i)) at.push(i);
    if (at.length === 0) return null;
    const hit = (i) => ({ start: i, end: i + q.length });
    const before = collapse(prefix);
    const after = collapse(suffix);
    if (at.length === 1 || (!before && !after)) return hit(at[0]);
    let best = -1;
    let score = 0;
    let tie = false;
    for (const i of at) {
      const s = commonTail(text.slice(0, i).trimEnd(), before) + commonHead(text.slice(i + q.length).trimStart(), after);
      if (s > score) {
        best = i;
        score = s;
        tie = false;
      } else if (s === score && s > 0) {
        tie = true;
      }
    }
    return best < 0 || tie ? null : hit(best);
  }

  function context(text, start, end) {
    return { prefix: text.slice(Math.max(0, start - CONTEXT), start).trimStart(), suffix: text.slice(end, end + CONTEXT).trimEnd() };
  }

  // The part of client rect `box` that every clip in `clips` shows, or null when none of it shows. All are
  // {left, top, right, bottom}.
  function clipBox(box, clips) {
    let { left, top, right, bottom } = box;
    for (const c of clips) {
      left = Math.max(left, c.left);
      top = Math.max(top, c.top);
      right = Math.min(right, c.right);
      bottom = Math.min(bottom, c.bottom);
    }
    return right > left && bottom > top ? { left, top, right, bottom } : null;
  }

  const core = { buildIndex, collapse, locate, context, clipBox, CONTEXT };
  const handler = root.webkit && root.webkit.messageHandlers && root.webkit.messageHandlers.ktrlrComments;
  const transport = typeof root.ktrlrCommentsTransport === "function" ? root.ktrlrCommentsTransport : null;
  if (!root.document || (!handler && !transport)) {
    root.ktrlrCommentsCore = core;
    return;
  }

  const doc = root.document;
  const post = (message) => (transport || ((text) => handler.postMessage(text)))(JSON.stringify(message));
  const SKIP = new Set(["SCRIPT", "STYLE", "NOSCRIPT", "TEMPLATE", "TEXTAREA"]);
  const INLINE = new Set(["A", "ABBR", "B", "BDI", "BDO", "CITE", "CODE", "DATA", "DFN", "EM", "I", "KBD", "MARK", "Q", "S", "SAMP", "SMALL", "SPAN", "STRONG", "SUB", "SUP", "TIME", "U", "VAR", "LABEL", "FONT"]);
  const STABLE = ["data-annotate", "data-testid", "data-test", "data-test-id", "data-cy", "data-qa"];
  let host = null;
  let layer = null;
  let index = null;
  let shown = { comments: [], colors: {} };
  let drawn = [];
  // What show() found, as {comment, el} for an element comment or {comment, range} for a quote. Ranges stay live, so
  // a scroll or a reflow only measures them again.
  let targets = [];
  let picking = false;
  let hovered = null;

  function block(node) {
    let el = node.parentElement;
    while (el && INLINE.has(el.tagName)) el = el.parentElement;
    return el;
  }

  function pageIndex() {
    if (index) return index;
    const pieces = [];
    const nodes = [];
    const walker = doc.createTreeWalker(doc.body || doc.documentElement, NodeFilter.SHOW_TEXT, {
      acceptNode(node) {
        for (let el = node.parentElement; el; el = el.parentElement) {
          if (SKIP.has(el.tagName) || el === host) return NodeFilter.FILTER_REJECT;
        }
        return NodeFilter.FILTER_ACCEPT;
      },
    });
    let last = null;
    for (let node = walker.nextNode(); node; node = walker.nextNode()) {
      const b = block(node);
      if (last && b !== last) {
        pieces.push({ text: " " });
        nodes.push(null);
      }
      last = b;
      pieces.push({ text: node.data });
      nodes.push(node);
    }
    const built = buildIndex(pieces);
    index = { ...built, nodes, pieceOf: (node) => nodes.indexOf(node) };
    return index;
  }

  function rangeOf(start, end) {
    const ix = pageIndex();
    const a = ix.back(start);
    const z = ix.back(end - 1);
    if (!a || !z || !ix.nodes[a.piece] || !ix.nodes[z.piece]) return null;
    const range = doc.createRange();
    range.setStart(ix.nodes[a.piece], a.offset);
    range.setEnd(ix.nodes[z.piece], z.offset + 1);
    return range;
  }

  function unique(selector) {
    try {
      return doc.querySelectorAll(selector).length === 1;
    } catch (_) {
      return false;
    }
  }

  // plannotator's rule: an id, a stable test attribute, or a path of tags with nth-of-type, whichever is unique first.
  function selectorFor(el) {
    if (el.id && unique(`#${CSS.escape(el.id)}`)) return `#${CSS.escape(el.id)}`;
    for (const name of STABLE) {
      const value = el.getAttribute(name);
      const s = value && `${el.tagName.toLowerCase()}[${name}="${CSS.escape(value)}"]`;
      if (s && unique(s)) return s;
    }
    const parts = [];
    for (let at = el, depth = 0; at && at.nodeType === 1 && depth < 40; at = at.parentElement, depth++) {
      if (at.id && unique(`#${CSS.escape(at.id)}`)) {
        parts.unshift(`#${CSS.escape(at.id)}`);
        break;
      }
      const tag = at.tagName.toLowerCase();
      if (tag === "html" || tag === "body") {
        parts.unshift(tag);
        break;
      }
      const same = Array.from(at.parentElement ? at.parentElement.children : []).filter((c) => c.tagName === at.tagName);
      parts.unshift(same.length > 1 ? `${tag}:nth-of-type(${same.indexOf(at) + 1})` : tag);
      const s = parts.join(" > ");
      if (unique(s)) return s;
    }
    const s = parts.join(" > ");
    return unique(s) ? s : "";
  }

  function firstText(range) {
    if (range.startContainer.nodeType === 3) return { node: range.startContainer, offset: range.startOffset };
    const walker = doc.createTreeWalker(range.commonAncestorContainer, NodeFilter.SHOW_TEXT);
    for (let node = walker.nextNode(); node; node = walker.nextNode()) {
      if (range.intersectsNode(node)) return { node, offset: 0 };
    }
    return null;
  }

  let settle = 0;
  function selectionChanged() {
    clearTimeout(settle);
    settle = setTimeout(reportSelection, 150);
  }

  function reportSelection() {
    const sel = root.getSelection();
    if (!sel || sel.isCollapsed || sel.rangeCount === 0) return post({ type: "selection" });
    const range = sel.getRangeAt(0);
    const quote = collapse(range.toString());
    const first = firstText(range);
    if (!quote || !first) return post({ type: "selection" });
    const ix = pageIndex();
    const piece = ix.pieceOf(first.node);
    const from = piece < 0 ? 0 : Math.max(0, ix.forward(piece, first.offset) - 1);
    let start = ix.text.indexOf(quote, from);
    if (start < 0) {
      const found = locate(ix.text, quote, "", "");
      if (!found) return post({ type: "selection" });
      start = found.start;
    }
    const around = context(ix.text, start, start + quote.length);
    let el = range.commonAncestorContainer;
    if (el.nodeType !== 1) el = el.parentElement;
    const rects = range.getClientRects();
    const box = rects.length ? rects[rects.length - 1] : range.getBoundingClientRect();
    const up = sel.anchorNode === range.endContainer && sel.anchorOffset === range.endOffset && !(range.startContainer === range.endContainer && range.startOffset === range.endOffset);
    const top = up && rects.length ? rects[0] : box;
    post({ type: "selection", quote, prefix: around.prefix, suffix: around.suffix, selector: selectorFor(el), tag: el.tagName.toLowerCase(), rect: { x: top.left, y: up ? top.top : box.top, w: box.width, h: up ? 0 : box.height }, up });
  }

  function elementOf(comment) {
    const selector = (comment.anchor || {}).selector;
    return selector && unique(selector) ? doc.querySelector(selector) : null;
  }

  function resolve(comment) {
    const anchor = comment.anchor || {};
    const el = elementOf(comment);
    const ix = pageIndex();
    if (el) {
      const within = (i) => {
        const at = ix.back(i);
        return Boolean(at && ix.nodes[at.piece] && el.contains(ix.nodes[at.piece]));
      };
      const inside = locate(ix.text, comment.quote, anchor.prefix, anchor.suffix, within);
      if (inside) return rangeOf(inside.start, inside.end);
    }
    const found = locate(ix.text, comment.quote, anchor.prefix, anchor.suffix);
    return found ? rangeOf(found.start, found.end) : null;
  }

  function ensureLayer() {
    if (host && host.isConnected) return;
    host = doc.createElement("ktrlr-comments");
    host.style.cssText = "position:absolute;left:0;top:0;width:0;height:0;pointer-events:none;z-index:2147483647;";
    layer = host.attachShadow({ mode: "closed" });
    doc.documentElement.appendChild(host);
  }

  function ring(box, color, opacity) {
    return `<div style="position:absolute;box-sizing:border-box;left:${box.x}px;top:${box.y}px;width:${box.w}px;height:${box.h}px;border:2px solid ${color};opacity:${opacity};border-radius:2px"></div>`;
  }

  let marksHtml = "";
  function paint() {
    ensureLayer();
    let html = marksHtml;
    if (hovered) {
      const r = hovered.getBoundingClientRect();
      html += ring({ x: r.left + root.scrollX, y: r.top + root.scrollY, w: r.width, h: r.height }, shown.colors.active || "currentColor", 1);
    }
    layer.innerHTML = html;
  }

  // Clicks on a ring count near its edge only: its inside is the page's.
  function onRing(box, x, y) {
    const inside = x >= box.x && x <= box.x + box.w && y >= box.y && y <= box.y + box.h;
    const EDGE = 6;
    const deep = x > box.x + EDGE && x < box.x + box.w - EDGE && y > box.y + EDGE && y < box.y + box.h - EDGE;
    return inside && !deep;
  }

  function rectsOf(target) {
    if (target.el) return [target.el.getBoundingClientRect()].filter((r) => r.width > 0 || r.height > 0);
    return Array.from(target.range.getClientRects()).filter((r) => r.width > 0 && r.height > 0);
  }

  function ownerOf(target) {
    if (target.el) return target.el;
    const node = target.range.commonAncestorContainer;
    return node.nodeType === 1 ? node : node.parentElement;
  }

  // The client rects of the ancestors that cut off what overflows them, such as a wide table's `overflow:auto` box.
  // The layer sits over the whole page, so a mark is cut to them by hand, or it shows where its text is scrolled away.
  function clipsOf(el) {
    const clips = [];
    for (let at = el; at && at !== doc.body && at !== doc.documentElement; at = at.parentElement) {
      const style = root.getComputedStyle ? root.getComputedStyle(at) : null;
      if (!style || (style.overflowX === "visible" && style.overflowY === "visible")) continue;
      const r = at.getBoundingClientRect();
      const left = r.left + (at.clientLeft || 0);
      const top = r.top + (at.clientTop || 0);
      clips.push({ left, top, right: left + at.clientWidth, bottom: top + at.clientHeight });
    }
    return clips;
  }

  // A sticky header or column scrolled over the text hides it, so it hides the mark too.
  function covered(box, owner) {
    if (!doc.elementFromPoint) return false;
    const x = (box.left + box.right) / 2;
    const y = (box.top + box.bottom) / 2;
    if (x < 0 || y < 0 || x >= root.innerWidth || y >= root.innerHeight) return false;
    const hit = doc.elementFromPoint(x, y);
    return Boolean(hit && hit !== owner && !owner.contains(hit) && !hit.contains(owner));
  }

  // Measures every target where it is now and paints. The page's scroll, an inner box's scroll and a reflow all move
  // the text, so this runs after each of them.
  function layout() {
    const sx = root.scrollX;
    const sy = root.scrollY;
    drawn = [];
    let html = "";
    for (const target of targets) {
      const { comment } = target;
      const owner = ownerOf(target);
      const clips = clipsOf(owner);
      for (const r of rectsOf(target)) {
        const seen = clipBox({ left: r.left, top: r.top, right: r.right, bottom: r.bottom }, clips);
        if (!seen || covered(seen, owner)) continue;
        const box = { id: comment.id, x: seen.left + sx, y: seen.top + sy, w: seen.right - seen.left, h: seen.bottom - seen.top };
        if (target.el) {
          box.ring = true;
          html += ring(box, comment.active ? shown.colors.active : shown.colors.mark, comment.active ? 1 : 0.8);
        } else {
          // Drawn over the page's text, so it is translucent: the theme's mark colours are opaque.
          const color = comment.active ? shown.colors.active : shown.colors.mark;
          const opacity = comment.active ? 0.55 : 0.4;
          html += `<div style="position:absolute;left:${box.x}px;top:${box.y}px;width:${box.w}px;height:${box.h}px;background:${color};opacity:${opacity};border-radius:2px"></div>`;
        }
        drawn.push(box);
      }
    }
    marksHtml = html;
    paint();
  }

  // Finds every comment in the page again, then lays the marks out. A comment whose text or element takes no room
  // is outdated; one that is only scrolled out of sight is placed.
  function draw() {
    const sy = root.scrollY;
    const placed = [];
    const outdated = [];
    targets = [];
    for (const comment of shown.comments) {
      const target = comment.quote ? { comment, range: resolve(comment) } : { comment, el: elementOf(comment) };
      const rects = target.range || target.el ? rectsOf(target) : [];
      if (rects.length === 0) {
        outdated.push(comment.id);
        continue;
      }
      targets.push(target);
      placed.push({ id: comment.id, y: rects[0].top + sy });
    }
    layout();
    post({ type: "placed", placed, outdated });
  }

  let redraw = 0;
  function changed() {
    index = null;
    clearTimeout(redraw);
    redraw = setTimeout(draw, 200);
  }

  let pending = false;
  function relayout() {
    if (pending) return;
    pending = true;
    (root.requestAnimationFrame || ((fn) => setTimeout(fn, 16)))(() => {
      pending = false;
      layout();
    });
  }

  function pickable(el) {
    return el && el.nodeType === 1 && el !== doc.documentElement && el !== doc.body && el !== host ? el : null;
  }

  function elementQuote(el) {
    const tag = el.tagName.toLowerCase();
    if (["img", "svg", "canvas", "video"].includes(tag)) {
      return collapse(el.getAttribute("alt") || el.getAttribute("aria-label") || el.getAttribute("title") || "");
    }
    return collapse(el.innerText).slice(0, 180);
  }

  function reportElement(el) {
    const selector = selectorFor(el);
    if (!selector) return false;
    const r = el.getBoundingClientRect();
    // Cut to what shows: the composer floats by the rect, and a tall element reaches past the window.
    const left = Math.max(0, r.left);
    const top = Math.max(0, r.top);
    const right = Math.min(root.innerWidth || r.right, r.right);
    const bottom = Math.min(root.innerHeight || r.bottom, r.bottom);
    post({ type: "element", selector, tag: el.tagName.toLowerCase(), quote: elementQuote(el), rect: { x: left, y: top, w: Math.max(0, right - left), h: Math.max(0, bottom - top) } });
    return true;
  }

  function setPicking(on) {
    picking = on;
    hovered = null;
    paint();
  }

  root.ktrlrComments = {
    pick(on) {
      setPicking(Boolean(on));
    },
    show(next) {
      shown = { comments: next.comments || [], colors: next.colors || {} };
      draw();
    },
    // scrollIntoView scrolls an inner box too, which the page's own scrollTo would not.
    scrollTo(id) {
      const target = targets.find((t) => t.comment.id === id);
      if (target) ownerOf(target).scrollIntoView({ block: target.el ? "start" : "center", inline: "nearest", behavior: "smooth" });
    },
  };

  doc.addEventListener("selectionchange", selectionChanged);
  function swallow(e) {
    e.preventDefault();
    e.stopPropagation();
    if (e.stopImmediatePropagation) e.stopImmediatePropagation();
  }

  doc.addEventListener(
    "mousemove",
    (e) => {
      if (!picking) return;
      const el = pickable(e.target);
      if (el !== hovered) {
        hovered = el;
        paint();
      }
    },
    true,
  );
  for (const type of ["mousedown", "mouseup", "pointerdown", "pointerup", "auxclick", "dblclick"]) {
    doc.addEventListener(type, (e) => picking && swallow(e), true);
  }
  doc.addEventListener(
    "click",
    (e) => {
      if (picking) {
        swallow(e);
        const el = pickable(e.target);
        if (el && reportElement(el)) setPicking(false);
        return;
      }
      const hit = drawn.find((b) => (b.ring ? onRing(b, e.pageX, e.pageY) : e.pageX >= b.x && e.pageX <= b.x + b.w && e.pageY >= b.y && e.pageY <= b.y + b.h));
      if (hit) post({ type: "mark", id: hit.id });
    },
    true,
  );

  function editable(el) {
    return Boolean(el && (el.isContentEditable || ["INPUT", "TEXTAREA", "SELECT"].includes(el.tagName)));
  }

  doc.addEventListener(
    "keydown",
    (e) => {
      if (picking && e.key === "Escape") {
        swallow(e);
        setPicking(false);
        post({ type: "pickEnd" });
        return;
      }
      if (e.key !== "c" || e.ctrlKey || e.metaKey || e.altKey || e.shiftKey || editable(e.target)) return;
      const sel = root.getSelection();
      if (!sel || sel.isCollapsed || !collapse(sel.toString())) return;
      e.preventDefault();
      post({ type: "key", key: "c" });
    },
    true,
  );
  root.addEventListener("resize", changed);
  // Captured on the document, a scroll event arrives from the page and from every box inside it, which do not bubble.
  // The button floats by the selection, so after a scroll it is reported again where it is now.
  doc.addEventListener(
    "scroll",
    () => {
      relayout();
      selectionChanged();
    },
    { capture: true, passive: true },
  );
  // Text that moves without a change to the DOM's text: a web font or an image that loads, a class or an `open`
  // that changes, a transition that ends.
  for (const type of ["load", "transitionend", "toggle"]) doc.addEventListener(type, relayout, true);
  if (doc.fonts && doc.fonts.ready) doc.fonts.ready.then(relayout);
  if (root.ResizeObserver) {
    const sizes = new root.ResizeObserver(relayout);
    sizes.observe(doc.documentElement);
    if (doc.body) sizes.observe(doc.body);
  }
  const ours = (r) => r.target === host || (host && host.contains(r.target));
  new MutationObserver((records) => {
    const theirs = records.filter((r) => !ours(r));
    if (theirs.some((r) => r.type !== "attributes")) changed();
    else if (theirs.length) relayout();
  }).observe(doc.documentElement, { childList: true, subtree: true, characterData: true, attributes: true });
  post({ type: "ready" });
})(window);
