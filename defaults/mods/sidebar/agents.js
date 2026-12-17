import { div, image, svg } from "gpui-kit";
import { h_flex } from "gpui-base";
import { agents as allAgents, terminals, panes, focused, spaces, openOverlay, run, shared, setAgentOrder, setSectionEmpty, window, layoutOptions, shell, tint } from "ktrlr";
import { scopeOf } from "./menus.js";
import { GROUP_HEIGHT, ROW_GAP, ROW_INSET, ROW_RIGHT, quietSelection } from "./rows.js";
import { CHEVRON, ROW_BUTTON, ROW_ICON } from "./icons.js";

// The app's text scale (src/ui/tokens.rs): name a step, not a size.
const TEXT = shell().text;
const RADIUS = shell().radius;

/** The agents on the machines the shown Code tab is scoped to: every agent with no scope.
 *  Each call copies the whole list into the script, so a render reads it once and passes it on. */
export function agents() {
  const scope = scopeOf();
  const list = allAgents();
  if (scope.length === 0) return list;
  return list.filter(a => scope.includes(a.address.includes("/") ? a.address.split("/")[0] : "local"));
}

// The app's one status table (src/status.rs): rank, words and colour for each agent status.
const STATUS = shell().status.agent;
const SPIN = shell().motion.spin;
const urgency = status => STATUS[status]?.rank ?? 0;
const sections = Object.fromEntries(Object.entries(STATUS).map(([status, s]) => [status, s.label]));
export const groupedBySpace = () => shared("agents.sort") === "grouped";

// Keep the same title rules as the shipped Agents list.
const clean = s => (s ?? "").replace(/^(?:\[ [!.] \] |[✋⏳]\uFE0F?(?=\s)|(?!(?:\p{Emoji}\uFE0F|[#*]\u20E3))[^\p{L}\p{N}\p{Ps}\p{Pi}\p{Emoji_Presentation}])+/u, "").trim();

function labelsFor(list) {
  const leads = new Map();
  for (const pane of panes()) {
    if (!pane.terminal) continue;
    const lead = leads.get(pane.tab);
    if (!lead || (!lead.program?.agent && (pane.program?.agent || (!lead.focused && pane.focused)))) leads.set(pane.tab, pane);
  }
  const tabs = new Map(spaces().flatMap(s => s.tabs).map(tab => [tab.id, tab]));
  const counts = new Map();
  for (const a of list) counts.set(a.tab, (counts.get(a.tab) ?? 0) + 1);
  const labels = new Map();
  const seen = new Map();
  for (const a of list) {
    const tab = tabs.get(a.tab);
    const many = counts.get(a.tab) > 1;
    const lead = many ? a : leads.get(a.tab);
    const program = lead?.program?.name;
    const live = clean(lead?.title);
    const path = /^[~/]|^[A-Za-z]:\\/.test((lead?.title ?? "").replace(/^[^\p{L}\p{N}~/]+/u, ""));
    const telling = live && live !== (lead?.terminal ?? lead?.address) && live !== program && !path && !live.includes("@") && live.toLowerCase() !== lead?.program?.key;
    const label = tab ? ((tab.name === program || !tab.named || many) && telling ? live : tab.name) : a.title || a.program?.name || "";
    const detail = /^\d+$/.test(label) ? null : label;
    const key = JSON.stringify([a.space_name, detail]);
    seen.set(key, (seen.get(key) ?? 0) + 1);
    labels.set(a.address, { label, detail, key });
  }
  for (const entry of labels.values()) {
    if (entry.detail === null && seen.get(entry.key) > 1) entry.detail = entry.label;
  }
  return labels;
}

function age(ms) {
  const minutes = Math.floor(ms / 60000);
  if (minutes < 1) return "<1m";
  if (minutes < 60) return `${minutes}m`;
  const hours = Math.floor(minutes / 60);
  return hours < 24 ? `${hours}h` : `${Math.floor(hours / 24)}d`;
}

export function appIcon(program, size, t) {
  if (!program?.icon) return null;
  return program.tint
    ? svg(program.icon).size(size).flex_none().text_color(t.foreground)
    : image(program.icon).size(size).flex_none();
}

export function mark(t, status, compact = false) {
  const s = STATUS[status];
  if (status === "blocked") return h_flex().h(18).px(compact ? 4 : 6).flex_none().items_center().justify_center().rounded(RADIUS.controlSm)
    .bg(tint(s.token, "fill")).text_color(t[s.token]).text_size(TEXT.caption).font_semibold().child(compact ? "!" : s.label);
  const slot = h_flex().w(ROW_ICON).flex_none().items_center().justify_center();
  if (status === "working") return slot.child(svg("icons/ui/spinner.svg").size(ROW_ICON).text_color(t[s.token]).spin(SPIN));
  const dot = div().size(7).rounded_full();
  if (status === "idle") return slot.child(dot.border(1.5).border_color(t[s.token]));
  return status === "done" ? slot.child(dot.bg(t[s.token])) : slot;
}

// Agent address -> helpers folded (true) or shown (false), as the person last chose. Read fresh
// each time: several copies of this mod share the store, and none may write over another's click.
function helperChoices() {
  try {
    const value = JSON.parse(localStorage.getItem("helpers.folded") ?? "{}");
    return value && typeof value === "object" && !Array.isArray(value) ? value : {};
  } catch { return {}; }
}
const saveHelperChoices = choices => localStorage.setItem("helpers.folded", JSON.stringify(choices));

export class AgentList {
  constructor(cx, persist, filter = null) {
    this.persist = persist;
    this.filter = filter;
    this.count = 0;
    this.idleOpen = localStorage.getItem("idle.open") === "true";
    this.folded = new Set();
    try { this.changed = JSON.parse(localStorage.getItem("agents.changed") ?? "{}"); }
    catch { this.changed = {}; }
    if (!this.changed || typeof this.changed !== "object" || Array.isArray(this.changed)) this.changed = {};

    if (persist) cx.timer.every(30000, cx => { if (window()?.visible && agents().length) cx.notify(); });
  }

  togglePin(agent) {
    run(agent.pinned ? "pin.remove" : "pin.add", { terminal: agent.address });
    this.hovered = null;
  }

  track(list, now) {
    let dirty = false;
    for (const a of list) {
      const status = a.status === "done" ? "idle" : a.status;
      const previous = this.changed[a.address];
      if ((previous?.s ?? previous?.status) === status) continue;
      this.changed[a.address] = { s: status, at: now };
      dirty = true;
    }
    if (!dirty) return;
    const addresses = new Set(list.map(a => a.address));
    for (const [address, entry] of Object.entries(this.changed)) {
      if (!addresses.has(address) && now - entry.at > 30 * 86400000) {
        delete this.changed[address];
      }
    }
    // A fold outlives its agent only as long as the agent's age record does.
    if (this.persist) {
      const choices = helperChoices();
      const stale = Object.keys(choices).filter(a => !addresses.has(a) && !(a in this.changed));
      if (stale.length) { for (const a of stale) delete choices[a]; saveHelperChoices(choices); }
    }
    if (this.persist) localStorage.setItem("agents.changed", JSON.stringify(this.changed));
  }

  row(t, a, { label, detail }, members, now, byPriority, folded, forced) {
    const toggle = (_e, cx) => {
      cx.stop_propagation();
      saveHelperChoices({ ...helperChoices(), [a.address]: !folded });
      cx.notify();
    };
    const duration = age(now - this.changed[a.address].at);
    const hovered = this.hovered === a.address;
    const machine = a.address.includes("/") ? a.address.split("/")[0] : null;
    const pic = appIcon(a.program, ROW_ICON, t);
    const full = byPriority;
    const title = full ? a.space_name || label : detail ?? (/^\d+$/.test(label) ? a.program?.name || label : label);
    const helperStatus = members.reduce((top, kid) => urgency(kid.status) > urgency(top) ? kid.status : top, null);
    return h_flex().id(`agent-${a.address}`).h(30).mt(ROW_GAP).pl(ROW_INSET).pr(ROW_RIGHT).gap(7).flex_none().items_center()
      .when(a.focused, el => quietSelection(el, t))
      .hover(s => s.bg(t.row_step)).cursor_pointer()
      .on_hover((over, cx) => {
        if (over) this.hovered = a.address;
        else if (this.hovered === a.address) this.hovered = null;
        cx.notify();
      })
      .on_click(() => run("nav.go", a.pane ? { pane: a.pane } : { terminal: a.address }))
      .on_mouse_down("right", () => openOverlay({ mod: "sidebar", kind: "popup", width: 216,
        props: { menu: "agent", terminal: a.address } }))
      .when(Boolean(pic), el => el.child(div().id(`agent-icon-${a.address}`).flex_none().child(pic)
        .when(members.length > 0 && !forced, icon => icon.on_click(toggle))))
      .child(h_flex().flex_1().min_w(0).items_center().gap(5)
        .child(div().min_w(0).max_w(full && detail ? 112 : 200).truncate().text_color(a.focused ? t.focus : a.status === "idle" ? t.muted : t.foreground).child(title))
        .when(full && Boolean(detail), el => el.child(div().flex_1().min_w(0).truncate().text_color(t.dim).child(`· ${detail}`))))
      .when(Boolean(machine), el => el.child(div().text_size(TEXT.caption).text_color(t.dim).child(machine)))
      .when(members.length > 0, el => el.child(h_flex().id(`helper-fold-${a.address}`).gap(2).flex_none().items_center()
        .text_size(TEXT.detail).text_color(folded ? t[helperStatus] ?? t.dim : t.dim)
        .when(!forced, btn => btn.h(18).px(3).rounded(RADIUS.sm).cursor_pointer()
          .hover(s => s.bg(t.hover).text_color(t.foreground))
          .on_click(toggle).tooltip(folded ? "Show helpers" : "Hide helpers"))
        .child(svg(`icons/ui/chevron-${folded ? "right" : "down"}.svg`).size(CHEVRON))
        .when(folded, btn => btn.child(String(members.length)))))
      // The duration gives its place to the pin on hover; both stay laid out, so the label never
      // re-truncates (Rust's ui::hidden_on_hover, done with the row's hover state here).
      .child(div().relative().flex_none().h(ROW_BUTTON).flex().items_center()
        .child(div().text_size(TEXT.detail).text_color(t.dim).opacity(hovered ? 0 : 1).child(duration))
        .child(h_flex().id(`pin-${a.address}`).absolute().right(0).top(0).size(ROW_BUTTON).items_center().justify_center().rounded(RADIUS.controlSm).text_color(t.dim)
          .opacity(hovered ? 1 : 0)
          .when(hovered, btn => btn.cursor_pointer()
            .hover(s => s.bg(t.hover).text_color(t.foreground))
            .tooltip(a.pinned ? "Unpin" : "Pin to the top")
            .on_click((_e, cx) => {
              cx.stop_propagation();
              this.togglePin(a);
            }))
          .child(svg(`icons/ui/${a.pinned ? "pin-off" : "pin"}.svg`).size(ROW_ICON))))
      .child(mark(t, a.status, byPriority));
  }

  subRow(t, parent, { terminal: k, status, lines }, shown, listed, byPriority) {
    const pic = appIcon(k.program, ROW_ICON, t);
    return h_flex().id(`helper-${parent}-${k.address}`).h(26).pl(ROW_INSET + 20).pr(ROW_RIGHT).flex_none().items_center()
      .when(k.address === shown, el => quietSelection(el, t)).hover(s => s.bg(t.row_step)).cursor_pointer()
      .on_click(() => run(listed.has(k.address) ? "nav.go" : "terminal.peek", { terminal: k.address }))
      .children(lines.map(line => div().self_start().mt(-4).w(9).h(17).mr(4).flex_none()
        .when(Boolean(line), el => el.border_l(1.5).border_color(t.input))
        .when(line === "└" || line === "├", el => el.border_b(1.5).rounded_bl(6))))
      .when(Boolean(pic), el => el.child(div().mr(8).child(pic)))
      .child(div().flex_1().min_w(0).truncate().text_color(k.address === shown ? t.foreground : t.muted).child(k.name || k.template || k.program?.name || k.address))
      .child(mark(t, status, byPriority));
  }

  rows(t, rail, list = agents()) {
    const all = terminals();
    const listed = new Map(list.map(a => [a.address, a.status]));
    const families = new Map();
    for (const k of all) {
      if (!k.parent || k.state !== "live") continue;
      if (!families.has(k.parent)) families.set(k.parent, []);
      families.get(k.parent).push(k);
    }
    const tree = (parent, lead = []) => {
      const members = families.get(parent) ?? [];
      return members.flatMap((k, i) => {
        const last = i === members.length - 1;
        const status = listed.get(k.address) ?? (k.status === "error" ? "blocked" : k.status === "done" ? "idle" : k.status);
        return [{ terminal: k, status, lines: [...lead, last ? "└" : "├"] }, ...tree(k.address, [...lead, last ? "" : "│"])];
      });
    };
    const helpers = new Map(list.map(a => [a.address, tree(a.address)]));
    const nested = new Set([...helpers.values()].flatMap(ks => ks.map(k => k.terminal.address)));
    const status = a => [a.status, ...helpers.get(a.address).map(k => k.status === "done" ? "idle" : k.status)]
      .reduce((top, next) => urgency(next) > urgency(top) ? next : top, null);
    const now = Date.now();
    this.track(list, now);
    const top = list.filter(a => rail || !nested.has(a.address)).map(a => ({ agent: a, state: status(a) }));
    const byPriority = !groupedBySpace();
    if (byPriority) top.sort((a, b) => urgency(b.state) - urgency(a.state)
      || this.changed[b.agent.address].at - this.changed[a.agent.address].at
      || b.agent.seq - a.agent.seq);

    // Agent navigation covers every agent, however few this list shows.
    const waiting = this.filter === "needs-you" ? top.filter(({ state }) => state === "blocked" || state === "done") : top;
    const shownAddresses = new Set(waiting.map(({ agent }) => agent.address));
    setAgentOrder([...waiting, ...top.filter(({ agent }) => !shownAddresses.has(agent.address))].map(({ agent }) => agent.address));
    this.count = waiting.length;
    if (this.filter) setSectionEmpty(waiting.length === 0);
    // A fixed cell centered in the rail: the rail is wider where window buttons sit above it.
    if (rail) return waiting.map(({ agent: a }, i) => h_flex().flex_none().justify_center().child(h_flex().id(`agent-${a.address}`).w(36).h(26).px(1).gap(3)
      .rounded(RADIUS.md).flex_none().items_center().when(a.focused, el => el.bg(t.selected)).hover(s => s.bg(t.hover))
      .tooltip(`${a.space_name} · ${a.tab_name}`).on_click(() => run("pane.focus", a.pane ? { pane: a.pane } : { terminal: a.address }))
      .child(h_flex().flex_1().min_w(0).justify_end().child(appIcon(a.program, ROW_ICON, t) ?? div().text_color(a.focused ? t.foreground : t.muted).child(String(i + 1))))
      .child(mark(t, a.status, true))));

    const titles = labelsFor(waiting.map(({ agent }) => agent));
    const shown = focused()?.agent;
    const groups = [];
    for (const item of waiting) {
      const { agent, state } = item;
      const section = state ?? "idle";
      const id = byPriority ? `status-${section}` : `space-${agent.space}`;
      if (groups.at(-1)?.id === id) groups.at(-1).members.push(item);
      else groups.push({ id, label: byPriority ? sections[section] : agent.space_name, members: [item], state: byPriority ? section : null });
    }
    return groups.flatMap(({ id, label, members, state }) => {
      const idle = state === "idle";
      const open = idle ? this.idleOpen : !this.folded.has(id);
      const top = members.reduce((top, { agent }) => urgency(agent.status) > urgency(top) ? agent.status : top, null);
      const header = h_flex().id(`agent-section-${id}`).mt(ROW_GAP).h(GROUP_HEIGHT).pl(ROW_INSET).pr(ROW_RIGHT).gap(7).flex_none().items_center().text_size(TEXT.detail)
        .text_color(idle ? t.muted : t[state] ?? t.dim).child(div().font_medium().truncate().child(label))
        .when(byPriority || !open, el => el.child(div().text_color(t.dim).child(String(members.length))))
        .hover(s => s.bg(t.row_step)).cursor_pointer()
        .on_click((_e, cx) => {
          if (idle) {
            this.idleOpen = !open;
            if (this.persist) localStorage.setItem("idle.open", String(this.idleOpen));
          } else if (open) this.folded.add(id);
          else this.folded.delete(id);
          cx.notify();
        })
        .child(div().flex_1())
        .when(!open && !byPriority && top && top !== "idle", el => el.child(mark(t, top, true)))
        .when(!open || idle, el => el.child(svg(`icons/ui/chevron-${open ? "down" : "right"}.svg`).size(CHEVRON).text_color(t.dim)));
      const choices = helperChoices();
      return [header, ...(open ? members.flatMap(({ agent: a }) => {
        const kids = helpers.get(a.address);
        const forced = kids.some(k => k.status === "blocked");
        // Until the person chooses, the layout's option decides; a helper that needs you always shows.
        const folded = (choices[a.address] ?? layoutOptions().helpers === "folded") && !forced;
        return [this.row(t, a, titles.get(a.address), kids, now, byPriority, folded, forced),
          ...(folded ? [] : kids.map(k => this.subRow(t, a.address, k, shown, listed, byPriority)))];
      }) : [])];
    });
  }
}
