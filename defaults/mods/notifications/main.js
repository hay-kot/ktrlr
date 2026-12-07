// The notification history, hung from the page bar's bell: the daemon's rows
// (notification.list), newest first, grouped by day, with filters. Repeats of one
// event on one session or terminal fold into a single entry. A click goes to what
// the entry is about and marks its rows read. The rows load when the popup opens
// and again whenever notifications().changed moves.
import { View, div, svg, image } from "gpui-kit";
import { v_flex, h_flex, InputState, Input } from "gpui-base";
import { notifications, terminals, daemonCall, run, theme, closeOverlay, props, shared, setShared, shell } from "ktrlr";

// The app's text scale (src/ui/tokens.rs): name a step, not a size.
const TEXT = shell().text;
const RADIUS = shell().radius;

const LIMIT = 200;
// The tab and the Unread switch outlive the popup: shared() keeps them across opens and restarts.
const FILTER_KEY = "notifications.filter";
const UNREAD_ONLY_KEY = "notifications.unreadOnly";

// Needs-you rows have no tab of their own (Hayden, t-42umx3v5): they show in All with a red edge.
const FILTERS = [
  { key: "all", label: "All", test: () => true },
  { key: "finished", label: "Finished", test: n => n.event === "finished" || n.event === "stopped" },
  { key: "other", label: "Other", test: n => n.event === "raised" },
];

const pad = n => String(n).padStart(2, "0");
// The daemon writes UTC with nine fractional digits; trim them so every engine parses it.
const parse = at => new Date(String(at).replace(/\.\d+Z$/, "Z"));
const dayKey = d => `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}`;
const MONTHS = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

const yesterdayOf = now => new Date(now.getFullYear(), now.getMonth(), now.getDate() - 1);

function dayLabel(d, now) {
  if (dayKey(d) === dayKey(now)) return "Today";
  if (dayKey(d) === dayKey(yesterdayOf(now))) return "Yesterday";
  return `${MONTHS[d.getMonth()]} ${d.getDate()}${d.getFullYear() === now.getFullYear() ? "" : `, ${d.getFullYear()}`}`;
}

function relativeTime(d, now) {
  const minutes = Math.floor((now - d) / 60000);
  if (minutes < 1) return "now";
  if (dayKey(d) === dayKey(now)) return minutes < 60 ? `${minutes}m` : `${Math.floor(minutes / 60)}h`;
  if (dayKey(d) === dayKey(yesterdayOf(now))) return "Yesterday";
  return `${MONTHS[d.getMonth()]} ${d.getDate()}`;
}

// A bare id on the row's machine, as the commands take it: another machine's prefix.
const address = (n, id) => (n.machine && n.machine !== "local" ? `${n.machine}/${id}` : id);
const remote = n => (n.machine && n.machine !== "local" ? n.machine : null);

// What a row is about, so repeats fold together; a row about nothing stays alone.
function targetKey(n) {
  if (n.session) return `${n.machine}|s|${n.session}`;
  if (n.terminal) return `${n.machine}|t|${n.terminal}`;
  return null;
}

// Rows are newest first, so an entry sits where its latest row is.
function fold(rows) {
  const entries = [];
  const open = new Map();
  for (const n of rows) {
    const target = targetKey(n);
    const key = target && `${target}|${n.event}`;
    const entry = key && open.get(key);
    if (entry) {
      entry.rows.push(n);
      continue;
    }
    const created = { latest: n, rows: [n] };
    entries.push(created);
    if (key) open.set(key, created);
  }
  return entries;
}

const GLYPH = { agent: "terminal", task: "terminal", mod: "bell", system: "bell" };

export default class Notifications extends View {
  init(_props, cx) {
    this.rows = null;
    const saved = shared(FILTER_KEY);
    this.filter = FILTERS.some(f => f.key === saved) ? saved : "all";
    this.unreadOnly = shared(UNREAD_ONLY_KEY) === true;
    this.query = "";
    this.hovered = null;
    this.requests = 0;
    this.loadedFor = notifications().changed;
    this.input = InputState.new({ placeholder: "Search" });
    this.input.on("change", (_e, cx) => { this.query = this.input.value(); cx.notify(); });
    this.load(cx);
  }
  load(cx) {
    const request = ++this.requests;
    cx.spawn(async (cx) => {
      const reply = await daemonCall("notification.list", { limit: LIMIT });
      if (request !== this.requests) return;
      if (reply.ok) this.rows = reply.result.notifications ?? [];
      else if (this.rows === null) this.rows = [];
      cx.notify();
    });
  }
  open(entry) {
    const n = entry.latest;
    if (n.terminal) run("agent.focus", { terminal: address(n, n.terminal) });
    else if (n.session) run("space.select", { id: address(n, n.session) });
    const ids = entry.rows.filter(m => !m.read_at).map(m => m.id);
    if (ids.length > 0) daemonCall("notification.read", { ids });
    closeOverlay(props().overlay);
  }
  // Marks an entry read without going anywhere: it stays in the list, read.
  dismiss(entry, cx) {
    daemonCall("notification.read", { ids: entry.rows.map(m => m.id) });
    this.load(cx);
  }
  hover(id) {
    return (hovered, cx) => {
      if (hovered) this.hovered = id;
      else if (this.hovered === id) this.hovered = null;
      cx.notify();
    };
  }
  matches(n, needle) {
    return [n.title, n.body, n.source].some(text => (text ?? "").toLowerCase().includes(needle));
  }
  pill(t, f, count) {
    const on = this.filter === f.key;
    const usable = count > 0 || on;
    return h_flex().id(`notif-pill-${f.key}`).h(24).px(6).gap(4).items_center().flex_none().rounded_full().text_size(TEXT.detail)
      .bg(on ? t.accent : "#00000000").text_color(on ? t.accent_foreground : t.muted)
      .opacity(usable ? 1 : 0.4)
      .when(usable, el => el.cursor_pointer().when(!on, el => el.hover(s => s.bg(t.hover))).on_click((_e, cx) => {
        this.filter = f.key;
        setShared(FILTER_KEY, f.key);
        cx.notify();
      }))
      .child(f.label).when(count > 0, el => el.child(div().text_color(on ? t.accent_foreground : t.dim).opacity(on ? 0.75 : 1).child(String(count))));
  }
  // The settings frame's switch, shrunk so it fits beside the pills in a 360 px popup.
  toggle(t, id, on, onClick) {
    return div().id(id).w(28).h(16).rounded(RADIUS.lg).p(2).flex_none().cursor_pointer()
      .bg(on ? t.accent : t.hover).flex().when(on, el => el.justify_end())
      .on_click(onClick)
      .child(div().w(12).h(12).rounded(RADIUS.md).bg(on ? t.accent_foreground : t.muted));
  }
  icon(t, n, program) {
    if (program?.icon) {
      return program.tint
        ? svg(program.icon).size(16).flex_none().text_color(t.muted)
        : image(program.icon).size(16).flex_none();
    }
    return svg(`mods/workspace-chrome/${GLYPH[n.kind] ?? "bell"}.svg`).size(16).flex_none().text_color(t.dim);
  }
  entry(t, entry, now, programs) {
    const n = entry.latest;
    const unread = entry.rows.some(m => !m.read_at);
    const needs = n.level === "needs" || n.event === "needs_you";
    const program = n.terminal ? programs.get(address(n, n.terminal)) : null;
    const quiet = n.event === "finished" || n.event === "stopped";
    // The terminal title behind a finished row is often stale, so those rows name the agent instead.
    const what = quiet ? (program?.name ?? n.source) : [n.body, n.event === "raised" ? n.source : null].filter(Boolean).join(" · ");
    const detail = [what, remote(n)].filter(Boolean).join(" · ");
    const titleColor = needs || unread ? t.foreground : n.event === "stopped" ? t.dim : t.muted;
    const count = entry.rows.length;
    const id = entry.rows.map(m => m.id).join("-");
    // Faded in, not added, so hovering never shifts the row; a keyboard focus shows it too.
    const dismiss = div().id(`notif-dismiss-${id}`).size(18).flex_none().flex().items_center().justify_center().rounded(RADIUS.controlSm)
      .text_color(t.dim).opacity(this.hovered === id ? 1 : 0)
      .hover(s => s.bg(t.hover).text_color(t.foreground)).focus(s => s.opacity(1).bg(t.hover))
      .tab_index(0).accessibility_label("Dismiss").tooltip("Dismiss")
      .on_mouse_down("left", (_e, cx) => cx.stop_propagation())
      .on_click((_e, cx) => { cx.stop_propagation(); this.dismiss(entry, cx); })
      .child(svg("mods/pane/close.svg").size(12));
    return h_flex().id(`notif-${id}`).w_full().px(10).py(6).gap(9).items_start().flex_none()
      .border_l(2).border_color(needs ? t.blocked : "#00000000")
      .cursor_pointer().hover(s => s.bg(t.row_step))
      .on_hover(this.hover(id))
      .on_click(() => this.open(entry))
      .child(div().mt(1).child(this.icon(t, n, program)))
      .child(v_flex().flex_1().min_w(0).gap(1)
        .child(h_flex().gap(6).items_center()
          .child(div().flex_1().min_w(0).truncate().text_size(TEXT.field).text_color(titleColor).when(unread, el => el.font_medium()).child(n.title))
          .when(count > 1, el => el.child(div().flex_none().px(5).rounded(RADIUS.control).bg(t.hover).text_size(TEXT.caption).text_color(t.muted).child(`×${count}`)))
          .child(div().flex_none().text_size(TEXT.caption).text_color(t.dim).child(relativeTime(parse(n.at), now)))
          .child(dismiss))
        .when(Boolean(detail), el => el.child(div().min_w(0).truncate().text_size(TEXT.detail).text_color(t.dim).child(detail))));
  }
  dayHeader(t, label) {
    return div().id(`notif-day-${label}`).h(24).px(12).pt(8).flex_none().text_size(TEXT.caption).text_color(t.dim).child(label);
  }
  render(cx) {
    const t = theme();
    const state = notifications();
    if (state.changed !== this.loadedFor) {
      this.loadedFor = state.changed;
      this.load(cx);
    }
    const rows = this.rows ?? [];
    const needle = this.query.trim().toLowerCase();
    const active = FILTERS.find(f => f.key === this.filter);
    const shown = rows.filter(n => active.test(n) && (!this.unreadOnly || !n.read_at) && (!needle || this.matches(n, needle)));
    const now = new Date();
    const programs = new Map(terminals().map(term => [term.address, term.program]));
    const list = [];
    const days = new Map();
    for (const n of shown) {
      const key = dayKey(parse(n.at));
      if (!days.has(key)) days.set(key, []);
      days.get(key).push(n);
    }
    for (const dayRows of days.values()) {
      list.push(this.dayHeader(t, dayLabel(parse(dayRows[0].at), now)));
      for (const entry of fold(dayRows)) list.push(this.entry(t, entry, now, programs));
    }

    const canMark = state.unread > 0;
    const markAll = h_flex().id("notif-mark-all").h(24).px(6).items_center().rounded(RADIUS.md).flex_none().text_size(TEXT.detail)
      .text_color(t.dim).opacity(canMark ? 1 : 0.4)
      .when(canMark, el => el.cursor_pointer().hover(s => s.text_color(t.foreground)).on_click((_e, cx) => {
        daemonCall("notification.read", { all: true });
        this.load(cx);
      }))
      .child("Mark all read");
    const unreadSwitch = h_flex().gap(6).items_center().flex_none().ml_auto().text_size(TEXT.detail).text_color(t.muted)
      .child("Unread")
      .child(this.toggle(t, "notif-unread-only", this.unreadOnly, (_e, cx) => {
        this.unreadOnly = !this.unreadOnly;
        setShared(UNREAD_ONLY_KEY, this.unreadOnly);
        cx.notify();
      }));

    const empty = text => div().id("notif-empty").flex_1().flex().items_center().justify_center().text_size(TEXT.body).text_color(t.dim).child(text);
    return v_flex().id("notifications").size_full().bg(t.popover).text_color(t.foreground)
      .child(h_flex().h(40).px(12).gap(8).items_center().flex_none()
        .child(div().text_size(TEXT.title).font_semibold().child("Notifications"))
        .child(div().flex_1().text_size(TEXT.body).text_color(t.dim).child(state.unread > 0 ? `${state.unread} unread` : ""))
        .child(markAll))
      .child(h_flex().px(8).pb(6).gap(1).items_center().flex_none()
        .children(FILTERS.map(f => this.pill(t, f, rows.filter(f.test).length)))
        .child(unreadSwitch))
      // ui::search_field's look: a 28 px outlined box on canvas with the magnifier, as in Drive and Tasks.
      .child(div().px(12).pb(8).flex_none()
        .child(h_flex().h(28).px(9).gap(6).items_center().rounded(RADIUS.control).border_1().border_color(t.border).bg(t.canvas)
          .child(svg("mods/workspace-chrome/search.svg").size(13).flex_none().text_color(t.dim))
          .child(Input.new(this.input).flex_1().min_w(0).h_full().text_size(TEXT.body).text_color(t.foreground))))
      .child(div().h(1).bg(t.border).flex_none())
      .child(rows.length === 0 && this.rows !== null
        ? empty("No notifications yet")
        : shown.length === 0 && this.rows !== null
          ? empty("Nothing matches")
          : v_flex().id("notif-list").flex_1().min_h(0).overflow_y_scrollbar().pb(6).children(list))
      .when(rows.length >= LIMIT, el => el
        .child(div().h(1).bg(t.border).flex_none())
        .child(h_flex().h(28).px(12).items_center().flex_none().text_size(TEXT.caption).text_color(t.dim)
          .child(`Showing ${shown.length} of the newest ${LIMIT}`)));
  }
}
