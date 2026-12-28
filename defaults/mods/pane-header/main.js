import { View, div, svg, image } from "gpui-kit";
import { h_flex } from "gpui-base";
import { panes, spaces, props, run, theme, openOverlay, shell, tint } from "ktrlr";

// The app's text scale (src/ui/tokens.rs): name a step, not a size.
const TEXT = shell().text;
const RADIUS = shell().radius;
const STATUS = shell().status.agent;
const SPIN = shell().motion.spin;

// Only a session's pane offers a chooser (agents, Tasks): anywhere else the
// split icons make a terminal at once, as in any terminal app.
function inSession(pane) {
  const tab = panes().find((p) => p.pane === pane)?.tab;
  return Boolean(tab && spaces().find((s) => (s.tabs ?? []).some((c) => c.id === tab))?.session);
}

function icon(p, size, color) {
  if (!p?.icon) return null;
  return p.tint ? svg(p.icon).size(size).flex_none().text_color(color) : image(p.icon).w(size).h(size).flex_none();
}

function programInk(theme, background) {
  const rgb = [1, 3, 5].map(i => parseInt(background.slice(i, i + 2), 16));
  const linear = channel => {
    const srgb = channel / 255;
    return srgb <= 0.04045 ? srgb / 12.92 : ((srgb + 0.055) / 1.055) ** 2.4;
  };
  const light = 0.2126 * linear(rgb[0]) + 0.7152 * linear(rgb[1]) + 0.0722 * linear(rgb[2]);
  const black = (light + 0.05) / 0.05;
  const white = 1.05 / (light + 0.05);
  const ink = black >= white ? 0 : 255;
  const mix = weight => "#" + rgb.map(channel =>
    Math.round(channel + (ink - channel) * weight).toString(16).padStart(2, "0")
  ).join("");
  const foreground = mix(1);
  return {
    ...theme, foreground, muted: foreground, dim: mix(0.78), hover: mix(0.12),
    accent: foreground, working: foreground, blocked: foreground, done: foreground,
  };
}

export default class Pane extends View {
  init() { this.hovered = false; }

  // In a session a click asks what goes in the new pane (Terminal first) and
  // hangs the chooser from the icon; a modifier-click splits a terminal at once.
  splitButton(t, id, icon, split) {
    return this.button(t, id, icon, e => {
      const m = e?.modifiers ?? {};
      if (m.shift || m.alt || m.control || m.platform || !inSession(split.pane)) return run("pane.split", split);
      openOverlay({ mod: "new-menu", kind: "popup", width: 250, height: 420, props: { split } });
    });
  }

  button(t, id, icon, command, args) {
    return div()
      .id(id)
      .p(3)
      .rounded(RADIUS.sm)
      .text_color(t.dim)
      .hover((s) => s.bg(t.hover).text_color(t.foreground))
      .on_click((e, cx) => {
        cx.stop_propagation();
        if (typeof command === "function") command(e);
        else run(command, args);
      })
      .child(svg(`icons/ui/${icon}.svg`).size(14));
  }

  render() {
    const { pane, splits = true } = props() ?? {};
    const all = panes();
    const p = all.find(p => p.pane === pane);
    if (!p) return div();
    const base = theme();
    const background = p.program_background;
    const t = background ? programInk(base, background) : base;
    // A program that sets no title leaves the terminal's address ("t16"): that isn't a name.
    const title = p.title && p.title !== p.terminal && !/^t\d+$/.test(p.title) ? p.title : null;
    const name = p.view ? p.name || p.title : p.name || ((p.program?.agent || p.program?.shell) && p.program.name) || title || p.program?.name || "terminal";
    // A view pane draws its kind's icon, as the session tab bar does.
    const pic = p.view
      ? (p.svg ? svg(p.svg).size(14).flex_none().text_color(p.focused ? t.foreground : t.dim) : null)
      : icon(p.program, 14, p.focused ? t.foreground : t.dim);
    const st = p.status;
    return h_flex()
      .id(`pane-head-${pane}`)
      .size_full()
      .px(14)
      .gap(8)
      .items_center()
      .when(!background, el => el.bg(t.pane_bar))
      .text_size(TEXT.body)
      .on_hover((hovered, cx) => { this.hovered = hovered; cx.notify(); })
      .on_click(() => run("pane.focus", { pane }))
      .when(Boolean(pic), (el) => el.child(div().flex_none().opacity(p.focused || background ? 1 : 0.6).child(pic)))
      .child(div().flex_none().truncate().max_w(260).font_medium().text_color(p.focused ? t.foreground : t.muted).child(name))
      .when(p.zoomed, el => el.child(h_flex().id(`ph-zoomed-${pane}`).flex_none().h(20).px(7).gap(5).items_center().rounded(RADIUS.md)
        .bg(tint(t.accent, "fill")).text_size(TEXT.caption).font_medium().text_color(t.accent_text).cursor_pointer()
        .hover(s => s.bg(tint(t.accent, "edge"))).tooltip("Show all panes")
        .on_click((_e, cx) => { cx.stop_propagation(); run("pane.zoom", { pane }); })
        .child(svg("icons/ui/unzoom.svg").size(12))
        .child(`Zoomed · ${all.filter(o => o.tab === p.tab).length} panes`)))
      // The folder and branch are the session's: the session shows them, not each pane.
      .child(div().flex_1())
      .when(st === "working", el => el.child(svg("icons/ui/spinner.svg").size(12).flex_none().text_color(t[STATUS.working.token]).spin(SPIN)))
      .when(st === "blocked", el => el.child(div().flex_none().px(6).h(18).flex().items_center().rounded(RADIUS.controlSm).bg(tint(t[STATUS.blocked.token], "fill")).text_size(TEXT.caption).font_semibold().text_color(t[STATUS.blocked.token]).child(STATUS.blocked.label)))
      .when(st === "done", el => el.child(div().size(7).flex_none().rounded(RADIUS.sm).bg(t[STATUS.done.token])))
      .when(this.hovered, el => el
        .when(splits, row => row
          .child(this.splitButton(t, `ph-r-${pane}`, "split-right", { direction: "right", pane }))
          .child(this.splitButton(t, `ph-d-${pane}`, "split-down", { direction: "down", pane })))
        .child(this.button(t, `ph-z-${pane}`, p.zoomed ? "unzoom" : "zoom", "pane.zoom", { pane }))
        .child(this.button(t, `ph-x-${pane}`, "close", "pane.close", { pane })));
  }
}
