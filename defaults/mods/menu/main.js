// Context menus (Ktrlr's items). Opened as a popup with
// props { tab: "pane" | "tab" | "space" | "page" | "view" | "icon" | "global", target }.
// ↑/↓ move, Enter runs, Esc closes. An item is [label, command, args, checked?, disabled?]: a disabled item stays
// in place, faded, with its reason as the tooltip.

import { View, div, svg } from "gpui-kit";
import { v_flex, h_flex, ScrollHandle } from "gpui-base";
import { run, props, closeOverlay, theme, keys, window, terminals, spaces, panes, viewKinds, setShared, shared, pages, views, shell, features } from "ktrlr";
import { formatShortcut } from "ktrlr-ui";

// The app's text scale (src/ui/tokens.rs): name a step, not a size.
const TEXT = shell().text;
const RADIUS = shell().radius;
const MENU_ROW = shell().row.menu;
const FADE = shell().fade;

// Close other tabs and Close tabs to the right, faded when there is nothing to close.
function closeMany(command, ids, at, id) {
  const others = ids.length > 1 ? false : "It is the only tab";
  const right = at >= 0 && at < ids.length - 1 ? false : "No tabs to its right";
  return [
    ["Close other tabs", `${command}_others`, { id }, false, others],
    ["Close tabs to the right", `${command}_right`, { id }, false, right],
  ];
}

// The app keeps the count of closed tabs tab.reopen can bring back (src/closed_tabs.rs).
function reopenItem() {
  return ["Reopen closed tab", "tab.reopen", {}, false, Number(shared("tabs.closed") ?? 0) > 0 ? false : "Nothing was closed"];
}

// The space a pane is in.
function spaceOf(pane) {
  const tab = panes().find((p) => p.pane === pane)?.tab;
  return tab && spaces().find((s) => (s.tabs ?? []).some((c) => c.id === tab))?.id;
}

// Pin or Unpin for a terminal, by whether the panes list says it is pinned.
function pinItem(address) {
  return panes().find((pane) => pane.terminal === address)?.pinned === true
    ? ["Unpin", "pin.remove", { terminal: address }]
    : ["Pin", "pin.add", { terminal: address }];
}

function items(p) {
  p = p ?? {};
  const tg = p.target ?? {};
  switch (p.tab) {
    case "pane": {
      // A kept sub-agent can go back under its parent, still running.
      const all = terminals();
      const term = all.find((t) => t.address === tg.terminal);
      const parent = term?.parent && all.find((t) => t.address === term.parent);
      // Once they go to the program, Shift+right-click still opens this menu.
      const toProgram = term?.labels?.["ktrlr.right-click"] === "program";
      // A terminal shown outside a tab (a layout terminal block, a window) has
      // no pane to split, zoom or close: its pane is the block's id.
      const inTab = panes().some((pane) => pane.pane === tg.pane);
      // The conversation view is experimental: its pane switches in place, between the agent's terminal and its messages.
      const shown = features().find((f) => f.id === "conversation")?.enabled
        ? panes().find((pane) => pane.pane === tg.pane)
        : undefined;
      const shows = shown?.conversation;
      return [
        ...(inTab
          ? [
              // A terminal edits its name and tags in one dialog; a view pane only has a name.
              tg.terminal ? ["Edit...", "terminal.edit", { pane: tg.pane }] : ["Rename", "pane.rename", { pane: tg.pane }],
              ["Split right", "pane.split", { direction: "right", pane: tg.pane }],
              ["Split down", "pane.split", { direction: "down", pane: tg.pane }],
              // The views that open in the pane's space (Tasks: only in a session).
              ...viewKinds(spaceOf(tg.pane) ?? "")
                .map((v) => [`Split right with ${v.title}`, "pane.split", { direction: "right", pane: tg.pane, view: v.kind }]),
              ["Zoom", "pane.zoom", { pane: tg.pane }],
            ]
          : []),
        ...(shows === "terminal"
          ? [["Conversation View", "conversation.switch", { pane: tg.pane, view: "conversation" }]]
          : shows === "conversation"
            ? [["Terminal View", "conversation.switch", { pane: tg.pane, view: "terminal" }]]
            : []),
        ...(shows ? [["New conversation", "conversation.new", { pane: tg.pane }]] : []),
        // The app lists the agents the session can switch to when this is picked, and says whether the pane's session can.
        ...(shown?.switch_agent ? [["Switch agent...", "session.switch", { pane: tg.pane }]] : []),
        ...(term
          ? [
              toProgram
                ? ["Use Ktrlr right-click menu", "terminal.right_click", { terminal: term.address, to: "menu" }]
                : ["Send right-clicks to pane", "terminal.right_click", { terminal: term.address, to: "program" }],
              pinItem(term.address),
            ]
          : []),
        ...(parent ? [[`Send back to ${parent.name || parent.address}`, "terminal.park", { terminal: term.address }]] : []),
        ...(inTab ? [["Close pane", "pane.close", { pane: tg.pane }]] : []),
      ];
    }
    case "page":
      return [
        ["Rename", "page-bar.rename", { id: tg.id }],
        ["Filter…", "page.filter", { id: tg.id }],
        // The icon belongs to the tab's saved view, so a tab without one has nothing to set.
        ...(pages().find((pg) => pg.id === tg.id)?.view ? [["Icon…", "saved_view.icon", { id: tg.id }]] : []),
        ...(tg.single ? [] : [["Duplicate", "page.duplicate", { id: tg.id }]]),
        ["Close", "page.close", { id: tg.id }],
        ...closeMany("page.close", pages().map((pg) => pg.id), pages().findIndex((pg) => pg.id === tg.id), tg.id),
        reopenItem(),
      ];
    case "view": {
      // A Code or Tasks tab's switcher: put a saved view in the tab, or save the tab's query.
      const page = pages().find((pg) => pg.id === tg.id);
      if (!page) return [];
      const on = page.view?.id;
      const all = page.layout === "tasks" ? "All tasks" : "All sessions";
      return [
        [all, "saved_view.apply", { id: tg.id, view: null }, !on && !page.query],
        ...(views()[page.layout] ?? []).map((v) => [v.name, "saved_view.apply", { id: tg.id, view: v.id }, on === v.id]),
        ...(on && page.view.edited
          ? [[`Save to ${page.view.name}`, "saved_view.save", { id: tg.id }], ["Revert", "saved_view.revert", { id: tg.id, view: on }]]
          : []),
        ["Save as view…", "saved_view.save", { id: tg.id, new: true }],
        ...(on ? [["Icon…", "saved_view.icon", { id: tg.id }]] : []),
      ];
    }
    case "icon":
      // The app sends the icons a view can take (views::ICONS) and the one it has.
      return [
        ["Default", "saved_view.icon", { id: tg.id, icon: null }, !tg.current],
        ...(tg.icons ?? []).map(([icon, label]) => [label, "saved_view.icon", { id: tg.id, icon }, tg.current === icon]),
      ];
    case "tab": {
      // A tab holding one terminal pins that terminal; a split tab has no single one to name.
      const held = panes().filter((pane) => pane.tab === tg.id && pane.terminal);
      const siblings = (spaces().find((s) => (s.tabs ?? []).some((c) => c.id === tg.id))?.tabs ?? []).map((c) => c.id);
      return [
        ["Rename", "tab.rename", { id: tg.id }],
        ...(held.length === 1 ? [pinItem(held[0].terminal)] : []),
        ["New tab", "tab.new", { space: tg.space }],
        ["Duplicate tab", "tab.duplicate", { id: tg.id }],
        ["Close", "tab.close", { id: tg.id }],
        ...closeMany("tab.close", siblings, siblings.indexOf(tg.id), tg.id),
        reopenItem(),
      ];
    }
    case "space":
      return [
        ["Rename", "space.rename", { id: tg.id }],
        ["Close", "space.close", { id: tg.id }],
      ];
    default:
      return [
        ["New terminal", "space.new", {}],
        ["Keybinds", "app.help", {}],
        ["Theme: hive", "app.theme", { name: "hive" }],
        ["Theme: graphite", "app.theme", { name: "graphite" }],
        ["Theme: ink", "app.theme", { name: "ink" }],
        ["Theme: moss", "app.theme", { name: "moss" }],
        ["Theme: atom one dark", "app.theme", { name: "atom-one-dark" }],
      ];
  }
}

function menuIcon(command, args) {
  if (command === "saved_view.icon" && typeof args?.icon === "string") return `mods/page-bar/${args.icon}.svg`;
  const name = command === "tab.reopen" ? "rotate-ccw" : command.endsWith("close_others") || command.endsWith("close_right") ? "x" : command === "tab.duplicate" ? "layers" : command === "session.switch" ? "arrow-left-right" : command === "pin.add" ? "pin" : command === "pin.remove" ? "pin-off" : command.endsWith(".close") ? "x" : command.endsWith(".rename") ? "square-pen" : command.endsWith(".new") ? "plus" : command === "app.help" ? "terminal" : command === "app.theme" ? "settings" : command === "pane.split" ? (args?.direction === "down" ? "panel-bottom" : "panel-right") : command === "pane.zoom" ? "square" : command === "page.filter" ? "search" : command === "page.duplicate" ? "layers" : command === "saved_view.apply" ? "search" : command === "saved_view.save" ? (args?.new ? "plus" : "square-pen") : command === "saved_view.revert" ? "rotate-ccw" : command === "saved_view.icon" ? (args && "icon" in args ? "rotate-ccw" : "layers") : "terminal";
  return `icons/ui/${name}.svg`;
}

// Arguments that only say what an item acts on: a key bound to the command acts on what is focused, which is the same.
const TARGET_ARGS = ["id", "pane", "terminal", "space"];

// The key bound to exactly what an item does, for the hint on the right: `pane.split:right` binds pane.split with
// { direction: "right" }, so it is Split right's hint, and not Split right with Diff's, which also names a view.
function shortcut(name, args) {
  const rest = Object.entries(args ?? {}).filter(([k]) => !TARGET_ARGS.includes(k));
  const action = rest.length === 0 ? name : rest.length === 1 ? `${name}:${rest[0][1]}` : null;
  const k = action && keys().find((b) => b.section === "global" && b.action === action);
  return formatShortcut(k?.keys, window()?.platform === "macos");
}

export default class Menu extends View {
  init(_props, cx) {
    this.at = 0;
    // The popup is as tall as the window lets it be; a longer menu scrolls, and the keys keep their row in view.
    this.scroll = ScrollHandle.new();
    this.handle = cx.focus_handle();
    this.handle.focus();
  }

  choose(i, cx) {
    const it = items(props())[i];
    if (!it || it[4]) return;
    closeOverlay(props()?.overlay);
    // The page bar edits the tab's name in place.
    if (it[1] === "page-bar.rename") { setShared("page-bar.rename", it[2].id); run("page-bar.rename"); }
    // The filter field is the shown tab's: show the tab, then give the field the keyboard.
    else if (it[1] === "page.filter") { run("page.select", it[2]); run("page.filter", it[2]); }
    else if (it[1] === "saved_view.revert") run("saved_view.apply", it[2]);
    else run(it[1], it[2]);
  }

  render(cx) {
    const t = theme();
    const list = items(props());
    return v_flex()
      .id("menu")
      .track_focus(this.handle)
      .w_full()
      .min_h(0)
      .overflow_y_scroll()
      .track_scroll(this.scroll)
      .p(5)
      .bg(t.popover)
      .text_size(TEXT.field)
      .on_key_down((e, cx) => {
        if (e.key === "down") this.at = (this.at + 1) % list.length;
        else if (e.key === "up") this.at = (this.at + list.length - 1) % list.length;
        else if (e.key === "enter") this.choose(this.at, cx);
        else if (e.key === "escape") closeOverlay(props().overlay);
        else return;
        this.scroll.scroll_to_item(this.at);
        cx.notify();
      })
      .children(
        list.map((it, i) =>
          v_flex()
            .when(i > 0 && (it[1].endsWith(".close") || it[1] === "tab.reopen" || it[1] === "app.help" || (it[1] === "app.theme" && list[i - 1][1] !== "app.theme") || (it[1].startsWith("saved_view.") && list[i - 1][1] === "saved_view.apply" && it[1] !== "saved_view.apply")), el => el.child(div().mx(7).my(4).h(1).bg(t.border)))
            .child(h_flex()
            .id(`mi-${i}`)
            .h(MENU_ROW)
            .px(8)
            .gap(9)
            .rounded(RADIUS.control)
            .items_center()
            .justify_between()
            .text_color(t.foreground)
            .when(i === this.at, (el) => el.bg(t.selected))
            .when(!it[4], (el) => el.hover((s) => s.bg(t.hover)).on_click((_e, cx) => this.choose(i, cx)))
            .when(Boolean(it[4]), (el) => el.opacity(FADE.disabled).tooltip(it[4]))
            .child(svg(menuIcon(it[1], it[2])).size(14).flex_none().text_color(t.muted))
            .child(div().flex_1().min_w(0).truncate().child(it[0]))
            .when(it[3] === true, (el) => el.child(svg("icons/ui/check.svg").size(13).flex_none().text_color(t.accent)))
            .child(div().flex_none().text_size(TEXT.caption).text_color(t.dim).child(shortcut(it[1], it[2])))),
        ),
      );
  }
}
