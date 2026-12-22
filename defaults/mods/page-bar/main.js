// The tab bar across the top of every page: the sidebar toggle (faded on a
// page without a sidebar, never removed), back and forward through the tabs
// shown, a tab per open page (pages()), and + right after the last tab, which
// opens the page menu, as the terminal tabs' + does. The Share button, left of the bell,
// opens the app's sharing popover and counts what waits for the host. The bell opens the
// notification history and counts the unread rows; the machine picker sits at the far right. Every page tab closes
// (its X, middle-click) like a session tab; the page menu opens any page again.
// A double-click or the tab's menu renames it in place; an empty name gives
// the page its own name back.
import { View, div, svg } from "gpui-kit";
import { h_flex } from "gpui-base";
import { pages, layout, pageSidebar, notifications, shared, setShared, run, openOverlay, theme, shell, window, settings, nextCommand, daemonMachines, keys, tint, sharing, BarButton } from "ktrlr";
import { Reorder, Rename, findNode, formatShortcut } from "ktrlr-ui";

// The app's text scale (src/ui/tokens.rs): name a step, not a size.
const TEXT = shell().text;
const RADIUS = shell().radius;

// pageKinds() names a shipped icon or "page" (features::page_icon).
const icon = name => `mods/page-bar/${name}.svg`;
const HISTORY = "page-bar.history";
// Which end the sidebar button sat at on the last page with a sidebar: a page
// without one keeps the button there, so switching pages never shifts the bar.
const SIDEBAR_SIDE = "page-bar.sidebar-side";
// The menu's Rename names the tab here, then sends "page-bar.rename": the
// layout runs one page-bar. The field opens from the command, not in render,
// because an input can only take the keyboard outside render.
const RENAME = "page-bar.rename";

// Tabs shown (ids), oldest first, and where back/forward stand in them.
// Shared so it outlives the switch: the new layout runs a new copy of this mod.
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

// Steps over tabs closed since.
function go(h, step, open) {
  let at = h.at + step;
  while (h.list[at] && !open.has(h.list[at])) at += step;
  const id = h.list[at];
  if (!id) return;
  setShared(HISTORY, { ...h, at });
  run("page.select", { id });
}

const GAP = 2;

// The window's machine scope (machine.scope): its picker sits in the bar so every page shows it. The menu is the
// sidebar mod's, so the list and the checks have one owner.
const openMachineMenu = () => openOverlay({ mod: "sidebar", kind: "popup", width: 240, props: { menu: "machines" } });

// The picker is a plain icon button. One machine picked tints its icon with the accent, and the tooltip names the
// machine: a scoped window shows at a glance without a wide pill in the bar (t-tvvh0y9b).
function machineChip(t, stop) {
  const machine = shared("machine.scope")?.machine ?? null;
  const label = machine === null ? "All machines" : machine === "local" ? "This computer" : machine;
  const link = machine && machine !== "local" ? daemonMachines().find(m => m.name === machine) : null;
  const connected = link?.link === "connected";
  const state = link ? (connected ? "connected" : (link.link ?? "offline").replace(/_/g, " ")) : null;
  const hint = formatShortcut(keys().find(k => k.section === "global" && k.action === "machine.menu")?.keys, window()?.platform === "macos");
  const said = link && !connected && link.error ? `${label}: ${state}. ${link.error}` : state ? `${label}: ${state}` : label;
  const tip = hint ? `${said} (${hint})` : said;
  const glyph = svg(`icons/ui/${machine === "local" ? "monitor" : "server"}.svg`).size(machine === null ? 15 : 14).flex_none();
  return h_flex().id("page-machine").relative().flex_none().size(28).items_center().justify_center().rounded(RADIUS.lg)
    .cursor_pointer().accessibility_label(`Machine: ${label}`).tooltip(tip)
    .on_mouse_down("left", stop).on_click(openMachineMenu)
    .text_color(t.muted).hover(s => s.bg(t.hover).text_color(t.foreground))
    .child(machine === null ? glyph : glyph.text_color(t.accent))
    // A remote machine's link: the rail badge's colours on the icon's corner, and the words in the tooltip.
    .when(Boolean(link), el => el.child(div().absolute().top(5).right(5).size(6).rounded_full().bg(connected ? t.working : t.dim)));
}

export default class PageBar extends View {
  init(_props, cx) {
    this.reorder = new Reorder("page.move");
    this.rename = new Rename();
    this.rename.init();
    this.hovered = null;
    cx.spawn(async (cx) => {
      for (;;) {
        if (await nextCommand() !== "rename") continue;
        const id = shared(RENAME);
        setShared(RENAME, null);
        const p = pages().find(p => p.id === id);
        if (p) this.startRename(p, cx);
      }
    });
  }
  startRename(p, cx) {
    this.rename.start(p.id, p.title, name => run("page.rename", { id: p.id, name }), cx);
  }
  render(cx) {
    const t = theme(), w = window(), root = layout();
    // pages() reads the layout files; a drag re-renders on every pointer move.
    const tabs = this.reorder.dragging && this.tabs ? this.tabs : (this.tabs = pages());
    // A tab drags only inside its group: the pinned tabs, or the rest.
    const pins = tabs.filter(p => p.pinned).map(p => p.id);
    const rest = tabs.filter(p => !p.pinned).map(p => p.id);
    const plan = this.reorder.plan(pins, GAP) ?? this.reorder.plan(rest, GAP);
    const drop = cx => pins.some(id => this.reorder.held(id)) ? this.reorder.up(pins, GAP, cx) : this.reorder.up(rest, GAP, cx, pins.length);
    const open = new Set(tabs.map(p => p.id));
    const h = history(tabs.find(p => p.active)?.id);
    const stop = (_e, cx) => cx.stop_propagation();
    // macOS draws its window buttons over the bar's left end.
    const lights = w?.platform === "macos" && w.titlebar === "none" && !w.fullscreen && root?.traffic_lights
      ? (root.traffic_lights[0] + 84) / settings().zoom
      : 8;

    const button = (id, path, label, action, enabled = true) => div().id(id).size(28).flex_none().flex().items_center().justify_center().rounded(RADIUS.lg)
      .text_color(enabled ? t.muted : t.dim).accessibility_label(label).tooltip(label)
      .when(enabled, el => el.cursor_pointer().hover(s => s.bg(t.hover).text_color(t.foreground)))
      .on_mouse_down("left", stop).on_click(() => { if (enabled) action(); })
      .child(svg(path).size(15));

    // Every tab but a pinned one keeps its X's place; it shows on the shown tab and on hover, so hovering never shifts the bar.
    const hover = id => (over, cx) => {
      if (over) this.hovered = id;
      else if (this.hovered === id) this.hovered = null;
      cx.notify();
    };
    const close = p => div().id(`page-close-${p.id}`).size(16).ml(2).flex_none().flex().items_center().justify_center().rounded(RADIUS.sm)
      .opacity(p.active || this.hovered === p.id ? 1 : 0)
      .text_color(t.dim).cursor_pointer().hover(s => s.bg(t.hover).text_color(t.foreground))
      .accessibility_label(`Close ${p.title}`)
      .on_mouse_down("left", stop).on_click((_e, cx) => { cx.stop_propagation(); run("page.close", { id: p.id }); })
      .child(svg("mods/page-bar/close.svg").size(10));

    const tab = p => {
      const editing = this.rename.editing(p.id);
      // The pane tabs' shape and fill (session-tabs), from the one shell spec.
      const { tab: size } = shell();
      return this.reorder.tab(h_flex().id(`page-${p.id}`), p.id, plan).h(size.height).pl(10).pr(p.pinned ? 10 : 6).gap(7).flex_none().items_center().rounded(size.radius)
        .border_1().border_color(this.reorder.held(p.id) ? t.drag : "#00000000").text_size(TEXT.field)
        .text_color(p.active ? t.foreground : t.muted)
        .when(p.active, el => el.bg(t.tab_selected))
        .when(!p.active, el => el.cursor_pointer().hover(s => s.bg(t.tab_hover).text_color(t.foreground)))
        .on_mouse_down("left", (e, cx) => {
          cx.stop_propagation();
          if (editing) return;
          if (e.click_count === 2) return this.startRename(p, cx);
          this.reorder.down(p.id, e);
        })
        .on_mouse_down("middle", (_e, cx) => { cx.stop_propagation(); if (!p.pinned) run("page.close", { id: p.id }); })
        .on_mouse_down("right", (_e, cx) => { cx.stop_propagation(); openOverlay({ mod: "menu", kind: "popup", width: 200, props: { tab: "page", target: { id: p.id, single: p.single } } }); })
        .on_hover(hover(p.id))
        .on_click(() => { if (!p.active && !this.rename.active) run("page.select", { id: p.id }); })
        .child(svg(icon(p.icon)).size(15))
        .child(div().min_w(0).when(!editing, el => el.truncate()).child(editing ? this.rename.field(t) : p.title))
        // A filtered tab says so: its sidebar lists only part of what there is.
        .when(Boolean(p.query), el => el.child(div().flex_none().tooltip(`Filtered: ${p.query}`).child(svg("mods/page-bar/filter.svg").size(11).text_color(t.accent))))
        .when(!p.pinned, el => el.child(close(p)));
    };
    const rule = () => div().id("page-pins-end").w(1).h(16).mx(4).flex_none().bg(t.border);

    const sidebar = findNode(root, "sidebar");
    const page = findNode(root, "page")?.children ?? [];
    // The button sits on the sidebar's side; right-click offers to move it.
    let sidebarRight = shared(SIDEBAR_SIDE) === "right";
    if (sidebar) {
      sidebarRight = page.length > 1 && page[page.length - 1]?.id === "sidebar";
      if (sidebarRight !== (shared(SIDEBAR_SIDE) === "right")) setShared(SIDEBAR_SIDE, sidebarRight ? "right" : "left");
    }
    // A page's view can draw its own sidebar (Drive's tree), which the layout has no node for.
    const own = sidebar ? null : pageSidebar();
    const folded = sidebar ? sidebar.hidden : own?.hidden;
    const sidebarButton = () => sidebar || own
      ? button("page-sidebar", "mods/page-bar/sidebar.svg", folded ? "Show sidebar" : "Hide sidebar", () => run("layout.toggle", { id: "sidebar", page: true }))
        .on_mouse_down("right", (_e, cx) => { cx.stop_propagation(); openOverlay({ mod: "page-menu", kind: "popup", width: 220, props: { sidebar: true } }); })
      : button("page-sidebar", "mods/page-bar/sidebar.svg", "This page has no sidebar", () => {}, false).opacity(0.4);
    // A dev build says so, and whose: the installed app and a session's build otherwise look the same.
    const devChip = d => div().id("page-dev").flex_none().ml(8).h(20).px(7).flex().items_center().rounded(RADIUS.md)
      .border_1().border_color(t.blocked).text_color(t.blocked).text_size(TEXT.detail).max_w(260).truncate()
      .tooltip(`Dev build${d.session ? ` from ${d.session}` : ""}${d.commit ? ` at ${d.commit}` : ""}`)
      .child(d.label);
    // The bar's one counted button (BarButton): a mod's counted button in the bar slot looks the same.
    // The unread rows the notification settings let through; 0 with notifications.badge off.
    const unread = notifications().badge;
    const bell = () => div().id("page-bell").flex_none()
      .on_mouse_down("left", stop).on_click(() => openOverlay({ mod: "notifications", kind: "popup", width: 360, height: 0.7 }))
      .child(BarButton.new("page-bell-button", { icon: "mods/page-bar/bell.svg", label: "Notifications", count: unread }));
    // What waits for the host across every share this app hosts: guests who ask to get in and their messages. No count at 0.
    // The popover is the app's (share.popover.open): it lists and links, and each answer stays where its context is.
    // Always drawn: joining a share needs no opt-in, and the popover is the only way to Join with a code.
    const waiting = sharing().waiting ?? 0;
    const share = () => div().id("page-share").flex_none()
      .on_mouse_down("left", stop).on_click(() => run("share.popover.open"))
      .child(BarButton.new("page-share-button", { icon: "icons/ui/share.svg", label: "Sharing", count: waiting }));
    // Linux and Windows: the system draws no window buttons, so the bar does.
    const caption = (id, name, label, command) => button(id, `icons/ui/win-${name}.svg`, label, () => run(command));
    return h_flex().id("page-bar-row").size_full().pl(lights).pr(8).gap(1).items_center()
      .on_window_mouse_move((e, cx) => this.reorder.move(e, cx))
      .on_window_mouse_up("left", (_e, cx) => drop(cx))
      .when(!sidebarRight, el => el.child(sidebarButton()))
      .child(button("page-back", "mods/page-bar/back.svg", "Back", () => go(h, -1, open), h.list.slice(0, h.at).some(id => open.has(id))))
      .child(button("page-forward", "mods/page-bar/forward.svg", "Forward", () => go(h, 1, open), h.list.slice(h.at + 1).some(id => open.has(id))))
      .child(h_flex().flex_1().min_w(0).pl(8).gap(GAP).items_center().overflow_hidden()
        .children(tabs.filter(p => p.pinned).map(tab))
        .when(pins.length > 0 && rest.length > 0, el => el.child(rule()))
        .children(tabs.filter(p => !p.pinned).map(tab))
        .child(button("page-add", "mods/page-bar/plus.svg", "Open a page", () => openOverlay({ mod: "page-menu", kind: "popup", width: 280 }))))
      .when(Boolean(w?.dev), el => el.child(devChip(w.dev)))
      .child(div().flex_none().ml(8).child(share()))
      .child(div().flex_none().ml(2).child(bell()))
      .when(sidebarRight, el => el.child(sidebarButton()))
      .child(div().flex_none().ml(4).child(machineChip(t, stop)))
      .when(Boolean(w?.buttons), el => el.child(h_flex().ml(10).gap(4).flex_none()
        .child(caption("page-minimize", "min", "Minimize", "window.minimize"))
        .child(caption("page-maximize", w.maximized ? "restore" : "max", w.maximized ? "Restore" : "Maximize", "window.maximize"))
        .child(caption("page-close", "close", "Close window", "window.close"))));
  }
}
