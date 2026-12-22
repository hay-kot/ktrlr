// The helpers every shipped mod shares, built in as `import { ... } from "ktrlr-ui"`.
// One evaluated copy serves every mod in a runtime, so nothing here may hold
// module-level state: a helper that needs a mod's state takes it as a parameter.
import { div, image, svg } from "gpui-kit";
import { InputState, Input, v_flex, h_flex, TextView } from "gpui-base";
import { focused, layout, layoutOptions, panes, run, setShared, settings, shared, spaces, theme, window, shell, Chip, SectionLabel } from "ktrlr";

// Inline rename, as in Hive: a double-click makes a label editable where it
// stands, with the same font and spot, the text selected and no box. Enter or a
// click elsewhere saves, Esc keeps the old name. Keep it in step with
// ui::inline_edit in src/ui/mod.rs.
export class Rename {
  // One state for the view's life: releasing it inside its own blur or
  // submit handler would free it while the host still holds it.
  init() {
    this.input = InputState.new({});
    this.id = null;
    this.save = null;
    this.input.on("submit", (_e, cx) => this.commit(cx));
    this.input.on("blur", (_e, cx) => this.commit(cx));
    // The field is as wide as its text.
    this.input.on("change", (_e, cx) => cx.notify());
  }

  start(id, value, save, cx) {
    this.id = id;
    this.save = save;
    this.input.set_value(value);
    this.input.set_selected_range({ start: 0, end: value.length });
    this.input.focus();
    cx.notify();
  }

  editing(id) {
    return this.id === id;
  }

  get active() {
    return this.id !== null;
  }

  commit(cx) {
    if (this.id === null) return;
    const save = this.save, name = this.input.value().trim();
    this.id = null;
    this.input.blur();
    save(name);
    cx.notify();
  }

  cancel(cx) {
    if (this.id === null) return;
    this.id = null;
    this.input.blur();
    cx.notify();
  }

  // The label's own text, editable: the text drawn once invisibly gives the
  // field its width, so nothing beside the label moves, and the input sits on
  // top in the label's font. The input reaches 14 px past the text: it scrolls
  // once its text plus a 10 px margin passes its width, which hid the first
  // letter. The label's container must not clip while editing.
  field(t) {
    const text = this.input.value() || " ";
    return div().relative().min_w(0).text_color(t.foreground)
      .on_key_down((e, cx) => { if (e.key === "escape") { cx.stop_propagation(); this.cancel(cx); } })
      .on_mouse_down("left", (_e, cx) => cx.stop_propagation())
      .child(div().invisible().whitespace_nowrap().overflow_hidden().pr(2).child(text))
      .child(div().absolute().top(0).bottom(0).left(0).right(-14).child(Input.new(this.input)));
  }
}

// Drag a tab to reorder it: the tab follows the pointer, the others slide
// out of its way (a native `left` transition), and the drop runs
// `command { id, index }` (1 = first). With `out` (session-tabs: "tab.drag"),
// a tab pulled down off the bar is handed to the window, which carries it
// into another tab's split.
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

  // On the bar's on_window_mouse_up. True when a drag ended (not a click). `first`: how many tabs
  // stand before `ids`, for a bar whose tabs move only inside a group.
  up(ids, gap, cx, first = 0) {
    const plan = this.plan(ids, gap);
    const dragged = Boolean(this.drag);
    this.press = null;
    this.drag = null;
    if (plan && plan.to !== plan.from) run(this.command, { id: ids[plan.from], index: first + plan.to + 1 });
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

// A side panel in a mod resizes from its inner edge, as ui::side_width::SideWidth
// does in Rust: a 6 px grab area with the resize cursor, a 1 px drag line while
// hovered or held, a minimum, a largest share of the view, and a double-click
// back to the default. The width is kept in shared.json under `key` as
// `{ width }`, in px at zoom 1, the shape the Rust panels keep.
const EDGE = 6;

export const clampWidth = (width, min, most) => Math.max(min, Math.min(width, Math.max(min, most)));

export class SideWidth {
  constructor({ key, side = "left", width, min, maxShare = 0.6 }) {
    this.key = key;
    this.side = side;
    this.initial = width;
    this.min = min;
    this.maxShare = maxShare;
    this.room = Infinity;
    this.hovered = false;
    this.press = null;
    this.live = null;
  }

  // The panel's width in px at zoom 1. `room` is the view's width at zoom 1,
  // so the panel never takes more than its share of it.
  width(room = this.room) {
    this.room = room;
    const kept = shared(this.key)?.width;
    const width = this.live ?? (typeof kept === "number" ? kept : this.initial);
    return clampWidth(width, this.min, room * this.maxShare);
  }

  get resizing() {
    return Boolean(this.press);
  }

  // The grab area. Add it as the last child of the view's relative box that the
  // panel sits on the edge of, so it paints over the content beside the panel.
  edge(id, cx) {
    const at = this.width() - EDGE / 2;
    const lit = this.hovered || this.resizing;
    return div()
      .id(id)
      .absolute()
      .top(0)
      .bottom(0)
      .when(this.side === "left", (d) => d.left(at))
      .when(this.side !== "left", (d) => d.right(at))
      .w(EDGE)
      .cursor_col_resize()
      .flex()
      .justify_center()
      .when(lit, (d) => d.child(div().w(1).h_full().bg(theme().drag)))
      .on_hover((over, cx) => { this.hovered = over; cx.notify(); })
      .on_mouse_down("left", (e, cx) => {
        cx.stop_propagation();
        if (e.click_count >= 2) this.reset();
        else this.press = { x: e.position.x, width: this.width() };
        cx.notify();
      });
  }

  // On the view's on_window_mouse_move: the edge follows the pointer anywhere in the window.
  move(e, cx) {
    if (!this.press) return;
    if (e.pressed_button !== "left") return void this.up(cx);
    const dx = (e.position.x - this.press.x) / (settings().zoom || 1);
    this.live = clampWidth(this.press.width + (this.side === "left" ? dx : -dx), this.min, this.room * this.maxShare);
    cx.notify();
  }

  // On the view's on_window_mouse_up. True when a drag ended.
  up(cx) {
    if (!this.press) return false;
    if (this.live !== null) setShared(this.key, { width: Math.round(this.live) });
    this.press = null;
    this.live = null;
    cx.notify();
    return true;
  }

  reset() {
    this.press = null;
    this.live = null;
    setShared(this.key, { width: null });
  }
}

// The agent a call that names one of `session`'s agents passes as `agent`: the agent of the focused pane when that pane is of this session,
// else the one that changed last, which a click on the session's row opens. undefined when the session has no agent here, so the daemon's
// own rule (the only agent) decides.
export function agentOf(session) {
  const f = focused();
  const pane = f?.space === session && f.pane ? panes().find(p => p.pane === f.pane) : undefined;
  return pane?.agent ?? spaces().find(s => s.id === session)?.agent ?? undefined;
}

// How every menu groups agent actions (`AgentAction`, the app's one list per agent), so the pane, tab and sidebar menus read alike
// (#10). Gives the actions themselves plus two markers each menu draws its own way: `{ heading }` names a group, and
// `{ submenu, icon, items }` folds rarely used ones (an agent's notify modes) under one row. `notify: "omit"` leaves the notify
// modes out, for a menu whose own Notify item already stands for the session.
export function agentMenu(actions, { notify = "submenu", heading = "Agent" } = {}) {
  const main = (actions ?? []).filter((a) => a.group !== "notify");
  const modes = notify === "submenu" ? (actions ?? []).filter((a) => a.group === "notify") : [];
  if (!main.length && !modes.length) return [];
  return [{ heading }, ...main, ...(modes.length ? [{ submenu: "Notify", icon: "bell", items: modes }] : [])];
}

// The agent part of a code session's row menu (`agents` of its spaces() row): one agent's actions under Agent, or with
// several, one submenu per agent under Agents, so the row stays short. Notify modes stay on each agent's own menus.
export function agentsMenu(agents) {
  const list = (agents ?? []).filter((a) => (a.actions ?? []).length);
  if (list.length === 1) return agentMenu(list[0].actions, { notify: "omit" });
  if (!list.length) return [];
  return [{ heading: "Agents" }, ...list.map((a) => ({ submenu: a.name, icon: "terminal", items: a.actions.filter((x) => x.group !== "notify") }))];
}

export function formatShortcut(keys, mac) {
  const labels = mac
    ? { control: "⌃", alt: "⌥", shift: "⇧", platform: "⌘", function: "Fn" }
    : { control: "Ctrl", alt: "Alt", shift: "⇧", platform: "Super", function: "Fn" };
  const modifier = new Map([
    ["ctrl", "control"], ["alt", "alt"], ["shift", "shift"], ["fn", "function"],
    ["cmd", "platform"], ["super", "platform"], ["win", "platform"],
    ["secondary", mac ? "platform" : "control"],
  ]);
  const keyLabels = new Map([...Object.entries(labels), ["escape", "Esc"], ["pageup", "Page Up"], ["pagedown", "Page Down"]]);
  const lowerAscii = text => text.replace(/[A-Z]/g, letter => letter.toLowerCase());

  return (keys ?? "").split(/\p{White_Space}+/u).filter(Boolean).map(stroke => {
    const parts = stroke.split("-");
    const held = new Set();
    let key;
    for (let i = 0; i < parts.length; i++) {
      const part = parts[i];
      const lower = lowerAscii(part);
      const mod = modifier.get(lower);
      if (mod) {
        held.add(mod);
      } else if (i === parts.length - 1) {
        if (/^[A-Z]$/.test(part)) held.add("shift");
        key = lower;
      } else if (parts[i + 1] === "" && stroke.endsWith("-")) {
        key = "-";
        break;
      } else if (parts[i + 1].length > 1 && parts[i + 1].startsWith(">")) {
        key = part;
        i++;
      } else {
        return stroke;
      }
    }
    // A modifier-only stroke presses the first held key in GPUI's priority order.
    if (key === undefined) {
      key = ["shift", "control", "alt", "platform", "function"].find(mod => held.has(mod));
      if (key === undefined) return stroke;
      held.delete(key);
    }
    const first = [...key][0] ?? "";
    const label = keyLabels.get(key) ?? first.toUpperCase() + key.slice(first.length);
    return [...Object.keys(labels).filter(mod => held.has(mod)).map(mod => labels[mod]), label].join(mac ? "" : " ");
  }).join(", ");
}

export const SIDEBAR = { id: "sidebar" };
export const DEFAULT_SIDEBAR_WIDTH = 268;
export const expanded = width => typeof width === "number" && width >= 160;
export const railWidth = () => window()?.platform === "macos" ? 76 : 44;
export const sidebarMode = () => layoutOptions().sidebar_button === "hide" ? "hide" : "rail";
export const sidebarWidthKey = (name = shared("layout")) => JSON.stringify(["sidebar.width", name]);
export const resizeSidebar = px => run("layout.resize", { ...SIDEBAR, px });
// A hidden sidebar leaves the sheet at the window's edge, so a margin takes its place.
// Both changes go out together: one resize for the terminals, not two.
const MARGIN = { id: "sheet-left-margin" };
export const hideSidebar = () => { run("layout.hide", SIDEBAR); run("layout.show", MARGIN); };
export const showSidebar = () => { run("layout.show", SIDEBAR); run("layout.hide", MARGIN); };

export function rememberWidth(root, sidebar) {
  if (!sidebar || (!sidebar.hidden && expanded(sidebar.size?.px))) return;
  const key = sidebarWidthKey();
  if (expanded(shared(key))) return;
  const source = root?.cloned_from?.name;
  const inherited = [
    sidebar.size?.px,
    source ? shared(sidebarWidthKey(source)) : null,
    shared("sidebar.width"),
  ].find(expanded);
  if (inherited !== undefined) setShared(key, inherited);
}

export function findNode(node, id) {
  if (node?.id === id) return node;
  for (const child of node?.children ?? []) {
    const found = findNode(child, id);
    if (found) return found;
  }
  return null;
}

export function toggleSidebar() {
  const root = layout();
  const sidebar = findNode(root, SIDEBAR.id);
  if (!sidebar) return;
  const width = sidebar.size?.px ?? DEFAULT_SIDEBAR_WIDTH;
  if (sidebar.hidden || !expanded(width)) {
    rememberWidth(root, sidebar);
    const remembered = shared(sidebarWidthKey());
    resizeSidebar(expanded(width) ? width : expanded(remembered) ? remembered : DEFAULT_SIDEBAR_WIDTH);
    if (sidebar.hidden) showSidebar();
    return;
  }
  setShared(sidebarWidthKey(), width);
  if (sidebarMode() === "hide") hideSidebar();
  else resizeSidebar(railWidth());
}

// Release notes read like a document: each `###` section as a heading, its
// items as Markdown in the same text view the Drive reader uses, and the
// gate's marker for work with no UI yet ([CLI only], [Backend only],
// [UI coming]) as a quiet chip in front of the item, never as brackets.
// What's new and Settings > Updates draw them the same way.

const MONTHS = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

const calendarDay = (d) => `${d.getFullYear()}-${d.getMonth()}-${d.getDate()}`;

export function relativeTime(d, now) {
  const minutes = Math.floor((now - d) / 60000);
  if (minutes < 1) return "now";
  if (calendarDay(d) === calendarDay(now)) return minutes < 60 ? `${minutes}m` : `${Math.floor(minutes / 60)}h`;
  if (calendarDay(d) === calendarDay(new Date(now.getFullYear(), now.getMonth(), now.getDate() - 1))) return "Yesterday";
  return `${MONTHS[d.getMonth()]} ${d.getDate()}`;
}

export function releaseDate(date) {
  const [year, month, day] = String(date ?? "").split("-");
  return year && MONTHS[Number(month) - 1] && Number(day) ? `${MONTHS[Number(month) - 1]} ${Number(day)}` : date;
}

export function versionHeader(t, note, trailing) {
  const text = shell().text;
  const header = h_flex().gap(10).items_center()
    .child(div().text_size(text.title).font_semibold().text_color(t.foreground).child(`${note.stable ? "Stable" : "Ktrlr"} ${note.version}`))
    .child(div().text_size(text.body).text_color(t.dim).child(releaseDate(note.date)));
  if (note.stable) header.child(div().text_size(text.body).text_color(t.dim).child(stableSpan(note.stable)));
  if (trailing) header.child(trailing);
  return header;
}

function stableSpan(stable) {
  if (!stable.since) return "The first stable release";
  const count = stable.covers.length;
  return `${count} dev release${count === 1 ? "" : "s"} since ${stable.since}`;
}

/**
 * Under a stable release's merged notes: the dev releases it covers, folded until `open`. Null for
 * a note with none (a dev release, or a stable whose dev notes this build doesn't have).
 */
export function devReleases(t, note, { open = false, onToggle, width = 0, onSizeChange } = {}) {
  const dev = note.dev ?? [];
  if (!note.stable || !dev.length) return null;
  const { text } = shell();
  const label = open ? "Hide the dev releases" : `Show the ${dev.length} dev release${dev.length === 1 ? "" : "s"}`;
  const toggle = h_flex().id(`rn-${note.version}-dev-toggle`).gap(6).items_center().cursor_pointer()
    .text_size(text.body).text_color(t.dim).hover((s) => s.text_color(t.foreground))
    .child(svg(open ? "icons/ui/chevron-down.svg" : "icons/ui/chevron-right.svg").flex_none().size(12).text_color(t.dim))
    .child(label);
  if (onToggle) toggle.on_click((_e, cx) => onToggle(!open, cx));
  const block = v_flex().gap(16).child(toggle);
  if (!open) return block;
  const list = v_flex().gap(18).pl(16).border_l(1).border_color(t.border);
  for (const release of dev) {
    list.child(v_flex().gap(12)
      .child(versionHeader(t, release))
      .child(releaseItems(t, release, { key: `${note.version}-dev-${release.version}`, width, onSizeChange })));
  }
  return block.child(list);
}

/** The items by area, then kind, in the order the notes give them. Releases before v0.1.176 have one area, "". */
function releaseSections(items) {
  const areas = [];
  for (const item of items) {
    const areaName = item.area || "";
    let area = areas.find(([name]) => name === areaName);
    if (!area) { area = [areaName, []]; areas.push(area); }
    const kindName = item.section || "";
    let kind = area[1].find(([name]) => name === kindName);
    if (!kind) { kind = [kindName, []]; area[1].push(kind); }
    kind[1].push(item);
  }
  return areas;
}

function releaseItem(t, key, it, index, mediaWidth) {
  const { text, radius } = shell();
  const id = `rn-${key}-${index}`;
  const line = h_flex().items_start().gap(8)
    .child(div().flex_none().mt(1).text_size(text.field).text_color(t.dim).child("\u2022"));
  if (it.marker) line.child(div().flex_none().mt(1).child(Chip.new(`${id}-marker`, { label: it.marker, tone: "neutral" })));
  line.child(div().flex_1().min_w(0).text_size(text.field).text_color(t.foreground).child(TextView.markdown(id, it.markdown)));
  const block = v_flex().gap(8).child(line);
  for (const media of it.media) {
    block.child(image(media.path).ml(16).rounded(radius.lg).w_full().h(Math.max(1, mediaWidth - 16) * media.height / media.width).flex_none());
  }
  return block;
}

export function releaseItems(t, note, { key = note.version, width = 0, onSizeChange } = {}) {
  const body = v_flex().id(`release-items-${key}`).gap(18);
  if (onSizeChange) body.on_size_change(onSizeChange);
  const mediaWidth = width / settings().zoom;
  let index = 0;
  const { text } = shell();
  for (const [area, kinds] of releaseSections(note.items)) {
    const group = v_flex().gap(area ? 12 : 18);
    if (area) group.child(div().text_size(text.field).font_semibold().text_color(t.foreground).child(area));
    for (const [name, items] of kinds) {
      const section = v_flex().gap(10);
      if (name) section.child(SectionLabel.new(area ? `rn-${key}-${area}-${name}` : `rn-${key}-${name}`, { text: name }));
      for (const it of items) section.child(releaseItem(t, key, it, index++, mediaWidth));
      group.child(section);
    }
    body.child(group);
  }
  return body;
}
