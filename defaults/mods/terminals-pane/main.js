// Terminals pane header; props: { pane, terminal }.

import { View, div, svg, image } from "gpui-kit";
import { h_flex } from "gpui-base";
import { panes, spaces, props, run, home, openOverlay, theme, shell } from "ktrlr";

// The app's text scale (src/ui/tokens.rs): name a step, not a size.
const TEXT = shell().text;
const RADIUS = shell().radius;

// Only a session's pane offers a chooser (agents, Tasks): anywhere else the
// split icons make a terminal at once, as in any terminal app.
function inSession(pane) {
  const tab = panes().find((p) => p.pane === pane)?.tab;
  return Boolean(tab && spaces().find((s) => (s.tabs ?? []).some((c) => c.id === tab))?.session);
}

function folder(cwd) {
  if (!cwd) return "";
  const h = home();
  return cwd === h ? "~" : cwd.startsWith(h + "/") ? "~" + cwd.slice(h.length) : cwd;
}

export default class TerminalsPane extends View {
  me() {
    return panes().find((p) => p.pane === props()?.pane);
  }

  // In a session a click asks what goes in the new pane (Terminal first) and
  // hangs the chooser from the icon; a modifier-click splits a terminal at once.
  splitButton(id, icon, split) {
    return this.button(id, icon, e => {
      const m = e?.modifiers ?? {};
      if (m.shift || m.alt || m.control || m.platform || !inSession(split.pane)) return run("pane.split", split);
      openOverlay({ mod: "new-menu", kind: "popup", width: 250, height: 420, props: { split } });
    });
  }

  button(id, icon, command, args) {
    return div()
      .id(id)
      .p(4)
      .rounded(RADIUS.controlSm)
      .text_color(theme().dim)
      .cursor_pointer()
      .hover((s) => s.bg(theme().hover).text_color(theme().foreground))
      .on_click((e, cx) => {
        cx.stop_propagation();
        if (typeof command === "function") command(e);
        else run(command, args);
      })
      .child(svg(`mods/pane/${icon}.svg`).size(15));
  }

  render() {
    const p = this.me();
    if (!p) return div();
    const pane = p.pane;
    const g = p.program;
    const where = folder(p.cwd);
    // Shells often put the folder in their title already.
    const title = p.title || "shell";
    const dir = where && !title.includes(where) && !/^[~/]/.test(title) ? where : "";
    return h_flex()
      .id(`tm-head-${pane}`)
      .size_full()
      .pl(12)
      .pr(8)
      .gap(8)
      .items_center()
      .text_size(TEXT.title)
      .on_click(() => run("pane.focus", { pane }))
      .when(Boolean(g?.icon), (el) =>
        el.child(g.tint ? svg(g.icon).size(16).flex_none().text_color(theme().foreground) : image(g.icon).w(15).h(15).flex_none()),
      )
      .child(div().flex_none().max_w(320).truncate().font_semibold().text_color(p.focused ? theme().foreground : theme().muted).child(title))
      .child(div().flex_1().truncate().text_color(theme().dim).child(dir))
      .child(this.splitButton(`th-r-${pane}`, "split-right", { direction: "right", pane }))
      .child(this.splitButton(`th-d-${pane}`, "split-down", { direction: "down", pane }))
      .child(this.button(`th-z-${pane}`, p.zoomed ? "unzoom" : "zoom", "pane.zoom", { pane }))
      .child(this.button(`th-x-${pane}`, "close", "pane.close", { pane }));
  }
}
