import { View, div, svg } from "gpui-kit";
import { h_flex } from "gpui-base";
import { daemonCall, spaces, machines, run, theme, layoutOptions, setSectionEmpty, settings, shell, openOverlay } from "ktrlr";

// The app's text scale (src/ui/tokens.rs): name a step, not a size.
const TEXT = shell().text;
const RADIUS = shell().radius;

// The shown session's status bar under its panes, ported from Hive's
// TerminalPaneColumn footer and SessionStatusChips.vue: the host for a session
// on another machine, the branch with its due git step, the +/- line diff,
// the pull request with its checks, and the session's tags. A click on
// the branch opens the branch picker (branch-picker), one on the diff opens
// the session's diff. At the right, the statusbar actions of
// actions.yml on the session's machine. The branch chip shows the session's
// next git step (the daemon's git.next) as an icon and a count; the steps themselves live in the picker.

// The widest a branch name gets in the bar: a longer one is cut with an ellipsis and shows whole in its tooltip.
const BRANCH_MAX = 180;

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

// Commits a push sends. `unpushed` leaves out what origin has already, such as main merged in after a push, which `ahead`
// counts; an older daemon sends only `ahead`.
const toPush = (git) => git?.unpushed ?? (git?.ahead || git?.ahead_base || 0);

const plural = (n, word) => `${n} ${word}${n === 1 ? "" : "s"}`;

// The step git.next says is due, as the branch item draws it: an icon, the count (null: none to show) and the words its
// tooltip says. Null when nothing is due, and for a daemon that sends no next: that is unknown, not up to date.
function gitStep(git) {
  switch (git?.next) {
    case "commit":
      return { icon: icon("git-commit"), count: git.dirty || null, tip: git.dirty ? `${plural(git.dirty, "uncommitted file")}` : "Uncommitted changes" };
    case "push": {
      const n = toPush(git) || null;
      // No upstream: the branch is not on origin, so the push publishes it.
      if (git.ahead == null) return { icon: icon("arrow-up-new"), count: n, tip: n ? `${plural(n, "commit")}, not on origin yet` : "Not on origin yet" };
      return { icon: "icons/ui/arrow-up.svg", count: n, tip: n ? `${plural(n, "commit")} to push` : "Commits to push" };
    }
    case "catch_up": {
      const upstream = git.behind > 0;
      const n = upstream ? git.behind : git.behind_base || null;
      const from = upstream ? "origin" : git.base || "main";
      return { icon: "icons/ui/arrow-down.svg", count: n, tip: n ? `${n} behind ${from}` : `Behind ${from}` };
    }
    default:
      return null;
  }
}

function branchChip(t, space) {
  // The only item that shrinks, so a narrow pane cuts the branch and keeps the rest whole.
  const branch = space.branch ?? "detached";
  const step = gitStep(space.git);
  const state = step ? step.tip : space.git?.next === "up_to_date" ? "Up to date" : null;
  return h_flex().id("status-branch").min_w(0).h(24).px(6).gap(4).items_center().rounded(RADIUS.sm).cursor_pointer().text_color(t.muted)
    .hover((s) => s.bg(t.hover))
    .tooltip(state ? `${branch}: ${state}. Open to switch branch${step ? " or take the step" : ""}.` : `${branch}: switch or create a branch`)
    .on_click(() => openOverlay({ mod: "branch-picker", kind: "popup", props: { session: space.id } }))
    .child(svg(icon("git-branch")).size(12).flex_none().text_color(t.dim))
    .child(div().id("status-branch-name").min_w(0).max_w(BRANCH_MAX).truncate().font_family(mono()).child(branch))
    .when(Boolean(step), (el) => el.child(h_flex().id("status-branch-step").flex_none().gap(2).items_center().text_color(t.accent).font_family(mono())
      .tooltip(step.tip)
      .child(svg(step.icon).size(12).flex_none())
      .when(step.count != null, (el) => el.child(String(step.count)))));
}

function diffChip(t, git) {
  return h_flex().id("status-diff").flex_none().h(24).px(6).gap(4).items_center().font_family(mono())
    .tooltip("Lines changed against the default branch. Click to open the diff.")
    .child(div().text_color(git.additions ? t.git_added : t.dim).child(`+${git.additions}`))
    .child(div().text_color(git.deletions ? t.git_removed : t.dim).child(`−${git.deletions}`));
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
// The svg an action draws: its icon file, which its daemon sends as a data URL, else its icon from the app's icons/ui set (the
// daemon refuses a name outside it), else its type's.
const actionIcon = (action) => action.icon_svg || `icons/ui/${action.icon || (action.type === "launch-session" ? "play" : "terminal")}.svg`;

export default class SessionStatus extends View {
  init(_props, cx) {
    this.copied = null;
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
    const glyph = svg(actionIcon(action)).flex_none();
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
    const tags = space.tags ?? [];
    const actions = this.actions[machineOf(space)] ?? [];
    return h_flex().id("session-status").size_full().min_w(0).px(6).pb(2).gap(4).items_center().overflow_hidden()
      .bg(t.background).border_t(1).border_color(t.border).text_size(TEXT.body)
      .child(h_flex().flex_1().min_w(0).items_center().overflow_hidden()
        .when(Boolean(space.machine), (el) => el.child(hostBadge(t, space.machine)))
        .when(Boolean(git) || Boolean(space.branch), (el) => el.child(branchChip(t, space)))
        .when(showDiff, (el) => el.child(h_flex().id("status-git").flex_none().gap(4).items_center().rounded(RADIUS.sm).cursor_pointer()
          .hover((s) => s.bg(t.hover))
          .on_click(() => run("diff.open", { session: space.id }))
          .child(diffChip(t, git))))
        .when(Boolean(pr), (el) => el.child(h_flex().flex_none().items_center()
          .when(Boolean(git) || Boolean(space.branch), (el) => el.child(rule(t)))
          .child(h_flex().flex_none().gap(4).items_center()
            .child(this.prChip(t, pr))
            .when(Boolean(space.repo), (el) => el.child(this.copyButton(t, pr, space.repo.split("/").pop()))))))
        .when(tags.length > 0, (el) => el.child(h_flex().min_w(0).items_center()
          .child(rule(t))
          .child(this.tagsChip(t, space)))))
      .when(actions.length > 0, (el) => el.child(h_flex().id("status-actions").flex_none().gap(2).items_center()
        .children(actions.map((action) => this.actionButton(t, space, action)))));
  }
}
