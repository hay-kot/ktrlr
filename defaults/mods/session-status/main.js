import { View, div, svg } from "gpui-kit";
import { h_flex } from "gpui-base";
import { spaces, machines, run, theme, layoutOptions, setSectionEmpty, settings, shell } from "ktrlr";

// The app's text scale (src/ui/tokens.rs): name a step, not a size.
const TEXT = shell().text;
const RADIUS = shell().radius;

// The shown session's status bar under its panes, ported from Hive's
// TerminalPaneColumn footer and SessionStatusChips.vue: the host for a session
// on another machine, the branch, the +/- line diff, uncommitted and unpushed
// marks, the pull request with its checks, and the session's tags. A click on
// the branch and its marks opens the session's diff.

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

function branchChip(t, branch) {
  // The only item that shrinks, so a narrow pane cuts the branch and keeps the rest whole.
  return h_flex().min_w(0).h(24).px(6).gap(4).items_center().text_color(t.muted)
    .child(svg(icon("git-branch")).size(12).flex_none().text_color(t.dim))
    .child(div().truncate().font_family(mono()).child(branch));
}

function diffChip(t, git) {
  return h_flex().id("status-diff").flex_none().h(24).px(6).gap(4).items_center().font_family(mono())
    .tooltip("Lines changed against the default branch. Click to open the diff.")
    .child(div().text_color(t.git_added).child(`+${git.additions}`))
    .child(div().text_color(t.git_removed).child(`−${git.deletions}`));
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

const CHECKS = {
  passing: { label: "Checks pass", icon: "check", tone: "ci_pass" },
  failing: { label: "Checks fail", icon: "x", tone: "ci_fail" },
  pending: { label: "Checks pending", icon: "loader", tone: "ci_pending" },
};

// Kept to Hive's prlink format, which matches links already pasted elsewhere.
const markdownLink = (pr, repo) => `[[${repo}] ${pr.title} \`(+${pr.additions}, -${pr.deletions})\`](${pr.url})`;

export default class SessionStatus extends View {
  init() { this.copied = null; }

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
        cx.spawn(async () => {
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
    const gitGroup = Boolean(space.branch || showDiff || git?.dirty || git?.ahead);
    const tags = space.tags ?? [];
    return h_flex().id("session-status").size_full().min_w(0).px(6).pb(2).gap(4).items_center().overflow_hidden()
      .bg(t.background).border_t(1).border_color(t.border).text_size(TEXT.body)
      .child(h_flex().flex_1().min_w(0).items_center().overflow_hidden()
        .when(Boolean(space.machine), (el) => el.child(hostBadge(t, space.machine)))
        .when(gitGroup, (el) => el.child(h_flex().id("status-git").min_w(0).gap(4).items_center().rounded(RADIUS.sm).cursor_pointer()
          .hover((s) => s.bg(t.hover))
          .on_click(() => run("diff.open", { session: space.id }))
          .when(Boolean(space.branch), (el) => el.child(branchChip(t, space.branch)))
          .when(showDiff, (el) => el.child(diffChip(t, git)))
          .when(Boolean(git?.dirty), (el) => el.child(mark(t, "status-dirty", "file-diff", t.blocked, "Uncommitted changes in this checkout")))
          .when(Boolean(git?.ahead), (el) => el.child(mark(t, "status-unpushed", "upload", t.muted, "Commits on this branch that the remote does not have")))))
        .when(Boolean(pr), (el) => el.child(h_flex().flex_none().items_center()
          .when(gitGroup, (el) => el.child(rule(t)))
          .child(h_flex().flex_none().gap(4).items_center()
            .child(this.prChip(t, pr))
            .when(Boolean(space.repo), (el) => el.child(this.copyButton(t, pr, space.repo.split("/").pop()))))))
        .when(tags.length > 0, (el) => el.child(h_flex().min_w(0).items_center()
          .child(rule(t))
          .child(this.tagsChip(t, space)))));
  }
}
