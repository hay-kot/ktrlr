// The notification history, hung from the page bar's bell: the daemon's rows
// (notification.list), newest first, grouped by day, with filters. A click goes
// to what the row is about and marks it read. The rows load when the popup
// opens and again whenever notifications().changed moves.
import { View, div } from "gpui-kit";
import { v_flex, h_flex, InputState, Input } from "gpui-base";
import { notifications, daemonCall, run, theme, closeOverlay, props } from "ktrlr";

const LIMIT = 200;

const FILTERS = [
  { key: "all", label: "All", test: () => true },
  { key: "needs", label: "Needs you", test: n => n.level === "needs" },
  { key: "finished", label: "Finished", test: n => n.event === "finished" || n.event === "stopped" },
  { key: "other", label: "Other", test: n => n.event === "raised" },
];

const pad = n => String(n).padStart(2, "0");
// The daemon writes UTC with nine fractional digits; trim them so every engine parses it.
const parse = at => new Date(String(at).replace(/\.\d+Z$/, "Z"));
const dayKey = d => `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}`;
const MONTHS = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

function dayLabel(d, now) {
  const yesterday = new Date(now.getFullYear(), now.getMonth(), now.getDate() - 1);
  if (dayKey(d) === dayKey(now)) return "Today";
  if (dayKey(d) === dayKey(yesterday)) return "Yesterday";
  return `${MONTHS[d.getMonth()]} ${d.getDate()}${d.getFullYear() === now.getFullYear() ? "" : `, ${d.getFullYear()}`}`;
}

// A bare id on the row's machine, as the commands take it: another machine's prefix.
const address = (n, id) => (n.machine && n.machine !== "local" ? `${n.machine}/${id}` : id);

export default class Notifications extends View {
  init(_props, cx) {
    this.rows = null;
    this.filter = "all";
    this.unreadOnly = false;
    this.query = "";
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
  open(n) {
    if (n.terminal) run("agent.focus", { terminal: address(n, n.terminal) });
    else if (n.session) run("space.select", { id: address(n, n.session) });
    if (!n.read_at) daemonCall("notification.read", { ids: [n.id] });
    closeOverlay(props().overlay);
  }
  matches(n, needle) {
    return [n.title, n.body, n.source].some(text => (text ?? "").toLowerCase().includes(needle));
  }
  pill(t, f, count) {
    const on = this.filter === f.key;
    return h_flex().id(`notif-pill-${f.key}`).h(24).px(9).gap(5).items_center().flex_none().rounded(12).text_size(11.5)
      .bg(on ? t.selected : "#00000000").text_color(on ? t.foreground : t.muted)
      .opacity(count === 0 && !on ? 0.5 : 1)
      .cursor_pointer().hover(s => s.bg(t.hover))
      .on_click((_e, cx) => { this.filter = f.key; cx.notify(); })
      .child(f.label).child(div().text_color(t.dim).child(String(count)));
  }
  row(t, n) {
    const unread = !n.read_at;
    const needs = n.level === "needs";
    const time = parse(n.at);
    const detail = [n.source, n.machine && n.machine !== "local" ? n.machine : null].filter(Boolean).join(" · ");
    return h_flex().id(`notif-${n.id}`).w_full().px(12).py(7).gap(9).items_start().flex_none()
      .cursor_pointer().hover(s => s.bg(t.row_step))
      .on_click(() => this.open(n))
      .child(div().w(34).flex_none().pt(1).text_size(11).text_color(t.dim).child(`${pad(time.getHours())}:${pad(time.getMinutes())}`))
      .child(div().size(6).mt(5).flex_none().rounded(3).bg(needs ? t.blocked : t.dim))
      .child(v_flex().flex_1().min_w(0).gap(1)
        .child(div().min_w(0).truncate().text_size(12.8).text_color(unread ? t.foreground : t.muted).when(unread, el => el.font_medium()).child(n.title))
        .when(Boolean(n.body), el => el.child(div().min_w(0).truncate().text_size(12).text_color(unread ? t.muted : t.dim).child(n.body)))
        .when(Boolean(detail), el => el.child(div().min_w(0).truncate().text_size(11).text_color(t.dim).child(detail))));
  }
  dayHeader(t, label, count) {
    return h_flex().id(`notif-day-${label}`).h(26).px(12).gap(6).items_end().pb(3).flex_none().text_size(11).text_color(t.dim)
      .child(label).child(div().child(String(count)));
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
    const list = [];
    let day = null;
    for (const n of shown) {
      const when = parse(n.at);
      const key = dayKey(when);
      if (key !== day) {
        day = key;
        const label = dayLabel(when, now);
        list.push(this.dayHeader(t, label, shown.filter(m => dayKey(parse(m.at)) === key).length));
      }
      list.push(this.row(t, n));
    }

    const canMark = state.unread > 0;
    const markAll = h_flex().id("notif-mark-all").h(26).px(10).items_center().rounded(7).flex_none().text_size(11.5)
      .border_1().border_color(t.input).text_color(t.foreground).opacity(canMark ? 1 : 0.4)
      .when(canMark, el => el.cursor_pointer().hover(s => s.bg(t.hover)).on_click((_e, cx) => {
        daemonCall("notification.read", { all: true });
        this.load(cx);
      }))
      .child("Mark all read");
    const unreadToggle = h_flex().id("notif-unread-only").h(24).px(9).items_center().flex_none().rounded(12).text_size(11.5)
      .bg(this.unreadOnly ? t.selected : "#00000000").text_color(this.unreadOnly ? t.foreground : t.muted)
      .cursor_pointer().hover(s => s.bg(t.hover))
      .on_click((_e, cx) => { this.unreadOnly = !this.unreadOnly; cx.notify(); })
      .child("Unread only");

    const empty = text => div().id("notif-empty").flex_1().flex().items_center().justify_center().text_size(12.5).text_color(t.dim).child(text);
    return v_flex().id("notifications").size_full().bg(t.popover).text_color(t.foreground)
      .child(h_flex().h(44).px(12).gap(8).items_center().flex_none()
        .child(div().text_size(14).font_semibold().child("Notifications"))
        .child(div().flex_1().text_size(12).text_color(t.dim).child(String(rows.length)))
        .child(markAll))
      .child(h_flex().px(8).pb(6).gap(2).items_center().flex_none()
        .children(FILTERS.map(f => this.pill(t, f, rows.filter(f.test).length))))
      .child(h_flex().px(12).pb(8).gap(8).items_center().flex_none()
        .child(Input.new(this.input).flex_1().h(28).px(9).rounded(7).border_1().border_color(t.input).bg(t.background).text_size(12).text_color(t.foreground))
        .child(unreadToggle))
      .child(div().h(1).bg(t.border).flex_none())
      .child(rows.length === 0 && this.rows !== null
        ? empty("No notifications yet")
        : shown.length === 0 && this.rows !== null
          ? empty("Nothing matches")
          : v_flex().id("notif-list").flex_1().min_h(0).overflow_y_scrollbar().pb(6).children(list))
      .child(div().h(1).bg(t.border).flex_none())
      .child(h_flex().h(28).px(12).items_center().flex_none().text_size(11).text_color(t.dim)
        .child(rows.length >= LIMIT ? `Showing ${shown.length} of the newest ${LIMIT}` : `Showing ${shown.length} of ${rows.length}`));
  }
}
