import { View, div, svg } from "gpui-kit";
import { h_flex } from "gpui-base";
import { daemonCall, spaces, machines, run, theme, layoutOptions, setSectionEmpty, settings, shell, openOverlay, notify } from "ktrlr";

// The app's text scale (src/ui/tokens.rs): name a step, not a size.
const TEXT = shell().text;
const RADIUS = shell().radius;
const FADE = shell().fade;

// The shown session's status bar under its panes, ported from Hive's
// TerminalPaneColumn footer and SessionStatusChips.vue: the host for a session
// on another machine, the branch, the +/- line diff, uncommitted and unpushed
// marks, the pull request with its checks, and the session's tags. A click on
// the branch opens the branch picker (branch-picker), one on the diff and its
// marks opens the session's diff. At the right, the session's next git step
// (the daemon's git.next) and the statusbar actions of actions.yml on the
// session's machine.

const icon = (name) => `mods/session-status/${name}.svg`;
// Hive sets the chips in its mono face: here, the terminal's.
const mono = () => settings().font_family ?? "JetBrains Mono";

// Hive's SERVER_HUES order (blue, purple, teal, orange, green), from the palette.
const HOST_HUES = ["ansi4", "ansi5", "ansi6", "ansi3", "ansi2"];

function hostHue(t, name) {
  const remote = machines().map((m) => m.name).filter(Boolean);
  const index = Math.max(remote.indexOf(name), 0);
  return t[HOST_HUES[index % HOST_HUES.length]] ?? t.muted;
}

const rule = (t) => div().mx(8).h(14).w(1).flex_none().bg(t.border);

function hostBadge(t, machine) {
  const hue = hostHue(t, machine);
  return h_flex().id("status-host").flex_none().mx(4).h(18).px(6).gap(4).items_center().rounded(RADIUS.sm)
    .bg(hue + "24").text_color(hue).font_family(mono()).text_size(TEXT.caption).font_medium()
    .tooltip(machine)
    .child(svg(icon("server")).size(12).flex_none())
    .child(machine);
}

function branchChip(t, space) {
  // The only item that shrinks, so a narrow pane cuts the branch and keeps the rest whole.
  const branch = space.branch ?? "detached";
  return h_flex().id("status-branch").min_w(0).h(24).px(6).gap(4).items_center().rounded(RADIUS.sm).cursor_pointer().text_color(t.muted)
    .hover((s) => s.bg(t.hover))
    .tooltip("Switch or create a branch")
    .on_click(() => openOverlay({ mod: "branch-picker", kind: "popup", props: { session: space.id } }))
    .child(svg(icon("git-branch")).size(12).flex_none().text_color(t.dim))
    .child(div().truncate().font_family(mono()).child(branch));
}

function diffChip(t, git) {
  return h_flex().id("status-diff").flex_none().h(24).px(6).gap(4).items_center().font_family(mono())
    .tooltip("Lines changed against the default branch. Click to open the diff.")
    .child(div().text_color(git.additions ? t.git_added : t.dim).child(`+${git.additions}`))
    .child(div().text_color(git.deletions ? t.git_removed : t.dim).child(`−${git.deletions}`));
}

function mark(t, id, name, color, tip) {
  return div().id(id).flex_none().size(24).flex().items_center().justify_center().text_color(color)
    .tooltip(tip).child(svg(icon(name)).size(14));
}

function prIcon(pr) {
  if (pr.state === "merged") return "git-merge";
  if (pr.state === "closed") return "git-pull-request-closed";
  if (pr.draft) return "git-pull-request-draft";
  return "git-pull-request";
}

function prState(pr) {
  if (pr.state === "merged") return "Merged";
  if (pr.state === "closed") return "Closed";
  if (pr.draft) return "Draft";
  return "Open";
}

const plural = (n, word) => `${n} ${word}${n === 1 ? "" : "s"}`;

// The button for the daemon's git.next. It keeps its place when there is nothing to do: faded, never gone.
// Null for a daemon that sends no next: that is unknown, not up to date.
// `busy` is the step in flight for the session, or null.
function nextStep(git, busy) {
  if (!git?.next) return null;
  const base = git.base ?? "main";
  if (busy === "push") return { step: "push", label: "Pushing", icon: "icons/ui/spinner.svg", enabled: false, busy: true, tip: "Pushing this branch" };
  if (busy === "catch_up") return { step: "catch_up", label: "Catching up", icon: "icons/ui/spinner.svg", enabled: false, busy: true, tip: `Catching up with ${base}` };
  switch (git.next) {
    case "commit":
      return { step: "commit", label: "Commit", icon: icon("file-diff"), enabled: true, tip: `${plural(git.dirty, "uncommitted change")}: open Changes to commit` };
    case "push": {
      const count = git.ahead ?? git.ahead_base;
      return { step: "push", label: "Push", icon: icon("upload"), enabled: true, tip: `Push ${plural(count, "commit")} the remote does not have` };
    }
    case "catch_up": {
      const behind = git.behind ? `${plural(git.behind, "commit")} behind its remote branch` : `${plural(git.behind_base, "commit")} behind ${base}`;
      return { step: "catch_up", label: "Catch up", icon: "icons/ui/arrow-down.svg", enabled: true, tip: `This branch is ${behind}. Bring ${base} in.` };
    }
    default:
      return { step: "none", label: "Up to date", icon: icon("check"), enabled: false, tip: `Nothing to commit or push, and not behind ${base} as of the last fetch` };
  }
}

// What Send to agent types into the session when catching up clashed: the daemon aborted, so the agent starts clean.
function conflictMessage(base, files) {
  return `Catch this branch up with origin/${base} and resolve the conflicts in ${files.join(", ")}. Commit the result, and do not force-push.`;
}

// The files a refused branch.sync names, or null when the refusal is not a clash.
const conflictsOf = (error) => (error.kind === "conflict" && Array.isArray(error.detail?.conflicts) && error.detail.conflicts.length ? error.detail.conflicts : null);

const CHECKS = {
  passing: { label: "Checks pass", icon: "check", tone: "ci_pass" },
  failing: { label: "Checks fail", icon: "x", tone: "ci_fail" },
  pending: { label: "Checks pending", icon: "loader", tone: "ci_pending" },
};

// Kept to Hive's prlink format, which matches links already pasted elsewhere.
const markdownLink = (pr, repo) => `[[${repo}] ${pr.title} \`(+${pr.additions}, -${pr.deletions})\`](${pr.url})`;

// Mods get no action.changed event, so the bar reads the list again on this beat; an edit shows within it.
const ACTIONS_EVERY = 10000;
const machineOf = (space) => space.machine || "local";
// The daemon refuses an icon outside the app's icons/ui set; without one, the type picks it.
const actionIcon = (action) => action.icon || (action.type === "launch-session" ? "play" : "terminal");

export default class SessionStatus extends View {
  init(_props, cx) {
    this.copied = null;
    // Session id -> the step in flight ("push" or "catch_up"), so the button says so and a second click does nothing.
    this.busy = new Map();
    // By machine: each machine's actions.yml lists its own.
    this.actions = {};
    this.loadActions(cx);
    cx.timer.every(ACTIONS_EVERY, (cx) => this.loadActions(cx));
  }

  loadActions(cx) {
    const space = spaces().find((s) => s.active);
    if (!space?.session) return;
    const machine = machineOf(space);
    cx.spawn(async (cx) => {
      const reply = await daemonCall("action.list", { machine, target: "statusbar" });
      const actions = reply.ok ? reply.result.actions ?? [] : [];
      if (JSON.stringify(actions) === JSON.stringify(this.actions[machine] ?? [])) return;
      this.actions[machine] = actions;
      cx.notify();
    });
  }

  actionButton(t, space, action) {
    const asks = action.inputs.length > 0 || action.type === "launch-session";
    const glyph = svg(`icons/ui/${actionIcon(action)}.svg`).flex_none();
    const button = h_flex().id(`status-action-${action.id}`).flex_none().h(24).items_center().cursor_pointer()
      .tooltip(asks ? `${action.label}: asks first` : action.label)
      .on_click(() => run("session.action", { session: space.id, action: action.id }));
    // Sized and coloured like the copy button beside it, so an icon-only action reads as one of the bar's icon buttons.
    if (action.statusbar_label === false) {
      return button.w(24).justify_center().rounded(RADIUS.controlSm)
        .text_color(t.dim).hover((s) => s.bg(t.hover).text_color(t.foreground))
        .child(glyph.size(14));
    }
    return button.px(6).gap(4).rounded(RADIUS.sm)
      .text_color(t.muted).hover((s) => s.bg(t.hover).text_color(t.foreground))
      .child(glyph.size(12).text_color(t.dim))
      .child(div().child(action.label));
  }

  nextButton(t, space) {
    const next = nextStep(space.git, this.busy.get(space.id) ?? null);
    if (!next) return null;
    return h_flex().id("status-next").flex_none().h(20).px(8).gap(4).items_center().rounded(RADIUS.controlSm)
      .border(1).border_color(t.border).text_color(next.enabled ? t.foreground : t.muted)
      .when(next.enabled, (el) => el.cursor_pointer().hover((s) => s.bg(t.hover)).on_click((_e, cx) => this.takeStep(next.step, space, cx)))
      .when(!next.enabled && !next.busy, (el) => el.opacity(FADE.disabled))
      .tooltip(next.tip)
      .child(next.busy ? svg(next.icon).size(12).flex_none().spin(shell().motion.spin) : svg(next.icon).size(12).flex_none().text_color(t.dim))
      .child(div().child(next.label));
  }

  takeStep(step, space, cx) {
    if (step === "commit") {
      run("layout.select", { stack: "panel-body", child: "changes" });
      run("layout.show", { id: "panel" });
      return;
    }
    if ((step !== "push" && step !== "catch_up") || this.busy.has(space.id)) return;
    const session = space.id;
    const base = space.git?.base ?? "main";
    this.busy.set(session, step);
    cx.notify();
    cx.spawn(async (cx) => {
      const reply = await daemonCall(step === "push" ? "branch.push" : "branch.sync", { session });
      this.busy.delete(session);
      if (!reply.ok) this.failed(step, session, base, reply.error);
      cx.notify();
    });
  }

  failed(step, session, base, error) {
    const files = step === "catch_up" ? conflictsOf(error) : null;
    if (files) {
      openOverlay({ mod: "catch-up-conflicts", kind: "dialog", props: { session, base, files, message: conflictMessage(base, files) } });
      return;
    }
    notify({ title: step === "push" ? "Couldn't push" : "Couldn't catch up", body: error.message, level: "needs" });
  }

  prChip(t, pr) {
    const checks = CHECKS[pr.checks];
    const tip = [prState(pr), checks?.label].filter(Boolean).join(" · ");
    const tone = pr.state === "merged" ? t.accent : pr.state === "closed" ? t.dim : t.muted;
    return h_flex().id("status-pr").flex_none().h(24).px(6).gap(4).items_center().rounded(RADIUS.lg).cursor_pointer()
      .text_color(tone).hover((s) => s.bg(t.chip))
      .tooltip(tip)
      .on_click((_e, cx) => cx.open_url(pr.url))
      .child(svg(icon(prIcon(pr))).size(12).flex_none())
      .child(div().font_family(mono()).child(`#${pr.number}`))
      .when(Boolean(checks), (el) => el.child(pr.checks === "pending"
        ? svg(icon(checks.icon)).size(12).flex_none().text_color(t[checks.tone]).spin(1800)
        : svg(icon(checks.icon)).size(12).flex_none().text_color(t[checks.tone])));
  }

  copyButton(t, pr, repo) {
    const copied = this.copied === pr.url;
    return div().id("status-copy").flex_none().size(24).flex().items_center().justify_center().rounded(RADIUS.controlSm)
      .text_color(t.dim).hover((s) => s.bg(t.hover).text_color(t.foreground))
      .tooltip("Copy link to this pull request")
      .on_click((_e, cx) => {
        cx.write_to_clipboard(markdownLink(pr, repo));
        this.copied = pr.url;
        cx.notify();
        cx.spawn(async (cx) => {
          await new Promise((done) => setTimeout(done, 1500));
          this.copied = null;
          cx.notify();
        });
      })
      .child(svg(icon(copied ? "check" : "copy")).size(14));
  }

  tagsChip(t, space) {
    return h_flex().id("status-tags").min_w(0).h(24).px(6).gap(4).items_center().rounded(RADIUS.sm).cursor_pointer()
      .text_color(t.muted).hover((s) => s.bg(t.hover).text_color(t.foreground))
      .tooltip("Edit tags")
      .on_click(() => run("session.edit", { id: space.id }))
      .child(svg(icon("tag")).size(12).flex_none().text_color(t.dim))
      .child(div().truncate().child(space.tags.join(", ")));
  }

  render() {
    const t = theme();
    const space = spaces().find((s) => s.active);
    const on = layoutOptions().status_bar !== false;
    // A chat has no checkout: like Hive's Chats pane, it gets no bar.
    const show = on && space?.session && (space.git || space.branch || space.machine);
    setSectionEmpty(!show);
    if (!show) return div();

    const git = space.git;
    const pr = space.pr;
    const showDiff = Boolean(git && (git.additions || git.deletions));
    const gitGroup = Boolean(showDiff || git?.dirty || git?.ahead);
    const tags = space.tags ?? [];
    const actions = this.actions[machineOf(space)] ?? [];
    const next = this.nextButton(t, space);
    return h_flex().id("session-status").size_full().min_w(0).px(6).pb(2).gap(4).items_center().overflow_hidden()
      .bg(t.background).border_t(1).border_color(t.border).text_size(TEXT.body)
      .child(h_flex().flex_1().min_w(0).items_center().overflow_hidden()
        .when(Boolean(space.machine), (el) => el.child(hostBadge(t, space.machine)))
        .when(Boolean(git) || Boolean(space.branch), (el) => el.child(branchChip(t, space)))
        .when(gitGroup, (el) => el.child(h_flex().id("status-git").flex_none().gap(4).items_center().rounded(RADIUS.sm).cursor_pointer()
          .hover((s) => s.bg(t.hover))
          .on_click(() => run("diff.open", { session: space.id }))
          .when(showDiff, (el) => el.child(diffChip(t, git)))
          .when(Boolean(git?.dirty), (el) => el.child(mark(t, "status-dirty", "file-diff", t.blocked, "Uncommitted changes in this checkout")))
          .when(Boolean(git?.ahead), (el) => el.child(mark(t, "status-unpushed", "upload", t.muted, "Commits on this branch that the remote does not have")))))
        .when(Boolean(pr), (el) => el.child(h_flex().flex_none().items_center()
          .when(gitGroup || Boolean(git) || Boolean(space.branch), (el) => el.child(rule(t)))
          .child(h_flex().flex_none().gap(4).items_center()
            .child(this.prChip(t, pr))
            .when(Boolean(space.repo), (el) => el.child(this.copyButton(t, pr, space.repo.split("/").pop()))))))
        .when(tags.length > 0, (el) => el.child(h_flex().min_w(0).items_center()
          .child(rule(t))
          .child(this.tagsChip(t, space)))))
      .when(Boolean(next), (el) => el.child(next))
      .when(actions.length > 0, (el) => el.child(h_flex().id("status-actions").flex_none().gap(2).items_center()
        .children(actions.map((action) => this.actionButton(t, space, action)))));
  }
}
