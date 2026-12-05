// The page bar's + menu: every page there is (pageKinds()), each followed by its
// saved views (views()), so the bar shows only what the person opened, then
// Settings, and turning on more pages. With
// `props.sidebar`, the sidebar button's menu instead: hide it, move it.
import { View, div, svg } from "gpui-kit";
import { v_flex, h_flex } from "gpui-base";
import { pageKinds, views, run, theme, closeOverlay, props, layout } from "ktrlr";

const ICONS = new Set(["code", "chats", "tasks", "inbox", "board"]);
const icon = name => `mods/page-bar/${ICONS.has(name) ? name : "page"}.svg`;

export default class PageMenu extends View {
  init(_props, cx) {
    this.handle = cx.focus_handle();
    this.handle.focus();
  }
  row(id, path, name, action, query) {
    const t = theme();
    return h_flex().id(id).h(31).px(9).gap(10).rounded(7).items_center().flex_none()
      .text_color(t.foreground).cursor_pointer().hover(s => s.bg(t.selected))
      .on_click(() => { closeOverlay(props().overlay); action(); })
      .child(svg(path).size(14).flex_none().text_color(t.muted)).child(div().flex_grow(1).min_w(0).truncate().child(name))
      // The query gives way first: the name is what someone picks by.
      .when(Boolean(query), el => el.child(div().max_w(120).min_w(0).flex_shrink(8).truncate().text_size(11.5).text_color(t.dim).child(query ?? "")));
  }
  // A saved view sits under its page, indented, with its query to the right.
  viewRow(kind, v) {
    return this.row(`page-menu-view-${kind}-${v.id}`, "mods/page-bar/filter.svg", v.name, () => run("view.open", { kind, id: v.id }), v.query)
      .pl(33);
  }
  sidebarMenu(t) {
    const page = (layout()?.children ?? []).find(c => c.id === "page")?.children ?? [];
    const right = page.length > 1 && page[page.length - 1]?.id === "sidebar";
    const hidden = page.find(c => c.id === "sidebar")?.hidden;
    return v_flex().w_full().h(10 + 2 * 31).bg(t.popover).p(5).text_size(12.8)
      .id("page-menu").track_focus(this.handle)
      .child(this.row("page-menu-sidebar-toggle", "mods/page-bar/sidebar.svg", hidden ? "Show sidebar" : "Hide sidebar", () => run("layout.toggle", { id: "sidebar" })))
      .child(this.row("page-menu-sidebar-flip", "mods/page-bar/sidebar.svg", right ? "Move sidebar to the left" : "Move sidebar to the right", () => run("layout.flip", { id: "sidebar" })));
  }
  render() {
    const t = theme();
    if (props().sidebar) return this.sidebarMenu(t);
    const kinds = pageKinds();
    const saved = views();
    const viewsOf = k => saved[k.layout] ?? [];
    const rows = kinds.reduce((n, k) => n + 1 + viewsOf(k).length, 0) + 2;
    return v_flex().w_full().h(10 + rows * 31 + (kinds.length ? 9 : 0)).bg(t.popover).p(5).text_size(12.8)
      .id("page-menu").track_focus(this.handle)
      .children(kinds.flatMap(k => [
        this.row(`page-menu-${k.layout}`, icon(k.icon), k.title, () => run("page.open", { kind: k.layout, new: true })),
        ...viewsOf(k).map(v => this.viewRow(k.layout, v)),
      ]))
      .when(kinds.length > 0, el => el.child(div().h(1).mx(4).my(4).bg(t.border)))
      .child(this.row("page-menu-settings", "mods/page-bar/settings.svg", "Settings", () => run("app.settings", {})))
      .child(this.row("page-menu-more", "mods/page-bar/plus.svg", "More pages…", () => run("app.settings", { section: "features" })));
  }
}
