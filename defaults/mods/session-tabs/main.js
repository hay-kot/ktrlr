// The tabs of the shown space, on a page: one compact tab per herdr tab
// (its program's icon, its name, its status), and + to start a shell or an agent.
import { View, div, svg, image } from "gpui-kit";
import { h_flex } from "gpui-base";
import { spaces, panes, props, run, openOverlay, theme, shell } from "ktrlr";
import { Reorder, Rename } from "ktrlr-ui";
import { newTab, newMenu, newTip } from "./new.js";

// The app's text scale (src/ui/tokens.rs): name a step, not a size.
const TEXT = shell().text;
const RADIUS = shell().radius;

const STATUS = shell().status.agent;
const TAB = shell().tab;
const SPIN = shell().motion.spin;

const GAP = 2;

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
    const close = (id, shown, label, command, args) => div().id(id).size(16).flex_none().flex().items_center().justify_center().rounded(RADIUS.sm)
      .text_color(t.dim).opacity(shown ? 1 : 0).hover(s => s.bg(t.hover).text_color(t.foreground)).tooltip(label)
      .on_mouse_down("left", stop).on_click((_e, cx) => { cx.stop_propagation(); run(command, args); })
      .child(svg("icons/ui/close.svg").size(10));
    const item = c => {
      const lead = all.find(p => p.tab === c.id && p.program?.agent) ?? all.find(p => p.tab === c.id);
      const program = lead?.program;
      const shown = c.active;
      const ink = shown ? t.foreground : t.muted;
      const editing = this.rename.editing(c.id);
      // A tab that is one view pane (Tasks) goes by the view, as the new-tab menu names it.
      const name = c.view && !c.named ? c.view.title : c.label;
      // A conversation that is being shared: the share mark, small, after the name.
      const shared = all.some(p => p.tab === c.id && p.shared);
      return this.reorder.tab(h_flex().id(`stab-${c.id}`), c.id, plan)
        .h(TAB.height).pl(10).pr(6).gap(7).flex_none().items_center().rounded(TAB.radius).text_size(TEXT.body)
        .text_color(ink).when(shown, el => el.bg(t.tab_selected))
        .when(!shown, el => el.hover(s => s.bg(t.tab_hover).text_color(t.foreground)))
        .on_hover(hover(c.id))
        .when(Boolean(lead?.conversation_tip), el => el.tooltip(lead.conversation_tip))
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
          .child(svg(c.view.svg).size(13).text_color(ink))))
        .when(!c.view && Boolean(program?.icon), el => el.child(div().flex_none().opacity(shown ? 1 : 0.7)
          .child(program.tint ? svg(program.icon).size(13).text_color(ink) : image(program.icon).size(13))))
        .child(div().min_w(0).max_w(180).when(!editing, el => el.truncate()).child(editing ? this.rename.field(t) : name))
        .when(shared, el => el.child(svg("icons/ui/share.svg").size(11).flex_none().text_color(t.dim).tooltip("Shared")))
        .when(c.status === "working", el => el.child(svg("icons/ui/spinner.svg").size(11).flex_none().text_color(t[STATUS.working.token]).spin(SPIN)))
        // As wide as the dot, so a tab keeps its width when its agent asks and when it finishes.
        .when(c.status === "blocked", el => el.child(h_flex().w(6).flex_none().justify_center().font_bold().text_color(t[STATUS.blocked.token]).child("!")))
        .when(c.status === "done", el => el.child(div().size(6).rounded(3).flex_none().bg(t[STATUS.done.token])))
        .when(c.unseen && !c.status, el => el.child(div().size(6).rounded(3).flex_none().bg(t[STATUS.done.token])))
        .child(close(`stab-close-${c.id}`, shown || this.hovered === c.id, "Close tab", "tab.close", { id: c.id }));
    };
    return h_flex().id("stab-row").size_full().px(10).gap(GAP).items_center().border_b_1().border_color(t.border).bg(t.pane_bar)
      .on_window_mouse_move((e, cx) => this.reorder.move(e, cx))
      .on_window_mouse_up("left", (_e, cx) => this.reorder.up(ids, GAP, cx))
      // The session's color, as its row in the sessions tree shows it.
      .when(Boolean(space?.color), el => el.child(div().size(8).mr(4).flex_none().rounded(2).bg(t[space.color] ?? space.color)))
      .children(tabs.map(item))
      // A page whose tabs hold only its own things (Share) has no + (`props.new` false in its layout).
      .when(props()?.new !== false, el => el.child(div().id("stab-new").size(28).flex_none().flex().items_center().justify_center().rounded(RADIUS.control).text_color(t.muted)
        .hover(s => s.bg(t.hover).text_color(t.foreground)).tooltip(newTip(space))
        .on_mouse_down("left", stop)
        .on_mouse_down("right", (_e, cx) => { cx.stop_propagation(); newMenu(space); })
        .on_click(() => newTab(space))
        .child(svg("icons/ui/plus.svg").size(14))));
  }
}
