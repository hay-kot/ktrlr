// A session's ship settings (props: { session }; without one, the focused session's), from its menu's Ship settings... entry. Each control sets that key for this
// session at once with session.ship, the same call as `ktrl session ship`; Use defaults drops the session's own keys, so
// daemon.json's `ship` and the matching rules apply again. The dialog shows what applies, and marks the keys the session sets
// itself.

import { View, div, svg } from "gpui-kit";
import { v_flex, h_flex, Switch } from "gpui-base";
import { daemonCall, theme, props, closeOverlay, spaces, SwitchFace, shell } from "ktrlr";

const TEXT = shell().text;
const RADIUS = shell().radius;
const FADE = shell().fade;

const WATCH = [["off", "Off"], ["notify", "Notify me"], ["agent", "Tell the agent"]];
// One row per key: its session.ship field, where daemon.json keeps it (`own` mirrors that shape), its choices and its words.
export const ROWS = [
  { key: "open", own: ["open"], title: "Open the pull request", about: "Ask offers it in the branch popup once the branch is pushed; Auto has the agent draft it and opens it.",
    choices: [["off", "Off"], ["ask", "Ask"], ["auto", "Auto"]] },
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

  segment(t, row, [value, label], current, cx) {
    const on = current === value;
    return h_flex().id(`ship-${row.key}-${value}`).h(24).px(9).items_center().flex_none().rounded(RADIUS.md).text_size(TEXT.body)
      .when(on, (el) => el.bg(t.raised).text_color(t.foreground))
      .when(!on, (el) => el.text_color(t.muted).cursor_pointer().hover((s) => s.bg(t.hover).text_color(t.foreground))
        .on_click((_e, cx) => this.call({ [row.key]: value }, cx)))
      .child(label);
  }

  control(t, row, current, cx) {
    if (row.toggle) {
      return Switch.new(`ship-${row.key}`).checked(current === true).on_change((_next, cx) => this.call({ [row.key]: current !== true }, cx))
        .flex_none().cursor_pointer().rounded_full().child(SwitchFace.new(`ship-${row.key}-face`, { on: current === true }));
    }
    if (row.stepper) {
      const [low, high] = row.stepper;
      const step = (id, label, next, usable) => h_flex().id(id).size(24).items_center().justify_center().rounded(RADIUS.md).border_1().border_color(t.border)
        .when(usable, (el) => el.cursor_pointer().hover((s) => s.bg(t.hover)).on_click((_e, cx) => this.call({ [row.key]: next }, cx)))
        .when(!usable, (el) => el.opacity(FADE.disabled))
        .child(svg(`icons/ui/${label}.svg`).size(12).text_color(t.muted));
      return h_flex().gap(6).items_center().flex_none().text_size(TEXT.body)
        .child(step(`ship-${row.key}-less`, "minus", current - 1, current > low))
        .child(div().id(`ship-${row.key}-value`).w(24).text_center().child(String(current)))
        .child(step(`ship-${row.key}-more`, "plus", current + 1, current < high));
    }
    return h_flex().id(`ship-${row.key}`).gap(2).p(2).items_center().flex_none().rounded(RADIUS.lg).border_1().border_color(t.border)
      .children(row.choices.map((choice) => this.segment(t, row, choice, current, cx)));
  }

  row(t, row, first, cx) {
    const ship = this.reply.ship, own = this.reply.own ?? {};
    const mine = ownValue(own, row.own) !== undefined;
    return h_flex().id(`ship-row-${row.key}`).gap(12).py(10).items_center().when(!first, (el) => el.border_t_1().border_color(t.border))
      .child(v_flex().flex_1().min_w(0).gap(2)
        .child(h_flex().gap(6).items_center().text_size(TEXT.body).text_color(t.foreground).child(row.title)
          .when(mine, (el) => el.child(div().id(`ship-row-${row.key}-own`).text_size(TEXT.caption).text_color(t.dim).child("This session"))))
        .child(div().text_size(TEXT.detail).text_color(t.dim).child(row.about)))
      .child(this.control(t, row, ship[row.key], cx));
  }

  render(cx) {
    const t = theme();
    const own = this.reply?.own ?? {};
    const anyOwn = Object.keys(own).length > 0;
    return v_flex().id("ship-settings").size_full().min_h(0).p(18).gap(10).rounded(RADIUS.dialog).bg(t.popover).text_color(t.foreground)
      .on_key_down((e, cx) => {
        if (e.key !== "escape" && e.key !== "enter") return;
        this.close();
        cx.stop_propagation();
      })
      .child(h_flex().items_center().gap(8)
        .child(div().text_size(TEXT.title).font_semibold().child("Ship settings"))
        .child(div().flex_1().min_w(0).truncate().text_size(TEXT.detail).text_color(t.dim).child(this.reply?.repo ?? ""))
        .child(div().id("ship-close").text_size(TEXT.caption).text_color(t.dim).cursor_pointer().on_click(() => this.close()).child("Esc")))
      .when(!this.reply && !this.error, (el) => el.child(div().py(20).text_size(TEXT.body).text_color(t.dim).child("Loading...")))
      .when(Boolean(this.reply), (el) => el.child(v_flex().px(12).rounded(RADIUS.lg).border_1().border_color(t.border)
        .children(ROWS.map((row, i) => this.row(t, row, i === 0, cx)))))
      .when(Boolean(this.error), (el) => el.child(div().id("ship-error").text_size(TEXT.detail).text_color(t.danger).child(this.error)))
      .child(div().text_size(TEXT.detail).text_color(t.dim).child("Defaults for every session come from ship in daemon.json and your setup rules."))
      .child(h_flex().gap(8).items_center().text_size(TEXT.body)
        .child(h_flex().id("ship-reset").h(32).px(14).items_center().rounded(RADIUS.lg).border_1().border_color(t.input).bg(t.raised)
          .when(anyOwn && !this.saving, (el) => el.cursor_pointer().hover((s) => s.opacity(FADE.held)).on_click((_e, cx) => this.call({ reset: true }, cx)))
          .when(!anyOwn || this.saving, (el) => el.opacity(FADE.disabled))
          .tooltip("Drop this session's own settings")
          .child("Use defaults"))
        .child(h_flex().id("ship-done").flex_1().h(32).items_center().justify_center().rounded(RADIUS.lg).border_1().border_color(t.solid).bg(t.solid)
          .text_color(t.solid_foreground).cursor_pointer().hover((s) => s.opacity(FADE.held)).on_click(() => this.close()).child("Done")));
  }
}
