// The notification history, hung from the page bar's bell: the daemon's rows
// (notification.list), newest first, grouped by day, with filters. Repeats of one
// event on one session or terminal fold into a single entry. A click goes to what
// the entry is about and marks its rows read. The rows load when the popup opens
// and again whenever notifications().changed moves.
import { View, div, svg, image, PathBuilder, Background } from "gpui-kit";
import { v_flex, h_flex, InputState, Input, Switch, ScrollHandle } from "gpui-base";
import { notifications, terminals, daemonCall, run, theme, closeOverlay, props, shared, setShared, SwitchFace, shell, tint, inkOn, featureEnabled } from "ktrlr";
import { relativeTime } from "ktrlr-ui";

// The app's text scale (src/ui/tokens.rs): name a step, not a size.
const TEXT = shell().text;
const RADIUS = shell().radius;

// The one inset every edge of the popup shares, on both sides: the dialogs' 12 px (radius.dialog).
const INSET = RADIUS.dialog;
const UNREAD_BAR = 2;
// How far the list fades out over its bottom edge while more rows wait below.
const FADE_HEIGHT = 32;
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

// A bare id on the row's machine, as the commands take it: another machine's prefix.
const address = (n, id) => (n.machine && n.machine !== "local" ? `${n.machine}/${id}` : id);
const remote = n => (n.machine && n.machine !== "local" ? n.machine : null);
// With one machine picked (machine.scope), other machines' rows show only when they need you, as the bell counts them.
const inScope = (n) => {
  const scope = (shared("machine.scope")?.machine ?? "").toLowerCase();
  return !scope || (n.machine || "local").toLowerCase() === scope || n.level === "needs";
};

// What a row is about, so repeats fold together; a row about nothing stays alone.
function targetKey(n) {
  if (n.session) return `${n.machine}|s|${n.session}`;
  if (n.terminal) return `${n.machine}|t|${n.terminal}`;
  if (n.inbox) return `${n.machine}|i|${n.inbox}|${n.item ?? ""}`;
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

// The row an entry shows, with the pending ask (ask.list) it offers: the newest unread `ask` row whose question still
// waits, so a newer row of the same session never hides it. Without one, the entry shows its latest row.
function shownRow(entry, asks) {
  for (const n of entry.rows) {
    const ask = askOf(n, asks);
    if (ask) return { n, ask };
  }
  return { n: entry.latest, ask: null };
}

// A linked machine sends only the start of a question when its waiting asks are too large for one message (`shortened` in
// ktrlr-daemon's asks.rs), and the row's text has that length then.
const CUT_QUESTION = 200;

// The pending ask behind an unread `ask` row: the same machine, session and question. Never another question of the session:
// its answers would stand under the wrong words. Ids from the daemon may carry the machine (`box/s-1`, `local/s-1`); rows
// carry it apart.
function askOf(n, asks) {
  if (n.source !== "ask" || n.read_at || !n.session || !n.body) return null;
  const bare = id => String(id ?? "").split("/").pop();
  // A linked machine with an older ktrl lists its asks without `questions`; its session still answers them.
  const mine = asks.filter(a => a.questions?.length && (a.machine ?? "local") === (n.machine ?? "local") && bare(a.session) === bare(n.session));
  const cut = [...n.body].length === CUT_QUESTION;
  return mine.find(a => a.questions[0].question === n.body) ?? (cut ? mine.find(a => a.questions[0].question.startsWith(n.body)) : null) ?? null;
}

const GLYPH = { agent: "terminal", task: "terminal", mod: "bell", system: "bell" };

export default class Notifications extends View {
  init(_props, cx) {
    this.rows = null;
    this.asks = [];
    // Labels picked so far on a pick-several ask, by its id.
    this.askPicks = new Map();
    const saved = shared(FILTER_KEY);
    this.filter = FILTERS.some(f => f.key === saved) ? saved : "all";
    this.unreadOnly = shared(UNREAD_ONLY_KEY) === true;
    this.query = "";
    this.hovered = null;
    this.requests = 0;
    this.loadedFor = notifications().changed;
    this.scroll = ScrollHandle.new();
    this.input = InputState.new({ placeholder: "Search" });
    this.input.on("change", (_e, cx) => { this.query = this.input.value(); cx.notify(); });
    // The ask that the number keys answer: the first one shown. The search box keeps its digits.
    this.keyed = null;
    this.searching = false;
    this.input.on("focus", () => { this.searching = true; });
    this.input.on("blur", () => { this.searching = false; });
    this.handle = cx.focus_handle();
    this.handle.focus();
    this.load(cx);
  }
  load(cx) {
    const request = ++this.requests;
    cx.spawn(async (cx) => {
      const reply = await daemonCall("notification.list", { limit: LIMIT });
      if (request !== this.requests) return;
      if (reply.ok) this.rows = reply.result.notifications ?? [];
      else if (this.rows === null) this.rows = [];
      const asks = await daemonCall("ask.list", {});
      if (request !== this.requests) return;
      if (asks.ok) this.asks = asks.result.asks ?? [];
      cx.notify();
    });
  }
  open(entry) {
    const n = entry.latest;
    // With its session, a row whose terminal has gone since goes to the session.
    if (n.terminal) run("nav.go", n.session ? { terminal: address(n, n.terminal), session: address(n, n.session) } : { terminal: address(n, n.terminal) });
    else if (n.session) run("nav.go", { session: address(n, n.session) });
    else if (n.inbox) run("inbox.open", n.item ? { inbox: address(n, n.inbox), item: address(n, n.item) } : { inbox: address(n, n.inbox) });
    const ids = entry.rows.filter(m => !m.read_at).map(m => m.id);
    if (ids.length > 0) daemonCall("notification.read", { ids });
    closeOverlay(props().overlay);
  }
  // Where a question shows on its full card: Needs you, or the session that asked while that feature is off.
  placeOf(ask) {
    if (featureEnabled("needs-you")) return { words: "More in Needs you", command: "needs_you.open", args: { ask: ask.id } };
    return { words: "More where it was asked", command: "nav.go", args: { session: ask.session.replace(/^local\//, "") } };
  }
  // The row stays unread: nobody answered yet.
  openAsk(ask) {
    const place = this.placeOf(ask);
    run(place.command, place.args);
    closeOverlay(props().overlay);
  }
  // Marks an entry read without going anywhere: it stays in the list, read.
  dismiss(entry, cx) {
    daemonCall("notification.read", { ids: entry.rows.map(m => m.id) });
    this.load(cx);
  }
  answer(ask, answer, cx) {
    this.askPicks.delete(ask.id);
    cx.spawn(async (cx) => {
      await daemonCall("ask.answer", { id: ask.id, answer });
      this.load(cx);
    });
  }
  decline(ask, cx) {
    cx.spawn(async (cx) => {
      await daemonCall("ask.cancel", { id: ask.id });
      this.load(cx);
    });
  }
  // One click on an option answers a pick-one ask; a pick-several ask toggles it and sends the picks with Answer.
  choose(ask, label, cx) {
    if (ask.questions[0].multi !== true) return this.answer(ask, [label], cx);
    const picks = this.askPicks.get(ask.id) ?? [];
    this.askPicks.set(ask.id, picks.includes(label) ? picks.filter(p => p !== label) : [...picks, label]);
    cx.notify();
  }
  key(e, cx) {
    const m = e.modifiers ?? {};
    if (this.searching || !this.keyed || !/^[1-9]$/.test(e.key) || m.platform || m.control || m.alt) return;
    const { ask } = this.keyed;
    const [question] = ask.questions;
    const options = question.options ?? [];
    const at = Number(e.key) - 1;
    if (at < options.length) this.choose(ask, options[at].label, cx);
    else if (at === options.length) this.openAsk(ask);
    else return;
    cx.stop_propagation();
  }
  // The ask's answers under its row, as on the question card: one full-width row each with thin lines between them. What needs more room is on the full card: the details and links, typed
  // words, a note, a reply, and an ask of several questions.
  askChoices(t, ask) {
    const [question] = ask.questions;
    const several = ask.questions.length > 1;
    const multi = !several && question.multi === true;
    const picks = this.askPicks.get(ask.id) ?? [];
    if (!several) this.keyed ??= { ask };
    const keys = this.keyed?.ask.id === ask.id;
    const options = several ? [] : question.options ?? [];
    const press = onClick => (_e, cx) => { cx.stop_propagation(); onClick(cx); };
    const stay = (_e, cx) => cx.stop_propagation();
    const row = (id, at, on, onClick, words) => h_flex().id(id).w_full().min_h(32).px(4).py(6).gap(8).items_start()
      .border_b_1().border_color(tint("foreground", "fill")).when(at === 0, el => el.border_t_1())
      .text_size(TEXT.body).text_color(t.foreground).cursor_pointer()
      .hover(s => s.bg(t.row_step)).active(s => s.bg(tint("foreground", "fill")))
      .on_mouse_down("left", stay).on_click(press(onClick))
      // One click answers a pick-one ask, so only a pick-several ask has something picked to show.
      .when(multi && at < options.length, el => el.child(div().flex_none().size(16).mt(2).flex().items_center().justify_center().rounded(RADIUS.sm)
        .border_1().border_color(on ? t.accent : t.dim)
        .when(on, el => el.bg(t.accent).child(svg("icons/ui/check.svg").size(11).text_color(inkOn(t.accent))))))
      .child(words)
      .when(keys && at < 9, el => el.child(div().flex_none().w(12).flex().justify_end().text_size(TEXT.detail).text_color(t.dim).child(String(at + 1))));
    const rows = options.map((o, i) => {
      return row(`ask-${ask.id}-${i}`, i, picks.includes(o.label), cx => this.choose(ask, o.label, cx), v_flex().flex_1().min_w(0)
        .child(h_flex().flex_wrap().items_baseline().gap(6).child(div().min_w(0).child(o.label))
          .when(o.recommended === true, el => el.child(div().flex_none().text_size(TEXT.detail).font_semibold().text_color(t.muted).child("Recommended"))))
        .when(Boolean(o.description), el => el.child(div().text_size(TEXT.detail).text_color(t.muted).child(o.description))));
    });
    if (several) {
      rows.push(row(`ask-${ask.id}-open`, 0, false, () => this.openAsk(ask), div().flex_1().min_w(0).child(`Answer ${ask.questions.length} questions`)));
    } else {
      const links = ask.links?.length ?? 0;
      const more = [ask.body && "details", links > 0 && (links === 1 ? "1 link" : `${links} links`), "note", "reply"].filter(Boolean).join(", ");
      rows.push(row(`ask-${ask.id}-more`, options.length, false, () => this.openAsk(ask), v_flex().flex_1().min_w(0)
        .child(this.placeOf(ask).words).child(div().text_size(TEXT.detail).text_color(t.muted).child(more[0].toUpperCase() + more.slice(1)))));
    }
    const quiet = (id, label, usable, onClick) => div().id(id).h(24).px(8).flex().items_center().flex_none().rounded(RADIUS.md).text_size(TEXT.detail)
      .text_color(t.muted).opacity(usable ? 1 : shell().fade.disabled).on_mouse_down("left", stay)
      .when(usable, el => el.cursor_pointer().hover(s => s.bg(t.hover).text_color(t.foreground)))
      .on_click(press(cx => { if (usable) onClick(cx); })).child(label);
    return v_flex().id(`ask-${ask.id}`).pt(6)
      .children(rows)
      .child(h_flex().id(`ask-${ask.id}-foot`).pt(4).justify_end().gap(4)
        .child(quiet(`ask-${ask.id}-decline`, "Decline", true, cx => this.decline(ask, cx)))
        .when(multi, el => el.child(quiet(`ask-${ask.id}-answer`, "Answer", picks.length > 0, cx => this.answer(ask, picks, cx))
          .border_1().border_color(t.border).text_color(t.foreground))));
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
  // One segment of the box the filters sit in, as ui::segment draws it.
  segment(t, f, count) {
    const on = this.filter === f.key;
    const usable = count > 0 || on;
    return h_flex().id(`notif-segment-${f.key}`).h(24).px(9).gap(6).items_center().flex_none().rounded(RADIUS.md).text_size(TEXT.body)
      .when(on, el => el.bg(t.raised).text_color(t.foreground))
      .when(!on, el => el.text_color(t.muted))
      .opacity(usable ? 1 : shell().fade.disabled)
      .when(usable, el => el.cursor_pointer().when(!on, el => el.hover(s => s.bg(t.hover).text_color(t.foreground))).on_click((_e, cx) => {
        this.filter = f.key;
        setShared(FILTER_KEY, f.key);
        cx.notify();
      }))
      .child(f.label).when(count > 0, el => el.child(div().text_size(TEXT.detail).text_color(t.dim).child(String(count))));
  }
  // The app's switch (ui::switch), as in Settings.
  toggle(t, id, on, onClick) {
    return Switch.new(id).checked(on).on_change((_next, cx) => onClick(null, cx))
      .flex_none().cursor_pointer().rounded_full().p(1).border_1().border_color("#00000000")
      .focus((el) => el.border_color(t.focus))
      .child(SwitchFace.new(`${id}-face`, { on }));
  }
  icon(t, n, program) {
    if (program?.icon) {
      return program.tint
        ? svg(program.icon).size(16).flex_none().text_color(t.muted)
        : image(program.icon).size(16).flex_none();
    }
    return svg(`icons/ui/${GLYPH[n.kind] ?? "bell"}.svg`).size(16).flex_none().text_color(t.dim);
  }
  // Whether rows wait below the visible part (the last layout's numbers; on_size_change and the wheel redraw).
  moreBelow() {
    const { y } = this.scroll.offset();
    return y + this.scroll.viewport_size().height < this.scroll.content_size().height - 1;
  }
  // Transparent popover to opaque, so rows dissolve into the bottom edge. The colour is the theme's, with its alpha swapped.
  bottomFade(t) {
    const rect = PathBuilder.fill().move_to("0%", "0%").line_to("100%", "0%").line_to("100%", "100%").line_to("0%", "100%").close().build();
    const clear = `${t.popover.slice(0, 7)}00`;
    const layer = window.paint_path(rect, Background.linear_gradient(180, clear, t.popover)).absolute().top(0).left(0).size_full();
    return div().id("notif-fade").absolute().left(0).bottom(0).w_full().h(FADE_HEIGHT).child(layer);
  }
  entry(t, entry, now, programs) {
    const { n, ask } = shownRow(entry, this.asks);
    const unread = entry.rows.some(m => !m.read_at);
    const needs = n.level === "needs" || n.event === "needs_you";
    const bad = !needs && n.level === "error";
    const bar = bad ? t.danger : t.blocked;
    const program = n.terminal ? programs.get(address(n, n.terminal)) : null;
    const quiet = n.event === "finished" || n.event === "stopped";
    // The terminal title behind a finished row is often stale, so those rows name the agent instead.
    const what = quiet ? (program?.name ?? n.source) : [n.body, n.event === "raised" ? n.source : null].filter(Boolean).join(" · ");
    const detail = [what, remote(n)].filter(Boolean).join(" · ");
    const titleColor = needs || unread ? t.foreground : n.event === "stopped" ? t.dim : t.muted;
    const count = entry.rows.length;
    const id = entry.rows.map(m => m.id).join("-");
    const hovered = this.hovered === id;
    // Over the time, not beside it: both end on the row's inset. Faded in, so hovering never shifts the row; a keyboard focus shows it too.
    const dismiss = div().id(`notif-dismiss-${id}`).size(18).absolute().top(0).right(0).flex().items_center().justify_center().rounded(RADIUS.controlSm)
      .text_color(t.dim).opacity(hovered ? 1 : 0)
      .hover(s => s.bg(t.hover).text_color(t.foreground)).focus(s => s.opacity(1).bg(t.hover))
      .tab_index(0).accessibility_label("Dismiss").tooltip("Dismiss")
      .on_mouse_down("left", (_e, cx) => cx.stop_propagation())
      .on_click((_e, cx) => { cx.stop_propagation(); this.dismiss(entry, cx); })
      .child(svg("icons/ui/close.svg").size(12));
    const when = div().id(`notif-when-${id}`).relative().flex_none().h(18).min_w(18).flex().items_center().justify_end()
      .child(div().text_size(TEXT.caption).text_color(t.dim).opacity(hovered ? 0 : 1).child(relativeTime(parse(n.at), now)))
      .child(dismiss);
    return h_flex().id(`notif-${id}`).relative().w_full().px(INSET).py(6).gap(9).items_start().flex_none()
      .when(needs || bad, el => el.child(div().id(`notif-bar-${id}`).absolute().left(0).top(0).bottom(0).w(UNREAD_BAR).bg(bar)))
      .cursor_pointer().hover(s => s.bg(t.row_step))
      .on_hover(this.hover(id))
      .on_click(() => this.open({ ...entry, latest: n }))
      .child(div().mt(1).child(this.icon(t, n, program)))
      .child(v_flex().flex_1().min_w(0).gap(1)
        .child(h_flex().gap(6).items_center()
          .child(div().flex_1().min_w(0).truncate().text_size(TEXT.field).text_color(titleColor).when(unread, el => el.font_medium()).child(n.title))
          .when(count > 1, el => el.child(div().flex_none().px(5).rounded(RADIUS.control).bg(t.hover).text_size(TEXT.caption).text_color(t.muted).child(`×${count}`)))
          .child(when))
        .when(Boolean(detail), el => el.child(div().min_w(0).truncate().text_size(TEXT.detail).text_color(t.dim).child(detail)))
        .when(Boolean(ask), el => el.child(this.askChoices(t, ask))));
  }
  dayHeader(t, label) {
    return div().id(`notif-day-${label}`).h(24).px(INSET).pt(8).flex_none().text_size(TEXT.caption).text_color(t.dim).child(label);
  }
  render(cx) {
    const t = theme();
    const state = notifications();
    if (state.changed !== this.loadedFor) {
      this.loadedFor = state.changed;
      this.load(cx);
    }
    const rows = (this.rows ?? []).filter(inScope);
    const needle = this.query.trim().toLowerCase();
    const active = FILTERS.find(f => f.key === this.filter);
    const shown = rows.filter(n => active.test(n) && (!this.unreadOnly || !n.read_at) && (!needle || this.matches(n, needle)));
    const now = new Date();
    const programs = new Map(terminals().map(term => [term.address, term.program]));
    const list = [];
    this.keyed = null;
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
    const markAll = h_flex().id("notif-mark-all").h(24).px(6).mr(-6).items_center().rounded(RADIUS.md).flex_none().text_size(TEXT.detail)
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
    return v_flex().id("notifications").track_focus(this.handle).on_key_down((e, cx) => this.key(e, cx)).size_full().bg(t.popover).text_color(t.foreground)
      .child(h_flex().h(40).px(INSET).gap(8).items_center().flex_none()
        .child(div().text_size(TEXT.title).font_semibold().child("Notifications"))
        .child(div().flex_1().text_size(TEXT.body).text_color(t.dim).child(state.unread > 0 ? `${state.unread} unread` : ""))
        .child(markAll))
      .child(h_flex().px(INSET).pb(6).gap(8).items_center().flex_none()
        // ui::segmented's box: the filters narrow this list, so they are segments, not tabs.
        .child(h_flex().id("notif-filters").gap(2).p(2).items_center().flex_none().rounded(RADIUS.lg).border_1().border_color(t.border)
          .children(FILTERS.map(f => this.segment(t, f, rows.filter(f.test).length))))
        .child(unreadSwitch))
      // ui::search_field's look: a 28 px outlined box on canvas with the magnifier, as in Drive and Tasks.
      .child(div().px(INSET).pb(8).flex_none()
        .child(h_flex().h(28).px(9).gap(6).items_center().rounded(RADIUS.control).border_1().border_color(t.border).bg(t.canvas)
          .child(svg("icons/ui/search.svg").size(13).flex_none().text_color(t.dim))
          .child(Input.new(this.input).flex_1().min_w(0).h_full().text_size(TEXT.body).text_color(t.foreground))))
      .child(div().h(1).bg(t.border).flex_none())
      .child(rows.length === 0 && this.rows !== null
        ? empty("No notifications yet")
        : shown.length === 0 && this.rows !== null
          ? empty("Nothing matches")
          : div().relative().flex_1().min_h(0)
            .child(v_flex().id("notif-list").size_full().overflow_y_scrollbar().track_scroll(this.scroll).pb(6)
              .on_size_change((_size, cx) => cx.notify())
              .on_scroll_wheel((_e, cx) => cx.notify())
              .children(list))
            .when(this.moreBelow(), el => el.child(this.bottomFade(t))))
      .when(rows.length >= LIMIT, el => el
        .child(div().h(1).bg(t.border).flex_none())
        .child(h_flex().h(28).px(INSET).items_center().flex_none().text_size(TEXT.caption).text_color(t.dim)
          .child(`Showing ${shown.length} of the newest ${LIMIT}`)));
  }
}
