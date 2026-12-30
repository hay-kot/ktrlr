import { View, div, svg, image } from "gpui-kit";
import { h_flex, v_flex, InputState, Input, ScrollHandle } from "gpui-base";
import { daemonCall, closeOverlay, props, theme, shell, run } from "ktrlr";
import { relativeTime } from "ktrlr-ui";

const TEXT = shell().text;
const RADIUS = shell().radius;
const FADE = shell().fade;
const ROW = 40;
// The rows run to the popup's edges; the search box sits EDGE in from them.
const EDGE = 5;
const INSET = 14;
const GROUP_HEIGHT = 28;
const FOOTER = 26;
const LIST_MAX = 480;
const LIMIT = 100;
// With the loading row, about the height a full list fills, so the popup keeps its size when the rows come.
const SKELETON_ROWS = 9;
const SKELETON_WIDTHS = [62, 48, 70, 54, 40, 66, 52, 58];
const THIS_WEEK_DAYS = 6;
const icon = (name) => `icons/ui/${name}.svg`;

// One agent program's past conversations for the session's repo or chat folder (conversation.history), hung from the
// clock on the + menu's agent row (props: { session, agent, name, machine, repo, folder, icon, tint }). The daemon on
// the session's machine reads the agent's own records and searches them, newest first. Up and Down move, Enter or a
// click resumes the conversation in a new tab of the session (session.open with resume), in the view the agent opens
// in. A conversation an agent of the session runs now is not started twice: picking it shows the terminal that runs it.

const calendarDays = (d) => Date.UTC(d.getFullYear(), d.getMonth(), d.getDate()) / 86400000;

const GROUPS = ["Today", "Yesterday", "This week", "Earlier"];

// Calendar days, not 24-hour spans: a row from 23:50 last night is Yesterday at 00:10.
export function dayGroup(updatedAt, now) {
  const days = calendarDays(now) - calendarDays(new Date(updatedAt));
  if (days <= 0) return GROUPS[0];
  if (days === 1) return GROUPS[1];
  return days <= THIS_WEEK_DAYS ? GROUPS[2] : GROUPS[3];
}

// Rows keep the daemon's newest-first order, so each group is one run; `index` is the row's place in the whole list
// for the keyboard cursor. A group with no rows is not listed.
export function groupRows(rows, now) {
  const groups = [];
  rows.forEach((row, index) => {
    const label = dayGroup(row.updated_at, now);
    const last = groups[groups.length - 1];
    if (last?.label === label) last.rows.push({ row, index });
    else groups.push({ label, rows: [{ row, index }] });
  });
  return groups;
}

// The list child to scroll to for row `at`: the row, or its group's heading when it is the group's first row, so the
// heading stays in sight. Headings and rows are siblings in one column.
export function scrollTarget(rows, now, at) {
  let child = 0;
  for (const group of groupRows(rows, now)) {
    const heading = child++;
    for (const [i, { index }] of group.rows.entries()) {
      if (index === at) return i === 0 ? heading : child;
      child++;
    }
  }
  return 0;
}

// Clock time for today and yesterday, where the group heading already says the day; a date for older rows.
export function timeLabel(updatedAt, now) {
  const d = new Date(updatedAt);
  const group = dayGroup(updatedAt, now);
  if (group !== GROUPS[0] && group !== GROUPS[1]) return relativeTime(d, now);
  return `${String(d.getHours()).padStart(2, "0")}:${String(d.getMinutes()).padStart(2, "0")}`;
}

const folderName = (path) => String(path ?? "").replace(/[\\/]+$/, "").split(/[\\/]/).pop();
const sameFolder = (a, b) => String(a).replace(/[\\/]+$/, "") === String(b).replace(/[\\/]+$/, "");

// The second line of a row as segments: branch, how many messages the person sent, the checkout's folder name when
// it is not the session's own, and where an open one runs.
export function detailParts(row, ownFolder) {
  const parts = [];
  if (row.branch) parts.push({ icon: "git-branch", text: row.branch });
  if (row.turns != null) parts.push({ text: `${row.turns} ${row.turns === 1 ? "message" : "messages"}` });
  if (row.folder && ownFolder && !sameFolder(row.folder, ownFolder)) parts.push({ icon: "folder", text: folderName(row.folder) });
  if (row.held) parts.push({ icon: "terminal", text: `Open in ${row.held}` });
  return parts;
}

// Where the list stands: "loading" until the first answer, "failed" when that answer was an error, then "ready". A
// later failed read keeps the last list ("ready", dimmed under the strip).
export function listState(list, failed) {
  if (list) return "ready";
  return failed ? "failed" : "loading";
}

// What the list says when it has no rows, or null while it has some.
export function emptyNote(list, query, what = "conversations") {
  if (!list) return null;
  if (list.unsupported) return list.unsupported;
  if (list.conversations.length) return null;
  return query.trim() ? "No conversation matches" : `No past ${what} yet`;
}

export default class HistoryPicker extends View {
  init(_props, cx) {
    this.list = null;
    this.failed = null;
    this.pending = false;
    this.query = "";
    this.at = 0;
    this.asked = 0;
    this.scroll = ScrollHandle.new();
    this.input = InputState.new({ placeholder: `Search ${props().name ?? props().agent} conversations` });
    this.input.on("change", (_e, cx) => {
      this.query = this.input.value();
      this.at = 0;
      this.load(cx);
    });
    this.input.on("submit", (_e, cx) => this.pick(this.rows()[this.at], cx));
    this.input.focus();
    this.load(cx);
  }

  rows() { return this.list?.conversations ?? []; }

  // Each keystroke asks again; only the newest answer shows. A failed read keeps the last list under the strip.
  load(cx) {
    const asked = ++this.asked;
    this.pending = true;
    cx.spawn(async (cx) => {
      let reply;
      try {
        reply = await daemonCall("conversation.history", { session: props().session, agent: props().agent, query: this.query, limit: LIMIT });
      } catch (e) {
        reply = { ok: false, error: { message: String(e?.message ?? e) } };
      }
      if (asked !== this.asked) return;
      this.pending = false;
      if (reply.ok) {
        this.list = reply.result;
        this.failed = null;
      } else this.failed = reply.error.message;
      cx.notify();
    });
  }

  // Through the app's session.open, not the daemon's: only the app opens the tab of a conversation view, and the
  // daemon answers a conversation that a conversation view already runs with that view, which the app then shows.
  pick(row) {
    if (!row) return;
    closeOverlay(props().overlay);
    if (row.held_terminal) return run("pane.focus", { terminal: row.held_terminal });
    run("session.open", { id: props().session, terminal: "agent", agent: props().agent, resume: row.id });
  }

  segment(t, part) {
    return h_flex().gap(3).items_center().min_w(0).flex_none()
      .when(Boolean(part.icon), (el) => el.child(svg(icon(part.icon)).size(11).flex_none().text_color(t.dim)))
      .child(div().truncate().child(part.text));
  }

  row(t, row, index, now, cx) {
    const parts = detailParts(row, props().folder);
    return h_flex().id(`history-${row.id}`).h(ROW).px(INSET).gap(10).items_center().flex_none()
      .text_color(t.foreground)
      // ui::quiet_selection, as every list: one tint, and the pointer does not replace it.
      .when(index === this.at, (el) => el.bg(t.row_selected))
      .when(index !== this.at, (el) => el.hover((s) => s.bg(t.row_step)))
      .on_click((_e, cx) => this.pick(row, cx))
      .child(v_flex().flex_1().min_w(0).gap(3)
        .child(div().truncate().text_size(TEXT.body).line_height("16px").child(row.title || row.id))
        .when(parts.length > 0, (el) => el.child(h_flex().gap(6).items_center().overflow_hidden().text_size(TEXT.caption).line_height("14px").text_color(t.dim)
          .children(parts.flatMap((part, i) => (i ? [div().flex_none().child("·"), this.segment(t, part)] : [this.segment(t, part)]))))))
      .child(div().flex_none().text_size(TEXT.caption).text_color(t.dim).child(timeLabel(row.updated_at, now)));
  }

  spinner(t, id) {
    return svg(icon("spinner")).id(id).size(12).flex_none().text_color(t.muted).spin(shell().motion.spin);
  }

  // Rows of the shape a conversation takes, so the popup opens at its usual height and does not jump when they come.
  skeleton(t, i) {
    const bar = (w, h) => div().h(h).w(`${w}%`).rounded(RADIUS.sm).bg(t.chip);
    return h_flex().id(`history-skeleton-${i}`).h(ROW).px(INSET).gap(10).items_center().flex_none().opacity(FADE.inactive)
      .child(v_flex().flex_1().min_w(0).gap(5).child(bar(SKELETON_WIDTHS[i % SKELETON_WIDTHS.length], 9)).child(bar(28, 7)))
      .child(div().h(7).w(30).rounded(RADIUS.sm).bg(t.chip));
  }

  loading(t) {
    return [
      h_flex().id("history-loading").h(GROUP_HEIGHT).px(INSET).gap(6).items_center().flex_none().text_size(TEXT.detail).text_color(t.muted)
        .child(this.spinner(t, "history-loading-spinner")).child("Reading conversations…"),
      ...Array.from({ length: SKELETON_ROWS - 1 }, (_, i) => this.skeleton(t, i)),
    ];
  }

  // The first read failed: say so at a row's place, with the full error on hover and a way to ask again.
  failure(t) {
    return h_flex().id("history-error").h(ROW).px(INSET).gap(8).items_center().flex_none().text_size(TEXT.body).text_color(t.dim)
      .tooltip(this.failed)
      .child(svg(icon("alert")).size(12).flex_none().text_color(t.danger))
      .child(div().flex_1().min_w(0).truncate().child("Couldn't read the conversations"))
      .child(div().id("history-retry").h(22).px(8).flex_none().flex().items_center().rounded(RADIUS.control).text_color(t.foreground)
        .hover((s) => s.bg(t.hover)).on_click((_e, cx) => { this.failed = null; this.load(cx); cx.notify(); }).child("Try again"));
  }

  heading(t, label) {
    return div().id(`history-group-${label}`).h(GROUP_HEIGHT).px(INSET).pb(5).flex_none().flex().items_end()
      .text_size(TEXT.detail).font_semibold().text_color(t.muted).child(label);
  }

  header(t) {
    const { name, agent, repo, folder } = props();
    const where = repo ?? folderName(folder);
    const glyph = props().icon
      ? (props().tint ? svg(props().icon).size(14).text_color(t.foreground) : image(props().icon).size(14))
      : null;
    return h_flex().id("history-header").h(28).px(INSET).gap(8).items_center().flex_none()
      .when(Boolean(glyph), (el) => el.child(glyph))
      .child(div().text_size(TEXT.field).font_semibold().text_color(t.foreground).child(`${name ?? agent} conversations`))
      .when(Boolean(where), (el) => el.child(div().min_w(0).truncate().text_size(TEXT.body).text_color(t.dim).child(where)));
  }

  hint(t, key, label) {
    return h_flex().gap(4).items_center().flex_none()
      .child(div().h(16).px(4).rounded(RADIUS.sm).flex().items_center().text_size(TEXT.caption).bg(t.chip).text_color(t.chip_foreground).child(key))
      .child(div().child(label));
  }

  footer(t, strip) {
    return h_flex().id(strip ? "history-strip" : "history-footer").h(FOOTER).px(INSET).gap(12).items_center().flex_none().border_t_1().border_color(t.border)
      .text_size(TEXT.caption).text_color(t.dim)
      .when(Boolean(strip), (el) => el.tooltip(this.failed)
        .child(svg(icon("alert")).size(12).flex_none().text_color(t.danger))
        .child(div().truncate().child(strip)))
      .when(!strip, (el) => el.child(this.hint(t, "↑↓", "Move")).child(this.hint(t, "↵", "Resume in a new tab")).child(this.hint(t, "esc", "Close")));
  }

  render(cx) {
    const t = theme();
    const rows = this.rows();
    this.at = Math.max(0, Math.min(this.at, rows.length - 1));
    const now = new Date();
    const { name, agent, repo, folder, machine } = props();
    const what = `${name ?? agent} conversations${repo || folderName(folder) ? ` in ${repo ?? folderName(folder)}` : ""}`;
    const state = listState(this.list, this.failed);
    const note = emptyNote(this.list, this.query, what);
    const strip = this.failed ? (machine ? `Couldn't connect to ${machine}` : "Couldn't read the conversations") : null;
    return v_flex().id("history-picker").w_full().max_h(LIST_MAX).min_h(0).bg(t.popover).py(EDGE).gap(4).text_size(TEXT.field)
      .on_key_down((e, cx) => {
        if (e.modifiers.control || e.modifiers.platform || e.modifiers.alt) return;
        if ((e.key !== "down" && e.key !== "up") || rows.length === 0) return;
        this.at = (this.at + (e.key === "down" ? 1 : rows.length - 1)) % rows.length;
        this.scroll.scroll_to_item(scrollTarget(rows, Date.now(), this.at));
        cx.stop_propagation();
        cx.notify();
      })
      .child(this.header(t))
      .child(h_flex().h(28).mx(EDGE).px(INSET - EDGE).gap(8).items_center().rounded(RADIUS.control).border_1().border_color(t.field_border).bg(t.background).flex_none()
        .child(svg(icon("search")).size(12).flex_none().text_color(t.dim))
        .child(Input.new(this.input).flex_1().text_color(t.foreground))
        .child(div().size(12).flex_none().when(this.pending && state === "ready", (el) => el.child(this.spinner(t, "history-searching")))))
      .child(v_flex().id("history-rows").flex_1().min_h(0).overflow_y_scrollbar().track_scroll(this.scroll)
        .when(Boolean(this.failed && this.list), (el) => el.opacity(FADE.inactive))
        .when(state === "loading", (el) => el.children(this.loading(t)))
        .when(state === "failed", (el) => el.child(this.failure(t)))
        .when(Boolean(note), (el) => el.child(div().id("history-empty").h(ROW).px(INSET).flex().items_center().text_size(TEXT.body).text_color(t.dim).child(note)))
        .children(groupRows(rows, now).flatMap((group) => [this.heading(t, group.label), ...group.rows.map(({ row, index }) => this.row(t, row, index, now, cx))]))
        .when(Boolean(this.list?.truncated) && rows.length > 0, (el) => el.child(div().px(INSET).py(6).text_size(TEXT.caption).text_color(t.dim).child("Older ones: search to find them"))))
      .child(this.footer(t, strip));
  }
}
