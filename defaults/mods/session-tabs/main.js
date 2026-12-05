// The tabs of the shown space, on a page: one compact tab per herdr tab
// (its program's icon, its name, its status), and + to start a shell or an agent.
import { View, div, svg, image } from "gpui-kit";
import { h_flex } from "gpui-base";
import { spaces, panes, run, openOverlay, theme } from "ktrlr";

// Same as sheet-tabs: drops a status glyph, keeps a leading bracket or quote.
const clean = s => (s ?? "").replace(/^[^\p{L}\p{N}\p{Ps}\p{Pi}]+/u, "").replace(/^\[ [!.] \] /, "").trim();

function label(tab, lead) {
  const prog = lead?.program?.name;
  const base = tab.named ? tab.name : prog ?? "Terminal";
  if (!lead?.program?.agent || tab.named) return base;
  const live = clean(lead.title);
  // A title that only restates the program ("Claude Code" for Claude) says nothing new.
  const restates = prog && live.toLowerCase().startsWith(prog.toLowerCase());
  return live && live !== lead.terminal && !restates && !/^[~/]/.test(live) ? live : base;
}

export default class SessionTabs extends View {
  render() {
    const t = theme();
    const space = spaces().find(s => s.active);
    const all = panes();
    const stop = (_e, cx) => cx.stop_propagation();
    const item = c => {
      const lead = all.find(p => p.tab === c.id && p.program?.agent) ?? all.find(p => p.tab === c.id);
      const program = lead?.program;
      const ink = c.active ? t.foreground : t.muted;
      return h_flex().id(`stab-${c.id}`).h(28).pl(10).pr(c.active ? 6 : 10).gap(7).flex_none().items_center().rounded(7).text_size(12.5)
        .text_color(ink).when(c.active, el => el.bg(t.raised))
        .when(!c.active, el => el.hover(s => s.bg(t.hover).text_color(t.foreground)))
        .on_mouse_down("left", (e, cx) => { cx.stop_propagation(); if (e.click_count === 2) run("tab.rename", { id: c.id }); })
        .on_click(() => run("tab.select", { id: c.id }))
        .on_mouse_down("right", (_e, cx) => { cx.stop_propagation(); openOverlay({ mod: "menu", kind: "popup", width: 200, props: { tab: "tab", target: { id: c.id, space: space.id } } }); })
        .when(Boolean(program?.icon), el => el.child(div().flex_none().opacity(c.active ? 1 : 0.7)
          .child(program.tint ? svg(program.icon).size(13).text_color(ink) : image(program.icon).size(13))))
        .child(div().min_w(0).max_w(180).truncate().child(label(c, lead)))
        .when(c.status === "working", el => el.child(svg("mods/workspace-chrome/spinner.svg").size(11).flex_none().text_color(t.working).spin(900)))
        .when(c.status === "blocked" || c.status === "done", el => el.child(div().size(6).rounded(3).flex_none().bg(t[c.status])))
        .when(c.active, el => el.child(div().id(`stab-close-${c.id}`).size(16).flex_none().flex().items_center().justify_center().rounded(4)
          .text_color(t.dim).hover(s => s.bg(t.hover).text_color(t.foreground)).tooltip("Close tab")
          .on_mouse_down("left", stop).on_click((_e, cx) => { cx.stop_propagation(); run("tab.close", { id: c.id }); })
          .child(svg("mods/pane/close.svg").size(10))));
    };
    return h_flex().size_full().px(10).gap(2).items_center().border_b_1().border_color(t.border).bg(t.background)
      .children((space?.tabs ?? []).map(item))
      .child(div().id("stab-new").size(28).flex_none().flex().items_center().justify_center().rounded(7).text_color(t.muted)
        .hover(s => s.bg(t.hover).text_color(t.foreground)).tooltip("New tab")
        .on_mouse_down("left", stop)
        .on_click(() => openOverlay({ mod: "new-menu", kind: "popup", width: 250, height: 420 }))
        .child(svg("mods/workspace-chrome/plus.svg").size(14)));
  }
}
