import { View, div, image } from "gpui-kit";
import { h_flex, v_flex, ScrollHandle } from "gpui-base";
import { checking, keys, layout, openOverlay, props, run, shell, spaces, theme, updates, window } from "ktrlr";
import { SIDEBAR, DEFAULT_SIDEBAR_WIDTH, expanded, findNode, formatShortcut, sidebarMode, rememberWidth, toggleSidebar } from "ktrlr-ui";
import { AgentList, agents, groupedBySpace } from "./agents.js";
import { SidebarMenu, icon, scopeLabel, scopeOf } from "./menus.js";
import { emptyHint, HINT_END, ROWS_END } from "./rows.js";
import { SpaceList } from "./spaces.js";
import { TerminalRows, newPlainTerminal, plainTerminals } from "./terminals.js";
import { SectionHeight, isCollapsed, openSectionsMenu, toggleCollapsed } from "./sections.js";
import { sortMenu } from "./sort-menu.js";
import { CHEVRON, CHROME_BUTTON, CHROME_ICON, HEADER_BUTTON, HEADER_ICON } from "./icons.js";

// The app's text scale (src/ui/tokens.rs): name a step, not a size.
const TEXT = shell().text;
const RADIUS = shell().radius;

// `ui::section_header`'s band (`tokens::size::SECTION_HEADER`), so both sidebars' headers are one height.
const HEADER_HEIGHT = shell().row.sectionHeader;
// Keep equal to `SECTION_COUNT_SLOT` in src/ui/tokens.rs.
const COUNT_SLOT = 20;

export default class SheetSide extends View {
  init(_props, cx) {
    const options = props();
    if (options?.sortMenu) return;
    if (options?.menu) { this.menu = new SidebarMenu(options, cx); return; }
    this.part = options?.part ?? "spaces";
    const persist = !checking();
    if (this.part === "spaces") {
      this.spaces = new SpaceList(cx, persist);
      this.scroll = ScrollHandle.new();
    } else if (this.part === "agents") {
      this.height = new SectionHeight();
      this.agents = new AgentList(cx, persist, options.filter);
    } else if (this.part === "terminals") {
      this.height = new SectionHeight();
      this.terminals = new TerminalRows();
      this.terminals.init();
    }
  }

  button(t, id, glyph, label, action) {
    return h_flex().id(id).size(CHROME_BUTTON).flex_none().items_center().justify_center().rounded(RADIUS.control)
      .text_color(t.dim).hover(s => s.bg(t.hover).text_color(t.foreground)).cursor_pointer().tooltip(label)
      .on_mouse_down("left", (_e, cx) => cx.stop_propagation()).on_click(action).child(icon(glyph, CHROME_ICON));
  }

  // A section header's action, on the sidebar icon spec. `button` is the
  // larger top-bar and footer control, which is chrome, not a section.
  headerButton(t, id, glyph, label, action) {
    return h_flex().id(id).size(HEADER_BUTTON).flex_none().items_center().justify_center().rounded(RADIUS.md)
      .text_color(t.dim).hover(s => s.bg(t.hover).text_color(t.foreground)).cursor_pointer().tooltip(label)
      .on_mouse_down("left", (_e, cx) => cx.stop_propagation()).on_click(action).child(icon(glyph, HEADER_ICON));
  }

  search(t, mac, width) {
    const hint = formatShortcut(keys().find(k => k.section === "global" && k.action === "app.palette")?.keys, mac);
    return h_flex().id("sidebar-search").h(28).flex_1().min_w(0).items_center().px(9).gap(8).rounded(RADIUS.control)
      .bg(t.hover).text_color(t.dim).hover(s => s.bg(t.selected).text_color(t.foreground)).cursor_pointer()
      .on_mouse_down("left", (_e, cx) => cx.stop_propagation()).on_click(() => run("app.palette"))
      .child(image("frame/welcome/ktrlr.png").size(16).rounded(RADIUS.sm).flex_none())
      .child(div().flex_1().min_w(0).truncate().text_size(TEXT.body).child("Search or run"))
      .when(Boolean(hint) && width >= 210, el => el.child(div().flex_none().text_size(TEXT.caption).child(hint)));
  }

  top(t, narrow, mac, width) {
    const label = narrow ? "Expand sidebar" : sidebarMode() === "hide" ? "Hide sidebar" : "Fold sidebar";
    const toggle = this.button(t, "sidebar-toggle", "sidebar", label,
      toggleSidebar);
    const hasLights = mac && !window()?.fullscreen;
    if (narrow) {
      // The bottom expand button stays clear of the native title bar at any zoom.
      const rail = h_flex().size_full().justify_center();
      return hasLights && window()?.titlebar === "none" ? rail : rail.pt(11).items_center().child(toggle);
    }

    // The sidebar's one Sections button sits at the top, as the Code sidebar's filter bar has it (Hayden, t-vup1auor).
    const sections = this.button(t, "sidebar-sections", "layers", "Sidebar sections", () => openSectionsMenu());
    // The window buttons take this row's left side, so the search field sits under them.
    // pt(11): the row's middle meets the tab labels' (46 - 35/2), one line across the top.
    if (hasLights) return h_flex().size_full().pt(11).pr(8).gap(3).items_center().justify_end().child(sections).child(toggle);
    return h_flex().size_full().pt(11).pl(10).pr(8).gap(3).items_center().child(this.search(t, mac, width)).child(sections).child(toggle);
  }

  // "Agents 12": the window has no status row to count them. Grouped by session, no
  // "Needs you" group says how many need you, so the heading does.
  agentCount() {
    return this.agents.filter ? this.agents.count : agents().length;
  }

  agentsTitle(t) {
    const list = agents();
    const needs = groupedBySpace() ? list.filter(a => a.status === "blocked").length : 0;
    return h_flex().gap(6).items_center().child("Agents")
      .when(needs > 0, el => el.child(div().text_color(t.blocked).child(`${needs} ${needs === 1 ? "needs" : "need"} you`)));
  }

  // Every section's header: right-click picks which sections the sidebar shows.
  // A section's header folds it on click (the chevron says which way); Spaces has no section to fold.
  heading(t, title, id = "sidebar-heading", section = null, count = 0, ...buttons) {
    const folded = section ? isCollapsed(section) : false;
    // Same band as the Rust sections' `tree_heading`: keep HEADER_HEIGHT equal to `SECTION_HEADER` in src/window/section_size.rs.
    return h_flex().id(id).h(HEADER_HEIGHT).flex_none().px(16).items_center().justify_between()
      .bg(t.section_header).border_b(1).border_color(t.border).text_size(TEXT.body).text_color(t.foreground)
      .on_mouse_down("right", (_e, cx) => { cx.stop_propagation(); openSectionsMenu(section); })
      .when(Boolean(section), el => el.cursor_pointer().on_click(() => toggleCollapsed(section)))
      .child(h_flex().flex_1().min_w(0).child(title))
      .child(h_flex().flex_none().items_center().gap(2).children(buttons))
      .child(h_flex().flex_none().items_center().gap(8).ml(8)
          .child(h_flex().w(COUNT_SLOT).flex_none().justify_end()
            .when(count > 0, el => el.child(div().text_color(t.dim).child(String(count)))))
          .child(div().w(CHEVRON).flex_none()
            .when(Boolean(section), el => el.child(icon(folded ? "chevron-right" : "chevron-down", CHEVRON).text_color(t.dim)))));
  }

  footer(t, narrow) {
    const scope = scopeOf();
    const label = scopeLabel(scope);
    const scopeIcon = scope.length === 1 && scope[0] === "local" ? "monitor" : "server";
    const openMachines = () => openOverlay({ mod: "sidebar", kind: "popup", width: 220, height: 320,
      props: { menu: "machines" } });
    const settings = this.button(t, "sidebar-settings", "settings", "Settings", () => run("app.settings"))
      .relative().when(Boolean(updates().app.ready), el => el.child(div().absolute().top(3).right(3).size(5).rounded_full().bg(t.accent)));
    if (narrow) return h_flex().size_full().items_center().justify_center()
      .child(this.button(t, "sidebar-machines", scopeIcon, label, openMachines).w(22))
      .child(settings.w(22));

    // A hairline like the one over Agents: a long list ends here instead of running into the footer.
    return h_flex().size_full().px(8).items_center().justify_between().border_t(1).border_color(t.border)
      .child(h_flex().id("sidebar-machines").h(28).min_w(0).px(8).gap(9).items_center().rounded(RADIUS.control)
        .text_size(TEXT.body).text_color(t.muted).hover(s => s.bg(t.hover).text_color(t.foreground)).cursor_pointer().on_click(openMachines)
        .child(icon(scopeIcon, CHROME_ICON))
        .child(div().min_w(0).truncate().child(label)).child(icon("chevron-down", CHEVRON)))
      .child(settings);
  }

  revealSpace() {
    if (this.spaces.activeAt >= 0) this.scroll.scroll_to_item(this.spaces.activeAt);
  }

  cancelSpaceDrag(cx) {
    if (this.spaces.pressed === null) return;
    this.spaces.pressed = this.spaces.over = null;
    cx.notify();
  }

  spaceList(t, narrow, mac, width) {
    const searchRow = mac && !narrow && !window()?.fullscreen;
    const allSpaces = spaces().filter(s => !s.plain);
    const spaceRows = this.spaces.rows(t, narrow, allSpaces);
    const active = allSpaces.find(s => s.active)?.id;
    if (active !== this.revealed || this.spaces.activeAt !== this.revealedAt || this.narrow !== narrow) {
      this.revealed = active;
      this.revealedAt = this.spaces.activeAt;
      this.narrow = narrow;
      this.revealSpace();
    }
    return v_flex().size_full().min_h(0).text_size(TEXT.field)
      .on_window_mouse_move((e, cx) => {
        if (e.pressed_button !== "left") this.cancelSpaceDrag(cx);
      })
      .when(searchRow, el => el.child(h_flex().flex_none().px(8).child(this.search(t, mac, width))))
      .child(this.heading(t, narrow ? "" : "Sessions", "sidebar-spaces-heading", "spaces", 0,
        this.headerButton(t, "sidebar-new-space", "plus", "New terminal", () => run("space.new")))
        .when(narrow, el => el.justify_center().px(0)))
      .child(v_flex().id("sidebar-spaces").flex_1().min_h(0)
        .overflow_y_scrollbar().mode("hover").track_scroll(this.scroll)
        .on_size_change((_size, cx) => {
          if (this.spaces.activeAt < 0) return;
          this.revealSpace();
          cx.notify();
        })
        .on_mouse_up("left", (_e, cx) => this.cancelSpaceDrag(cx))
        .children(spaceRows));
  }

  terminalList(t, narrow) {
    const count = plainTerminals().length;
    const title = "Terminals";
    return v_flex().size_full().min_h(0).text_size(TEXT.field)
      .child(v_flex().id("sidebar-terminals-head").flex_none().on_size_change(size => this.height.setHead(size))
        .when(!narrow, el => el.child(this.heading(t, title, "sidebar-terminals-heading", "terminals", count,
          this.headerButton(t, "sidebar-new-terminal", "plus", "New terminal", newPlainTerminal))))
        .when(!narrow && count === 0, el => el.child(emptyHint(t, "sidebar-terminals-empty", "Terminals outside sessions show here."))))
      .child(v_flex().id("sidebar-terminals").flex_1().min_h(0)
        .overflow_y_scrollbar().mode("hover")
        .on_window_mouse_move((e, cx) => this.terminals.move(e, cx))
        .on_window_mouse_up("left", (_e, cx) => this.terminals.up(cx))
        .child(this.rowList("sidebar-terminals-rows", this.terminals.rows(t, narrow))));
  }

  // A section's rows, as the Rust sections lay theirs out (`rows_end` in src/window/section_size.rs):
  // the rows' own gap above the first, ROWS_END under the last, HINT_END under an empty section's
  // help line. `bottom` overrides it (the folded rail's room for its footer).
  rowList(id, rows, bottom = rows.length > 0 ? ROWS_END : HINT_END) {
    return v_flex().id(id).flex_none().pb(bottom)
      .on_size_change(size => this.height.setRows(size)).children(rows);
  }

  agentList(t, narrow) {
    const grouped = groupedBySpace();
    const sort = this.headerButton(t, "sidebar-agent-sort", grouped ? "layers" : "clock",
      `Sort agents: ${grouped ? "Grouped by session" : "Priority"}`,
      () => openOverlay({ mod: "sidebar", kind: "popup", width: 200, height: 140, props: { sortMenu: true } }));
    const rows = this.agents.rows(t, narrow);
    return v_flex().size_full().min_h(0).text_size(TEXT.field)
      .child(v_flex().id("sidebar-agents-head").flex_none().on_size_change(size => this.height.setHead(size))
        .when(!narrow, el => el.child(this.heading(t, this.agentsTitle(t), "sidebar-agents-heading", "agents", this.agentCount(), sort)))
        .when(!narrow && !this.agents.filter && agents().length === 0, el => el.child(emptyHint(t, "sidebar-agents-empty", "Agents show up here once they report their status.")
          .tooltip("Older versions and agents inside tmux may not report it."))))
      .child(v_flex().id("sidebar-agents").flex_1().min_h(0)
        .overflow_y_scrollbar().mode("hover")
        .child(this.rowList("sidebar-agents-rows", rows, narrow ? 36 : undefined)))
      .when(narrow, el => el.child(h_flex().h(28).flex_none().items_center().justify_center()
        .child(div().id("sidebar-agents-expand").text_color(t.dim).hover(s => s.text_color(t.foreground)).tooltip("Expand sidebar")
          .on_click(toggleSidebar).child("»"))));
  }

  render() {
    const t = theme();
    if (props()?.sortMenu) return sortMenu(t);
    if (this.menu) return this.menu.render(t);
    const root = layout();
    const node = findNode(root, SIDEBAR.id);
    const width = node?.size?.px ?? DEFAULT_SIDEBAR_WIDTH;
    const narrow = !expanded(width);
    if (this.part === "top") rememberWidth(root, node);
    switch (this.part) {
      case "top": return this.top(t, narrow, window()?.platform === "macos", width);
      case "foot": return this.footer(t, narrow);
      case "agents": return this.agents ? this.agentList(t, narrow) : div().size_full();
      case "terminals": return this.terminals ? this.terminalList(t, narrow) : div().size_full();
      default: return this.spaces ? this.spaceList(t, narrow, window()?.platform === "macos", width) : div().size_full();
    }
  }
}
