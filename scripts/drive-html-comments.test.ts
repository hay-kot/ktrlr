import { expect, test } from "bun:test";
import { readFileSync } from "node:fs";

// The reader's HTML comment script, run without a page: it then only exposes its pure core.
const source = readFileSync(new URL("../web/page-comments/comments.js", import.meta.url), "utf8");
const root: Record<string, any> = {};
new Function("window", source)(root);
const { buildIndex, locate, context, clipBox, CONTEXT } = root.ktrlrCommentsCore;

test("the page's text collapses white space as a selection reads it, across text runs", () => {
  const ix = buildIndex([{ text: "\n  Pro plan\n   " }, { text: " " }, { text: "$20/mo  " }, { text: "per seat" }]);
  expect(ix.text).toBe("Pro plan $20/mo per seat");
});

test("a position maps back to its text run and offset, and forward again", () => {
  const ix = buildIndex([{ text: "  ab  " }, { text: "c\nd" }]);
  expect(ix.text).toBe("ab c d");
  expect(ix.back(0)).toEqual({ piece: 0, offset: 2 });
  expect(ix.back(3)).toEqual({ piece: 1, offset: 0 });
  expect(ix.back(5)).toEqual({ piece: 1, offset: 2 });
  expect(ix.back(6)).toBeNull();
  expect(ix.forward(1, 0)).toBe(3);
  expect(ix.forward(0, 0)).toBe(0);
});

test("a quote found once is taken, and a quote not found is outdated, never guessed", () => {
  const text = "Pricing Pro plan $20/mo per seat";
  expect(locate(text, "Pro  plan\n$20", "", "")).toEqual({ start: 8, end: 20 });
  expect(locate(text, "Pro plan $25", "", "")).toBeNull();
  expect(locate(text, "", "", "")).toBeNull();
});

test("context tells apart a quote that occurs more than once", () => {
  const text = "Basic: per seat. Team: per seat. Enterprise: per seat.";
  const team = text.indexOf("per seat", 10);
  expect(locate(text, "per seat", "Team:", " Enterprise")).toEqual({ start: team, end: team + 8 });
  expect(locate(text, "per seat", "", "")?.start, "no context: the first, as the daemon counts lines").toBe(text.indexOf("per seat"));
  expect(locate(text, "per seat", "Nothing like it", "zzz"), "context that matches none").toBeNull();
});

test("context survives an edit around the quote: the best match wins", () => {
  const before = "Intro. Team plan: per seat, billed monthly. Other plan: per seat, billed yearly.";
  const start = before.indexOf("per seat");
  const { prefix, suffix } = context(before, start, start + 8);
  expect(prefix.length).toBeLessThanOrEqual(CONTEXT);
  const after = "Intro, rewritten. Other plan: per seat, billed yearly. Team plan: per seat, billed monthly.";
  const moved = after.lastIndexOf("per seat");
  expect(locate(after, "per seat", prefix, suffix)).toEqual({ start: moved, end: moved + 8 });
});

test("a mark is cut to every box that clips it, and goes when none of it shows", () => {
  const cell = { left: 100, top: 300, right: 300, bottom: 340 };
  const scroller = { left: 0, top: 200, right: 250, bottom: 600 };
  expect(clipBox(cell, [])).toEqual(cell);
  expect(clipBox(cell, [scroller]), "a wide table's box cuts its right side").toEqual({ left: 100, top: 300, right: 250, bottom: 340 });
  expect(clipBox(cell, [scroller, { left: 0, top: 320, right: 800, bottom: 900 }]), "nested boxes cut in turn").toEqual({ left: 100, top: 320, right: 250, bottom: 340 });
  expect(clipBox(cell, [{ left: 0, top: 0, right: 800, bottom: 300 }]), "scrolled out above the box").toBeNull();
});

test("keep limits the search to the commented element", () => {
  const text = "per seat here and per seat there";
  const second = text.lastIndexOf("per seat");
  expect(locate(text, "per seat", "", "", (i: number) => i > 10)).toEqual({ start: second, end: second + 8 });
  expect(locate(text, "per seat", "", "", () => false)).toBeNull();
});

// The script with a page: a small fake of the DOM it touches, enough for pick mode, keys and element marks.
type Handler = (e: any) => void;
type Rect = { left: number; top: number; width: number; height: number; right: number; bottom: number };

function page() {
  const posted: any[] = [];
  const handlers: Record<string, Handler[]> = {};
  const win: Record<string, any> = { scrollX: 0, scrollY: 0, innerWidth: 800, innerHeight: 600, selected: "" };
  const shadow = { innerHTML: "" };
  const elements = new Map<string, any>();
  const element = (id: string, tagName: string, rect: Rect, extra: Record<string, any> = {}) => {
    const el = {
      id,
      tagName,
      nodeType: 1,
      parentElement: null,
      children: [],
      attrs: {} as Record<string, string>,
      innerText: "",
      isContentEditable: false,
      getAttribute(name: string) {
        return this.attrs[name] ?? null;
      },
      getBoundingClientRect() {
        return this.rect;
      },
      rect,
      style: { overflowX: "visible", overflowY: "visible" },
      clientLeft: 0,
      clientTop: 0,
      contains(other: any) {
        for (let at = other; at; at = at.parentElement) if (at === this) return true;
        return false;
      },
      scrolled: null as any,
      scrollIntoView(options: any) {
        this.scrolled = options;
      },
      ...extra,
    };
    elements.set(id, el);
    return el;
  };
  const documentElement = { nodeType: 1, tagName: "HTML", id: "", appendChild() {}, children: [] };
  const doc: Record<string, any> = {
    documentElement,
    body: { nodeType: 1, tagName: "BODY", id: "" },
    createElement: () => ({ style: {}, isConnected: true, attachShadow: () => shadow, contains: () => false }),
    addEventListener: (type: string, fn: Handler) => (handlers[type] ??= []).push(fn),
    querySelectorAll(selector: string) {
      const el = selector.startsWith("#") ? elements.get(selector.slice(1)) : null;
      return el ? [el] : [];
    },
    querySelector(selector: string) {
      return this.querySelectorAll(selector)[0] ?? null;
    },
  };
  Object.assign(win, {
    document: doc,
    webkit: { messageHandlers: { ktrlrComments: { postMessage: (text: string) => posted.push(JSON.parse(text)) } } },
    addEventListener() {},
    getComputedStyle: (el: any) => el.style ?? { overflowX: "visible", overflowY: "visible" },
    requestAnimationFrame: (fn: () => void) => fn(),
    getSelection: () => ({ isCollapsed: !win.selected, toString: () => win.selected, rangeCount: 0 }),
  });
  Object.assign(globalThis, { MutationObserver: class { observe() {} }, CSS: { escape: (s: string) => s }, NodeFilter: { SHOW_TEXT: 4 } });
  new Function("window", source)(win);
  const fire = (type: string, target: any, extra: Record<string, any> = {}) => {
    const e = { type, target, defaultPrevented: false, stopped: false, preventDefault() { this.defaultPrevented = true; }, stopPropagation() { this.stopped = true; }, ...extra };
    for (const fn of handlers[type] ?? []) fn(e);
    return e;
  };
  const rect = (left: number, top: number, width: number, height: number): Rect => ({ left, top, width, height, right: left + width, bottom: top + height });
  return { win, posted, shadow, element, fire, rect, last: () => posted[posted.length - 1] };
}

const colors = { mark: "rgba(1,2,3,0.3)", active: "rgba(9,9,9,0.9)" };

test("in pick mode the element under the pointer is outlined, and a click picks it without reaching the page", () => {
  const p = page();
  const card = p.element("card", "DIV", p.rect(10, 20, 200, 80), { innerText: "  Pro   plan\n $20  " });
  p.win.ktrlrComments.show({ comments: [], colors });
  p.win.ktrlrComments.pick(true);
  p.fire("mousemove", card);
  expect(p.shadow.innerHTML).toContain("border:2px solid rgba(9,9,9,0.9)");
  expect(p.shadow.innerHTML).toContain("left:10px;top:20px;width:200px;height:80px");
  const click = p.fire("click", card);
  expect(click.defaultPrevented && click.stopped, "the page does not see the click").toBe(true);
  expect(p.last()).toEqual({ type: "element", selector: "#card", tag: "div", quote: "Pro plan $20", rect: { x: 10, y: 20, w: 200, h: 80 } });
  expect(p.shadow.innerHTML, "the outline goes with pick mode").not.toContain("border");
  const after = p.fire("click", card);
  expect(after.defaultPrevented, "pick mode ended after one pick").toBe(false);
  expect(p.posted.filter((m) => m.type === "element")).toHaveLength(1);
});

test("an image's quote is its alt text, else its label or title, and may be empty", () => {
  const p = page();
  const logo = p.element("logo", "IMG", p.rect(0, 0, 40, 40), { innerText: "ignored" });
  const chart = p.element("chart", "SVG", p.rect(0, 0, 40, 40));
  const bare = p.element("bare", "CANVAS", p.rect(0, 0, 40, 40));
  logo.attrs.alt = "  Company  logo ";
  chart.attrs["aria-label"] = "Revenue";
  const quoteOf = (el: any) => {
    p.win.ktrlrComments.pick(true);
    p.fire("click", el);
    return p.last().quote;
  };
  expect(quoteOf(logo)).toBe("Company logo");
  expect(quoteOf(chart)).toBe("Revenue");
  expect(quoteOf(bare)).toBe("");
});

test("a long element's quote is cut to 180 characters and its rect to the window", () => {
  const p = page();
  const long = p.element("long", "P", p.rect(-20, 500, 900, 400), { innerText: "word ".repeat(100) });
  p.win.ktrlrComments.pick(true);
  p.fire("click", long);
  expect(p.last().quote.length).toBeLessThanOrEqual(180);
  expect(p.last().rect).toEqual({ x: 0, y: 500, w: 800, h: 100 });
});

test("Escape in pick mode ends it, and outside pick mode is left to the page", () => {
  const p = page();
  const card = p.element("card", "DIV", p.rect(0, 0, 10, 10));
  p.win.ktrlrComments.pick(true);
  const esc = p.fire("keydown", card, { key: "Escape" });
  expect(p.last()).toEqual({ type: "pickEnd" });
  expect(esc.defaultPrevented).toBe(true);
  p.fire("click", card);
  expect(p.posted.some((m) => m.type === "element"), "no longer picking").toBe(false);
  const count = p.posted.length;
  p.fire("keydown", card, { key: "Escape" });
  expect(p.posted).toHaveLength(count);
});

test("a click on html or body does not pick", () => {
  const p = page();
  p.win.ktrlrComments.pick(true);
  const e = p.fire("click", p.win.document.body);
  expect(e.defaultPrevented, "still swallowed").toBe(true);
  expect(p.posted.some((m) => m.type === "element")).toBe(false);
});

test("c posts a key only for a plain press with a selection, outside an input", () => {
  const p = page();
  const text = p.element("text", "P", p.rect(0, 0, 10, 10));
  const input = p.element("name", "INPUT", p.rect(0, 0, 10, 10));
  const editor = p.element("editor", "DIV", p.rect(0, 0, 10, 10), { isContentEditable: true });
  const keys = () => p.posted.filter((m) => m.type === "key");
  p.fire("keydown", text, { key: "c" });
  expect(keys(), "nothing selected").toHaveLength(0);
  p.win.selected = "Pro plan";
  for (const [target, extra] of [[input, {}], [editor, {}], [text, { metaKey: true }], [text, { ctrlKey: true }], [text, { altKey: true }], [text, { key: "d" }]] as const) {
    p.fire("keydown", target, { key: "c", ...extra });
  }
  expect(keys()).toHaveLength(0);
  const press = p.fire("keydown", text, { key: "c" });
  expect(keys()).toEqual([{ type: "key", key: "c" }]);
  expect(press.defaultPrevented).toBe(true);
});

test("a comment on an element with no quote is an outline placed by its selector, and outdated when it is gone", () => {
  const p = page();
  p.element("hero", "SECTION", p.rect(10, 300, 400, 120));
  p.win.scrollY = 50;
  p.win.ktrlrComments.show({
    comments: [
      { id: "rc-1", quote: "", active: false, anchor: { selector: "#hero", prefix: "", suffix: "" } },
      { id: "rc-2", quote: "", active: true, anchor: { selector: "#gone", prefix: "", suffix: "" } },
    ],
    colors,
  });
  expect(p.last()).toEqual({ type: "placed", placed: [{ id: "rc-1", y: 350 }], outdated: ["rc-2"] });
  expect(p.shadow.innerHTML).toContain("border:2px solid rgba(1,2,3,0.3)");
  expect(p.shadow.innerHTML).not.toContain("background");
  p.fire("click", p.win.document.body, { pageX: 12, pageY: 352 });
  expect(p.last()).toEqual({ type: "mark", id: "rc-1" });
  p.fire("click", p.win.document.body, { pageX: 200, pageY: 400 });
  expect(p.posted.filter((m) => m.type === "mark"), "the inside of the element is the page's").toHaveLength(1);
});


test("a mark inside a scrolling box follows the box's scroll and is cut to it", () => {
  const p = page();
  const box = p.element("box", "DIV", p.rect(0, 100, 300, 200), { style: { overflowX: "auto", overflowY: "auto" }, clientWidth: 300, clientHeight: 200 });
  const cell = p.element("cell", "TD", p.rect(20, 150, 100, 40));
  cell.parentElement = box;
  p.win.scrollY = 50;
  p.win.ktrlrComments.show({ comments: [{ id: "rc-1", quote: "", active: false, anchor: { selector: "#cell", prefix: "", suffix: "" } }], colors });
  expect(p.shadow.innerHTML).toContain("left:20px;top:200px;width:100px;height:40px");
  cell.rect = p.rect(20, 80, 100, 40);
  p.fire("scroll", box);
  expect(p.shadow.innerHTML, "scrolled up in the box: only the part still in it shows").toContain("left:20px;top:150px;width:100px;height:20px");
  cell.rect = p.rect(20, 20, 100, 40);
  p.fire("scroll", box);
  expect(p.shadow.innerHTML, "scrolled out of the box: no mark left behind").toBe("");
  p.fire("click", p.win.document.body, { pageX: 21, pageY: 71 });
  expect(p.posted.some((m) => m.type === "mark"), "nothing to click where the mark was").toBe(false);
});

test("a mark under a sticky header that covers its text does not show", () => {
  const p = page();
  const header = p.element("head", "TH", p.rect(0, 0, 400, 40));
  const cell = p.element("cell", "TD", p.rect(20, 10, 100, 20));
  let top: any = cell;
  p.win.document.elementFromPoint = () => top;
  p.win.ktrlrComments.show({ comments: [{ id: "rc-1", quote: "", active: false, anchor: { selector: "#cell", prefix: "", suffix: "" } }], colors });
  expect(p.shadow.innerHTML).toContain("left:20px;top:10px");
  top = header;
  p.fire("scroll", p.win.document);
  expect(p.shadow.innerHTML).toBe("");
  expect(p.posted.filter((m) => m.type === "placed").at(-1), "covered is still placed, not outdated").toEqual({ type: "placed", placed: [{ id: "rc-1", y: 10 }], outdated: [] });
});

test("scrolling to a comment scrolls its element into view, inner boxes too", () => {
  const p = page();
  const cell = p.element("cell", "TD", p.rect(20, 900, 100, 40));
  p.win.ktrlrComments.show({ comments: [{ id: "rc-1", quote: "", active: false, anchor: { selector: "#cell", prefix: "", suffix: "" } }], colors });
  p.win.ktrlrComments.scrollTo("rc-1");
  expect(cell.scrolled).toEqual({ block: "start", inline: "nearest", behavior: "smooth" });
  p.win.ktrlrComments.scrollTo("rc-gone");
});
