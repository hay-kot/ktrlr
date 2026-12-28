// The card the session status bar opens when Catch up clashed (props: { session, base, files, message }).
// The daemon aborted the merge or rebase, so the checkout is as it was: the card lists the files and
// Send to agent types `message` into the session's agent with session.send. A busy agent refuses it and
// the card says so.

import { View, div } from "gpui-kit";
import { v_flex, h_flex } from "gpui-base";
import { daemonCall, theme, props, closeOverlay, shell, settings } from "ktrlr";
import { agentOf } from "ktrlr-ui";

const TEXT = shell().text;
const RADIUS = shell().radius;
const FADE = shell().fade;
// File names are ids: the terminal's monospace face, as the status bar sets them.
const mono = () => settings().font_family ?? "JetBrains Mono";

export default class CatchUpConflicts extends View {
  init(_props, cx) {
    this.handle = cx.focus_handle();
    this.handle.focus();
    this.sending = false;
    this.error = null;
  }

  close() {
    closeOverlay(props().overlay);
  }

  send(cx) {
    if (this.sending) return;
    const { session, message } = props();
    this.sending = true;
    this.error = null;
    cx.notify();
    cx.spawn(async (cx) => {
      const reply = await daemonCall("session.send", { session, agent: agentOf(session), text: message });
      this.sending = false;
      if (reply.ok) return this.close();
      this.error = reply.error.hint ? `${reply.error.message}: ${reply.error.hint}` : reply.error.message;
      cx.notify();
    });
  }

  button(t, id, label, primary, enabled, onClick) {
    const filled = primary && enabled;
    const b = h_flex().id(id).h(32).px(14).flex_none().items_center().rounded(RADIUS.lg).border_1()
      .border_color(filled ? t.primary : primary ? t.border : t.field_border).bg(filled ? t.primary : t.raised)
      .text_color(filled ? t.primary_foreground : primary ? t.dim : t.foreground).child(label);
    return enabled ? b.cursor_pointer().hover((s) => s.opacity(FADE.held)).on_click(onClick) : b.when(!primary, (el) => el.opacity(FADE.disabled));
  }

  render(cx) {
    const t = theme();
    const { base = "main", files = [] } = props();
    return v_flex().id("catch-up-conflicts").track_focus(this.handle)
      .on_key_down((e, cx) => {
        if (e.key === "enter") this.send(cx);
        else if (e.key === "escape") this.close();
        else return;
        cx.stop_propagation();
      })
      .size_full().min_h(0).p(18).gap(12).rounded(RADIUS.lg).bg(t.popover).text_size(TEXT.field)
      .child(h_flex().items_center()
        .child(div().flex_1().text_size(TEXT.title).font_semibold().text_color(t.foreground).child(`Catching up with ${base} clashed`))
        .child(div().text_size(TEXT.caption).text_color(t.dim).child("Esc")))
      .child(div().text_color(t.muted).child("Nothing changed in the checkout. These files differ on both sides:"))
      .child(v_flex().id("cuc-files").max_h(200).min_h(0).overflow_y_scroll().border_t_1().border_color(t.border)
        .children(files.map((file) => div().id(`cuc-file-${file}`).min_h(28).px(4).flex().items_center().border_b_1().border_color(t.border)
          .font_family(mono()).text_size(TEXT.body).text_color(t.foreground).truncate().child(file))))
      .when(Boolean(this.error), (el) => el.child(div().id("cuc-error").text_size(TEXT.caption).text_color(t.danger).child(this.error)))
      .child(h_flex().items_center().justify_end().gap(8).text_size(TEXT.body)
        .child(this.button(t, "cuc-close", "Close", false, true, () => this.close()))
        .child(this.button(t, "cuc-send", this.sending ? "Sending" : "Send to agent", true, !this.sending, (_e, cx) => this.send(cx))));
  }
}
