import { View, div, svg } from "gpui-kit";
import { h_flex, v_flex, InputState, Input } from "gpui-base";
import { daemonCall, closeOverlay, props, theme, shell } from "ktrlr";
import { relativeTime } from "ktrlr-ui";

const TEXT = shell().text;
const RADIUS = shell().radius;
const FADE = shell().fade;
// A row with a second line, as the palette's.
const ROW = 40;
const LIMIT = 100;
const icon = (name) => `icons/ui/${name}.svg`;

// One agent program's past conversations for the session's repo or chat folder (conversation.history), hung from the
// clock on the + menu's agent row (props: { session, agent, name, machine }). The daemon on the session's machine reads
// the agent's own records and searches them, newest first. Up and Down move, Enter or a click resumes the conversation
// in a new tab of the session (session.open with resume), in the view the agent opens in. A conversation an agent of
// the session runs now keeps its place, faded, naming the terminal that has it.

// The second line of a row: branch, how many messages the person sent, the terminal that runs it.
export function detailLine(row) {
  const parts = [];
  if (row.branch) parts.push(row.branch);
  if (row.turns != null) parts.push(`${row.turns} ${row.turns === 1 ? "message" : "messages"}`);
  if (row.held) parts.push(`Open in ${row.held}`);
  return parts.join(" · ");
}

// What the list says when it has no rows, or null while it has some.
export function emptyNote(list, query) {
  if (!list) return null;
  if (list.unsupported) return list.unsupported;
  if (list.conversations.length) return null;
  return query.trim() ? "No conversation matches" : "No past conversations here yet";
}

export default class HistoryPicker extends View {
  init(_props, cx) {
    this.list = null;
    this.failed = null;
    this.error = null;
    this.opening = false;
    this.query = "";
    this.at = 0;
    this.asked = 0;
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
    cx.spawn(async (cx) => {
      let reply;
      try {
        reply = await daemonCall("conversation.history", { session: props().session, agent: props().agent, query: this.query, limit: LIMIT });
      } catch (e) {
        reply = { ok: false, error: { message: String(e?.message ?? e) } };
      }
      if (asked !== this.asked) return;
      if (reply.ok) {
        this.list = reply.result;
        this.failed = null;
      } else this.failed = reply.error.message;
      cx.notify();
    });
  }

  pick(row, cx) {
    if (!row || row.held || this.opening) return;
    this.opening = true;
    this.error = null;
    cx.notify();
    cx.spawn(async (cx) => {
      const reply = await daemonCall("session.open", { session: props().session, terminal: "agent", agent: props().agent, resume: row.id });
      this.opening = false;
      if (reply.ok) return closeOverlay(props().overlay);
      this.error = reply.error.hint ? `${reply.error.message}: ${reply.error.hint}` : reply.error.message;
      cx.notify();
    });
  }

  row(t, row, index, now, cx) {
    const detail = detailLine(row);
    return h_flex().id(`history-${row.id}`).h(ROW).px(9).gap(10).rounded(RADIUS.control).items_center().flex_none()
      .text_color(t.foreground)
      .when(index === this.at, (el) => el.bg(t.selected))
      .when(index !== this.at && !row.held, (el) => el.hover((s) => s.bg(t.hover)))
      .when(Boolean(row.held), (el) => el.opacity(FADE.disabled).tooltip(`${row.held} runs this conversation now`))
      .when(!row.held, (el) => el.tooltip(row.title || row.id))
      .on_click((_e, cx) => this.pick(row, cx))
      .child(v_flex().flex_1().min_w(0).gap(2)
        .child(div().truncate().text_size(TEXT.body).child(row.title || row.id))
        .when(Boolean(detail), (el) => el.child(div().truncate().text_size(TEXT.caption).text_color(t.dim).child(detail))))
      .child(div().flex_none().text_size(TEXT.caption).text_color(t.dim).child(relativeTime(new Date(row.updated_at), now)));
  }

  render(cx) {
    const t = theme();
    const rows = this.rows();
    this.at = Math.max(0, Math.min(this.at, rows.length - 1));
    const now = new Date();
    const note = emptyNote(this.list, this.query);
    const machine = props().machine;
    const strip = this.failed ? (machine ? `Couldn't connect to ${machine}` : "Couldn't read the conversations") : null;
    return v_flex().id("history-picker").w_full().h(460).min_h(0).bg(t.popover).p(5).gap(4).text_size(TEXT.field)
      .on_key_down((e, cx) => {
        if (e.modifiers.control || e.modifiers.platform || e.modifiers.alt) return;
        if ((e.key !== "down" && e.key !== "up") || rows.length === 0) return;
        this.at = (this.at + (e.key === "down" ? 1 : rows.length - 1)) % rows.length;
        cx.stop_propagation();
        cx.notify();
      })
      .child(h_flex().h(28).px(9).gap(8).items_center().rounded(RADIUS.control).border_1().border_color(t.input).bg(t.background).flex_none()
        .child(svg(icon("search")).size(12).flex_none().text_color(t.dim))
        .child(Input.new(this.input).flex_1().text_color(t.foreground)))
      .when(Boolean(this.error), (el) => el.child(div().id("history-error").px(9).py(4).text_size(TEXT.caption).text_color(t.danger).child(this.error)))
      .child(v_flex().id("history-rows").flex_1().min_h(0).overflow_y_scrollbar()
        .when(!this.list && !this.failed, (el) => el.child(div().id("history-loading").px(9).py(6).text_color(t.dim).child("Reading conversations…")))
        .when(Boolean(note), (el) => el.child(div().id("history-empty").px(9).py(6).text_color(t.dim).child(note)))
        .children(rows.map((row, i) => this.row(t, row, i, now, cx)))
        .when(Boolean(this.list?.truncated) && rows.length > 0, (el) => el.child(div().px(9).py(6).text_size(TEXT.caption).text_color(t.dim).child("Older ones: search to find them"))))
      .when(Boolean(strip), (el) => el.child(h_flex().id("history-strip").h(26).px(9).gap(6).items_center().flex_none().border_t_1().border_color(t.border)
        .tooltip(this.failed)
        .child(svg(icon("alert")).size(12).flex_none().text_color(t.danger))
        .child(div().truncate().text_size(TEXT.caption).text_color(t.dim).child(strip))));
  }
}
