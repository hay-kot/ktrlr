// The page bar's + menu: the pages that open as tabs (pageKinds() that
// aren't pinned), then Settings, and turning on more pages. With
// `props.sidebar`, the sidebar button's menu instead: hide it, move it.
import { View, div, svg } from "gpui-kit";
import { v_flex, h_flex } from "gpui-base";
import { pageKinds, run, theme, closeOverlay, props, layout } from "ktrlr";

const ICONS = new Set(["code", "chats", "tasks", "inbox", "board"]);
const icon = name => `mods/page-bar/${ICONS.has(name) ? name : "page"}.svg`;

export default class PageMenu extends View {
  init(_props, cx) {
    this.handle = cx.focus_handle();
    this.handle.focus();
  }
  row(id, path, name, action) {
    const t = theme();
    return h_flex().id(id).h(31).px(9).gap(10).rounded(7).items_center().flex_none()
      .text_color(t.foreground).cursor_pointer().hover(s => s.bg(t.selected))
      .on_click(() => { closeOverlay(props().overlay); action(); })
      .child(svg(path).size(14).text_color(t.muted)).child(div().flex_1().child(name));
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
    const kinds = pageKinds().filter(k => !k.pinned);
    const rows = kinds.length + 2;
    return v_flex().w_full().h(10 + rows * 31 + (kinds.length ? 9 : 0)).bg(t.popover).p(5).text_size(12.8)
      .id("page-menu").track_focus(this.handle)
      .children(kinds.map(k => this.row(`page-menu-${k.layout}`, icon(k.icon), k.title, () => run("page.open", { kind: k.layout }))))
      .when(kinds.length > 0, el => el.child(div().h(1).mx(4).my(4).bg(t.border)))
      .child(this.row("page-menu-settings", "mods/page-bar/settings.svg", "Settings", () => run("app.settings", {})))
      .child(this.row("page-menu-more", "mods/page-bar/plus.svg", "More pages…", () => run("app.settings", { section: "features" })));
  }
}
