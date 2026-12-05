import { div, svg } from "gpui-kit";
import { h_flex, v_flex, ScrollHandle } from "gpui-base";
import { agents, closeOverlay, exec, keys, machines, modEnabled, openOverlay, panes, props, run, spaces, window } from "ktrlr";
import { coreMachines, PALETTE, markFill, place } from "./spaces.js";
import { moveSection, moveTarget, sidebarSections, toggleSection } from "./sections.js";

export function formatShortcut(keys, mac) {
  const labels = mac
    ? { control: "⌃", alt: "⌥", shift: "⇧", platform: "⌘", function: "Fn" }
    : { control: "Ctrl", alt: "Alt", shift: "⇧", platform: "Super", function: "Fn" };
  const modifier = new Map([
    ["ctrl", "control"], ["alt", "alt"], ["shift", "shift"], ["fn", "function"],
    ["cmd", "platform"], ["super", "platform"], ["win", "platform"],
    ["secondary", mac ? "platform" : "control"],
  ]);
  const keyLabels = new Map([...Object.entries(labels), ["escape", "Esc"], ["pageup", "Page Up"], ["pagedown", "Page Down"]]);
  const lowerAscii = text => text.replace(/[A-Z]/g, letter => letter.toLowerCase());

  return (keys ?? "").split(/\p{White_Space}+/u).filter(Boolean).map(stroke => {
    const parts = stroke.split("-");
    const held = new Set();
    let key;
    for (let i = 0; i < parts.length; i++) {
      const part = parts[i];
      const lower = lowerAscii(part);
      const mod = modifier.get(lower);
      if (mod) {
        held.add(mod);
      } else if (i === parts.length - 1) {
        if (/^[A-Z]$/.test(part)) held.add("shift");
        key = lower;
      } else if (parts[i + 1] === "" && stroke.endsWith("-")) {
        key = "-";
        break;
      } else if (parts[i + 1].length > 1 && parts[i + 1].startsWith(">")) {
        key = part;
        i++;
      } else {
        return stroke;
      }
    }
    // A modifier-only stroke presses the first held key in GPUI's priority order.
    if (key === undefined) {
      key = ["shift", "control", "alt", "platform", "function"].find(mod => held.has(mod));
      if (key === undefined) return stroke;
      held.delete(key);
    }
    const first = [...key][0] ?? "";
    const label = keyLabels.get(key) ?? first.toUpperCase() + key.slice(first.length);
    return [...Object.keys(labels).filter(mod => held.has(mod)).map(mod => labels[mod]), label].join(mac ? "" : " ");
  }).join(", ");
}

// The color row: "No color" first, then the palette.
const swatches = () => [[null, "No color"], ...PALETTE];

export function icon(name, size) {
  return svg(`mods/workspace-chrome/${name}.svg`).size(size).flex_none();
}

// What ends a space: a daemon session stops, recycles or is deleted; a plain space closes.
export function lifecycleItems(state, command, chat) {
  if (!state) return [{ ...command("Close", "x", "space.close"), separated: true }];
  return [
    state === "stopped" ? { ...command("Start", "play", "session.start"), separated: true } : { ...command(chat ? "End" : "Stop", "square", "session.stop"), separated: true },
    command("Recycle", "archive", "session.recycle"),
    { ...command("Delete", "x", "session.delete"), separated: true },
  ];
}

export class SidebarMenu {
  constructor(options, cx) {
    this.options = options;
    this.at = 0;
    this.colors = false;
    this.focus = cx.focus_handle();
    this.focus.focus();
    if (options.menu === "sections" || options.menu === "agent" || options.menu === "items") return;
    if (options.menu !== "space") {
      this.scroll = ScrollHandle.new();
      cx.spawn(async cx => {
        try { this.coreMachines = await coreMachines(); cx.notify(); } catch {}
      });
      return;
    }
    const space = spaces().find(s => s.id === options.space);
    const cwd = space && place(space, panes());
    if (!cwd) return;
    cx.spawn(async cx => {
      try {
        const on = space.machine;
        const [top, common] = await Promise.all([
          exec("git", ["rev-parse", "--path-format=absolute", "--show-toplevel"], { cwd, on }),
          exec("git", ["rev-parse", "--path-format=absolute", "--git-common-dir"], { cwd, on }),
        ]);
        if (top.code === 0 && common.code === 0) {
          this.git = common.stdout.replace(/\n$/, "") === `${top.stdout.replace(/\n$/, "")}/.git` ? "main" : "linked";
          cx.notify();
        }
      } catch {}
    });
  }

  machines() {
    const close = () => closeOverlay(props().overlay);
    const active = spaces().find(s => s.active)?.machine ?? null;
    const next = machinesFromSpaces();
    const names = new Set([...machines(), ...(this.coreMachines ?? [])].map(m => m.name).filter(Boolean));
    for (const remote of [...names].sort()) {
      if (!next.has(remote)) next.set(remote, null);
    }
    return [
      ...[...next].map(([name, space]) => ({
        label: name ?? "This computer", icon: name ? "server" : "monitor", checked: name === active,
        action: () => {
          close();
          if (space) run("space.select", { id: space.id });
          else run("space.new", { machine: name ?? "" });
        },
      })),
      { label: "Add machine", icon: "plus", action: () => { close(); run("mod.open", { name: "machine-add" }); } },
      { label: "Manage machines", icon: "settings", action: () => { close(); run("app.settings", { section: "machines" }); } },
    ];
  }

  // The daemon's word for a session ("active" or "stopped"); null for a plain space.
  // A stopped session has no space, so the tree row passes its state in the options.
  sessionState() {
    return this.options.state ?? spaces().find(s => s.id === this.options.space)?.sessionState ?? null;
  }

  // A session that has no checkout yet shows its run's actions instead of the session menu.
  runItems() {
    const { space: id, run: runId } = this.options;
    const act = (label, icon, name, args, separated = false) => ({ label, icon, separated, action: () => { closeOverlay(props().overlay); run(name, args); } });
    const open = act("Open log", "file-text", "run.open", { id: runId });
    if (!runId) return [act("Delete", "x", "session.delete", { id })];
    return this.sessionState() === "failed"
      ? [act("Retry", "rotate-ccw", "run.retry", { id: runId }), open, act("Delete", "x", "session.delete", { id }, true)]
      : [open, act("Cancel", "square", "run.cancel", { id: runId }, true)];
  }

  // A session on a machine whose link is down: what needs the machine stays listed, faded, with the reason. Its runs are the hub's own copy.
  fadeOffline(items) {
    const why = this.options.offline;
    return why ? items.map(item => item.label === "Runs" ? item : { ...item, disabled: why }) : items;
  }

  spaceItems() {
    const { space: id } = this.options;
    if (["creating", "failed"].includes(this.sessionState())) return this.runItems();
    const command = (label, icon, name) => ({ label, icon, hint: formatShortcut(keys().find(b => b.section === "global"
      && (b.action === name || b.action === `${name}:${id}`))?.keys, window()?.platform === "macos"), action: () => {
      closeOverlay(props().overlay);
      run(name, { id });
    } });
    const worktree = (label, action) => ({ label, icon: "git-branch", action: () => {
      closeOverlay(props().overlay);
      openOverlay({ mod: "worktree", kind: "dialog",
        ...(action === "open" ? { width: 560, height: 480 } : { width: 440, height: 260 }),
        props: { space: id, action } });
    } });
    // What a session with no open tabs needs first: a way to start something in it.
    const start = (label, icon, name, args = {}) => ({ label, icon, action: () => {
      closeOverlay(props().overlay);
      run(name, { id, ...args });
    } });
    const session = this.sessionState() !== null;
    return [
      ...(session ? [
        start("Start agent", "play", "session.open", { terminal: "agent" }),
        start("New terminal", "terminal", "session.open", { terminal: "shell" }),
        start("Tasks", "circle-check", "session.tasks"),
        { label: "Runs", icon: "file-text", action: () => { closeOverlay(props().overlay); run("runs.open", { session: id }); } },
      ] : []),
      { ...command("Rename", "square-pen", "space.rename"), separated: session },
      ...(this.git && modEnabled("worktree") ? [worktree("New worktree", "new"), worktree("Open worktree", "open")] : []),
      ...(this.git === "linked" && modEnabled("worktree") ? [worktree("Remove worktree", "remove")] : []),
      { label: "Color", icon: "circle-check", action: () => { this.colors = !this.colors; this.colorAt = -1; } },
      { label: "Notify me", icon: "bell", checked: spaces().find(s => s.id === id)?.notify === true, action: () => {
        closeOverlay(props().overlay);
        run("session.notify", { id, on: !spaces().find(s => s.id === id)?.notify });
      } },
      ...(this.sessionState() ? [command("Tags...", "tag", "session.tags")] : []),
      // The row menu says whether it is a chat and whether Code lists it, since the spaces list does not know.
      ...(this.options.chat ? [this.options.in_code
        ? { label: "Hide from Code", icon: "pin-off", action: () => { closeOverlay(props().overlay); run("session.in_code", { id, on: false }); } }
        : { label: "Show in Code", icon: "pin", action: () => { closeOverlay(props().overlay); run("session.in_code", { id, on: true }); } }] : []),
      ...lifecycleItems(this.sessionState(), command, this.options.chat === true),
    ];
  }

  // Commands the app lists itself (a workspace row's menu): label, icon, command and args come in the options.
  commandItems() {
    return (this.options.items ?? []).map(item => ({ label: item.label, icon: item.icon, separated: item.separated === true, action: () => {
      closeOverlay(props().overlay);
      run(item.command, item.args ?? {});
    } }));
  }

  agentItems() {
    const { terminal } = this.options;
    const on = () => agents().find(a => a.address === terminal)?.notify === true;
    return [{ label: "Notify me", icon: "bell", checked: on(), action: () => {
      closeOverlay(props().overlay);
      run("agent.notify", { terminal, on: !on() });
    } }];
  }

  // Stays open, so several sections can be turned on or off in one go.
  sectionItems() {
    const sections = sidebarSections();
    const items = sections.map(s => ({ label: s.title, icon: s.icon, checked: s.shown, action: () => toggleSection(s.id) }));
    const id = this.options.section;
    const moves = [[-1, "Move up", "arrow-up"], [1, "Move down", "arrow-down"]]
      .map(([by, label, glyph]) => [moveTarget(sections, id, by), label, glyph])
      .filter(([to]) => id && to !== null)
      .map(([to, label, glyph], i) => ({ label, icon: glyph, separated: i === 0, action: () => { moveSection(id, to); closeOverlay(props().overlay); } }));
    return [...items, ...moves];
  }

  chooseColor(token) {
    run("session.color", { id: this.options.space, color: token });
    closeOverlay(props().overlay);
  }

  render(t) {
    const menu = this.options.menu === "space" ? this.fadeOffline(this.spaceItems())
      : this.options.menu === "agent" ? this.agentItems()
      : this.options.menu === "items" ? this.commandItems()
      : this.options.menu === "sections" ? this.sectionItems() : this.machines();
    const selected = spaces().find(s => s.id === this.options.space)?.color ?? null;
    return v_flex().id("sheet-side-menu").track_focus(this.focus).w_full().min_h(0).p(5).bg(t.popover).text_size(12.8)
      .when(Boolean(this.scroll) && menu.length > 9, el => el.h(300).overflow_y_scrollbar().mode("hover").track_scroll(this.scroll))
      .on_key_down((e, cx) => {
        if (e.key === "escape") {
          if (this.colors) { this.colors = false; this.colorAt = -1; }
          else closeOverlay(props().overlay);
        } else if (e.key === "up" || e.key === "down") {
          this.colorAt = -1;
          this.at = (this.at + (e.key === "down" ? 1 : menu.length - 1)) % menu.length;
          this.scroll?.scroll_to_item(this.at);
        } else if (this.colors && (e.key === "left" || e.key === "right")) {
          const count = swatches().length;
          this.colorAt = this.colorAt < 0 ? (e.key === "right" ? 0 : count - 1)
            : (this.colorAt + (e.key === "right" ? 1 : count - 1)) % count;
        } else if (e.key === "enter") {
          if (this.colors && this.colorAt >= 0) this.chooseColor(swatches()[this.colorAt][0]);
          else if (!menu[this.at]?.disabled) menu[this.at]?.action();
        } else return;
        cx.stop_propagation();
        cx.notify();
      })
      .children(menu.flatMap((item, i) => {
        const color = item.label === "Color";
        const row = h_flex().id(`menu-item-${i}`).h(31).px(8).gap(9).rounded(7).items_center().flex_none()
          .text_color(t.foreground).when(i === this.at, el => el.bg(t.selected)).hover(s => s.bg(t.hover)).cursor_pointer()
          .when(Boolean(item.disabled), el => el.opacity(0.45).tooltip(item.disabled))
          .on_click((_e, cx) => {
            this.at = i;
            if (!item.disabled) item.action();
            cx.notify();
          })
          .child(icon(item.icon, 14).text_color(t.muted))
          .child(div().flex_1().truncate().child(item.label))
          .when(Boolean(item.hint), el => el.child(div().flex_none().text_size(11).text_color(t.dim).child(item.hint)))
          .when(item.checked, el => el.child(icon("check", 14)))
          .when(color, el => el.child(icon(`chevron-${this.colors ? "down" : "right"}`, 11).text_color(t.dim)));
        if (item.separated) return [v_flex().flex_none().child(div().mx(7).my(4).h(1).bg(t.border)).child(row)];
        if (!color || !this.colors) return [row];
        return [row, h_flex().h(33).px(6).gap(3).items_center().children(swatches().map(([token, name], j) =>
          h_flex().id(`swatch-${token ?? "none"}`).size(28).items_center().justify_center().rounded(5)
            .tooltip(name).cursor_pointer().hover(s => s.bg(t.hover))
            .when(j === this.colorAt, el => el.bg(t.selected))
            .on_click(() => this.chooseColor(token))
            .child(token === null
              // No color: an empty swatch with a slash, checked by its selected ring when nothing is set.
              ? h_flex().size(16).items_center().justify_center().rounded(4).border_1()
                .border_color(token === selected ? t.foreground : t.border).text_color(token === selected ? t.foreground : t.dim)
                .child(icon("ban", 12))
              : h_flex().size(16).items_center().justify_center().rounded(4).bg(markFill(t, token))
                .when(token === selected, el => el.child(icon("check", 11).text_color(t.chrome))))))];
      }));
  }
}

function machinesFromSpaces() {
  const result = new Map([[null, null]]);
  for (const space of spaces()) {
    const name = space.machine ?? null;
    if (!result.get(name) || space.active) result.set(name, space);
  }
  return result;
}
