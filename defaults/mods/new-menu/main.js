import { View, div, svg, image } from "gpui-kit";
import { h_flex, v_flex } from "gpui-base";
import { theme, spaces, panes, knownAgents, viewKinds, run, closeOverlay, openOverlay, daemonCall, props, window, keys, shared, setShared, shell } from "ktrlr";
import { formatShortcut } from "ktrlr-ui";

// The app's text scale (src/ui/tokens.rs): name a step, not a size.
const TEXT = shell().text;
const RADIUS = shell().radius;
const MENU_ROW = shell().row.menu;
const FADE = shell().fade;

// The last agents each machine reported, shown at once while knownAgents() checks again.
const KNOWN = "new-menu.agents";
// The agent programs each machine lists past conversations for (conversation.history's `listable`).
const LISTABLE = "new-menu.listable";

function shortcut(name) {
  const k = keys().find(b => b.section === "global" && b.action === name);
  return formatShortcut(k?.keys, window()?.platform === "macos");
}

// What goes in a new pane: the new-tab menu opens it as a tab, a pane header's split
// icon in a session (props.split = { pane, direction }) puts it beside that
// pane. One list for both: a new one of the space's own kind (a workflow's
// space: a workflow; tabs only), Terminal and the agents installed, then the
// views that open in that space (viewKinds(space): Tasks only in a session).
// Launchers stay on keys and the palette. The plain terminals space is
// terminals only. ↑/↓ move the one highlighted row, Enter picks it.
// In a session or chat each agent row carries a clock: it (or → on the row)
// opens the history-picker of that agent's past conversations there. An agent
// whose history the session's machine can't list keeps its clock, faded, with why.
export default class NewMenu extends View {
  init(_props, cx) {
    const machine = spaces().find(s => s.active)?.machine;
    const where = machine ?? "";
    this.at = 0;
    this.whyNot = {};
    this.agents = shared(KNOWN)?.[where] ?? [];
    const history = this.historySpace();
    const listableOn = history?.machine ?? "";
    this.listable = shared(LISTABLE)?.[listableOn] ?? null;
    this.handle = cx.focus_handle();
    this.handle.focus();
    cx.spawn(async cx => {
      try {
        this.agents = await knownAgents({ on: machine });
        setShared(KNOWN, { ...shared(KNOWN), [where]: this.agents });
      }
      catch { this.failed = true; }
      if (history) {
        try {
          const reply = await daemonCall("conversation.history", { session: history.id, limit: 0 });
          if (reply.ok) {
            this.listable = reply.result.listable;
            setShared(LISTABLE, { ...shared(LISTABLE), [listableOn]: this.listable });
          } else this.historyFailed = reply.error.message;
        }
        catch (e) { this.historyFailed = String(e?.message ?? e); }
        cx.notify();
        await this.askOtherAgents(history, listableOn);
      }
      cx.notify();
    });
  }
  // A split's pane's space, else the session whose + opened it (props.space,
  // which has no space yet while it has no terminals), else the shown one.
  space() {
    const split = props().split;
    const all = spaces();
    const tab = split && panes().find(p => p.pane === split.pane)?.tab;
    return (tab && all.find(s => (s.tabs ?? []).some(c => c.id === tab)))
      || (props().space && (all.find(s => s.id === props().space) ?? { id: props().space, session: true, plain: false }))
      || all.find(s => s.active);
  }
  // The session or chat whose agents' past conversations the clocks list.
  historySpace() {
    const space = this.space();
    return space?.session && !space.plain ? space : null;
  }
  // The first answer covers the session's own agent. An agent that lists through its protocol (ACP) only says so when
  // asked, which starts it once on the machine, so each installed agent the answer left out is asked by itself.
  async askOtherAgents(history, listableOn) {
    if (!this.listable) return;
    const others = this.agents.filter(a => a.installed && !this.listable.includes(a.key));
    await Promise.all(others.map(async a => {
      try {
        const reply = await daemonCall("conversation.history", { session: history.id, agent: a.key, limit: 0 });
        if (!reply.ok) this.whyNot[a.key] = `Couldn't check ${a.name}'s past conversations: ${reply.error.message}`;
        else if (reply.result.listable.includes(a.key)) this.listable = [...this.listable, a.key];
        else if (reply.result.unsupported) this.whyNot[a.key] = reply.result.unsupported;
      }
      catch (e) { this.whyNot[a.key] = `Couldn't check ${a.name}'s past conversations: ${String(e?.message ?? e)}`; }
    }));
    setShared(LISTABLE, { ...shared(LISTABLE), [listableOn]: this.listable });
  }
  // Why an agent's clock is faded, or null when it opens the history.
  historyWhy(agent) {
    if (this.historyFailed) return `Couldn't check past conversations: ${this.historyFailed}`;
    if (!this.listable) return "Checking past conversations…";
    return this.listable.includes(agent.key) ? null : (this.whyNot[agent.key] ?? `${agent.name} keeps no history Ktrlr can list`);
  }
  openHistory(agent) {
    const space = this.historySpace();
    if (!space || this.historyWhy(agent)) return;
    closeOverlay(props().overlay);
    openOverlay({ mod: "history-picker", kind: "popup", width: 520, props: {
      session: space.id, agent: agent.key, name: agent.name, machine: space.machine ?? null,
      repo: space.repo ?? null, folder: space.folder ?? null, icon: agent.icon, tint: agent.tint,
    } });
  }
  clock(agent) {
    const t = theme();
    const why = this.historyWhy(agent);
    return div().id(`history-${agent.key}`).size(22).flex_none().flex().items_center().justify_center().rounded(RADIUS.controlSm)
      .tooltip(why ?? `Past ${agent.name} conversations (→)`)
      .when(!why, el => el.cursor_pointer().hover(s => s.bg(t.hover)))
      .when(Boolean(why), el => el.opacity(FADE.disabled))
      .on_click((_e, cx) => { cx.stop_propagation(); this.openHistory(agent); })
      .child(svg("icons/ui/clock.svg").size(13).text_color(t.dim));
  }
  row(i, id, icon, name, action, hint = "", trailing = null) {
    const t = theme();
    return h_flex().id(id).h(MENU_ROW).px(9).gap(10).rounded(RADIUS.control).items_center().flex_none()
      .text_color(t.foreground)
      .when(i === this.at, el => el.bg(t.selected))
      .when(i !== this.at, el => el.hover(s => s.bg(t.hover)))
      .on_click(() => { closeOverlay(props().overlay); action(); })
      .child(icon).child(div().flex_1().child(name))
      .when(Boolean(trailing), el => el.child(trailing))
      // Digits differ in width; a fixed hint column keeps the history clocks in one line.
      .child(div().text_size(TEXT.caption).text_color(t.dim).when(Boolean(trailing), el => el.flex_none().min_w(12).text_right()).child(hint));
  }
  render(cx) {
    const t = theme();
    const split = props().split;
    const space = this.space();
    const history = Boolean(this.historySpace());
    const plain = Boolean(space?.plain);
    // Into a split beside the pane, or a tab of its own.
    const open = what => split ? run("pane.split", { ...split, ...what }) : run("tab.new", { space: space?.id, ...what });
    // A session row's +: its terminal starts through the daemon, which also works while the session has no space yet.
    const session = !split && props().session ? props().space : null;
    const terminal = session ? () => run("session.open", { id: session, terminal: "shell" }) : () => open({});
    const starters = (plain ? [] : this.agents.filter(a => a.installed)).map((a, i) => ({
      id: a.key, icon: a.tint ? svg(a.icon).size(14).text_color(t.foreground) : image(a.icon).size(14), name: a.name,
      pick: () => open({ argv: a.run }), hint: i < 9 ? String(i + 1) : "", agent: a,
    }));
    const views = space ? viewKinds(space.id) : [];
    // A space made for one kind (a workflow's) leads with a new one of it, as its tab bar's + does.
    const own = !split && space?.new ? [{ id: `new-${space.new.kind}`, icon: svg(space.new.svg).size(14).text_color(t.foreground),
      name: space.new.title, pick: () => run(space.new.command, {}) }] : [];
    const head = [
      ...own,
      { id: "terminal", icon: svg("icons/shell.svg").size(14), name: "Terminal", pick: terminal, hint: split ? "" : shortcut("tab.new") },
    ];
    const choices = [
      ...head,
      ...starters,
      ...views.map(v => ({ id: `view-${v.kind}`, icon: svg(v.svg).size(14).text_color(t.foreground), name: v.title,
        pick: () => session && v.kind === "tasks" ? run("session.tasks", { id: session }) : open({ view: v.kind }) })),
    ];
    this.at = Math.min(this.at, choices.length - 1);
    const rows = (from, list) => list.map((_, i) => { const c = choices[from + i]; return this.row(from + i, c.id, c.icon, c.name, c.pick, c.hint, history && c.agent ? this.clock(c.agent) : null); });
    const lead = head.length;
    const section = title => div().px(9).pt(8).pb(4).text_size(TEXT.caption).text_color(t.dim).child(title);
    return v_flex().min_h(0).w_full().max_h(491).bg(t.popover).p(5).text_size(TEXT.field)
      .id("new-menu").track_focus(this.handle)
      .on_key_down((e) => {
        if (e.modifiers.control || e.modifiers.platform || e.modifiers.alt) return;
        if (e.key === "right" && history && choices[this.at]?.agent) return this.openHistory(choices[this.at].agent);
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
