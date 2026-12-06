// How notifications look. Anything can post one with notify({ title, body,
// level }), which goes through the daemon's history; replace this mod to restyle
// them all. Click to run its action (e.g. go to the agent) and dismiss it. The x in the
// corner only dismisses: it never runs the action, and for a history row (`read`, the
// notification.read input) it marks the row read. A notification with
// `actions` ([{ label, name, args }]) shows them as buttons instead: each runs
// its command and dismisses (no `name`: just dismisses), and a click on the
// body does nothing. With `sticky` it stays until dismissed. An `error` one
// (an agent that needs you) carries the blocked bar flush on its left edge, as
// the bell popup's rows do, over a faint blocked tint.

import { View, div, image, svg } from "gpui-kit";
import { v_flex, h_flex } from "gpui-base";
import { props, closeOverlay, daemonCall, run, theme } from "ktrlr";

// An info dot is the accent (amber in the hive themes, Hayden); an error toast's bar and tint keep it apart from blocked.
const DOT = { error: "blocked", warning: "working", success: "done", info: "accent" };

// The colour at about 8%, when it is a plain #rrggbb.
const tint = (color) => /^#[0-9a-f]{6}$/i.test(color) ? `${color}14` : null;

export default class Toast extends View {
  init(_props, cx) {
    this.closeFocus = cx.focus_handle();
  }

  dismiss(p) {
    if (p.read) daemonCall("notification.read", p.read);
    closeOverlay(p.overlay);
  }

  render(cx) {
    const t = theme();
    const p = props() ?? {};
    const needs = p.level === "error";
    const login = /^([a-z0-9][a-z0-9_.-]{0,31}) needs login; run hc machine login \1$/.exec(p.body ?? "");
    const command = login ? `hc machine login ${login[1]}` : null;
    const text = (value) => p.fitHeight
      ? div().child(value)
      : div().truncate().child(typeof value === "string" ? value.split("\n", 1)[0] : value);
    return h_flex()
      .id("toast")
      .when(p.fitHeight, (el) => el.w_full().min_h(70).flex_none().py(12))
      .when(!p.fitHeight, (el) => el.size_full())
      .pl(18)
      // Room for the corner x.
      .pr(30)
      .items_center()
      .relative()
      .bg(t.popover)
      // The frame's content mask is square: the tint keeps its rounded corners, and the bar stops where they start.
      .when(needs && Boolean(tint(t.blocked)), (el) => el.child(div().id("toast-tint").absolute().inset_0().rounded(7).bg(tint(t.blocked))))
      .when(needs, (el) => el.child(div().id("toast-bar").absolute().left(0).top(8).bottom(8).w(2).bg(t.blocked)))
      .cursor_pointer()
      .hover((s) => s.bg(t.hover))
      .on_hover((over, cx) => { this.hovered = over; cx.notify(); })
      .on_click(() => {
        if (p.actions?.length) return;
        if (p.action?.name) run(p.action.name, p.action.args ?? {});
        closeOverlay(p.overlay);
      })
      .child(h_flex().flex_1().min_w(0).gap(12).items_start()
      // The title's line height, whatever the font: the mark sits level with the title however many lines follow.
      .child(h_flex().id("toast-mark").flex_none().items_center().text_size(13).child("\u200b")
        .child(p.icon ? image(p.icon).w(18).h(18).flex_none() : div().size(8).rounded(4).flex_none().bg(t[DOT[p.level] ?? "accent"])))
      .child(
        v_flex()
          .flex_1()
          .overflow_hidden()
          .child(text(login ? `${login[1]} needs a login: run` : p.title ?? "").font_semibold().text_size(13).text_color(t.foreground))
          .when(!login && Boolean(p.body), (el) => el.child(text(p.body).text_size(12).text_color(t.muted)))
          .when(!login && Boolean(p.detail), (el) => el.child(text(p.detail).mt(2).text_size(11.5).text_color(t.dim)))
          .when(Boolean(p.actions?.length), (el) => el.child(h_flex().gap(6).mt(8).children((p.actions ?? []).map((a, i) =>
            div().id(`toast-action-${i}`).flex_none().px(8).py(3).rounded(4).bg(t.raised)
              .text_size(12).text_color(a.name ? t.foreground : t.muted).cursor_pointer().hover(s => s.bg(t.hover))
              .on_click((_e, cx) => {
                cx.stop_propagation();
                if (a.name) run(a.name, a.args ?? {});
                closeOverlay(p.overlay);
              })
              .child(a.label)))))
          .when(Boolean(login), (el) => el.child(h_flex().gap(8).items_center()
            .child(div().flex_1().min_w(0).truncate().tooltip(command).text_size(12).text_color(t.muted).child(command))
            .child(div().id("toast-login-copy").flex_none().px(6).py(3).rounded(4).bg(t.raised)
              .text_size(12).text_color(t.foreground).cursor_pointer().hover(s => s.bg(t.hover))
              .on_click((_e, cx) => { cx.stop_propagation(); cx.write_to_clipboard(command); this.copied = true; cx.notify(); })
              .child(this.copied ? "Copied" : "Copy")))),
      ))
      // Faded in on hover but always there, so the text never reflows and Tab still reaches it.
      .child(div().id("toast-close").absolute().top(8).right(8).size(18).flex().items_center().justify_center().rounded(4)
        .track_focus(this.closeFocus).tab_index(0)
        .accessibility_label("Dismiss")
        .opacity(this.hovered || this.closeFocus.is_focused() ? 1 : 0)
        .text_color(t.dim).cursor_pointer().hover((s) => s.bg(t.hover).text_color(t.foreground))
        .on_mouse_down("left", (_e, cx) => cx.stop_propagation())
        .on_click((_e, cx) => { cx.stop_propagation(); this.dismiss(p); })
        .on_key_down((e, cx) => { if (e.key === "enter" || e.key === "space") { cx.stop_propagation(); this.dismiss(p); } })
        .child(svg("mods/page-bar/close.svg").size(10)));
  }
}
