// How notifications look. Anything can post one with notify({ title, body,
// level }), which goes through the daemon's history; replace this mod to restyle
// them all. A toast is one line (its mark, title and the start of its body) and
// opens to its full text, detail and buttons while the keyboard is in it. The
// pointer never opens or moves one: on it, the line's tooltip shows the whole
// text. The app lists toasts one above another, newest on top, and fades
// them in and out; the bell lists every notification. Click
// to run its action (e.g. go to the agent) and dismiss it. The x only dismisses:
// it never runs the action, and for a history row (`read`, the notification.read
// input) it marks the row read. A `needs` toast (an agent that needs you) with an
// action shows it as a button: the terminal icon on one line, "Go to agent" when
// open. A notification with `actions` ([{ label, name, args }]) shows them as
// buttons and stays open: each runs its command and dismisses (no `name`: just
// dismisses), and a click on the body does nothing. With `sticky` it stays until
// dismissed. With `busy` a spinner is its mark: the app closes it when the work
// it names is done. Marks name a status, never the accent: needs is `blocked`,
// error `danger`, success `working`, info a `muted` dot (shell().status.level).

import { View, div, image, svg } from "gpui-kit";
import { v_flex, h_flex } from "gpui-base";
import { props, closeOverlay, daemonCall, run, shell, theme } from "ktrlr";

// The app's text scale (src/ui/tokens.rs): name a step, not a size.
const TEXT = shell().text;
const RADIUS = shell().radius;
// One line is as tall as a list row (tokens::size::LIST_ROW); the frame adds its border.
const LINE = 38;
const ICON = 14;

const MARKS = { needs: "icons/ui/alert.svg", error: "icons/ui/x.svg", success: "icons/ui/circle-check.svg" };

/** What the one action a toast runs on a click is called, for its button. */
function actionLabel(action) {
  switch (action?.name) {
    case "agent.focus": return "Go to agent";
    case "space.select": return "Open session";
    case "nav.go": return action.args?.terminal ? "Go to agent" : "Open session";
    case "url.open": return "Open link";
    case "inbox.open": return action.args?.item ? "Open card" : "Open inbox";
    default: return "Open";
  }
}

export default class Toast extends View {
  init(_props, cx) {
    this.closeFocus = cx.focus_handle();
    this.goFocus = cx.focus_handle();
    // A toast's buttons come with it and never change, so their focus handles are made once.
    this.actionFocus = (props()?.actions ?? []).map(() => cx.focus_handle());
  }

  dismiss(p) {
    if (p.read) daemonCall("notification.read", p.read);
    closeOverlay(p.overlay);
  }

  go(p) {
    if (p.action?.name) run(p.action.name, p.action.args ?? {});
    closeOverlay(p.overlay);
  }

  focused() {
    return this.closeFocus.is_focused() || this.goFocus.is_focused() || this.actionFocus.some((f) => f.is_focused());
  }

  mark(p, t, ink) {
    if (p.busy) return svg("icons/ui/spinner.svg").size(ICON).flex_none().text_color(t.muted).spin(shell().motion.spin);
    if (p.icon) return image(p.icon).w(18).h(18).flex_none();
    const path = MARKS[p.level];
    if (path) return svg(path).size(ICON).flex_none().text_color(ink);
    // Info and warning: a dot in their status colour, as the bell's rows draw them.
    return div().w(ICON).flex_none().flex().justify_center().child(div().size(8).rounded(RADIUS.sm).bg(ink));
  }

  // A key on a focused control runs it, as a click does.
  keys(el, act) {
    return el.on_key_down((e, cx) => { if (e.key === "enter" || e.key === "space") { cx.stop_propagation(); act(); } });
  }

  render(cx) {
    const t = theme();
    const p = props() ?? {};
    const level = shell().status.level[p.level] ?? shell().status.level.info;
    const ink = t[level.token];
    const login = /^([a-z0-9][a-z0-9_.-]{0,31}) needs login; run hc machine login \1$/.exec(p.body ?? "");
    const command = login ? `hc machine login ${login[1]}` : null;
    const buttons = p.actions ?? [];
    const goes = p.level === "needs" && Boolean(p.action?.name);
    // A toast that waits on a choice, or a login, shows everything at once; one with a fixed height stays one line.
    const open = p.fitHeight !== false && (buttons.length > 0 || Boolean(login) || this.focused());
    const whole = [p.body, p.detail].filter((text) => typeof text === "string" && text.trim()).join("\n\n");
    const title = login ? `${login[1]} needs a login: run` : p.title ?? "";
    const firstLine = (value) => (typeof value === "string" ? value.split("\n", 1)[0] : value);

    const close = this.keys(div().id("toast-close").size(18).flex_none().flex().items_center().justify_center().rounded(RADIUS.sm)
      .track_focus(this.closeFocus).tab_index(0)
      .accessibility_label("Dismiss").tooltip("Dismiss")
      .text_color(t.dim).cursor_pointer().hover((s) => s.bg(t.hover).text_color(t.foreground)).focus((s) => s.bg(t.hover).text_color(t.foreground))
      .on_mouse_down("left", (_e, cx) => cx.stop_propagation())
      .on_click((_e, cx) => { cx.stop_propagation(); this.dismiss(p); })
      .child(svg("icons/ui/x.svg").size(10)), () => this.dismiss(p));

    // One line: the terminal icon, the size of a sidebar row button. Open: a small text button.
    const goIcon = () => this.keys(div().id("toast-go").size(22).flex_none().flex().items_center().justify_center().rounded(RADIUS.controlSm)
      .track_focus(this.goFocus).tab_index(0)
      .accessibility_label(actionLabel(p.action)).tooltip(actionLabel(p.action))
      .text_color(t.muted).cursor_pointer().hover((s) => s.bg(t.hover).text_color(t.foreground)).focus((s) => s.bg(t.hover).text_color(t.foreground))
      .on_mouse_down("left", (_e, cx) => cx.stop_propagation())
      .on_click((_e, cx) => { cx.stop_propagation(); this.go(p); })
      .child(svg("icons/ui/terminal.svg").size(ICON)), () => this.go(p));
    const smallButton = (id, label, focus, act, quiet) => this.keys(div().id(id).flex_none().h(20).px(7).flex().items_center().rounded(RADIUS.controlSm)
      .track_focus(focus).tab_index(0)
      .border_1().border_color(t.border).text_size(TEXT.detail).font_medium().text_color(quiet ? t.muted : t.foreground)
      .cursor_pointer().hover((s) => s.bg(t.hover)).focus((s) => s.bg(t.hover))
      .on_mouse_down("left", (_e, cx) => cx.stop_propagation())
      .on_click((_e, cx) => { cx.stop_propagation(); act(); })
      .child(label), act);

    const head = h_flex().id("toast-head").flex_1().min_w(0).gap(10).items_center().h(LINE)
      .child(this.mark(p, t, ink))
      .child(h_flex().id("toast-text").flex_1().min_w(0).gap(8).items_baseline()
        .when(!open && !login && Boolean(whole), (el) => el.tooltip(whole))
        .child(div().flex_none().max_w(open ? 260 : 190).truncate().font_semibold().text_size(TEXT.field).text_color(t.foreground).child(title))
        .when(!open && !login && Boolean(p.body), (el) => el.child(div().flex_1().min_w(0).truncate().text_size(TEXT.body).text_color(t.muted).child(firstLine(p.body)))))
      .when(goes && !open, (el) => el.child(goIcon()))
      .when(open && goes, (el) => el.child(smallButton("toast-go-text", actionLabel(p.action), this.goFocus, () => this.go(p))))
      .child(close);

    const more = v_flex().pl(ICON + 10).pr(26).pb(10).mt(-8).gap(2)
      .when(!login && Boolean(p.body), (el) => el.child(div().text_size(TEXT.body).text_color(t.muted).child(p.body)))
      .when(!login && Boolean(p.detail), (el) => el.child(div().text_size(TEXT.detail).text_color(t.dim).child(p.detail)))
      .when(buttons.length > 0, (el) => el.child(h_flex().gap(6).mt(6).children(buttons.map((a, i) =>
        smallButton(`toast-action-${i}`, a.label, this.actionFocus[i], () => { if (a.name) run(a.name, a.args ?? {}); closeOverlay(p.overlay); }, !a.name)))))
      .when(Boolean(login), (el) => el.child(h_flex().gap(8).items_center()
        .child(div().flex_1().min_w(0).truncate().tooltip(command).text_size(TEXT.body).text_color(t.muted).child(command))
        .child(div().id("toast-login-copy").flex_none().px(6).py(3).rounded(RADIUS.sm).bg(t.raised)
          .text_size(TEXT.body).text_color(t.foreground).cursor_pointer().hover((s) => s.bg(t.hover))
          .on_click((_e, cx) => { cx.stop_propagation(); cx.write_to_clipboard(command); this.copied = true; cx.notify(); })
          .child(this.copied ? "Copied" : "Copy"))));

    return v_flex()
      .id("toast")
      .w_full()
      .when(p.fitHeight !== false, (el) => el.flex_none())
      .when(p.fitHeight === false, (el) => el.size_full().justify_center())
      .pl(12)
      .pr(8)
      .bg(t.popover)
      .cursor_pointer()
      .on_click(() => {
        if (buttons.length) return;
        this.go(p);
      })
      .child(h_flex().w_full().child(head))
      .when(open && (Boolean(p.body) || Boolean(p.detail) || buttons.length > 0 || Boolean(login)), (el) => el.child(more));
  }
}
