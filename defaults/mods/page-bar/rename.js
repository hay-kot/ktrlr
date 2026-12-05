// Inline rename, as in Hive: a double-click makes a label editable where it
// stands, with the same font and spot, the text selected and no box. Enter or a
// click elsewhere saves, Esc keeps the old name. Copied in session-tabs,
// sheet-side and page-bar (mods don't share files): keep the copies the same,
// and in step with ui::inline_edit in src/ui/mod.rs.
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
