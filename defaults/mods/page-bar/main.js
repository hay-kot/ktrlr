// The tab bar across the top of every page: the sidebar toggle, back and
// forward through the pages shown, a tab per page (pages(): each enabled
// feature's), Settings, and + to turn on more pages. A page is a whole
// layout, so a tab click is a layout switch.
import { View, div, svg } from "gpui-kit";
import { h_flex } from "gpui-base";
import { pages, layout, shared, setShared, run, theme, window, settings } from "ktrlr";

const ICONS = new Set(["code", "chats", "tasks", "inbox", "board"]);
const icon = name => `mods/page-bar/${ICONS.has(name) ? name : "page"}.svg`;
const HISTORY = "page-bar.history";

function findNode(node, id) {
  if (node?.id === id) return node;
  for (const child of node?.children ?? []) {
    const found = findNode(child, id);
    if (found) return found;
  }
  return null;
}

// Pages shown, oldest first, and where back/forward stand in them. Shared so
// it outlives the switch: the new layout runs a new copy of this mod.
function history(current) {
  let h = shared(HISTORY);
  if (!h || !Array.isArray(h.list)) h = { list: [], at: -1 };
  if (current && h.list[h.at] !== current) {
    const list = [...h.list.slice(0, h.at + 1), current].slice(-50);
    h = { list, at: list.length - 1 };
    setShared(HISTORY, h);
  }
  return h;
}

function go(h, step) {
  const at = h.at + step, name = h.list[at];
  if (!name) return;
  setShared(HISTORY, { ...h, at });
  run("layout.switch", { name });
}

export default class PageBar extends View {
  render() {
    const t = theme(), w = window(), root = layout();
    const current = shared("layout");
    const h = history(current);
    const stop = (_e, cx) => cx.stop_propagation();
    // macOS draws its window buttons over the bar's left end.
    const lights = w?.platform === "macos" && w.titlebar === "none" && !w.fullscreen && root?.traffic_lights
      ? (root.traffic_lights[0] + 84) / settings().zoom
      : 8;

    const button = (id, path, label, action, enabled = true) => div().id(id).size(28).flex_none().flex().items_center().justify_center().rounded(8)
      .text_color(enabled ? t.muted : t.dim).accessibility_label(label).tooltip(label)
      .when(enabled, el => el.cursor_pointer().hover(s => s.bg(t.hover).text_color(t.foreground)))
      .on_mouse_down("left", stop).on_click(() => { if (enabled) action(); })
      .child(svg(path).size(15));

    const tab = (id, path, title, active, action) => h_flex().id(id).h(28).px(10).gap(7).flex_none().items_center().rounded(8)
      .border_1().border_color(active ? t.border : "#00000000").text_size(13)
      .text_color(active ? t.foreground : t.muted)
      .when(active, el => el.bg(t.background))
      .when(!active, el => el.cursor_pointer().hover(s => s.bg(t.hover).text_color(t.foreground)))
      .on_mouse_down("left", stop).on_click(() => { if (!active) action(); })
      .child(svg(path).size(15)).child(title);

    const sidebar = findNode(root, "sidebar");
    // Linux and Windows: the system draws no window buttons, so the bar does.
    const caption = (id, name, label, command) => button(id, `mods/tabs/win-${name}.svg`, label, () => run(command));
    return h_flex().size_full().pl(lights).pr(8).gap(1).items_center()
      .when(Boolean(sidebar), el => el.child(button("page-sidebar", "mods/page-bar/sidebar.svg", sidebar?.hidden ? "Show sidebar" : "Hide sidebar", () => run("layout.toggle", { id: "sidebar" }))))
      .child(button("page-back", "mods/page-bar/back.svg", "Back", () => go(h, -1), h.at > 0))
      .child(button("page-forward", "mods/page-bar/forward.svg", "Forward", () => go(h, 1), h.at < h.list.length - 1))
      .child(h_flex().flex_1().min_w(0).pl(8).gap(2).items_center().overflow_hidden()
        .children(pages().map(p => tab(`page-${p.layout}`, icon(p.icon), p.title, p.layout === current, () => run("layout.switch", { name: p.layout }))))
        .child(div().w(1).h(16).mx(6).flex_none().bg(t.border))
        .child(tab("page-settings", "mods/page-bar/settings.svg", "Settings", false, () => run("app.settings", {}))))
      .child(button("page-add", "mods/page-bar/plus.svg", "More pages (Settings > Features)", () => run("app.settings", { section: "features" })))
      .when(Boolean(w?.buttons), el => el.child(h_flex().ml(10).gap(4).flex_none()
        .child(caption("page-minimize", "min", "Minimize", "window.minimize"))
        .child(caption("page-maximize", w.maximized ? "restore" : "max", w.maximized ? "Restore" : "Maximize", "window.maximize"))
        .child(caption("page-close", "close", "Close window", "window.close"))));
  }
}
