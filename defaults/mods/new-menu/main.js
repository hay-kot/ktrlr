import { View, div, svg, image } from "gpui-kit";
import { h_flex, v_flex } from "gpui-base";
import { theme, spaces, panes, knownAgents, viewKinds, commands, run, closeOverlay, props, window, keys, shared, setShared } from "ktrlr";

// The last agents each machine reported, shown at once while knownAgents() checks again.
const KNOWN = "new-menu.agents";

function formatShortcut(keys, mac) {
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

function shortcut(name) {
  const k = keys().find(b => b.section === "global" && b.action === name);
  return formatShortcut(k?.keys, window()?.platform === "macos");
}

// What goes in a new pane: the + menu opens it as a tab, a pane header's split
// icon (props.split = { pane, direction }) puts it beside that pane. One list
// for both: Terminal first, the agents installed, the views the features add
// (viewKinds(), where their `where` says), then the launchers in settings.json.
// The plain terminals space is terminals only: Terminal and launchers.
export default class NewMenu extends View {
  init(_props, cx) {
    const machine = spaces().find(s => s.active)?.machine;
    const where = machine ?? "";
    this.agents = shared(KNOWN)?.[where] ?? [];
    this.handle = cx.focus_handle();
    this.handle.focus();
    cx.spawn(async cx => {
      try {
        this.agents = await knownAgents({ on: machine });
        setShared(KNOWN, { ...shared(KNOWN), [where]: this.agents });
      }
      catch { this.failed = true; }
      cx.notify();
    });
  }
  row(id, icon, name, action, hint = "", enabled = true) {
    const t = theme();
    return h_flex().id(id).h(31).px(9).gap(10).rounded(7).items_center().flex_none()
      .text_color(enabled ? t.foreground : t.dim).when(enabled, el => el.hover(s => s.bg(t.selected)))
      .on_click(() => { if (enabled) { closeOverlay(props().overlay); action(); } })
      .child(icon).child(div().flex_1().child(name)).child(div().text_size(11).text_color(t.dim).child(hint));
  }
  render() {
    const t = theme();
    const split = props().split;
    const all = spaces();
    const tab = split && panes().find(p => p.pane === split.pane)?.tab;
    // A split's pane's space, else the session whose + opened it (props.space), else the shown one.
    const space = (tab && all.find(s => (s.tabs ?? []).some(c => c.id === tab)))
      || (props().space && all.find(s => s.id === props().space)) || all.find(s => s.active);
    const plain = Boolean(space?.plain);
    // Into a split beside the pane, or a tab of its own.
    const open = what => split ? run("pane.split", { ...split, ...what }) : run("tab.new", { space: space?.id, ...what });
    const startAgent = agent => open({ argv: agent.run });
    const installed = plain ? [] : this.agents.filter(a => a.installed);
    const views = viewKinds().filter(v => !v.where?.length || v.where.includes(plain ? "terminals" : "sessions"));
    const launchers = (commands() ?? []).filter(c => c.name.startsWith("launcher.")).map(c => ({ id: c.name.slice("launcher.".length), title: c.title || c.name }));
    const group = list => list.length ? 30 + list.length * 31 : 0;
    const agentsHeight = plain ? 0 : 30 + Math.max(1, installed.length + (this.failed ? 1 : 0)) * 31;
    const section = title => div().px(9).pt(8).pb(4).text_size(11).text_color(t.dim).child(title);
    return v_flex().min_h(0).w_full().h(Math.min(491, 10 + 31 + agentsHeight + group(views) + group(launchers))).bg(t.popover).p(5).text_size(12.8)
      .id("new-menu").track_focus(this.handle)
      .on_key_down((e) => {
        if (e.modifiers.control || e.modifiers.platform || e.modifiers.alt) return;
        // Terminal is the default: Enter keeps what the split icon always did.
        if (e.key === "enter") {
          closeOverlay(props().overlay);
          return open({});
        }
        const agent = /^[1-9]$/.test(e.key) ? installed[Number(e.key) - 1] : null;
        if (!agent) return;
        closeOverlay(props().overlay);
        startAgent(agent);
      })
      .child(this.row("terminal", svg("icons/shell.svg").size(14), "Terminal", () => open({}), split ? "↵" : shortcut("tab.new"))
        .when(Boolean(split), el => el.bg(t.selected)))
      .child(v_flex().flex_1().min_h(0).overflow_y_scrollbar()
        .when(!plain, el => el
          .child(section("Start an agent"))
          .children(installed.map((a, i) => this.row(a.key, a.tint ? svg(a.icon).size(14).text_color(t.foreground) : image(a.icon).size(14), a.name,
            () => startAgent(a), i < 9 ? String(i + 1) : "")))
          .when(this.failed || this.agents.length === 0, el => el.child(div().px(9).py(6).text_color(t.dim).child(this.failed ? "Could not check installed agents" : "Checking installed agents…"))))
        .when(views.length > 0, el => el
          .child(section("Views"))
          .children(views.map(v => this.row(`view-${v.kind}`, svg(`mods/page-bar/${v.icon}.svg`).size(14).text_color(t.foreground), v.title,
            () => open({ view: v.kind })))))
        .when(launchers.length > 0, el => el
          .child(section("Launchers"))
          .children(launchers.map(l => this.row(`launcher-${l.id}`, svg("icons/shell.svg").size(14), l.title, () => open({ launcher: l.id }))))));
  }
}
