//! The bar under the toolbar while the diff shows one commit: which of the branch's commits it is, the steps to its neighbours and the way
//! back to the whole branch.

use super::*;

impl DiffView {
    /// The toolbar's switch between the whole branch and its commits one at a time.
    pub(super) fn commits_toggle(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let on = self.target.base == Base::Commit;
        let off = (!on && self.commits.is_empty()).then(|| if self.changes.is_some() { "The branch has no commits to step through" } else { "Reading the commits\u{2026}" });
        let tip = off.unwrap_or(if on { "One commit: show the whole branch" } else { "Step through the commits one at a time (])" });
        ui::icon_button("diff-commits", Icon::GitCommit, on)
            .debug_selector(|| "diff-commits".to_owned())
            .tooltip(move |_, cx| cx.new(|_| ui::Tip(tip.into())).into())
            .when(off.is_some(), |d| d.opacity(tokens::fade::DISABLED).cursor_default())
            .when(off.is_none(), |d| d.on_click(cx.listener(move |this, _, _, cx| if on { this.show_branch(cx) } else { this.step_commit(1, cx) })))
    }

    pub(super) fn commit_bar(&self, cx: &mut Context<Self>) -> Option<Div> {
        if self.target.base != Base::Commit || self.changes.as_ref().is_some_and(|c| c.unavailable.is_some()) {
            return None;
        }
        let at = self.commit_at();
        let commit = at.map(|at| &self.commits[at]);
        let step = |id: &'static str, icon, tip: &'static str, end: &'static str, by: isize, can: bool, cx: &mut Context<Self>| {
            let tip = if can { tip } else { end };
            ui::icon_button(id, icon, false)
                .debug_selector(move || id.to_owned())
                .tooltip(move |_, cx| cx.new(|_| ui::Tip(tip.into())).into())
                .when(!can, |d| d.opacity(tokens::fade::DISABLED).cursor_default())
                .when(can, |d| d.on_click(cx.listener(move |this, _, _, cx| this.step_commit(by, cx))))
        };
        let last = self.commits.len().saturating_sub(1);
        let any = !self.commits.is_empty();
        let older = step("diff-commit-older", Icon::ChevronLeft, "Older commit ([)", "This is the oldest commit listed", -1, any && at != Some(0), cx);
        let newer = step("diff-commit-newer", Icon::ChevronRight, "Newer commit (])", "This is the newest commit", 1, any && at != Some(last), cx);
        let quiet = || div().flex_none().text_color(c("dim"));
        Some(
            div()
                .debug_selector(|| "diff-commit-bar".to_owned())
                .flex()
                .flex_none()
                .items_center()
                .gap(z(8.0))
                .h(z(shell::BAR))
                .px(z(10.0))
                .border_b_1()
                .border_color(c("border"))
                .text_size(z(tokens::text::BODY))
                .child(div().flex().flex_none().gap(z(2.0)).child(older).child(newer))
                .children(self.commit_position().map(|text| quiet().child(text)))
                .when(commit.is_some_and(|c| c.merge), |d| {
                    let tip = "A merge, against its first parent: what it brought into the branch";
                    d.child(div().id("diff-commit-merge").flex_none().child(ui::chip("Merge", None, ui::Tone::Neutral)).tooltip(move |_, cx| cx.new(|_| ui::Tip(tip.into())).into()))
                })
                .child(div().flex_auto().min_w_0().truncate().child(self.commit_title(commit)))
                .children(self.shown_commit().map(|id| quiet().font_family(mono()).text_size(z(tokens::text::CAPTION)).child(short_id(id))))
                .children(commit.map(|commit| div().min_w_0().max_w(z(180.0)).truncate().text_color(c("dim")).text_size(z(tokens::text::DETAIL)).child(super::overview::commit_meta(commit))))
                .child(ui::Button::new("diff-whole-branch", "Whole branch", ui::ButtonKind::Secondary).compact().on_click(cx.listener(|this, _, _, cx| this.show_branch(cx)))),
        )
    }

    /// "Commit 3 of 12", counted from the branch's first commit. None for a commit with no place to count.
    pub(super) fn commit_position(&self) -> Option<String> {
        let at = self.commit_at().filter(|_| self.commits_of_branch)? + 1;
        let of = self.commits.len();
        // The oldest commits of a very long branch are not listed, so 1 is not its first.
        let cut = self.changes.as_ref().is_some_and(|c| c.more_commits);
        Some(if cut { format!("Commit {at} of the newest {of}") } else { format!("Commit {at} of {of}") })
    }

    fn commit_title(&self, commit: Option<&CommitInfo>) -> String {
        match commit {
            Some(commit) if commit.subject.is_empty() => "(no subject)".into(),
            Some(commit) => commit.subject.clone(),
            None if self.changes.is_none() => String::new(),
            None => "Not one of this branch's commits".into(),
        }
    }
}
