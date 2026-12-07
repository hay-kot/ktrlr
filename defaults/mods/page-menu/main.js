// The page bar's + menu: every page there is (pageKinds()), under its group
// (Work, Docs, Activity, ..., Mods: the order pageKinds() gives), each followed
// by its saved views (views()) on a tree guide, so the bar shows only what the person opened,
// then Settings, and turning on more pages. With
// `props.sidebar`, the sidebar button's menu instead: hide it, move it.
import { View, div, svg } from "gpui-kit";
import { v_flex, h_flex } from "gpui-base";
import { pageKinds, views, run, theme, closeOverlay, props, layout, shell } from "ktrlr";

// The app's text scale (src/ui/tokens.rs): name a step, not a size.
const TEXT = shell().text;
const RADIUS = shell().radius;

// pageKinds() names a shipped icon or "page" (features::page_icon).
const icon = name => `mods/page-bar/${name}.svg`;
const GROUP_H = 24;

export default class PageMenu extends View {
  init(_props, cx) {
    this.handle = cx.focus_handle();
    this.handle.focus();
    this.at = 0;
  }
  // Rows register their action as they render, in order, so the arrows and Enter walk the same list.
  // `lead` fills the icon column every row shares, so names line up down the menu.
  row(id, lead, name, action, tip) {
    const t = theme();
    const i = this.actions.push(action) - 1;
    return h_flex().id(id).h(31).px(9).gap(10).rounded(RADIUS.control).items_center().flex_none()
      .text_color(t.foreground).cursor_pointer()
      .when(i === this.at, el => el.bg(t.selected))
      .when(i !== this.at, el => el.hover(s => s.bg(t.hover)))
      .when(Boolean(tip), el => el.tooltip(tip))
      .on_click(() => { closeOverlay(props().overlay); action(); })
      .child(typeof lead === "string" ? svg(lead).size(14).flex_none().text_color(t.muted) : lead)
      .child(div().flex_grow(1).min_w(0).truncate().child(name));
  }
  // A group's name over its pages: small and quiet, so the pages stay what you read.
  groupLabel(name) {
    const t = theme();
    return h_flex().id(`page-menu-group-${name}`).h(GROUP_H).px(9).items_end().pb(3).flex_none()
      .text_size(TEXT.caption).text_color(t.dim).child(name);
  }
  // A saved view hangs from its page on a tree guide in the icon column, as terminals do from
  // their session in the sidebar; its name lines up with the page names. The query is its tooltip.
  viewRow(kind, v, last) {
    const line = theme().dim;
    const guide = div().relative().w(14).h_full().flex_none()
      .child(div().absolute().left(6).top(0).w(1).h(last ? 15 : 31).bg(line))
      .child(div().absolute().left(6).top(15).w(8).h(1).bg(line));
    return this.row(`page-menu-view-${kind}-${v.id}`, guide, v.name, () => run("view.open", { kind, id: v.id }), v.query && `Filter: ${v.query}`);
  }
  keys(el, cx) {
    return el.on_key_down((e) => {
      if (e.modifiers.control || e.modifiers.platform || e.modifiers.alt) return;
      const n = this.actions.length;
      if (!n) return;
      if (e.key === "down" || e.key === "up") {
        this.at = (this.at + (e.key === "down" ? 1 : n - 1)) % n;
        return cx.notify();
      }
      if (e.key !== "enter") return;
      const action = this.actions[Math.min(this.at, n - 1)];
      closeOverlay(props().overlay);
      action();
    });
  }
  sidebarMenu(t, cx) {
    const page = (layout()?.children ?? []).find(c => c.id === "page")?.children ?? [];
    const right = page.length > 1 && page[page.length - 1]?.id === "sidebar";
    const hidden = page.find(c => c.id === "sidebar")?.hidden;
    return this.keys(v_flex().w_full().h(10 + 2 * 31).bg(t.popover).p(5).text_size(TEXT.field)
      .id("page-menu").track_focus(this.handle), cx)
      .child(this.row("page-menu-sidebar-toggle", "mods/page-bar/sidebar.svg", hidden ? "Show sidebar" : "Hide sidebar", () => run("layout.toggle", { id: "sidebar" })))
      .child(this.row("page-menu-sidebar-flip", "mods/page-bar/sidebar.svg", right ? "Move sidebar to the left" : "Move sidebar to the right", () => run("layout.flip", { id: "sidebar" })));
  }
  render(cx) {
    const t = theme();
    this.actions = [];
    if (props().sidebar) return this.sidebarMenu(t, cx);
    const kinds = pageKinds();
    const saved = views();
    const viewsOf = k => saved[k.layout] ?? [];
    const rows = kinds.reduce((n, k) => n + 1 + viewsOf(k).length, 0) + 2;
    const groups = kinds.filter((k, i) => i === 0 || kinds[i - 1].group !== k.group).length;
    return this.keys(v_flex().w_full().h(10 + rows * 31 + groups * GROUP_H + (kinds.length ? 9 : 0)).bg(t.popover).p(5).text_size(TEXT.field)
      .id("page-menu").track_focus(this.handle), cx)
      .children(kinds.flatMap((k, i) => [
        ...(i === 0 || kinds[i - 1].group !== k.group ? [this.groupLabel(k.group)] : []),
        this.row(`page-menu-${k.layout}`, icon(k.icon), k.title, () => run("page.open", { kind: k.layout, new: true })),
        ...viewsOf(k).map((v, j, all) => this.viewRow(k.layout, v, j === all.length - 1)),
      ]))
      .when(kinds.length > 0, el => el.child(div().h(1).mx(4).my(4).bg(t.border)))
      .child(this.row("page-menu-settings", "mods/page-bar/settings.svg", "Settings", () => run("app.settings", {})))
      .child(this.row("page-menu-more", "mods/page-bar/plus.svg", "More pages…", () => run("app.settings", { section: "features" })));
  }
}
