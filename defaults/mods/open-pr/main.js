// The dialog that opens a session's pull request (props: { session }), from the branch popup's Open pull request row.
// Title and body start from the agent's draft (the session's `ship.draft_pr`, which `ktrl pr draft` sets) and follow a draft
// that arrives later until the person types. Ask agent types a request for that draft into the session's agent. Open
// pull request runs pr.open on the session's machine; a refusal stays in the dialog with what was typed.

import { View, div } from "gpui-kit";
import { v_flex, h_flex, InputState, Input, TextareaState, Textarea, Switch } from "gpui-base";
import { daemonCall, theme, props, closeOverlay, spaces, notify, SwitchFace, shell } from "ktrlr";
import { agentOf } from "ktrlr-ui";

const TEXT = shell().text;
const RADIUS = shell().radius;
const FADE = shell().fade;

// What Ask agent types into the session: the agent hands its draft back through pr.draft, never opens the pull request.
export function draftRequest(session) {
  return `Draft the pull request for this branch and hand it to ktrlr: run \`ktrl pr draft ${session} --title "<title>" --body "<body>"\`. `
    + "Write the title like the recent commit subjects (git log) and the body for a reviewer: what changed and why. Do not open the pull request.";
}

const sessionId = () => props().session;

export default class OpenPr extends View {
  init(_props, cx) {
    const ship = this.space()?.ship;
    this.draft = true;
    this.touched = false;
    this.opening = false;
    this.asking = false;
    this.asked = false;
    this.error = null;
    this.title = InputState.new({ placeholder: "Title", value: ship?.draft_pr?.title ?? "" });
    this.body = TextareaState.new({ placeholder: "What changed and why", value: ship?.draft_pr?.body ?? "", rows: 8 });
    for (const field of [this.title, this.body]) field.on("change", (_e, cx) => { this.touched = true; cx.notify(); });
    for (const field of [this.title, this.body]) {
      field.on("focus", (_e, cx) => { this.focused = field; cx.notify(); });
      field.on("blur", (_e, cx) => { if (this.focused === field) this.focused = null; cx.notify(); });
    }
    this.title.on("submit", (_e, cx) => this.open(cx));
    this.focused = this.title;
    this.title.focus();
    this.seen = JSON.stringify(ship?.draft_pr ?? null);
    // The draft comes from the agent through the daemon; the dialog takes a new one while the person has not typed.
    cx.timer.every(1000, (cx) => {
      const drafted = this.space()?.ship?.draft_pr ?? null;
      const now = JSON.stringify(drafted);
      if (now === this.seen) return;
      this.seen = now;
      if (drafted && !this.touched) {
        this.title.set_value(drafted.title);
        this.body.set_value(drafted.body);
        this.asked = false;
      }
      cx.notify();
    });
  }

  space() { return spaces().find((s) => s.id === sessionId()); }

  ready() { return Boolean(this.title.value().trim()) && !this.opening; }

  close() { closeOverlay(props().overlay); }

  open(cx) {
    if (!this.ready()) return;
    this.opening = true;
    this.error = null;
    cx.notify();
    cx.spawn(async (cx) => {
      const reply = await daemonCall("pr.open", { session: sessionId(), title: this.title.value().trim(), body: this.body.value().trim(), draft: this.draft });
      this.opening = false;
      if (reply.ok) {
        notify({ title: `Opened pull request #${reply.result.number}`, body: reply.result.url, level: "success" });
        return this.close();
      }
      this.error = reply.error.hint ? `${reply.error.message}: ${reply.error.hint}` : reply.error.message;
      cx.notify();
    });
  }

  ask(cx) {
    if (this.asking) return;
    this.asking = true;
    this.error = null;
    cx.notify();
    cx.spawn(async (cx) => {
      const reply = await daemonCall("session.send", { session: sessionId(), agent: agentOf(sessionId()), text: draftRequest(sessionId()) });
      this.asking = false;
      if (reply.ok) this.asked = true;
      else this.error = reply.error.hint ? `${reply.error.message}: ${reply.error.hint}` : reply.error.message;
      cx.notify();
    });
  }

  button(t, id, label, primary, enabled, onClick) {
    const filled = primary && enabled;
    const b = h_flex().id(id).h(32).px(14).flex_none().items_center().justify_center().rounded(RADIUS.lg).border_1()
      .border_color(filled ? t.primary : primary ? t.border : t.field_border).bg(filled ? t.primary : t.raised)
      .text_color(filled ? t.primary_foreground : primary ? t.dim : t.foreground).child(label);
    return enabled ? b.cursor_pointer().hover((s) => s.opacity(FADE.held)).on_click(onClick) : b.when(!primary, (el) => el.opacity(FADE.disabled));
  }

  label(t, text) {
    return div().pb(6).text_size(TEXT.detail).text_color(t.dim).child(text);
  }

  render(cx) {
    const t = theme();
    const space = this.space();
    const base = space?.git?.base || "main";
    const askLabel = this.asking ? "Asking…" : this.asked ? "Asked: waiting for the draft" : "Ask agent to draft";
    return v_flex().id("open-pr").size_full().min_h(0).p(18).gap(14).rounded(RADIUS.dialog).bg(t.popover).text_size(TEXT.field).text_color(t.foreground)
      .on_key_down((e, cx) => {
        if (e.key === "escape") this.close();
        else if (e.key === "enter" && (e.modifiers.platform || e.modifiers.control)) this.open(cx);
        else return;
        cx.stop_propagation();
      })
      .child(h_flex().items_center().gap(8)
        .child(div().text_size(TEXT.title).font_semibold().child("Open pull request"))
        .child(div().flex_1().min_w(0).truncate().text_size(TEXT.detail).text_color(t.dim).child(space?.branch ? `${space.branch} into ${base}` : ""))
        .child(div().id("open-pr-close").text_size(TEXT.caption).text_color(t.dim).cursor_pointer().on_click(() => this.close()).child("Esc")))
      .child(v_flex()
        .child(this.label(t, "Title"))
        .child(Input.new(this.title).h(34).px(10).rounded(RADIUS.control).border_1().border_color(this.focused === this.title ? t.focus : t.field_border).bg(t.background).text_size(TEXT.field)))
      .child(v_flex()
        .child(h_flex().items_center()
          .child(div().flex_1().child(this.label(t, "Description")))
          .child(div().id("open-pr-ask").pb(6).text_size(TEXT.detail).text_color(this.asking || this.asked ? t.dim : t.foreground)
            .when(!this.asking, (el) => el.cursor_pointer().hover((s) => s.underline()).on_click((_e, cx) => this.ask(cx)))
            .tooltip("Ask the session's agent to write the title and description; they show here when it is done")
            .child(askLabel)))
        .child(Textarea.new(this.body).h(170).px(10).py(8).rounded(RADIUS.control).border_1().border_color(this.focused === this.body ? t.focus : t.field_border).bg(t.background).text_size(TEXT.body)))
      .child(h_flex().id("open-pr-draft").gap(8).items_center().text_size(TEXT.body).text_color(t.muted)
        .child(Switch.new("open-pr-draft-switch").checked(this.draft).on_change((_next, cx) => { this.draft = !this.draft; cx.notify(); })
          .flex_none().cursor_pointer().rounded_full().p(1).border_1().border_color("#00000000").focus((el) => el.border_color(t.focus))
          .child(SwitchFace.new("open-pr-draft-face", { on: this.draft })))
        .child("Open as a draft"))
      .when(Boolean(this.error), (el) => el.child(div().id("open-pr-error").text_size(TEXT.detail).text_color(t.danger).child(this.error)))
      .child(h_flex().gap(8).items_center().text_size(TEXT.body)
        .child(this.button(t, "open-pr-cancel", "Cancel", false, true, () => this.close()))
        .child(div().flex_1().child(this.button(t, "open-pr-open", this.opening ? "Opening…" : "Open pull request", true, this.ready(), (_e, cx) => this.open(cx)).w_full())));
  }
}
