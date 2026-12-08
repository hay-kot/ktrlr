// Sets or removes one secret input of a plugin on one machine. Write-only: the field is masked, nothing here reads a stored
// value back, and the typed text goes straight to plugin_secret.set, never into props, shared state or a toast.
import { View, div, svg } from "gpui-kit";
import { v_flex, h_flex, InputState, Input } from "gpui-base";
import { daemonCall, props, closeOverlay, setShared, shared, theme, shell } from "ktrlr";

const TEXT = shell().text;
const RADIUS = shell().radius;
const FADE = shell().fade;

// Settings reads a plugin's inputs again when this moves: the secret ops send no event.
const SAVED_KEY = "settings.plugin-secret-saved";

export default class PluginSecret extends View {
  init(_props, cx) {
    this.input = InputState.new({ placeholder: "Paste the value" });
    this.input.set_masked(true);
    this.typed = false;
    this.busy = null; // "set" | "unset" while its call runs
    this.error = null;
    this.focused = true;
    this.input.on("change", (_e, cx) => { this.typed = this.input.value().length > 0; this.error = null; cx.notify(); });
    this.input.on("submit", (_e, cx) => this.save(cx));
    this.input.on("focus", (_e, cx) => { this.focused = true; cx.notify(); });
    this.input.on("blur", (_e, cx) => { this.focused = false; cx.notify(); });
    this.input.focus();
    cx.timer.after(300, () => this.input.focus());
    this.handle = cx.focus_handle();
  }

  close() {
    this.input.set_value("");
    closeOverlay(props().overlay);
  }

  async call(op, args, cx) {
    if (this.busy) return;
    const p = props();
    this.busy = op;
    this.error = null;
    cx.notify();
    const target = { machine: p.machine, plugin: p.plugin, key: p.key };
    const answer = op === "set" ? await daemonCall("plugin_secret.set", { ...target, value: args.value }) : await daemonCall("plugin_secret.unset", target);
    this.busy = null;
    if (!answer.ok) {
      const { message = "The daemon refused.", hint = "" } = answer.error ?? {};
      this.error = [message, hint].filter(Boolean).map((line) => (/[.!?]$/.test(line) ? line : `${line}.`)).join(" ");
      cx.notify();
      return;
    }
    setShared(SAVED_KEY, (Number(shared(SAVED_KEY)) || 0) + 1);
    this.close();
  }

  save(cx) {
    const value = this.input.value();
    if (!value) return;
    this.call("set", { value }, cx);
  }

  key(e, cx) {
    if (e.key === "escape") {
      this.close();
      cx.stop_propagation();
    }
  }

  render() {
    const t = theme();
    const p = props() ?? {};
    const where = p.machine === "local" ? "this computer" : p.machine;
    const button = (id, text, { primary = false, danger = false, enabled = true }, action) => h_flex().id(id).h(30).px(12).items_center()
      .rounded(RADIUS.control).border_1()
      .border_color(primary ? (danger ? t.danger : t.solid) : t.ring)
      .when(primary, (el) => el.bg(danger ? t.danger : t.solid))
      .text_size(TEXT.body).font_medium()
      .text_color(primary ? t.solid_foreground : danger ? t.danger : t.foreground)
      .when(!enabled, (el) => el.opacity(FADE.disabled))
      .when(enabled, (el) => el.cursor_pointer().hover((s) => s.opacity(0.88)).on_click((_e, cx) => action(cx)))
      .child(text);
    const canSave = this.typed && !this.busy;
    return v_flex().id("plugin-secret").track_focus(this.handle).on_key_down((e, cx) => this.key(e, cx))
      .w_full().bg(t.popover).text_color(t.foreground)
      .child(h_flex().flex_none().h(48).pl(18).pr(10).gap(10).items_center().border_b(1).border_color(t.border)
        .child(div().flex_1().min_w(0).text_size(TEXT.title).font_semibold().child(`${p.set ? "Replace" : "Set"} ${p.title || p.key}`))
        .child(div().id("ps-x").size(26).rounded(RADIUS.control).flex().items_center().justify_center()
          .text_color(t.muted).cursor_pointer().hover((s) => s.bg(t.hover).text_color(t.foreground))
          .on_click(() => this.close()).child(svg("icons/ui/x.svg").size(14))))
      .child(v_flex().px(18).pt(14).pb(16).gap(8)
        .child(div().text_size(TEXT.body).line_height("17px").text_color(t.muted)
          .child(`${p.plugin} gets it as ${p.env} on ${where}. It is stored on that machine only and never shown again.`))
        .child(Input.new(this.input).h(32).px(10).rounded(RADIUS.control).border_1().border_color(this.focused ? t.accent : t.input)
          .bg(t.background).text_size(TEXT.field).text_color(t.foreground))
        .when(Boolean(this.error), (el) => el.child(div().id("ps-error").text_size(TEXT.body).line_height("17px").text_color(t.danger).child(this.error))))
      .child(h_flex().flex_none().px(16).py(12).gap(8).items_center().border_t(1).border_color(t.border)
        .when(Boolean(p.set), (el) => el.child(button("ps-unset", this.busy === "unset" ? "Removing..." : "Remove", { danger: true, enabled: !this.busy }, (cx) => this.call("unset", {}, cx))))
        .child(div().flex_1())
        .child(button("ps-cancel", "Cancel", {}, () => this.close()))
        .child(button("ps-save", this.busy === "set" ? "Saving..." : "Save", { primary: true, enabled: canSave }, (cx) => this.save(cx))));
  }
}
