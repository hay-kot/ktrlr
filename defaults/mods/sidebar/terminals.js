import { div, svg } from "gpui-kit";
import { h_flex } from "gpui-base";
import { openOverlay, panes, spaces, run, theme, shell } from "ktrlr";
import { Rename } from "ktrlr-ui";
import { appIcon, mark } from "./agents.js";
import { BUTTONS_END, EDGE, PART_GAP, ROW_GAP, ROW_INSET, quietSelection } from "./rows.js";
import { ROW_BUTTON, ROW_ICON } from "./icons.js";
import { scopeOf } from "./menus.js";

// The app's text scale (src/ui/tokens.rs): name a step, not a size.
const TEXT = shell().text;
const RADIUS = shell().radius;

// Terminals no session owns: the panes of every space that is not a daemon session's
// that the shown page tab's filter lists (`listed` on the space and the pane), in tab
// order so a drag's drop position matches the tab bar.
export function plainTerminals() {
  const all = panes().filter(p => p.terminal);
  return spaces().filter(s => !s.session && s.listed !== false).flatMap(s => s.tabs.flatMap(tab => {
    const inTab = all.filter(p => p.tab === tab.id);
    const alone = inTab.length === 1;
    return inTab.filter(p => p.listed !== false).map(p => ({ ...p, machine: s.machine, space: s.id, alone }));
  }));
}

// A new terminal outside any session, on this computer.
// A new plain terminal starts on the machine the sidebar picker names, as a new session does.
export const newPlainTerminal = () => {
  const scope = scopeOf();
  run("tab.new", { machine: scope.length === 1 ? scope[0] : "" });
};

// The host computes the name (`terminal_name` in src/terminal_name.rs), so Pinned shows the same.
const label = p => p.display || "terminal";

const ROW = 30;
const DRAG_THRESHOLD = 5;

// State of the Terminals list that outlives a render: the inline rename, which
// row the pointer is on, and a vertical drag in progress.
export class TerminalRows {
  init() {
    this.rename = new Rename();
    this.rename.init();
    this.hovered = null;
    this.press = null;
    this.drag = null;
    this.dropped = false;
  }

  hover(pane) {
    return (hovered, cx) => {
      if (hovered) this.hovered = pane;
      else if (this.hovered === pane) this.hovered = null;
      cx.notify();
    };
  }

  // Where the dragged row would land: a row of the same space, so the drop
  // never moves a terminal into another space or machine.
  target(items) {
    if (!this.drag) return null;
    const mine = items.filter(p => p.space === this.drag.space);
    const from = mine.findIndex(p => p.pane === this.drag.pane);
    if (from < 0) return null;
    const to = Math.max(0, Math.min(mine.length - 1, from + Math.round(this.drag.dy / (ROW + ROW_GAP))));
    return { from, to, row: mine[to] };
  }

  move(e, cx) {
    if (!this.press) return;
    if (e.pressed_button !== "left") return this.cancel(cx);
    const dy = e.position.y - this.press.y;
    if (!this.drag && Math.abs(dy) < DRAG_THRESHOLD) return;
    this.drag = { ...this.press, dy };
    cx.notify();
  }

  up(cx) {
    const dragged = Boolean(this.drag);
    const hit = this.target(plainTerminals());
    const drag = this.drag;
    this.press = null;
    this.drag = null;
    if (!dragged) return;
    // The click that follows a drag's release must not focus the row.
    this.dropped = true;
    if (hit && hit.row.tab !== drag.tab) {
      const tabs = spaces().find(s => s.id === drag.space)?.tabs ?? [];
      const index = tabs.findIndex(c => c.id === hit.row.tab) + 1;
      if (index > 0) run("tab.move", { id: drag.tab, index });
    }
    cx.notify();
  }

  cancel(cx) {
    this.press = null;
    if (this.drag) {
      this.drag = null;
      cx.notify();
    }
  }

  openMenu(p) {
    const target = p.alone ? { id: p.tab, space: p.space } : { pane: p.pane, terminal: p.terminal, tab: p.tab, space: p.space };
    openOverlay({ mod: "menu", kind: "popup", width: 200, props: { tab: p.alone ? "tab" : "pane", target } });
  }

  close(t, p, shown) {
    // Hidden by opacity, not removed, so hovering never shifts the row.
    return div().id(`plain-close-${p.pane}`).absolute().right(BUTTONS_END).size(ROW_BUTTON).flex_none().flex().items_center().justify_center().rounded(RADIUS.controlSm)
      .text_color(t.dim).opacity(shown ? 1 : 0).hover(s => s.bg(t.hover).text_color(t.foreground))
      .tooltip("Close terminal")
      .on_mouse_down("left", (_e, cx) => cx.stop_propagation())
      .on_click((_e, cx) => { cx.stop_propagation(); run("pane.close", { pane: p.pane }); })
      .child(svg("icons/ui/close.svg").size(ROW_ICON));
  }

  rows(t, rail, items = plainTerminals()) {
    const drop = this.target(items);
    return items.map(p => {
      const pic = appIcon(p.program, ROW_ICON, t) ?? svg("icons/ui/terminal.svg").size(ROW_ICON).flex_none().text_color(t.dim);
      const editing = !rail && this.rename.editing(p.pane);
      const held = this.drag?.pane === p.pane;
      const row = h_flex().id(`plain-${p.pane}`).h(ROW).flex_none().items_center().relative()
        .when(!rail, el => el.mt(ROW_GAP))
        .when(p.focused, el => quietSelection(el, t))
        .when(!p.focused, el => el.hover(s => s.bg(t.row_step))).cursor_pointer()
        .when(rail, el => el.rounded(RADIUS.control).tooltip([label(p), p.cwd, p.machine].filter(Boolean).join(" · ")))
        .on_hover(this.hover(p.pane))
        .on_mouse_down("left", (e, cx) => {
          cx.stop_propagation();
          this.dropped = false;
          if (editing || rail) return;
          if (e.click_count === 2) {
            const save = name => run(p.alone ? "tab.rename" : "pane.rename", p.alone ? { id: p.tab, name } : { pane: p.pane, name });
            return this.rename.start(p.pane, label(p), save, cx);
          }
          this.press = { pane: p.pane, tab: p.tab, space: p.space, y: e.position?.y ?? 0 };
        })
        .on_mouse_down("middle", (_e, cx) => { cx.stop_propagation(); run("pane.close", { pane: p.pane }); })
        .on_mouse_down("right", (_e, cx) => { cx.stop_propagation(); this.openMenu(p); })
        // The second click of a double-click, or the click after a drop, would focus the pane and take the keyboard from the field.
        .on_click(() => { if (!this.rename.active && !this.dropped) run("pane.focus", { pane: p.pane }); })
        .when(held, el => el.top(this.drag.dy).opacity(0.9).border_1().border_color(theme().drag))
        .when(Boolean(drop) && !held && drop.row.pane === p.pane && drop.row.tab !== this.drag.tab, el => el.child(
          div().absolute().left(0).right(0).h(2).bg(theme().drag)
            .when(drop.from < drop.to, line => line.bottom(0))
            .when(drop.from > drop.to, line => line.top(0))));
      if (rail) return row.justify_center().child(pic);
      // The name keeps its width and the detail gives way first, so a long parent path never hides the name.
      // The marks give their place to the X while the row is hovered, as in the Sessions rows, so they end at EDGE.
      const hovered = this.hovered === p.pane;
      return row.pl(ROW_INSET).pr(EDGE).gap(PART_GAP).child(pic)
        .child(div().min_w(0).truncate().text_color(!p.focused && p.status === "idle" ? t.muted : t.foreground)
          .child(editing ? this.rename.field(t) : label(p)))
        .child(h_flex().flex_1().min_w(0).items_center().gap(PART_GAP).opacity(hovered ? 0 : 1)
          .child(div().flex_1().min_w(0).truncate().text_right().text_size(TEXT.caption).text_color(t.dim).child(p.detail ?? ""))
          // Under a one-machine scope every row is on that machine: the picker names it.
          .when(Boolean(p.machine) && scopeOf().length === 0, el => el.child(div().text_size(TEXT.caption).text_color(t.dim).child(p.machine)))
          .when(Boolean(p.status), el => el.child(mark(t, p.status, true))))
        .child(this.close(t, p, hovered));
    });
  }
}
