// Inline rename: a double-click turns a label into a field in place. Enter
// saves, Esc or a click elsewhere keeps the old name. Copied in session-tabs
// and sheet-side: mods don't share files, so keep the copies the same.
import { div } from "gpui-kit";
import { InputState, Input } from "gpui-base";

export class Rename {
  // One state for the view's life: releasing it inside its own blur or
  // submit handler would free it while the host still holds it.
  init() {
    this.input = InputState.new({});
    this.id = null;
    this.save = null;
    this.input.on("submit", (_e, cx) => this.commit(cx));
    this.input.on("blur", (_e, cx) => this.cancel(cx));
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

  // The field in the label's place, the same size as the label it replaces.
  field(t, size) {
    return div().flex_1().min_w(60).max_w(180)
      .on_key_down((e, cx) => { if (e.key === "escape") { cx.stop_propagation(); this.cancel(cx); } })
      .on_mouse_down("left", (_e, cx) => cx.stop_propagation())
      .child(Input.new(this.input).h(20).px(4).rounded(4).border_1().border_color(t.accent).bg(t.background)
        .text_size(size).text_color(t.foreground));
  }
}
