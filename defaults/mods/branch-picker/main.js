import { View, div, svg } from "gpui-kit";
import { h_flex, v_flex, InputState, Input } from "gpui-base";
import { daemonCall, closeOverlay, openOverlay, notify, props, spaces, theme, shell, settings } from "ktrlr";
import { agentOf } from "ktrlr-ui";

// The app's text scale (src/ui/tokens.rs): name a step, not a size.
const TEXT = shell().text;
const RADIUS = shell().radius;
const MENU_ROW = shell().row.menu;
const FADE = shell().fade;

// The session's one place for git: the status bar's branch popup (props: { session }). Its header names the branch and counts
// what is uncommitted, unpushed and behind the base (the session's `git` record, as the status bar reads it). Under it the
// commit field with its Agent and Commit buttons, then Push and Catch up as menu rows: the one git.next calls due holds the
// selection, so Enter runs it, and one that cannot run is faded in place with its reason. Open pull request follows them
// and opens the open-pr dialog. Below are the session's local and
// remote branches from branch.list, a search over them, and a row that creates the typed name from HEAD with the session
// rules' prefix. A pick runs branch.switch on the session's machine. A checkout with uncommitted changes fades the existing
// branches (the daemon refuses to leave them behind) and keeps the create row, which takes them along. Up and down move
// over the action rows and the branch rows together, Enter picks.

// The widest a branch name gets in the popup: a longer one is cut with an ellipsis and shows whole in its tooltip.
const BRANCH_MAX = 340;
const COMMIT_PLACEHOLDER = "Commit message", SUBJECT_COLUMNS = 60;
const AGENT_COMMIT_REQUEST = "Commit the current changes in this checkout. Write the message in the style of the recent commits (git log).";
const PUSH = 0, CATCH_UP = 1;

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

// The empty field hints at the style of the branch: its last commit's subject.
function placeholderFor(subject) {
  const text = (subject ?? "").trim();
  if (!text) return COMMIT_PLACEHOLDER;
  return `Last: ${text.length > SUBJECT_COLUMNS ? text.slice(0, SUBJECT_COLUMNS - 1).trimEnd() + "…" : text}`;
}

// The Agent button is always drawn; `why` is its tooltip while it is faded.
function agentButtonState({ session, dirty, sending }) {
  if (sending) return { enabled: false, label: "Asking…", why: null };
  if (!session) return { enabled: false, label: "Agent", why: "No agent session here" };
  if (!dirty) return { enabled: false, label: "Agent", why: "No changes to commit" };
  return { enabled: true, label: "Agent", why: null };
}

const plural = (n, word) => `${n} ${word}${n === 1 ? "" : "s"}`;

// Commits a push sends. `unpushed` leaves out what origin has already, such as main merged in after a push, which `ahead`
// counts; an older daemon sends only `ahead`.
const toPush = (git) => git?.unpushed ?? (git?.ahead || git?.ahead_base || 0);

// The facts line under the branch: "3 uncommitted · 2 to push · 0 behind main".
function factsLine(git) {
  const base = git.base || "main";
  return `${git.dirty ?? 0} uncommitted · ${toPush(git)} to push · ${git.behind_base ?? 0} behind ${base}`;
}

// The Push and Catch up rows for the session's git record. A row that cannot run keeps its place, faded, with `hint` saying why.
// `busy` is the step in flight, or null. Without git.next (an older daemon) the state is unknown, so both stay faded.
function actionRows(git, busy) {
  const base = git?.base || "main";
  const dirty = (git?.dirty ?? 0) > 0;
  const known = Boolean(git?.next);
  const push = { kind: "action", step: "push", icon: "arrow-up", label: "Push", hint: "Nothing to push", enabled: false };
  const catchUp = { kind: "action", step: "catch_up", icon: "arrow-down", label: `Catch up with ${base}`, hint: "Up to date", enabled: false };
  if (!known) return [{ ...push, hint: "Unknown" }, { ...catchUp, hint: "Unknown" }];
  if (busy === "push") return [{ ...push, label: "Pushing…", hint: "" }, { ...catchUp, hint: "Pushing" }];
  if (busy === "catch_up") return [{ ...push, hint: "Catching up" }, { ...catchUp, label: "Catching up…", hint: "" }];
  if (dirty) return [{ ...push, hint: "Commit first" }, { ...catchUp, hint: "Commit first" }];
  const rows = [push, catchUp];
  if (git.next === "push") {
    const count = toPush(git);
    rows[PUSH] = { ...push, label: count > 0 ? `Push ${plural(count, "commit")}` : "Push", hint: git.ahead === null ? "" : "origin", enabled: true };
  } else if (git.next === "catch_up") {
    rows[PUSH] = { ...push, hint: "Catch up first" };
  }
  if (git.next === "catch_up") {
    const count = git.behind || git.behind_base;
    rows[CATCH_UP] = { ...catchUp, label: count > 0 ? `${catchUp.label}, ${plural(count, "commit")}` : catchUp.label, hint: git.ahead === null ? "rebase" : "merge", enabled: true };
  }
  return rows;
}

// The Open pull request row, whatever the session's ship settings. It runs only for a branch that is pushed with nothing
// left to commit or push and no pull request yet; otherwise it keeps its place, faded, with the reason. With a pull request
// open it names it, and a pick opens it in the browser.
function prRow(space, busy) {
  const git = space?.git, pr = space?.pr;
  const row = { kind: "action", step: "open_pr", icon: "git-merge", label: "Open pull request", hint: "", enabled: false };
  if (pr && pr.state === "open") return { ...row, step: "view_pr", label: `Pull request #${pr.number}`, hint: pr.draft ? "Draft" : "Open", enabled: true, url: pr.url };
  if (busy) return { ...row, hint: busy === "push" ? "Pushing" : "Catching up" };
  if (!git?.next) return { ...row, hint: "Unknown" };
  if ((git.dirty ?? 0) > 0) return { ...row, hint: "Commit first" };
  if (space.branch && space.branch === (git.base || "main")) return { ...row, hint: `On ${space.branch}` };
  if (git.ahead === null || toPush(git) > 0) return { ...row, hint: "Push first" };
  return { ...row, enabled: true };
}

// What Send to agent types into the session when catching up clashed: the daemon aborted, so the agent starts clean.
function conflictMessage(base, files) {
  return `Catch this branch up with origin/${base} and resolve the conflicts in ${files.join(", ")}. Commit the result, and do not force-push.`;
}

// The files a refused branch.sync names, or null when the refusal is not a clash.
const conflictsOf = (error) => (error.kind === "conflict" && Array.isArray(error.detail?.conflicts) && error.detail.conflicts.length ? error.detail.conflicts : null);

const pickable = (row, list) => row.kind === "create" || (row.kind === "branch" && !row.current && !list.dirty);

export default class BranchPicker extends View {
  init(_props, cx) {
    this.list = null;
    this.failed = null;
    this.error = null;
    this.busy = false;
    this.step = null;
    this.query = "";
    this.message = "";
    this.root = null;
    this.committing = false;
    this.asking = false;
    // Uncommitted work makes Commit the due step: its field takes the keys. Otherwise the search does. The focus event of
    // a field that has the keyboard from the start does not reach the popup, so these start with the answer.
    this.typing = (this.git()?.dirty ?? 0) > 0;
    this.searching = !this.typing;
    this.input = InputState.new({ placeholder: "Find or create a branch" });
    this.input.on("change", (_e, cx) => {
      this.query = this.input.value();
      this.at = this.actions().length;
      this.error = null;
      cx.notify();
    });
    this.input.on("submit", (_e, cx) => this.pick(this.items()[this.at], cx));
    this.input.on("focus", (_e, cx) => { this.searching = true; cx.notify(); });
    this.input.on("blur", (_e, cx) => { this.searching = false; cx.notify(); });
    this.commitInput = InputState.new({ placeholder: COMMIT_PLACEHOLDER });
    this.commitInput.on("change", (_e, cx) => {
      const had = Boolean(this.message.trim());
      this.message = this.commitInput.value();
      if (had !== Boolean(this.message.trim())) cx.notify();
    });
    this.commitInput.on("submit", (_e, cx) => this.commit(cx));
    this.commitInput.on("focus", (_e, cx) => { this.typing = true; cx.notify(); });
    this.commitInput.on("blur", (_e, cx) => { this.typing = false; cx.notify(); });
    this.at = this.dueAt();
    (this.typing ? this.commitInput : this.input).focus();
    this.load(cx);
    // The git record is read by the daemon every few seconds; the popup shows what it says.
    this.seen = JSON.stringify(this.git());
    cx.timer.every(1000, (cx) => {
      const now = JSON.stringify(this.git());
      if (now === this.seen) return;
      this.seen = now;
      cx.notify();
    });
  }

  space() { return spaces().find((s) => s.id === session()); }
  actions() {
    return [...actionRows(this.git(), this.step), prRow(this.space(), this.step)];
  }
  git() { return this.space()?.git ?? null; }

  // The row git.next calls due holds the selection; with nothing due it is the first branch row. Viewing an open pull request
  // is never due: Enter in the search must not open a browser.
  dueAt() {
    const actions = this.actions();
    const due = actions.findIndex((row) => row.enabled && row.step !== "view_pr");
    return due >= 0 ? due : actions.length;
  }

  load(cx) {
    cx.spawn(async (cx) => {
      const reply = await daemonCall("branch.list", { session: session() });
      if (reply.ok) this.list = reply.result;
      else this.failed = reply.error.message;
      cx.notify();
    });
    const space = this.space();
    if (!space?.folder) return;
    cx.spawn(async (cx) => {
      const reply = await daemonCall("repo.status", { path: space.folder, machine: space.machine ?? "local" });
      if (reply.ok && reply.result.state === "repo") {
        this.root = reply.result.root;
        this.commitInput.set_placeholder(placeholderFor(reply.result.last_subject));
      }
      cx.notify();
    });
  }

  items() {
    const branches = this.list ? rows(this.list, this.query).filter((row) => row.kind !== "section") : [];
    return [...this.actions(), ...branches];
  }

  pick(row, cx) {
    if (!row || this.busy) return;
    if (row.kind === "action") return this.takeStep(row, cx);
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

  takeStep(row, cx) {
    if (!row.enabled || this.step || this.busy) return;
    const step = row.step, id = session(), base = this.git()?.base || "main";
    if (step === "view_pr") {
      closeOverlay(props().overlay);
      return cx.open_url(row.url);
    }
    if (step === "open_pr") {
      closeOverlay(props().overlay);
      openOverlay({ mod: "open-pr", kind: "dialog", props: { session: id } });
      return;
    }
    this.step = step;
    cx.notify();
    cx.spawn(async (cx) => {
      const reply = await daemonCall(step === "push" ? "branch.push" : "branch.sync", { session: id });
      this.step = null;
      if (reply.ok) return closeOverlay(props().overlay);
      const files = step === "catch_up" ? conflictsOf(reply.error) : null;
      if (files) {
        closeOverlay(props().overlay);
        openOverlay({ mod: "catch-up-conflicts", kind: "dialog", props: { session: id, base, files, message: conflictMessage(base, files) } });
        return;
      }
      notify({ title: step === "push" ? "Couldn't push" : "Couldn't catch up", body: reply.error.message, level: "needs" });
      cx.notify();
    });
  }

  askAgent(cx) {
    const id = session();
    if (!agentButtonState({ session: id, dirty: this.git()?.dirty, sending: this.asking }).enabled) return;
    this.asking = true;
    cx.notify();
    cx.spawn(async (cx) => {
      let failure = null;
      try {
        const reply = await daemonCall("session.send", { session: id, agent: agentOf(id), text: AGENT_COMMIT_REQUEST });
        if (!reply.ok) failure = reply.error.hint ? `${reply.error.message}: ${reply.error.hint}` : reply.error.message;
      } catch (e) { failure = String(e?.message ?? e); }
      this.asking = false;
      if (failure) {
        notify({ title: "Couldn't ask the agent", body: failure, level: "needs" });
        cx.notify();
        return;
      }
      closeOverlay(props().overlay);
    });
  }

  commit(cx) {
    const space = this.space(), message = this.message.trim();
    if (!message || !this.root || this.committing) return;
    this.committing = true;
    this.error = null;
    cx.notify();
    cx.spawn(async (cx) => {
      const reply = await daemonCall("repo.commit", { path: this.root, machine: space?.machine ?? "local", message });
      this.committing = false;
      if (reply.ok) {
        this.message = "";
        this.commitInput.set_value("");
        this.load(cx);
      } else this.error = `Commit failed: ${reply.error.message.trim()}`;
      cx.notify();
    });
  }

  actionRow(t, row, index, cx) {
    return h_flex().id(`branch-${row.step.replace("_", "-")}`).h(MENU_ROW).px(9).gap(8).rounded(RADIUS.control).items_center().flex_none()
      .text_color(t.foreground)
      .when(index === this.at, (el) => el.bg(t.selected))
      .when(index !== this.at && row.enabled, (el) => el.hover((s) => s.bg(t.hover)))
      .when(!row.enabled && !this.step, (el) => el.opacity(FADE.disabled))
      .on_click((_e, cx) => this.pick(row, cx))
      .child(svg(icon(row.icon)).size(12).flex_none().text_color(t.dim))
      .child(div().flex_1().min_w(0).truncate().child(row.label))
      .when(Boolean(row.hint), (el) => el.child(div().flex_none().max_w(140).truncate().text_size(TEXT.caption).text_color(t.dim).child(row.hint)));
  }

  commitBlock(t) {
    const git = this.git();
    const agent = agentButtonState({ session: session(), dirty: git?.dirty, sending: this.asking });
    const ready = Boolean(this.message.trim() && this.root && !this.committing);
    return v_flex().id("branch-commit").px(4).pb(6).gap(6).flex_none()
      .child(div().id("commit-message").h(30).px(9).flex().items_center().rounded(RADIUS.control).border_1().border_color(this.typing ? t.focus : t.field_border).bg(t.background).cursor_text()
        .child(Input.new(this.commitInput).h_full().w_full().text_size(TEXT.body).text_color(t.foreground)))
      .child(h_flex().gap(6).justify_end()
        .child(h_flex().id("commit-agent").h(26).px(12).items_center().justify_center().rounded(RADIUS.control).border_1().border_color(t.field_border).bg(t.raised).text_color(t.foreground).text_size(TEXT.body)
          .when(agent.enabled, (e) => e.cursor_pointer().hover((s) => s.opacity(FADE.held)).on_click((_e, cx) => this.askAgent(cx)))
          .when(!agent.enabled, (e) => e.opacity(FADE.disabled))
          .when(Boolean(agent.why), (e) => e.tooltip(agent.why))
          .child(agent.label))
        .child(div().id("commit").h(26).px(12).flex().items_center().rounded(RADIUS.control).border_1().text_size(TEXT.body)
          .border_color(ready ? t.primary : t.border).bg(ready ? t.primary : t.raised).text_color(ready ? t.primary_foreground : t.dim)
          .when(ready, (e) => e.cursor_pointer())
          .on_click((_e, cx) => this.commit(cx))
          .child(this.committing ? "Committing…" : "Commit")));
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
      .tooltip(why ? `${label}: ${why}` : label)
      .on_click((_e, cx) => this.pick(row, cx))
      .child(svg(icon(row.kind === "create" ? "plus" : "git-branch")).size(12).flex_none().text_color(t.dim))
      .child(div().flex_1().min_w(0).max_w(BRANCH_MAX).truncate().font_family(mono()).child(label))
      .when(Boolean(row.current), (el) => el.child(svg(icon("check")).size(12).flex_none().text_color(t.dim)));
  }

  header(t) {
    const git = this.git();
    const branch = this.list ? this.list.current : this.space()?.branch;
    return v_flex().id("branch-head").px(9).pt(6).pb(4).gap(3).flex_none()
      .when(Boolean(this.list) && !this.list.current, (el) => el.child(div().id("branch-detached").text_size(TEXT.caption).text_color(t.dim).child(`Detached at ${this.list.head || "no commit"}`)))
      .when(Boolean(branch), (el) => el.child(h_flex().id("branch-current").gap(7).items_center()
        .tooltip(branch)
        .child(svg(icon("git-branch")).size(12).flex_none().text_color(t.dim))
        .child(div().min_w(0).max_w(BRANCH_MAX).truncate().font_family(mono()).font_semibold().child(branch))))
      .when(Boolean(git), (el) => el.child(div().id("branch-facts").text_size(TEXT.caption).text_color(t.dim).child(factsLine(git))));
  }

  render(cx) {
    const t = theme();
    const shown = this.list ? rows(this.list, this.query) : [];
    const items = this.items();
    this.at = Math.max(0, Math.min(this.at, items.length - 1));
    const actions = this.actions();
    let index = actions.length - 1;
    const note = this.failed ?? this.error ?? (this.list?.dirty ? "Uncommitted changes: commit or stash them to switch, or create a branch that takes them along" : null);
    return v_flex().id("branch-picker").w_full().max_h(560).min_h(0).bg(t.popover).p(5).gap(4).text_size(TEXT.field)
      .on_key_down((e, cx) => {
        if (e.modifiers.control || e.modifiers.platform || e.modifiers.alt) return;
        if (e.key === "tab") {
          (this.typing ? this.input : this.commitInput).focus();
          cx.stop_propagation();
          return;
        }
        if ((e.key !== "down" && e.key !== "up") || items.length === 0) return;
        this.at = (this.at + (e.key === "down" ? 1 : items.length - 1)) % items.length;
        cx.notify();
      })
      .child(this.header(t))
      .child(div().h(1).mx(4).flex_none().bg(t.border))
      .child(this.commitBlock(t))
      .children(actions.map((row, i) => this.actionRow(t, row, i, cx)))
      .child(div().h(1).mx(4).my(2).flex_none().bg(t.border))
      .child(Input.new(this.input).h(28).px(9).items_center().rounded(RADIUS.control).border_1().border_color(this.searching ? t.focus : t.field_border).bg(t.background).text_color(t.foreground))
      .when(Boolean(note), (el) => el.child(div().id("branch-note").px(9).py(4).text_size(TEXT.caption)
        .text_color(this.failed || this.error ? t.danger : t.dim).child(note)))
      .child(v_flex().flex_1().min_h(0).overflow_y_scrollbar()
        .when(!this.list && !this.failed, (el) => el.child(div().id("branch-loading").px(9).py(6).text_color(t.dim).child("Reading branches…")))
        .when(Boolean(this.list) && shown.length === 0, (el) => el.child(div().id("branch-empty").px(9).py(6).text_color(t.dim).child("No branches")))
        .children(shown.map((row) => this.row(t, row, row.kind === "section" ? -1 : ++index, cx))));
  }
}
