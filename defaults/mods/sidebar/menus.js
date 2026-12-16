import { div, image, svg } from "gpui-kit";
import { h_flex, v_flex, ScrollHandle } from "gpui-base";
import { agents, closeOverlay, daemonCall, daemonMachines, keys, machines, notify, openOverlay, props, run, shared, spaces, window, shell, SectionLabel } from "ktrlr";
import { agentMenu, agentsMenu, formatShortcut } from "ktrlr-ui";
import { coreMachines, PALETTE, markFill } from "./spaces.js";
import { canAuto, groupedSections, isAuto, moveSection, moveTarget, sidebarSections, toggleAuto, toggleSection } from "./sections.js";

// The app's text scale (src/ui/tokens.rs): name a step, not a size.
const TEXT = shell().text;
const RADIUS = shell().radius;
const MENU_ROW = shell().row.menu;

// The color row: "No color" first, then the palette.
// How an item notifies: the Notifications settings, or its own say. Always and Mute both beat the settings' filters.
const NOTIFY_MODES = [
  ["default", "Default", "Follow the Notifications settings"],
  ["always", "Always", "Alert for everything this does, whatever the Notifications filters say (quiet hours still apply)"],
  ["mute", "Mute", "Never alert, whatever the Notifications settings say (the history keeps it)"],
];

const swatches = () => [[null, "No color"], ...PALETTE];
// No color and the first six on the first line, eight on the second.
const SWATCH_LINE = 7;

export function icon(name, size) {
  // An action's icon file comes from its daemon as a data URL (`icon_svg`); every other icon is a name in the app's set.
  return svg(name.startsWith("data:") ? name : `icons/ui/${name}.svg`).size(size).flex_none();
}

// What ends a space: a daemon session stops, recycles or is deleted; a plain space closes.
// `refuses` is the session's list of commands its kind does not support (a chat has no Recycle).
export function lifecycleItems(state, command, chat, refuses = []) {
  if (!state) return [{ ...command("Close", "x", "space.close"), separated: true }];
  return [
    state === "stopped" ? { ...command("Start", "play", "session.start"), separated: true } : { ...command(chat ? "End" : "Stop", "square", "session.stop"), separated: true },
    command("Recycle", "archive", "session.recycle"),
    { ...command("Delete", "x", "session.delete"), separated: true },
  ].filter(item => !refuses.includes(item.command));
}

// An agent's actions as menu rows, a rule between groups (`group`): what applies right now acts, the rest is faded with its reason.
export function actionItems(actions) {
  const tips = Object.fromEntries(NOTIFY_MODES.map(([value, , tip]) => [`notify-${value}`, tip]));
  return actions.map((a, i) => ({
    label: a.label, icon: a.icon, checked: a.checked === true, disabled: a.disabled || undefined, tip: tips[a.id],
    separated: i > 0 && a.group !== actions[i - 1].group,
    action: () => { closeOverlay(props().overlay); run(a.command, a.args); },
  }));
}

// Items under a heading: the heading goes on the first one, with a rule above it.
function headed(heading, items) {
  return items.length ? [{ ...items[0], heading, separated: true }, ...items.slice(1)] : [];
}

// A grouped agent menu (agentMenu, agentsMenu) as this menu's rows: a heading goes on the row after it, and a submenu is a row whose
// children show under it while it is open.
export function fromMenu(entries) {
  const out = [];
  let heading = null;
  for (const e of entries) {
    if (e.heading) { heading = e.heading; continue; }
    const row = e.submenu ? { label: e.submenu, icon: e.icon, submenu: e.submenu, children: actionItems(e.items) } : actionItems([e])[0];
    out.push(heading ? { ...row, heading, separated: true } : row);
    heading = null;
  }
  return out;
}

export class SidebarMenu {
  constructor(options, cx) {
    this.options = options;
    // No keyboard cursor until an arrow key: a highlighted first row on open reads as the chosen one (t-lhqsntjy).
    this.at = -1;
    this.colors = false;
    this.notifyOpen = false;
    this.focus = cx.focus_handle();
    this.focus.focus();
    if (options.menu === "space" && options.state && !this.isChat()) this.loadActions(cx);
    if (["sections", "agent", "items", "space"].includes(options.menu)) return;
    this.scroll = ScrollHandle.new();
    cx.spawn(async cx => {
      try { this.coreMachines = await coreMachines(); cx.notify(); } catch {}
    });
    // Ports of other machines forwarded here (a localhost link clicked in a remote session): listed so they can stop.
    cx.spawn(async cx => {
      const reply = await daemonCall("port.list", {});
      if (!reply.ok) return;
      this.forwards = reply.result.forwards ?? [];
      cx.notify();
    });
    // Ports a session's server listens on in each connected machine, asked only while the menu is open. A machine whose
    // ktrl predates port.listening answers an error and shows none.
    for (const m of daemonMachines().filter(m => m.name !== "local" && m.link === "connected")) {
      cx.spawn(async cx => {
        const reply = await daemonCall("port.listening", { machine: m.name });
        if (!reply.ok) return;
        this.listening = [...(this.listening ?? []), ...(reply.result.ports ?? []).map(p => ({ ...p, machine: m.name }))];
        cx.notify();
      });
    }
  }

  // Only ports a session's process holds: the rest (an editor's helpers, a database) were not started for a session.
  // A port already forwarded shows under Forwarded ports instead.
  listeningItems() {
    const forwarded = new Set((this.forwards ?? []).map(f => `${f.machine}:${f.port}`));
    const ports = (this.listening ?? [])
      .filter(p => p.session && !forwarded.has(`${p.machine}:${p.port}`))
      .sort((a, b) => a.machine.localeCompare(b.machine) || a.port - b.port);
    return ports.map((p, i) => ({
      heading: i === 0 ? "Listening" : undefined, separated: i === 0,
      label: `${p.machine}:${p.port}`, icon: "globe", hint: p.session_name ?? p.program,
      tip: `Forward port ${p.port} of ${p.machine} here and open it (${p.program} in ${p.session_name ?? p.session})`,
      action: async () => {
        closeOverlay(props().overlay);
        // For the session whose server it is: the forward closes when that session stops, recycles or is deleted.
        const reply = await daemonCall("port.forward", { machine: p.machine, port: p.port, session: p.session });
        if (reply.ok) run("url.open", { url: reply.result.url });
        else notify({ title: `Couldn't open port ${p.port} of ${p.machine}`, body: reply.error.message, level: "error" });
      },
    }));
  }

  forwardItems() {
    return (this.forwards ?? []).map((f, i) => ({
      heading: i === 0 ? "Forwarded ports" : undefined, separated: i === 0,
      label: `${f.machine}:${f.port}`, icon: "x", hint: `localhost:${f.local_port}`,
      tip: `Stop forwarding port ${f.port} of ${f.machine} (open here on 127.0.0.1:${f.local_port})`,
      action: () => {
        closeOverlay(props().overlay);
        daemonCall("port.close", { machine: f.machine, port: f.port });
      },
    }));
  }

  // The window's machine scope (machine.scope in shared state): All machines or one machine.
  machines() {
    const close = () => closeOverlay(props().overlay);
    const scope = scopeOf();
    const linked = daemonMachines();
    const names = new Set([...machines(), ...(this.coreMachines ?? []), ...linked].map(m => m.name).filter(n => n && n !== "local"));
    for (const space of spaces()) if (space.machine) names.add(space.machine);
    // A machine that does not answer can still be picked (its sessions show from the hub's copy): its link state says why.
    const state = machine => {
      const link = linked.find(m => m.name === machine);
      return link && link.link !== "connected" ? { hint: (link.link ?? "offline").replace(/_/g, " "), tip: link.error || undefined } : {};
    };
    const pick = (label, icon, machine) => ({
      label, icon, checked: machine === null ? scope.length === 0 : scope.length === 1 && scope[0] === machine,
      ...(machine && machine !== "local" ? state(machine) : {}),
      action: () => { close(); run("machine.scope", machine === null ? {} : { machine }); },
    });
    return [
      pick("All machines", "server", null),
      pick("This computer", "monitor", "local"),
      ...[...names].sort().map(name => pick(name, "server", name)),
      { label: "Add machine", icon: "plus", action: () => { close(); run("mod.open", { name: "machine-add" }); } },
      { label: "Manage machines", icon: "settings", action: () => { close(); run("app.settings", { section: "machines" }); } },
      ...this.forwardItems(),
      ...this.listeningItems(),
    ];
  }

  // The daemon's word for a session ("active" or "stopped"); null for a plain space.
  // A stopped session has no space, so the tree row passes its state in the options.
  sessionState() {
    return this.options.state ?? spaces().find(s => s.id === this.options.space)?.sessionState ?? null;
  }

  // The tree row says so; the spaces list opens this menu with the id alone.
  isChat() {
    return this.options.chat ?? spaces().find(s => s.id === this.options.space)?.kind === "chat";
  }

  // The commands this session's kind does not support. The tree row passes them, since a stopped session has no space.
  refuses() {
    return this.options.refuses ?? spaces().find(s => s.id === this.options.space)?.refuses ?? [];
  }

  // A session that has no checkout yet shows its run's actions instead of the session menu.
  runItems() {
    const { space: id, run: runId } = this.options;
    const act = (label, icon, name, args, separated = false) => ({ label, icon, separated, action: () => { closeOverlay(props().overlay); run(name, args); } });
    const open = act("Open log", "file-text", "run.open", { id: runId });
    if (!runId) return [act("Delete", "x", "session.delete", { id })];
    return this.sessionState() === "failed"
      ? [act("Retry", "rotate-ccw", "run.retry", { id: runId }), act("Edit", "square-pen", "session.edit", { id }), open, act("Delete", "x", "session.delete", { id }, true)]
      : [open, act("Cancel", "square", "run.cancel", { id: runId }, true)];
  }

  // A session on a machine whose link is down: what needs the machine stays listed, faded, with the reason.
  fadeOffline(items) {
    const why = this.options.offline;
    return why ? items.map(item => ({ ...item, disabled: why })) : items;
  }

  // The session actions of actions.yml on the session's machine (its file, not this one's): they run there, in its folder.
  loadActions(cx) {
    const id = this.options.space;
    const machine = id.includes("/") ? id.split("/")[0] : "local";
    cx.spawn(async cx => {
      const reply = await daemonCall("action.list", { machine, target: "session" });
      if (!reply.ok) return;
      this.actions = reply.result.actions ?? [];
      cx.notify();
    });
  }

  // More than three fold under one Actions row, so the session's own items stay in reach.
  actionItems() {
    const id = this.options.space;
    const items = (this.actions ?? []).map(action => ({
      label: action.inputs.length > 0 || action.type === "launch-session" ? `${action.label}...` : action.label,
      icon: action.icon_svg || action.icon || (action.type === "launch-session" ? "play" : "terminal"),
      action: () => { closeOverlay(props().overlay); run("session.action", { session: id, action: action.id }); },
    }));
    return items.length > 3 ? [{ label: "Actions", icon: "play", submenu: "Actions", children: items }] : items;
  }

  spaceItems() {
    const { space: id } = this.options;
    if (["creating", "failed"].includes(this.sessionState())) return this.runItems();
    const command = (label, icon, name) => ({ label, icon, command: name, hint: formatShortcut(keys().find(b => b.section === "global"
      && (b.action === name || b.action === `${name}:${id}`))?.keys, window()?.platform === "macos"), action: () => {
      closeOverlay(props().overlay);
      run(name, { id });
    } });
    // Right-click and ⋮ configure the session; the row's + starts things in it (new-menu).
    // A daemon session or chat edits its name and tags in one dialog; a plain space only has a name.
    // An active session whose setup commands failed: the row's red note stays until someone dismisses it.
    const setupFailed = this.options.setupFailed === true
      ? [{ label: "Dismiss setup failure", icon: "check", action: () => { closeOverlay(props().overlay); run("session.dismiss_setup", { id }); } }]
      : [];
    return [
      ...setupFailed,
      this.sessionState() ? command("Edit...", "square-pen", "session.edit") : command("Rename", "square-pen", "space.rename"),
      { label: "Color", icon: "circle-check", action: () => { this.colors = !this.colors; this.colorAt = -1; this.notifyOpen = false; } },
      { label: "Notify me", icon: "bell", action: () => { this.notifyOpen = !this.notifyOpen; this.colors = false; this.colorAt = -1; } },
      // The tree row says whether it is pinned, since the spaces list has no entry for a stopped session or chat.
      ...(this.sessionState() ? [(this.options.pinned ?? spaces().find(s => s.id === id)?.pinned === true)
        ? { label: "Unpin", icon: "pin-off", action: () => { closeOverlay(props().overlay); run("pin.remove", { session: id }); } }
        : { label: "Pin", icon: "pin", action: () => { closeOverlay(props().overlay); run("pin.add", { session: id }); } }] : []),
      ...this.agentActionItems(),
      ...headed("Session", [...this.shipItem(), ...this.actionItems()]),
      ...lifecycleItems(this.sessionState(), command, this.isChat(), this.refuses()),
      this.reopenItem(),
    ];
  }

  // The actions of a code session's agents, grouped as every agent menu groups them (agentsMenu): one agent's under Agent, several
  // agents' in one submenu each. The session's own Notify me stands for the session, so an agent's notify modes stay on its own menus.
  // A chat lists none (Hayden, t-4z7pi9kk): its + and each agent's own menus have them.
  agentActionItems() {
    const state = this.sessionState();
    if (!state || this.isChat() || ["creating", "failed"].includes(state)) return [];
    return fromMenu(agentsMenu(this.options.agents ?? spaces().find(s => s.id === this.options.space)?.agents ?? []));
  }

  // How ktrlr opens and watches the session's pull request (the ship-settings dialog). Sessions only: a chat has no branch.
  shipItem() {
    const { space: id } = this.options;
    const state = this.sessionState();
    if (!state || this.isChat() || ["creating", "failed"].includes(state)) return [];
    return [{ label: "Ship settings...", icon: "git-merge", action: () => {
      closeOverlay(props().overlay);
      openOverlay({ mod: "ship-settings", kind: "dialog", props: { session: id } });
    } }];
  }

  // The app's browser-style undo for a close (tab.reopen), faded while nothing was closed.
  reopenItem() {
    const hint = formatShortcut(keys().find(b => b.section === "global" && b.action === "tab.reopen")?.keys, window()?.platform === "macos");
    const disabled = Number(shared("tabs.closed") ?? 0) > 0 ? undefined : "Nothing was closed";
    return { label: "Reopen closed tab", icon: "rotate-ccw", hint, separated: true, disabled, action: () => { closeOverlay(props().overlay); run("tab.reopen"); } };
  }

  // Commands the app lists itself (a workspace row's menu): label, icon, command and args come in the options.
  commandItems() {
    return (this.options.items ?? []).map(item => ({ label: item.label, icon: item.icon, picture: item.picture, hint: item.hint, separated: item.separated === true, action: () => {
      closeOverlay(props().overlay);
      run(item.command, item.args ?? {});
    } }));
  }

  // An agent row's menu: the actions the app lists for it (`actions`, else the Agents section's row of its terminal). An agent of a plain
  // terminal is no session's and only notifies.
  agentItems() {
    const { terminal } = this.options;
    const listed = this.options.actions ?? agents().find(a => a.address === terminal)?.agent_actions;
    if (listed) return fromMenu(agentMenu(listed));
    const mode = agents().find(a => a.address === terminal)?.notify ?? "default";
    return NOTIFY_MODES.map(([value, _label, tip]) => ({
      label: value === "default" ? "Notify by default" : value === "always" ? "Always notify" : "Mute",
      tip,
      icon: value === "mute" ? "ban" : "bell",
      checked: mode === value,
      action: () => {
        closeOverlay(props().overlay);
        run("agent.notify", { terminal, mode: value });
      },
    }));
  }

  // Stays open, so several sections can be turned on or off in one go.
  sectionItems() {
    const sections = sidebarSections();
    const items = groupedSections(sections).flatMap(({ heading, sections: group }, g) => group.map((s, i) => ({
      label: s.title, icon: s.icon, checked: s.shown, action: () => toggleSection(s.id),
      ...(i === 0 ? { heading, separated: g > 0 } : {}),
    })));
    const id = this.options.section;
    // Both belong to the header the menu opened from; neither shows from the toolbar button.
    const auto = id && canAuto(id) ? [{ label: "Auto height", icon: "unfold-vertical", checked: isAuto(id), separated: true, action: () => toggleAuto(id) }] : [];
    const moves = [[-1, "Move up", "arrow-up"], [1, "Move down", "arrow-down"]]
      .map(([by, label, glyph]) => [moveTarget(sections, id, by), label, glyph])
      .filter(([to]) => id && to !== null)
      .map(([to, label, glyph], i) => ({ label, icon: glyph, separated: i === 0 && auto.length === 0, action: () => { moveSection(id, to); closeOverlay(props().overlay); } }));
    return [...items, ...auto, ...moves, this.reopenItem()];
  }

  chooseColor(token) {
    run("session.color", { id: this.options.space, color: token });
    closeOverlay(props().overlay);
  }

  // The rows shown: a submenu row toggles its children, which show under it while it is open.
  expand(items) {
    this.subs ??= new Set();
    return items.flatMap(item => {
      if (!item.submenu) return [item];
      const open = this.subs.has(item.submenu);
      const row = { ...item, open, action: () => { if (open) this.subs.delete(item.submenu); else this.subs.add(item.submenu); } };
      return [row, ...(open ? item.children.map(child => ({ ...child, parent: item.submenu })) : [])];
    });
  }

  // → opens the submenu under the cursor; ← on it or one of its rows folds it and stays on its row.
  side(menu, right) {
    const item = menu[this.at];
    if (!item) return;
    if (right && item.submenu && !item.open) item.action();
    if (!right && (item.parent || (item.submenu && item.open))) {
      const label = item.parent ?? item.submenu;
      this.subs.delete(label);
      this.at = menu.filter(m => !m.parent || m.parent !== label).findIndex(m => m.submenu === label);
    }
  }

  render(t) {
    const menu = this.expand(this.options.menu === "space" ? this.fadeOffline(this.spaceItems())
      : this.options.menu === "agent" ? this.agentItems()
      : this.options.menu === "items" ? this.commandItems()
      : this.options.menu === "sections" ? this.sectionItems() : this.machines());
    const selected = spaces().find(s => s.id === this.options.space)?.color ?? null;
    return v_flex().id("sidebar-menu").track_focus(this.focus).w_full().min_h(0).p(5).bg(t.popover).text_size(TEXT.field)
      // As tall as its rows up to the room the window has; past that it scrolls (t-3yezmrda).
      .when(Boolean(this.scroll), el => el.overflow_y_scrollbar().mode("hover").track_scroll(this.scroll))
      .on_key_down((e, cx) => {
        if (e.key === "escape") {
          if (this.colors || this.notifyOpen) { this.colors = false; this.notifyOpen = false; this.colorAt = -1; }
          else closeOverlay(props().overlay);
        } else if (e.key === "up" || e.key === "down") {
          this.colorAt = -1;
          this.at = this.at < 0 ? (e.key === "down" ? 0 : menu.length - 1)
            : (this.at + (e.key === "down" ? 1 : menu.length - 1)) % menu.length;
          this.scroll?.scroll_to_item(this.at);
        } else if (this.colors && (e.key === "left" || e.key === "right")) {
          const count = swatches().length;
          this.colorAt = this.colorAt < 0 ? (e.key === "right" ? 0 : count - 1)
            : (this.colorAt + (e.key === "right" ? 1 : count - 1)) % count;
        } else if (!this.colors && (e.key === "left" || e.key === "right")) {
          this.side(menu, e.key === "right");
        } else if (e.key === "enter") {
          if (this.colors && this.colorAt >= 0) this.chooseColor(swatches()[this.colorAt][0]);
          else if (!menu[this.at]?.disabled) menu[this.at]?.action();
        } else return;
        cx.stop_propagation();
        cx.notify();
      })
      .children(menu.flatMap((item, i) => {
        const color = item.label === "Color";
        const notify = item.label === "Notify me";
        const row = h_flex().id(`menu-item-${i}`).h(MENU_ROW).px(8).when(Boolean(item.parent), el => el.pl(28)).gap(9).rounded(RADIUS.control).items_center().flex_none()
          .text_color(t.foreground).when(i === this.at, el => el.bg(t.selected)).hover(s => s.bg(t.hover)).cursor_pointer()
          .when(Boolean(item.disabled), el => el.opacity(0.45).tooltip(item.disabled))
          .when(!item.disabled && Boolean(item.tip), el => el.tooltip(item.tip))
          .on_click((_e, cx) => {
            if (!item.disabled) item.action();
            cx.notify();
          })
          .child(item.picture
            ? (item.picture.tint ? svg(item.picture.path).size(14).flex_none().text_color(t.muted) : image(item.picture.path).size(14).flex_none())
            : icon(item.icon, 14).text_color(t.muted))
          .child(div().flex_1().truncate().child(item.label))
          .when(Boolean(item.hint), el => el.child(div().flex_none().text_size(TEXT.caption).text_color(t.dim).child(item.hint)))
          .when(item.checked, el => el.child(icon("check", 14)))
          .when(color, el => el.child(icon(`chevron-${this.colors ? "down" : "right"}`, 11).text_color(t.dim)))
          .when(notify, el => el.child(icon(`chevron-${this.notifyOpen ? "down" : "right"}`, 11).text_color(t.dim)))
          .when(Boolean(item.submenu), el => el.child(icon(`chevron-${item.open ? "down" : "right"}`, 11).text_color(t.dim)));
        if (item.separated || item.heading) {
          return [v_flex().flex_none()
            .when(Boolean(item.separated), el => el.child(div().mx(7).my(4).h(1).bg(t.border)))
            .when(Boolean(item.heading), el => el.child(div().px(8).pt(2).pb(2).child(SectionLabel.new(`menu-heading-${i}`, { text: item.heading }))))
            .child(row)];
        }
        if (notify && this.notifyOpen) {
          const mode = this.options.notify ?? spaces().find(s => s.id === this.options.space)?.notify ?? "default";
          return [row, h_flex().h(33).px(6).gap(3).items_center().children(NOTIFY_MODES.map(([value, label, tip]) =>
            h_flex().id(`notify-${value}`).tooltip(tip).h(28).px(10).items_center().rounded(RADIUS.controlSm).text_color(mode === value ? t.foreground : t.muted)
              .cursor_pointer().hover(s => s.bg(t.hover)).when(mode === value, el => el.bg(t.selected))
              .on_click(() => { run("session.notify", { id: this.options.space, mode: value }); closeOverlay(props().overlay); })
              .child(label)))];
        }
        if (!color || !this.colors) return [row];
        const swatch = ([token, name], j) =>
          h_flex().id(`swatch-${token ?? "none"}`).size(28).items_center().justify_center().rounded(RADIUS.controlSm)
            .tooltip(name).cursor_pointer().hover(s => s.bg(t.hover))
            .when(j === this.colorAt, el => el.bg(t.selected))
            .on_click(() => this.chooseColor(token))
            .child(token === null
              // No color: an empty swatch with a slash, checked by its selected ring when nothing is set.
              ? h_flex().size(16).items_center().justify_center().rounded(RADIUS.sm).border_1()
                .border_color(token === selected ? t.foreground : t.border).text_color(token === selected ? t.foreground : t.dim)
                .child(icon("ban", 12))
              : h_flex().size(16).items_center().justify_center().rounded(RADIUS.sm).bg(markFill(t, token))
                .when(token === selected, el => el.child(icon("check", 11).text_color(t.chrome))));
        const all = swatches().map(swatch);
        const line = (cells) => h_flex().h(33).px(6).gap(3).items_center().children(cells);
        return [row, line(all.slice(0, SWATCH_LINE)), line(all.slice(SWATCH_LINE))];
      }));
  }
}

/** The window's machine scope as a list: empty for every machine, else the one machine (`local`: this computer). */
export function scopeOf() {
  const machine = shared("machine.scope")?.machine;
  return machine ? [machine] : [];
}

