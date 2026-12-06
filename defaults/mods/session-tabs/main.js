// The tabs of the shown space, on a page: one compact tab per herdr tab
// (its program's icon, its name, its status), and + to start a shell or an agent.
import { View, div, svg, image } from "gpui-kit";
import { h_flex } from "gpui-base";
import { spaces, panes, run, openOverlay, theme, shell } from "ktrlr";
import { Reorder } from "./reorder.js";
import { Rename } from "./rename.js";

const GAP = 2;

// Same as sheet-tabs: drops a status glyph, keeps a leading bracket or quote.
const clean = s => (s ?? "").replace(/^[^\p{L}\p{N}\p{Ps}\p{Pi}]+/u, "").replace(/^\[ [!.] \] /, "").trim();

function label(tab, lead) {
  const prog = lead?.program?.name;
  const base = tab.named ? tab.name : lead?.display ?? prog ?? "Terminal";
  if (!lead?.program?.agent || tab.named) return base;
  const live = clean(lead.title);
  // A title that only restates the program ("Claude Code" for Claude) says nothing new.
  const restates = prog && live.toLowerCase().startsWith(prog.toLowerCase());
  return live && live !== lead.terminal && !restates && !/^[~/]/.test(live) ? live : base;
}

export default class SessionTabs extends View {
  init() {
    this.reorder = new Reorder("tab.move", "tab.drag");
    this.rename = new Rename();
    this.rename.init();
    this.hovered = null;
  }
  render() {
    const t = theme();
    const space = spaces().find(s => s.active);
    const plain = !space || space.plain;
    const all = panes();
    const tabs = space?.tabs ?? [];
    const ids = tabs.map(c => c.id);
    const plan = this.reorder.plan(ids, GAP);
    const stop = (_e, cx) => cx.stop_propagation();
    const hover = id => (hovered, cx) => {
      if (hovered) this.hovered = id;
      else if (this.hovered === id) this.hovered = null;
      cx.notify();
    };
    // Every tab keeps its X's place; the X shows on the shown tab and on hover,
    // so hovering never shifts the row.
    const close = (id, shown, label, command, args) => div().id(id).size(16).flex_none().flex().items_center().justify_center().rounded(4)
      .text_color(t.dim).opacity(shown ? 1 : 0).hover(s => s.bg(t.hover).text_color(t.foreground)).tooltip(label)
      .on_mouse_down("left", stop).on_click((_e, cx) => { cx.stop_propagation(); run(command, args); })
      .child(svg("mods/pane/close.svg").size(10));
    const item = c => {
      const lead = all.find(p => p.tab === c.id && p.program?.agent) ?? all.find(p => p.tab === c.id);
      const program = lead?.program;
      const shown = c.active;
      const ink = shown ? t.foreground : t.muted;
      const editing = this.rename.editing(c.id);
      // A tab that is one view pane (Tasks) goes by the view, as the + menu names it.
      const name = c.view && !c.named ? c.view.title : label(c, lead);
      return this.reorder.tab(h_flex().id(`stab-${c.id}`), c.id, plan)
        .h(shell().tab.height).pl(10).pr(6).gap(7).flex_none().items_center().rounded(shell().tab.radius).text_size(12.5)
        .text_color(ink).when(shown, el => el.bg(t.tab_selected))
        .when(!shown, el => el.hover(s => s.bg(t.tab_hover).text_color(t.foreground)))
        .on_hover(hover(c.id))
        .on_mouse_down("left", (e, cx) => {
          cx.stop_propagation();
          if (editing) return;
          if (e.click_count === 2) return this.rename.start(c.id, c.named ? c.name : name, n => run("tab.rename", { id: c.id, name: n }), cx);
          this.reorder.down(c.id, e);
        })
        .on_mouse_down("middle", (_e, cx) => { cx.stop_propagation(); run("tab.close", { id: c.id }); })
        // The second click of a double-click would select the tab and hand the keyboard back to its terminal.
        .on_click(() => { if (!this.rename.active) run("tab.select", { id: c.id }); })
        .on_mouse_down("right", (_e, cx) => { cx.stop_propagation(); openOverlay({ mod: "menu", kind: "popup", width: 200, props: { tab: "tab", target: { id: c.id, space: space.id } } }); })
        .when(Boolean(c.view), el => el.child(div().flex_none().opacity(shown ? 1 : 0.7)
          .child(svg(`mods/page-bar/${c.view.icon}.svg`).size(13).text_color(ink))))
        .when(!c.view && Boolean(program?.icon), el => el.child(div().flex_none().opacity(shown ? 1 : 0.7)
          .child(program.tint ? svg(program.icon).size(13).text_color(ink) : image(program.icon).size(13))))
        .child(div().min_w(0).max_w(180).when(!editing, el => el.truncate()).child(editing ? this.rename.field(t) : name))
        .when(c.status === "working", el => el.child(svg("mods/workspace-chrome/spinner.svg").size(11).flex_none().text_color(t.working).spin(900)))
        .when(c.status === "blocked" || c.status === "done", el => el.child(div().size(6).rounded(3).flex_none().bg(t[c.status])))
        .when(c.unseen && !c.status, el => el.child(div().size(6).rounded(3).flex_none().bg(t.done)))
        .child(close(`stab-close-${c.id}`, shown || this.hovered === c.id, "Close tab", "tab.close", { id: c.id }));
    };
    return h_flex().id("stab-row").size_full().px(10).gap(GAP).items_center().border_b_1().border_color(t.border).bg(t.background)
      .on_window_mouse_move((e, cx) => this.reorder.move(e, cx))
      .on_window_mouse_up("left", (_e, cx) => this.reorder.up(ids, GAP, cx))
      // The session's color, as its row in the sessions tree shows it.
      .when(Boolean(space?.color), el => el.child(div().size(8).mr(4).flex_none().rounded(2).bg(t[space.color] ?? space.color)))
      .children(tabs.map(item))
      .child(div().id("stab-new").size(28).flex_none().flex().items_center().justify_center().rounded(7).text_color(t.muted)
        .hover(s => s.bg(t.hover).text_color(t.foreground)).tooltip(plain ? "New terminal" : "New tab")
        .on_mouse_down("left", stop)
        // Plain terminals are terminals only: agents and views belong to sessions.
        .on_click(() => plain ? run("tab.new", { space: space?.id ?? "terminals" })
          : openOverlay({ mod: "new-menu", kind: "popup", width: 250, height: 420 }))
        .child(svg("mods/workspace-chrome/plus.svg").size(14)))
      .child(div().flex_1())
      // A plain terminals space has no session to diff: the button stays, faded, and says why.
      .child(h_flex().id("open-diff").h(28).px(9).gap(6).flex_none().items_center().rounded(7).text_size(12.5).text_color(t.muted)
        .accessibility_label("Diff").tooltip(plain ? "Terminals have no session to diff" : "Open the session's diff")
        .on_mouse_down("left", stop)
        .when(plain, el => el.opacity(0.4))
        .when(!plain, el => el.hover(s => s.bg(t.hover).text_color(t.foreground)).on_click(() => run("diff.open", { session: space.id })))
        .child(svg("mods/page-bar/diff.svg").size(14)).child("Diff"));
  }
}
