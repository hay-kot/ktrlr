// A session's ship settings (props: { session }; without one, the focused session's), from its menu's Ship settings... entry. Each control sets that key for this
// session at once with session.ship, the same call as `ktrl session ship`; Use defaults drops the session's own keys, so
// daemon.json's `ship` and the matching rules apply again. The dialog shows what applies, and marks the keys the session sets
// itself.

import { View, div, svg } from "gpui-kit";
import { v_flex, h_flex, Popup, Switch } from "gpui-base";
import { daemonCall, theme, props, closeOverlay, spaces, SwitchFace, shell } from "ktrlr";

const TEXT = shell().text;
const RADIUS = shell().radius;
const FADE = shell().fade;
const SETTING = shell().setting;
// The dropdowns share one width, so a row's choice never moves the next row's control.
const PICKER_WIDTH = 136;

const WATCH = [["off", "Off"], ["notify", "Notify me"], ["agent", "Tell the agent"]];
// One row per key: its session.ship field, where daemon.json keeps it (`own` mirrors that shape), its choices and its words.
export const ROWS = [
  { key: "open", own: ["open"], title: "Open the pull request", about: "Ask offers it in the branch popup once the branch is pushed. You open it there.",
    choices: [["off", "Off"], ["ask", "Ask"]] },
  { key: "draft", own: ["draft"], title: "Open as a draft", about: "Pull requests ktrlr opens start as drafts.", toggle: true },
  { key: "checks", own: ["watch", "checks"], title: "Failing checks", about: "When the checks turn failing, or fail again after a push.", choices: WATCH },
  { key: "reviews", own: ["watch", "reviews"], title: "New reviews", about: "When a review arrives. The agent never replies on GitHub.", choices: WATCH },
  { key: "conflicts", own: ["watch", "conflicts"], title: "Conflicts with the base", about: "Catch up merges the base in and hands a clash to the agent.",
    choices: [["off", "Off"], ["notify", "Notify me"], ["catch_up", "Catch up"], ["agent", "Tell the agent"]] },
  { key: "max_fix_rounds", own: ["max_fix_rounds"], title: "Agent rounds", about: "Messages to the agent per pull request before ktrlr asks you instead.", stepper: [0, 20] },
];

const sessionId = () => props().session ?? spaces().find((s) => s.active && s.session)?.id;
const ownValue = (own, path) => path.reduce((at, part) => (at == null ? undefined : at[part]), own);

export default class ShipSettings extends View {
  init(_props, cx) {
    this.reply = null;
    this.error = null;
    this.saving = false;
    this.picking = null; // the key whose choice list is open
    this.call({}, cx);
  }

  call(input, cx) {
    this.saving = true;
    cx.spawn(async (cx) => {
      const reply = await daemonCall("session.ship", { session: sessionId(), ...input });
      this.saving = false;
      if (reply.ok) {
        this.reply = reply.result;
        this.error = null;
      } else {
        this.error = reply.error.hint ? `${reply.error.message}: ${reply.error.hint}` : reply.error.message;
      }
      cx.notify();
    });
  }

  close() { closeOverlay(props().overlay); }

  pick(row, value, cx) {
    this.picking = null;
    if (this.reply?.ship?.[row.key] === value) return cx.notify();
    this.call({ [row.key]: value }, cx);
  }

  // A choice of a few values is a dropdown, as in Settings (`pickerButton` and `pickerList` in the settings frame).
  picker(t, row, current) {
    const id = `ship-${row.key}`;
    const open = this.picking === row.key;
    const label = row.choices.find(([value]) => value === current)?.[1] ?? current;
    const trigger = h_flex().id(id).flex_none().min_w(PICKER_WIDTH).h(28).px(12).gap(8).items_center().justify_between().rounded(RADIUS.control).border_1()
      .border_color(open ? t.accent : t.ring).text_size(TEXT.field).text_color(t.foreground)
      .cursor_pointer().hover((s) => s.bg(t.hover))
      .on_click((_e, cx) => { this.picking = open ? null : row.key; cx.notify(); })
      .child(div().child(label))
      .child(svg("icons/ui/chevron-down.svg").flex_none().size(12).text_color(t.muted));
    const list = () => v_flex().id(`${id}-list`).min_w(160).mt(4).p(4).rounded(RADIUS.lg).border_1().border_color(t.border).bg(t.popover).shadow_md()
      .on_mouse_down_out((_e, cx) => { this.picking = null; cx.notify(); })
      .children(row.choices.map(([value, words]) => h_flex().id(`${id}-${value}`).px(10).py(6).gap(12).items_center().justify_between()
        .rounded(RADIUS.md).cursor_pointer().hover((s) => s.bg(t.hover))
        .on_click((_e, cx) => this.pick(row, value, cx))
        .child(div().text_size(TEXT.field).text_color(value === current ? t.foreground : t.muted).child(words))
        .when(value === current, (el) => el.child(svg("icons/ui/check.svg").size(12).text_color(t.accent)))));
    return Popup.new(`${id}-popover`, trigger).when(open, (el) => el.content(list()));
  }

  // − value +, as Settings' stepper; an end of the range fades its button in place.
  stepper(t, row, current) {
    const [low, high] = row.stepper;
    const step = (id, label, next, usable) => div().id(id).w(28).h(28).flex().items_center().justify_center().text_size(TEXT.title).text_color(t.muted)
      .when(usable, (el) => el.cursor_pointer().hover((s) => s.bg(t.hover).text_color(t.foreground)).on_click((_e, cx) => this.call({ [row.key]: next }, cx)))
      .when(!usable, (el) => el.opacity(FADE.disabled))
      .child(label);
    return h_flex().flex_none().items_center().rounded(RADIUS.control).border_1().border_color(t.border).bg(t.raised).overflow_hidden()
      .child(step(`ship-${row.key}-less`, "\u2212", current - 1, current > low))
      .child(div().id(`ship-${row.key}-value`).w(40).text_size(TEXT.field).text_color(t.foreground).flex().justify_center().child(String(current)))
      .child(step(`ship-${row.key}-more`, "+", current + 1, current < high));
  }

  control(t, row, current) {
    if (row.toggle) {
      return Switch.new(`ship-${row.key}`).checked(current === true).on_change((_next, cx) => this.call({ [row.key]: current !== true }, cx))
        .flex_none().cursor_pointer().rounded_full().child(SwitchFace.new(`ship-${row.key}-face`, { on: current === true }));
    }
    if (row.stepper) return this.stepper(t, row, current);
    return this.picker(t, row, current);
  }

  // One setting as Settings draws it (`ui::setting::row`): the title over its description on the left, the control at the right edge.
  row(t, row, first) {
    const ship = this.reply.ship, own = this.reply.own ?? {};
    const mine = ownValue(own, row.own) !== undefined;
    return h_flex().id(`ship-row-${row.key}`).w_full().min_h(SETTING.rowMin).px(SETTING.padX).py(SETTING.padY).gap(SETTING.gap).items_center()
      .when(!first, (el) => el.border_t_1().border_color(t.border))
      .child(v_flex().flex_1().min_w(0).gap(SETTING.textGap)
        .child(h_flex().gap(8).items_center().text_size(TEXT.field).text_color(t.foreground).child(row.title)
          .when(mine, (el) => el.child(div().id(`ship-row-${row.key}-own`).text_size(TEXT.caption).text_color(t.dim).child("This session"))))
        .child(div().text_size(TEXT.body).line_height(`${SETTING.aboutLine}px`).text_color(t.muted).child(row.about)))
      .child(div().flex_none().child(this.control(t, row, ship[row.key])));
  }

  // Settings' button at the shell's button height: `primary` is the row's one filled button, the other an outline.
  button(t, id, label, onClick, { primary = false, disabled = false, tip = null } = {}) {
    return h_flex().id(id).flex_none().h(28).px(12).items_center().rounded(RADIUS.control).border_1()
      .border_color(primary ? t.solid : t.ring).when(primary, (el) => el.bg(t.solid))
      .text_size(TEXT.field).text_color(primary ? t.solid_foreground : t.foreground)
      .when(Boolean(tip), (el) => el.tooltip(tip))
      .when(disabled, (el) => el.opacity(FADE.disabled))
      .when(!disabled, (el) => el.cursor_pointer().hover((s) => (primary ? s.opacity(FADE.held) : s.bg(t.hover))).on_click(onClick))
      .child(label);
  }

  render(cx) {
    const t = theme();
    const own = this.reply?.own ?? {};
    const anyOwn = Object.keys(own).length > 0;
    return v_flex().id("ship-settings").size_full().min_h(0).p(20).gap(16).rounded(RADIUS.dialog).bg(t.popover).text_color(t.foreground)
      .on_key_down((e, cx) => {
        if (e.key !== "escape" && e.key !== "enter") return;
        cx.stop_propagation();
        if (this.picking) {
          this.picking = null;
          return cx.notify();
        }
        this.close();
      })
      .child(h_flex().items_center().gap(8)
        .child(div().flex_none().text_size(TEXT.title).font_semibold().child("Ship settings"))
        .child(div().flex_1().min_w(0).truncate().text_size(TEXT.body).text_color(t.dim).child(this.reply?.repo ?? ""))
        .child(h_flex().id("ship-close").flex_none().size(24).items_center().justify_center().rounded(RADIUS.md).cursor_pointer().tooltip("Close (Esc)")
          .hover((s) => s.bg(t.hover)).on_click(() => this.close())
          .child(svg("icons/ui/x.svg").size(14).text_color(t.muted))))
      .when(!this.reply && !this.error, (el) => el.child(div().py(20).text_size(TEXT.body).text_color(t.dim).child("Loading...")))
      .when(Boolean(this.reply), (el) => el.child(v_flex()
        .child(v_flex().w_full().rounded(SETTING.radius).border_1().border_color(t.border).bg(t.popover)
          .children(ROWS.map((row, i) => this.row(t, row, i === 0))))
        .child(div().px(2).pt(8).text_size(TEXT.body).line_height(`${SETTING.aboutLine}px`).text_color(t.muted)
          .child("Every session starts from ship in daemon.json and your setup rules."))))
      .when(Boolean(this.error), (el) => el.child(div().id("ship-error").text_size(TEXT.body).text_color(t.danger).child(this.error)))
      .child(h_flex().gap(8).items_center().justify_end()
        .child(this.button(t, "ship-reset", "Use defaults", (_e, cx) => this.call({ reset: true }, cx), { disabled: !anyOwn || this.saving, tip: "Drop this session's own settings" }))
        .child(this.button(t, "ship-done", "Done", () => this.close(), { primary: true })));
  }
}
