import { View, div, svg } from "gpui-kit";
import { h_flex, v_flex, InputState, Input } from "gpui-base";
import { daemonCall, closeOverlay, props, spaces, theme, shell, settings } from "ktrlr";

// The app's text scale (src/ui/tokens.rs): name a step, not a size.
const TEXT = shell().text;
const RADIUS = shell().radius;
const MENU_ROW = shell().row.menu;
const FADE = shell().fade;

// The status bar's branch popup (props: { session }): the session's local and
// remote branches from branch.list, a search over them, and a row that creates
// the typed name from HEAD with the session rules' prefix. A pick runs
// branch.switch on the session's machine. A checkout with uncommitted changes
// fades the existing branches (the daemon refuses to leave them behind) and
// keeps the create row, which takes them along. ↑/↓ move, Enter picks.

const icon = (name) => `icons/ui/${name}.svg`;
// The status bar names its session; opened from a key (mod.open) it is the shown session's.
const session = () => props().session ?? spaces().find((s) => s.active && s.session)?.id;
// Branch names are ids: the terminal's monospace face, as the status bar sets them.
const mono = () => settings().font_family ?? "JetBrains Mono";

// The rows for `list` (branch.list's answer) and the search text: the current
// branch first, then local and remote branches that hold the text, then the
// create row when the text names no branch yet.
function rows(list, query) {
  const text = query.trim();
  const holds = (name) => name.toLowerCase().includes(text.toLowerCase());
  const local = list.local.filter(holds).map((name) => ({ kind: "branch", name, current: name === list.current }));
  local.sort((a, b) => Number(b.current) - Number(a.current));
  const remote = list.remote.filter(holds).map((name) => ({ kind: "branch", name, remote: true }));
  const named = text && (text.includes("/") || !list.prefix) ? text : `${list.prefix ?? ""}${text}`;
  const known = [...list.local, ...list.remote].includes(named);
  return [
    ...local,
    ...(remote.length ? [{ kind: "section", name: "Remote" }, ...remote] : []),
    ...(text && !known ? [{ kind: "create", name: named }] : []),
  ];
}

const pickable = (row, list) => row.kind === "create" || (row.kind === "branch" && !row.current && !list.dirty);

export default class BranchPicker extends View {
  init(_props, cx) {
    this.list = null;
    this.failed = null;
    this.error = null;
    this.busy = false;
    this.query = "";
    this.at = 0;
    this.input = InputState.new({ placeholder: "Find or create a branch" });
    this.input.on("change", (_e, cx) => {
      this.query = this.input.value();
      this.at = 0;
      this.error = null;
      cx.notify();
    });
    this.input.on("submit", (_e, cx) => this.pick(this.items()[this.at], cx));
    this.input.focus();
    cx.spawn(async (cx) => {
      const reply = await daemonCall("branch.list", { session: session() });
      if (reply.ok) this.list = reply.result;
      else this.failed = reply.error.message;
      cx.notify();
    });
  }

  items() {
    return this.list ? rows(this.list, this.query).filter((row) => row.kind !== "section") : [];
  }

  pick(row, cx) {
    if (!row || this.busy) return;
    if (row.current) return closeOverlay(props().overlay);
    if (!pickable(row, this.list)) return;
    this.busy = true;
    this.error = null;
    cx.notify();
    cx.spawn(async (cx) => {
      const reply = await daemonCall("branch.switch", { session: session(), branch: row.name, create: row.kind === "create" });
      this.busy = false;
      if (reply.ok) return closeOverlay(props().overlay);
      this.error = reply.error.hint ? `${reply.error.message}: ${reply.error.hint}` : reply.error.message;
      cx.notify();
    });
  }

  row(t, row, index, cx) {
    if (row.kind === "section") {
      return div().id("branch-section-remote").px(9).pt(8).pb(4).text_size(TEXT.caption).text_color(t.dim).child(row.name);
    }
    const able = pickable(row, this.list) || row.current;
    const why = row.kind === "branch" && !row.current && this.list.dirty ? "Commit or stash the uncommitted changes to switch" : null;
    const label = row.kind === "create" ? `Create ${row.name}` : row.name;
    return h_flex().id(`branch-${row.kind}-${row.name}`).h(MENU_ROW).px(9).gap(8).rounded(RADIUS.control).items_center().flex_none()
      .text_color(t.foreground)
      .when(index === this.at, (el) => el.bg(t.selected))
      .when(index !== this.at && able, (el) => el.hover((s) => s.bg(t.hover)))
      .when(!able, (el) => el.opacity(FADE.disabled))
      .when(Boolean(why), (el) => el.tooltip(why))
      .on_click((_e, cx) => this.pick(row, cx))
      .child(svg(icon(row.kind === "create" ? "plus" : "git-branch")).size(12).flex_none().text_color(t.dim))
      .child(div().flex_1().min_w(0).truncate().font_family(mono()).child(label))
      .when(Boolean(row.current), (el) => el.child(svg(icon("check")).size(12).flex_none().text_color(t.dim)));
  }

  render(cx) {
    const t = theme();
    const shown = this.list ? rows(this.list, this.query) : [];
    const items = this.items();
    this.at = Math.max(0, Math.min(this.at, items.length - 1));
    let index = -1;
    const head = !this.list ? null
      : this.list.current ? null
      : `Detached at ${this.list.head || "no commit"}`;
    const note = this.failed ?? this.error ?? (this.list?.dirty ? "Uncommitted changes: commit or stash them to switch, or create a branch that takes them along" : null);
    return v_flex().id("branch-picker").w_full().max_h(420).min_h(0).bg(t.popover).p(5).gap(4).text_size(TEXT.field)
      .on_key_down((e, cx) => {
        if (e.modifiers.control || e.modifiers.platform || e.modifiers.alt) return;
        if ((e.key !== "down" && e.key !== "up") || items.length === 0) return;
        this.at = (this.at + (e.key === "down" ? 1 : items.length - 1)) % items.length;
        cx.notify();
      })
      .child(Input.new(this.input).h(28).px(9).items_center().rounded(RADIUS.control).border_1().border_color(t.input).bg(t.background).text_color(t.foreground))
      .when(Boolean(head), (el) => el.child(div().id("branch-detached").px(9).py(4).text_size(TEXT.caption).text_color(t.dim).child(head)))
      .when(Boolean(note), (el) => el.child(div().id("branch-note").px(9).py(4).text_size(TEXT.caption)
        .text_color(this.failed || this.error ? t.danger : t.dim).child(note)))
      .child(v_flex().flex_1().min_h(0).overflow_y_scrollbar()
        .when(!this.list && !this.failed, (el) => el.child(div().id("branch-loading").px(9).py(6).text_color(t.dim).child("Reading branches…")))
        .when(Boolean(this.list) && shown.length === 0, (el) => el.child(div().id("branch-empty").px(9).py(6).text_color(t.dim).child("No branches")))
        .children(shown.map((row) => this.row(t, row, row.kind === "section" ? -1 : ++index, cx))));
  }
}
