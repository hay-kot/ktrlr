// Context menus (Ktrlr's items). Opened as a popup with
// props { tab: "pane" | "tab" | "space" | "page" | "view" | "icon" | "global", target }.
// ↑/↓ move, Enter runs, Esc closes. An item is [label, command, args, checked?, disabled?, icon?]: a disabled item stays
// in place, faded, with its reason as the tooltip. Two markers group them (#10): `{ heading }` names the items under it, and
// `{ submenu, icon, items }` is one row that opens its items under it (Enter, →, a click) and folds them again (←).

import { View, div, svg } from "gpui-kit";
import { v_flex, h_flex, ScrollHandle } from "gpui-base";
import { run, props, closeOverlay, theme, keys, window, terminals, spaces, panes, viewKinds, setShared, shared, pages, views, shell, SectionLabel } from "ktrlr";
import { agentMenu, formatShortcut } from "ktrlr-ui";

// The app's text scale (src/ui/tokens.rs): name a step, not a size.
const TEXT = shell().text;
const RADIUS = shell().radius;
const MENU_ROW = shell().row.menu;
const FADE = shell().fade;

// Close other tabs and Close tabs to the right, faded when there is nothing to close.
function closeMany(command, ids, at, id, alone = "It is the only tab") {
  const others = ids.length > 1 ? false : alone;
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

// Split right with each view the pane's space can open, under one row.
function splitWith(pane) {
  const kinds = viewKinds(spaceOf(pane) ?? "");
  if (!kinds.length) return [];
  return [{ submenu: "Split right with", icon: "panel-right", items: kinds.map((v) => [v.title, "pane.split", { direction: "right", pane, view: v.kind }]) }];
}

// Pin or Unpin for a terminal, by whether the panes list says it is pinned.
function pinItem(address) {
  return panes().find((pane) => pane.terminal === address)?.pinned === true
    ? ["Unpin", "pin.remove", { terminal: address }]
    : ["Pin", "pin.add", { terminal: address }];
}

// An agent's actions, grouped as every agent menu groups them (agentMenu), as this menu's items.
function agentItems(actions) {
  const item = (a) => [a.label, a.command, a.args, a.checked === true, a.disabled || false, a.icon];
  return agentMenu(actions).map((e) => (e.heading ? e : e.submenu ? { ...e, items: e.items.map(item) } : item(e)));
}

// The rows a menu shows now: its items with the open submenus' items under them. A heading is a row too, but never selected.
function rows(list, open) {
  return list.flatMap((e) => {
    if (e.heading) return [{ heading: e.heading }];
    if (e.submenu) return [{ submenu: e }, ...(open.has(e.submenu) ? e.items.map((it) => ({ it, parent: e.submenu })) : [])];
    return [{ it: e }];
  });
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
      // The pane's agent: the app lists what applies to it, the same list every agent menu shows (agent_actions).
      const shown = panes().find((pane) => pane.pane === tg.pane);
      const pane = [
        ...(inTab
          ? [
              ["Split right", "pane.split", { direction: "right", pane: tg.pane }],
              ["Split down", "pane.split", { direction: "down", pane: tg.pane }],
              // The views that open in the pane's space (Tasks: only in a session), folded: one is rarely the pick.
              ...splitWith(tg.pane),
              ["Zoom", "pane.zoom", { pane: tg.pane }],
            ]
          : []),
        ...(term
          ? [
              pinItem(term.address),
              toProgram
                ? ["Use Ktrlr right-click menu", "terminal.right_click", { terminal: term.address, to: "menu" }]
                : ["Send right-clicks to pane", "terminal.right_click", { terminal: term.address, to: "program" }],
            ]
          : []),
        ...(parent ? [[`Send back to ${parent.name || parent.address}`, "terminal.park", { terminal: term.address }]] : []),
      ];
      // Only while there is a selection and a conversation beside the terminal to quote it into.
      const quotable = term?.selection && panes().some((other) => other.view === "conversation" && other.space && other.space === shown?.space);
      return [
        // A terminal edits its name and tags in one dialog; a view pane only has a name.
        ...(inTab ? [tg.terminal ? ["Edit...", "terminal.edit", { pane: tg.pane }] : ["Rename", "pane.rename", { pane: tg.pane }]] : []),
        ...(quotable ? [["Quote in conversation", "terminal.quote", { terminal: term.address }]] : []),
        ...agentItems(shown?.agent_actions),
        ...(pane.length ? [{ heading: "Pane" }, ...pane] : []),
        ...(inTab ? [["Close pane", "pane.close", { pane: tg.pane }]] : []),
      ];
    }
    case "page": {
      const page = pages().find((pg) => pg.id === tg.id);
      const pinned = page?.pinned === true;
      // A pinned tab stays open, so the rows that close many count only the others.
      const closable = pages().filter((pg) => !pg.pinned || pg.id === tg.id).map((pg) => pg.id);
      return [
        ["Rename", "page-bar.rename", { id: tg.id }],
        ["Filter…", "page.filter", { id: tg.id }],
        // The icon belongs to the tab's saved view, so a tab without one has nothing to set.
        ...(page?.view ? [["Icon…", "saved_view.icon", { id: tg.id }]] : []),
        pinned ? ["Unpin tab", "page.unpin", { id: tg.id }] : ["Pin tab", "page.pin", { id: tg.id }],
        // The tab's own setting: it wins over what its saved view says.
        ["Show icon only", "page.icon_only", { id: tg.id, on: !page?.icon_only }, page?.icon_only === true],
        ...(tg.single ? [] : [["Duplicate", "page.duplicate", { id: tg.id }]]),
        ["Close", "page.close", { id: tg.id }, false, pinned && "The tab is pinned: unpin it first"],
        ...closeMany("page.close", closable, closable.indexOf(tg.id), tg.id, pages().length > 1 ? "The other tabs are pinned" : undefined),
        reopenItem(),
      ];
    }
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
      // A tab that is one agent's pane offers that agent's actions, as its pane does.
      const own = panes().filter((pane) => pane.tab === tg.id);
      const agent = own.length === 1 ? own[0].agent_actions : undefined;
      const siblings = (spaces().find((s) => (s.tabs ?? []).some((c) => c.id === tg.id))?.tabs ?? []).map((c) => c.id);
      return [
        ["Rename", "tab.rename", { id: tg.id }],
        ...(held.length === 1 ? [pinItem(held[0].terminal)] : []),
        ...agentItems(agent),
        { heading: "Tab" },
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

function menuIcon(command, args, icon) {
  if (icon) return `icons/ui/${icon}.svg`;
  if (command === "saved_view.icon" && typeof args?.icon === "string") return `mods/page-bar/${args.icon}.svg`;
  const name = command === "tab.reopen" ? "rotate-ccw" : command.endsWith("close_others") || command.endsWith("close_right") ? "x" : command === "tab.duplicate" ? "layers" : command === "session.switch" ? "arrow-left-right" : command === "pin.add" || command === "page.pin" ? "pin" : command === "pin.remove" || command === "page.unpin" ? "pin-off" : command.endsWith(".close") ? "x" : command.endsWith(".rename") ? "square-pen" : command.endsWith(".new") ? "plus" : command === "app.help" ? "terminal" : command === "app.theme" ? "settings" : command === "pane.split" ? (args?.direction === "down" ? "panel-bottom" : "panel-right") : command === "pane.zoom" || command === "page.icon_only" ? "square" : command === "terminal.quote" ? "message-square" : command === "page.filter" ? "search" : command === "page.duplicate" ? "layers" : command === "saved_view.apply" ? "search" : command === "saved_view.save" ? (args?.new ? "plus" : "square-pen") : command === "saved_view.revert" ? "rotate-ccw" : command === "saved_view.icon" ? (args && "icon" in args ? "rotate-ccw" : "layers") : "terminal";
  return `icons/ui/${name}.svg`;
}

// Arguments that only say what an item acts on: a key bound to the command acts on what is focused, which is the same.
const TARGET_ARGS = ["id", "pane", "terminal", "space", "session", "agent"];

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
    // The cursor starts on the first row that is not a heading (set on the first render, which knows the rows).
    this.at = null;
    // The submenus shown open, by their label.
    this.open = new Set();
    // The popup is as tall as the window lets it be; a longer menu scrolls, and the keys keep their row in view.
    this.scroll = ScrollHandle.new();
    this.handle = cx.focus_handle();
    this.handle.focus();
  }

  shown() {
    return rows(items(props()), this.open);
  }

  // The next row the keys can stop on from `from`, by `by` (1 or -1): a heading is passed over.
  step(list, from, by) {
    for (let n = 1; n <= list.length; n++) {
      const i = (((from + by * n) % list.length) + list.length) % list.length;
      if (!list[i].heading) return i;
    }
    return from;
  }

  toggle(label, open) {
    if (open ?? !this.open.has(label)) this.open.add(label);
    else this.open.delete(label);
  }

  choose(i, cx) {
    const row = this.shown()[i];
    if (!row || row.heading) return;
    if (row.submenu) return this.toggle(row.submenu.submenu);
    const it = row.it;
    if (it[4]) return;
    closeOverlay(props()?.overlay);
    // The page bar edits the tab's name in place.
    if (it[1] === "page-bar.rename") { setShared("page-bar.rename", it[2].id); run("page-bar.rename"); }
    // The filter field is the shown tab's: show the tab, then give the field the keyboard.
    else if (it[1] === "page.filter") { run("page.select", it[2]); run("page.filter", it[2]); }
    else if (it[1] === "saved_view.revert") run("saved_view.apply", it[2]);
    else run(it[1], it[2]);
  }

  // ← on an open submenu or one of its items folds it and stays on its row; → opens the submenu under the cursor.
  side(right) {
    const list = this.shown();
    const row = list[this.at];
    if (!row) return;
    if (right && row.submenu) this.toggle(row.submenu.submenu, true);
    if (!right && (row.parent || row.submenu)) {
      const label = row.parent ?? row.submenu.submenu;
      this.toggle(label, false);
      this.at = this.shown().findIndex((r) => r.submenu?.submenu === label);
    }
  }

  render(cx) {
    const t = theme();
    const list = this.shown();
    if (this.at === null) this.at = this.step(list, -1, 1);
    const separated = (it, prev) => prev?.it && (it[1].endsWith(".close") && !prev.it[1].endsWith(".close") || it[1] === "tab.reopen" || it[1] === "app.help" || (it[1] === "app.theme" && prev.it[1] !== "app.theme") || (it[1].startsWith("saved_view.") && prev.it[1] === "saved_view.apply" && it[1] !== "saved_view.apply"));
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
        if (e.key === "down") this.at = this.step(list, this.at, 1);
        else if (e.key === "up") this.at = this.step(list, this.at, -1);
        else if (e.key === "enter") this.choose(this.at, cx);
        else if (e.key === "right" || e.key === "left") this.side(e.key === "right");
        else if (e.key === "escape") closeOverlay(props().overlay);
        else return;
        this.scroll.scroll_to_item(this.at);
        cx.notify();
      })
      .children(
        list.map((row, i) => {
          if (row.heading) {
            return div().id(`mh-${i}`).px(8).pt(i > 0 ? 6 : 2).pb(2).child(SectionLabel.new(`menu-heading-${i}`, { text: row.heading }));
          }
          const sub = row.submenu;
          const it = sub ? [sub.submenu, "", {}, false, false, sub.icon] : row.it;
          const open = sub && this.open.has(sub.submenu);
          return v_flex()
            .when(Boolean(separated(it, list[i - 1])), (el) => el.child(div().mx(7).my(4).h(1).bg(t.border)))
            .child(h_flex()
              .id(`mi-${i}`)
              .h(MENU_ROW)
              .px(8)
              .when(Boolean(row.parent), (el) => el.pl(28))
              .gap(9)
              .rounded(RADIUS.control)
              .items_center()
              .justify_between()
              .text_color(t.foreground)
              .when(i === this.at, (el) => el.bg(t.selected))
              .when(!it[4], (el) => el.hover((s) => s.bg(t.hover)).on_click((_e, cx) => { this.at = i; this.choose(i, cx); cx.notify(); }))
              .when(Boolean(it[4]), (el) => el.opacity(FADE.disabled).tooltip(it[4]))
              .child(svg(menuIcon(it[1], it[2], it[5])).size(14).flex_none().text_color(t.muted))
              .child(div().flex_1().min_w(0).truncate().child(it[0]))
              .when(it[3] === true, (el) => el.child(svg("icons/ui/check.svg").size(13).flex_none().text_color(t.accent)))
              .when(Boolean(sub), (el) => el.child(svg(`icons/ui/chevron-${open ? "down" : "right"}.svg`).size(11).flex_none().text_color(t.dim)))
              .when(!sub, (el) => el.child(div().flex_none().text_size(TEXT.caption).text_color(t.dim).child(shortcut(it[1], it[2])))));
        }),
      );
  }
}
