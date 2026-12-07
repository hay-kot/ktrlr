import { View, div, svg, image } from "gpui-kit";
import { h_flex, v_flex } from "gpui-base";
import { theme, spaces, panes, knownAgents, viewKinds, run, closeOverlay, props, window, keys, shared, setShared, shell } from "ktrlr";

// The app's text scale (src/ui/tokens.rs): name a step, not a size.
const TEXT = shell().text;
const RADIUS = shell().radius;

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
// icon in a session (props.split = { pane, direction }) puts it beside that
// pane. One list for both: a new one of the space's own kind (a workflow's
// space: a workflow; tabs only), Terminal, the session's own agent (a session
// row's +) and the agents installed, then the
// views that open in that space (viewKinds(space): Tasks only in a session).
// Launchers stay on keys and the palette. The plain terminals space is
// terminals only. ↑/↓ move the one highlighted row, Enter picks it.
export default class NewMenu extends View {
  init(_props, cx) {
    const machine = spaces().find(s => s.active)?.machine;
    const where = machine ?? "";
    this.at = 0;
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
  row(i, id, icon, name, action, hint = "") {
    const t = theme();
    return h_flex().id(id).h(31).px(9).gap(10).rounded(RADIUS.control).items_center().flex_none()
      .text_color(t.foreground)
      .when(i === this.at, el => el.bg(t.selected))
      .when(i !== this.at, el => el.hover(s => s.bg(t.hover)))
      .on_click(() => { closeOverlay(props().overlay); action(); })
      .child(icon).child(div().flex_1().child(name)).child(div().text_size(TEXT.caption).text_color(t.dim).child(hint));
  }
  render(cx) {
    const t = theme();
    const split = props().split;
    const all = spaces();
    const tab = split && panes().find(p => p.pane === split.pane)?.tab;
    // A split's pane's space, else the session whose + opened it (props.space,
    // which has no space yet while it has no terminals), else the shown one.
    const space = (tab && all.find(s => (s.tabs ?? []).some(c => c.id === tab)))
      || (props().space && (all.find(s => s.id === props().space) ?? { id: props().space, session: true, plain: false }))
      || all.find(s => s.active);
    const plain = Boolean(space?.plain);
    // Into a split beside the pane, or a tab of its own.
    const open = what => split ? run("pane.split", { ...split, ...what }) : run("tab.new", { space: space?.id, ...what });
    // A session row's +: the session's own agent (its rules' profile) first, and its terminals start through the daemon,
    // which also works while the session has no space yet.
    const session = !split && props().session ? props().space : null;
    const terminal = session ? () => run("session.open", { id: session, terminal: "shell" }) : () => open({});
    const starters = [
      ...(session ? [{ id: "session-agent", icon: svg("mods/workspace-chrome/play.svg").size(14).text_color(t.foreground), name: "Session agent",
        pick: () => run("session.open", { id: session, terminal: "agent" }) }] : []),
      ...(plain ? [] : this.agents.filter(a => a.installed).map(a => ({ id: a.key, icon: a.tint ? svg(a.icon).size(14).text_color(t.foreground) : image(a.icon).size(14), name: a.name,
        pick: () => open({ argv: a.run }) }))),
    ].map((c, i) => ({ ...c, hint: i < 9 ? String(i + 1) : "" }));
    const views = space ? viewKinds(space.id) : [];
    // A space made for one kind (a workflow's) leads with a new one of it, as its tab bar's + does.
    const own = !split && space?.new ? [{ id: `new-${space.new.kind}`, icon: svg(`mods/page-bar/${space.new.icon}.svg`).size(14).text_color(t.foreground),
      name: space.new.title, pick: () => run(space.new.command, {}) }] : [];
    const head = [
      ...own,
      { id: "terminal", icon: svg("icons/shell.svg").size(14), name: "Terminal", pick: terminal, hint: split ? "" : shortcut("tab.new") },
    ];
    const choices = [
      ...head,
      ...starters,
      ...views.map(v => ({ id: `view-${v.kind}`, icon: svg(`mods/page-bar/${v.icon}.svg`).size(14).text_color(t.foreground), name: v.title,
        pick: () => session && v.kind === "tasks" ? run("session.tasks", { id: session }) : open({ view: v.kind }) })),
    ];
    this.at = Math.min(this.at, choices.length - 1);
    const rows = (from, list) => list.map((_, i) => { const c = choices[from + i]; return this.row(from + i, c.id, c.icon, c.name, c.pick, c.hint); });
    const agentsHeight = plain ? 0 : 30 + Math.max(1, starters.length + (this.failed ? 1 : 0)) * 31;
    const lead = head.length;
    const section = title => div().px(9).pt(8).pb(4).text_size(TEXT.caption).text_color(t.dim).child(title);
    return v_flex().min_h(0).w_full().h(Math.min(491, 10 + lead * 31 + agentsHeight + (views.length ? 30 + views.length * 31 : 0))).bg(t.popover).p(5).text_size(TEXT.field)
      .id("new-menu").track_focus(this.handle)
      .on_key_down((e) => {
        if (e.modifiers.control || e.modifiers.platform || e.modifiers.alt) return;
        if (e.key === "down" || e.key === "up") {
          this.at = (this.at + (e.key === "down" ? 1 : choices.length - 1)) % choices.length;
          return cx.notify();
        }
        // The first row is highlighted: Enter does what a click on the + or the split icon does.
        const choice = e.key === "enter" ? choices[this.at] : /^[1-9]$/.test(e.key) ? choices[lead - 1 + Number(e.key)] : null;
        if (!choice || (e.key !== "enter" && !starters[Number(e.key) - 1])) return;
        closeOverlay(props().overlay);
        choice.pick();
      })
      .children(rows(0, head))
      .child(v_flex().flex_1().min_h(0).overflow_y_scrollbar()
        .when(!plain, el => el
          .child(section("Start an agent"))
          .children(rows(lead, starters))
          .when(this.failed || this.agents.length === 0, el => el.child(div().px(9).py(6).text_color(t.dim).child(this.failed ? "Could not check installed agents" : "Checking installed agents…"))))
        .when(views.length > 0, el => el
          .child(section("Views"))
          .children(rows(lead + starters.length, views))));
  }
}
