// Drag a tab to reorder it: the tab follows the pointer, the others slide
// out of its way (a native `left` transition), and the drop runs
// `command { id, index }` (1 = first). With `out` (session-tabs: "tab.drag"),
// a tab pulled down off the bar is handed to the window, which carries it
// into another tab's split. Copied in page-bar and session-tabs: mods don't
// share files.
import { run, theme } from "ktrlr";

const SLIDE = { duration: 140, easing: "ease-out" };
// How far below or above the bar a tab goes before it leaves it.
const OUT = 28;

export class Reorder {
  constructor(command, out = null) {
    this.command = command;
    this.out = out;
    this.widths = {};
    this.press = null;
    this.drag = null;
  }

  // Where the dragged tab would land among `ids`, and how far each other tab moves aside.
  plan(ids, gap) {
    const d = this.drag;
    const from = d ? ids.indexOf(d.id) : -1;
    if (from < 0) return null;
    const w = id => this.widths[id] ?? 0;
    let x = 0;
    const lefts = ids.map(id => { const l = x; x += w(id) + gap; return l; });
    const center = lefts[from] + w(d.id) / 2 + d.dx;
    const to = ids.filter((id, i) => i !== from && lefts[i] + w(id) / 2 < center).length;
    const span = w(d.id) + gap;
    const shift = {};
    ids.forEach((id, i) => {
      if (i === from) return;
      shift[id] = from < to && i > from && i <= to ? -span : to < from && i >= to && i < from ? span : 0;
    });
    return { from, to, shift };
  }

  // Applied to each tab (an element with a stable id).
  tab(el, id, plan) {
    el = el.relative().on_size_change(({ width }) => { this.widths[id] = width; });
    if (!plan) return el;
    // The tab in hand wears the drag color, as every drag surface does.
    if (id === this.drag.id) return el.left(this.drag.dx).opacity(0.9).border_1().border_color(theme().drag);
    // The transition only while dragging: after the drop the tabs take their
    // new places at once, or each would slide back from where it was shifted.
    return el.left(plan.shift[id] ?? 0).transition("left", SLIDE);
  }

  down(id, e) {
    this.press = { id, x: e.position?.x ?? 0, y: e.position?.y ?? 0 };
  }

  // On the bar's on_window_mouse_move.
  move(e, cx) {
    if (!this.press) return;
    if (e.pressed_button !== "left") return this.cancel(cx);
    const dx = e.position.x - this.press.x;
    if (this.out && Math.abs(e.position.y - this.press.y) > OUT) {
      const id = this.press.id;
      this.cancel(cx);
      run(this.out, { id });
      return;
    }
    if (!this.drag && Math.abs(dx) < 5) return;
    this.drag = { id: this.press.id, dx };
    cx.notify();
  }

  // On the bar's on_window_mouse_up. True when a drag ended (not a click).
  up(ids, gap, cx) {
    const plan = this.plan(ids, gap);
    const dragged = Boolean(this.drag);
    this.press = null;
    this.drag = null;
    if (plan && plan.to !== plan.from) run(this.command, { id: ids[plan.from], index: plan.to + 1 });
    if (dragged) cx.notify();
    return dragged;
  }

  cancel(cx) {
    this.press = null;
    if (this.drag) {
      this.drag = null;
      cx.notify();
    }
  }

  // The tab in hand, for a bar that sets its own border after tab().
  held(id) {
    return this.drag?.id === id;
  }

  get dragging() {
    return Boolean(this.drag);
  }
}
