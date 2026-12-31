//! The Overview page, in place of the diff (Hayden, t-40xfkfof, t-mvpcev7h): the branch read like a pull request. The
//! wide column holds the branch's description, its commits and every agent review as GitHub-style threads, each with
//! the rows it is about; the facts column beside it holds the counts, the reviewers and Walk. The rail beside the page
//! already lists the files. Below `NARROW` the facts move into the page above the description, so neither column is
//! squeezed.

use super::*;

/// Below this width the facts column stacks into the page.
const NARROW: f32 = 720.0;
/// The most quoted rows a thread shows. A longer run shows its last rows, where the comment ends, as GitHub does.
/// Puts the rail under the middle of the review's agent mark.
const REVIEW_RAIL_INSET: f32 = 6.0;
const THREAD_ROWS: usize = 12;

/// The rows a thread embeds and their syntax colours.
#[derive(Clone, Default)]
pub(super) struct ThreadCode {
    pub(super) rows: Vec<Row>,
    pub(super) spans: Vec<Vec<(std::ops::Range<usize>, HighlightStyle)>>,
    /// Rows of the run left out above the ones shown.
    pub(super) hidden: usize,
}

/// Who made a commit and how long ago.
pub(super) fn commit_meta(commit: &CommitInfo) -> String {
    [commit.author.clone(), ui::time::ago_ms(commit.time * 1000)].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" \u{b7} ")
}

/// The words of a review's verdict, from its summary's "Verdict: ..." line.
pub(super) fn verdict(summary: &str) -> Option<String> {
    let rest = summary.split("Verdict:").nth(1)?;
    let words: String = rest.trim_start_matches(|c: char| c == '*' || c == '_' || c.is_whitespace()).chars().take_while(|c| c.is_ascii_uppercase() || *c == ' ').collect();
    let words = words.trim();
    let mut chars = words.chars();
    let first = chars.next()?;
    Some(first.to_string() + &chars.as_str().to_lowercase())
}

/// "Comment on lines +5 to +7" as pieces, each run of line numbers with the token that colours it, as GitHub writes it.
pub(super) fn range_words(comment: &Comment) -> Vec<(String, Option<&'static str>)> {
    if comment.kind != CommentKind::Lines {
        return vec![("Comment on the whole file".to_owned(), None)];
    }
    let mark = |(side, line): (Side, u32)| match side {
        Side::Additions => (format!("+{line}"), Some("git_added")),
        Side::Deletions => (format!("-{line}"), Some("git_removed")),
    };
    let (start, end) = (comment.start(), comment.end());
    if start == end { vec![("Comment on line ".to_owned(), None), mark(start)] } else { vec![("Comment on lines ".to_owned(), None), mark(start), (" to ".to_owned(), None), mark(end)] }
}

/// A heading of the page's own sections: Description, Commits.
fn page_heading(label: impl Into<SharedString>) -> Div {
    div().text_size(z(tokens::text::TITLE)).font_weight(FontWeight::SEMIBOLD).text_color(c("foreground")).child(label.into())
}

/// A heading of the facts column's sections. It reads as a title over its rows, whose labels are `dim` (Hayden: "Comparison"
/// read as one more row).
fn facts_heading(label: &'static str) -> Div {
    div().pb(z(4.0)).text_size(z(tokens::text::FIELD)).font_weight(FontWeight::SEMIBOLD).text_color(c("foreground")).child(label)
}

fn count_chip(count: usize) -> Div {
    div().flex_none().px(z(6.0)).rounded_full().bg(c("chip")).text_color(c("chip_foreground")).text_size(z(tokens::text::CAPTION)).child(count.to_string())
}

impl DiffView {
    /// The rows each thread embeds: the diff's own rows while they still read as the comment quoted them (both sides
    /// numbered), else the rows read back from the quote.
    pub(super) fn read_thread_code(&self) -> HashMap<String, ThreadCode> {
        let styles = ktrlr_shell::SyntaxStyles(crate::markdown::highlight::syntax_colors());
        let mut out = HashMap::new();
        for comment in self.reviews.iter().flat_map(|r| &r.open).flat_map(|r| &r.comments).filter(|c| c.parent.is_none() && c.kind == CommentKind::Lines) {
            let Some(path) = comment.path.as_deref() else { continue };
            let mut rows = self.live_rows(path, comment).unwrap_or_else(|| data::quote_rows(&comment.quote, comment.start()));
            let hidden = rows.len().saturating_sub(THREAD_ROWS);
            rows.drain(..hidden);
            let spans = stream::highlight_rows(path, &rows, &styles);
            out.insert(comment.id.clone(), ThreadCode { rows, spans, hidden });
        }
        out
    }

    fn live_rows(&self, path: &str, comment: &Comment) -> Option<Vec<Row>> {
        let diff = self.loaded.get(path).filter(|d| d.state == "text")?;
        let rows: Vec<&Row> = diff.hunks.iter().flat_map(|h| h.rows.iter()).collect();
        if data::span_quote(&rows, comment.start(), comment.end())? != comment.quote {
            return None;
        }
        let at = |(side, line): (Side, u32)| {
            rows.iter().position(|row| match side {
                Side::Additions => row.new_line == line,
                Side::Deletions => row.old_line == line,
            })
        };
        let (from, to) = (at(comment.start())?, at(comment.end())?);
        Some(rows[from..=to].iter().map(|r| (*r).clone()).collect())
    }

    /// Whether the diff has more to read on its Overview than on its first file: a description, a review or comments.
    pub(super) fn has_overview(state: &ReviewState) -> bool {
        state.description.is_some() || !state.open.is_empty() || state.draft.as_ref().is_some_and(|d| !d.comments.is_empty())
    }

    pub(super) fn overview_page(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let changes = self.changes.as_ref();
        let base = changes.map_or(Base::Branch, |c| c.resolved.base);
        let reviews: Vec<&data::Review> = self.reviews.as_ref().map(|r| r.open.iter().collect()).unwrap_or_default();
        let mine: Vec<usize> = (0..self.drafts.len()).filter(|&i| self.drafts[i].parent.is_none()).collect();
        let commits = self.described_commits();
        let narrow = self.overview_width.get() < z(NARROW);
        let subtitle = if base == Base::Branch { format!("{} into {}", crate::confirm::count(commits.len(), "commit"), self.against()) } else { base.about().to_owned() };
        let heading = div()
            .flex()
            .flex_col()
            .gap(z(4.0))
            .child(div().truncate().text_size(z(tokens::text::HEADING)).font_weight(FontWeight::SEMIBOLD).child(changes.map_or("Overview".to_owned(), |c| c.branch.clone())))
            .child(div().truncate().text_size(z(tokens::text::BODY)).text_color(c("dim")).child(subtitle));
        let empty = reviews.is_empty() && mine.is_empty();
        let main =
            div().id("diff-overview-main").flex_1().min_w_0().h_full().overflow_y_scroll().track_scroll(&self.overview_scroll).child(
                div()
                    .flex()
                    .flex_col()
                    .gap(z(24.0))
                    .max_w(z(860.0))
                    .px(z(if narrow { 16.0 } else { 28.0 }))
                    .pt(z(20.0))
                    .pb(z(40.0))
                    .child(heading)
                    .when(narrow, |d| {
                        d.child(
                            div()
                                .id("diff-overview-facts")
                                .debug_selector(|| "diff-overview-facts".to_owned())
                                .px(z(14.0))
                                .py(z(12.0))
                                .rounded(z(tokens::radius::LG))
                                .border_1()
                                .border_color(c("border"))
                                .child(self.facts_body(&reviews, mine.len(), cx)),
                        )
                    })
                    .children(self.overview_description(cx))
                    .when(!commits.is_empty(), |d| d.child(self.overview_commits(&commits, cx)))
                    .when(!reviews.is_empty() && !self.shows_branch(), |d| {
                        d.child(
                            div()
                                .text_size(z(tokens::text::BODY))
                                .text_color(c("muted"))
                                .child("Agents reviewed the branch against its base. Switch to the Branch comparison to see their comments in place."),
                        )
                    })
                    .children(reviews.iter().enumerate().map(|(i, review)| self.overview_review(i, review, cx)))
                    .when(!mine.is_empty(), |d| {
                        d.child(div().flex().flex_col().gap(z(8.0)).child(page_heading("Your comments")).children(
                            mine.iter().map(|&ix| if self.unplaced.contains(&ix) { self.draft_card(ix, true, cx).into_any_element() } else { self.overview_draft(ix, cx).into_any_element() }),
                        ))
                    })
                    .children(self.overview_earlier(cx))
                    .when(empty, |d| {
                        d.child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(z(4.0))
                                .px(z(16.0))
                                .py(z(14.0))
                                .rounded(z(tokens::radius::LG))
                                .border_1()
                                .border_dashed()
                                .border_color(c("border"))
                                .text_size(z(tokens::text::BODY))
                                .child(div().text_color(c("foreground")).child("No comments yet"))
                                .child(div().text_color(c("dim")).child("Comment on rows of the diff, or ask your agent to review this session.")),
                        )
                    }),
            );
        let width = self.overview_width.clone();
        let measure = canvas(
            move |bounds, window, _| {
                if width.get() != bounds.size.width {
                    width.set(bounds.size.width);
                    // A refresh asked for while the frame draws is dropped (`Window::refresh`).
                    window.on_next_frame(|window, _| window.refresh());
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_full();
        div()
            .id("diff-overview")
            .debug_selector(|| "diff-overview".to_owned())
            .relative()
            .flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(measure)
            .child(main)
            .when(!narrow, |d| d.child(self.overview_facts(&reviews, mine.len(), cx)))
    }

    /// The branch's description, as the newest agent review that wrote one has it, with how far behind the branch it is and Clear.
    fn overview_description(&self, cx: &mut Context<Self>) -> Option<Div> {
        let description = self.reviews.as_ref()?.description.as_ref()?;
        let who = if description.author.is_empty() { description.agent.clone() } else { description.author.clone() };
        let meta = [format!("by {who}"), ui::ago_long(&description.created_at), short_id(&description.head)].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" \u{b7} ");
        let stale = stale_note(description.standing, &short_id(&description.head));
        Some(
            div()
                .debug_selector(|| "diff-overview-description".to_owned())
                .flex()
                .flex_col()
                .gap(z(10.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(z(10.0))
                        .child(card::agent_mark(&description.agent))
                        .child(page_heading("Description"))
                        .child(div().flex_1().min_w_0().truncate().text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child(meta))
                        .child(ui::Button::new("diff-overview-description-clear", "Clear", ui::ButtonKind::Secondary).compact().on_click(cx.listener(|this, _, _, cx| this.clear_description(cx)))),
                )
                .children(stale.map(|(short, why)| {
                    div()
                        .id("diff-overview-description-stale")
                        .debug_selector(|| "diff-overview-description-stale".to_owned())
                        .flex()
                        .items_center()
                        .gap(z(6.0))
                        .text_size(z(tokens::text::BODY))
                        .text_color(c("muted"))
                        .tooltip(move |_, cx| cx.new(|_| ui::Tip(why.clone().into())).into())
                        .child(div().flex_none().size(z(6.0)).rounded_full().bg(c("warning")))
                        .child(short)
                }))
                .child(
                    div().px(z(18.0)).py(z(14.0)).rounded(z(tokens::radius::LG)).border_1().border_color(c("border")).child(self.markdown_sized(&description_key(description), tokens::text::FIELD)),
                ),
        )
    }

    /// The commits as their own section: one compact row each, a click on a row with a message body opens it.
    fn overview_commits(&self, commits: &[&CommitInfo], cx: &mut Context<Self>) -> Div {
        let open = !self.commits_folded;
        let header = div()
            .id("diff-overview-commits")
            .debug_selector(|| "diff-overview-commits".to_owned())
            .flex()
            .items_center()
            .gap(z(8.0))
            .cursor_pointer()
            .on_click(cx.listener(|this, _, _, cx| {
                this.commits_folded = !this.commits_folded;
                cx.notify();
            }))
            .child(ui::icon(if open { Icon::ChevronDown } else { Icon::ChevronRight }, 14.0, c("dim")))
            .child(page_heading("Commits"))
            .child(count_chip(commits.len()));
        div().flex().flex_col().gap(z(10.0)).child(header).when(open, |d| {
            d.child(
                div()
                    .flex()
                    .flex_col()
                    .rounded(z(tokens::radius::LG))
                    .border_1()
                    .border_color(c("border"))
                    .overflow_hidden()
                    .children(commits.iter().enumerate().map(|(i, commit)| self.overview_commit(i, commit, cx))),
            )
        })
    }

    fn overview_commit(&self, i: usize, commit: &CommitInfo, cx: &mut Context<Self>) -> Stateful<Div> {
        let selector = format!("diff-overview-commit-{i}");
        let has_body = !commit.body.is_empty();
        let open = has_body && self.open_commits.contains(&commit.id);
        let meta = commit_meta(commit);
        let (id, shown) = (commit.id.clone(), commit.id.clone());
        let row = div()
            .id(("diff-overview-commit-row", i))
            .flex()
            .items_center()
            .gap(z(10.0))
            .h(z(34.0))
            .px(z(12.0))
            .text_size(z(tokens::text::BODY))
            .when(has_body, |d| {
                d.cursor_pointer().hover(|s| s.bg(c("row_step"))).on_click(cx.listener(move |this, _, _, cx| {
                    if !this.open_commits.remove(&id) {
                        this.open_commits.insert(id.clone());
                    }
                    cx.notify();
                }))
            })
            .child(div().flex().flex_none().w(z(14.0)).when(has_body, |d| d.child(ui::icon(if open { Icon::ChevronDown } else { Icon::ChevronRight }, 12.0, c("dim")))))
            .child(div().flex_1().min_w_0().truncate().text_color(c("foreground")).child(if commit.subject.is_empty() { "(no subject)".to_owned() } else { commit.subject.clone() }))
            .child(
                div()
                    .id(("diff-overview-commit-id", i))
                    .debug_selector(move || format!("diff-overview-commit-id-{i}"))
                    .flex_none()
                    .font_family(mono())
                    .text_size(z(tokens::text::CAPTION))
                    .text_color(c("dim"))
                    .cursor_pointer()
                    .hover(|s| s.text_color(c("foreground")).underline())
                    .tooltip(|_, cx| cx.new(|_| ui::Tip("Show this commit's diff".into())).into())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.show_commit(shown.clone(), cx);
                    }))
                    .child(short_id(&commit.id)),
            )
            .child(div().flex_none().max_w(z(180.0)).truncate().text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child(meta));
        div()
            .id(("diff-overview-commit", i))
            .debug_selector(move || selector.clone())
            .flex()
            .flex_col()
            .when(i > 0, |d| d.border_t_1().border_color(c("border")))
            .child(row)
            .when(open, |d| d.child(div().pl(z(36.0)).pr(z(14.0)).pb(z(10.0)).text_color(c("muted")).child(self.markdown(&commit_key(commit)))))
    }

    /// The Overview's facts column: the comparison's counts, who reviewed it, the person's drafts and Walk. It resizes from its edge.
    fn overview_facts(&self, reviews: &[&data::Review], drafts: usize, cx: &mut Context<Self>) -> Stateful<Div> {
        self.overview_facts
            .panel("diff-overview-facts-edge", |v: &mut Self| &mut v.overview_facts, cx)
            .id("diff-overview-facts")
            .debug_selector(|| "diff-overview-facts".to_owned())
            .overflow_y_scroll()
            .child(div().px(z(16.0)).pt(z(20.0)).pb(z(24.0)).child(self.facts_body(reviews, drafts, cx)))
    }

    fn facts_body(&self, reviews: &[&data::Review], drafts: usize, cx: &mut Context<Self>) -> Div {
        let files = self.files();
        let (added, removed) = files.iter().fold((0u32, 0u32), |(a, d), f| (a + f.additions, d + f.deletions));
        let changes = self.changes.as_ref();
        let base = changes.map_or(Base::Branch, |c| c.resolved.base);
        let can_walk = self.shows_branch() && !self.cards.is_empty();
        let lines = div()
            .flex()
            .gap(z(6.0))
            .font_family(mono())
            .child(div().text_color(c(FileChange::Added.count_token(added))).child(format!("+{added}")))
            .child(div().text_color(c(FileChange::Deleted.count_token(removed))).child(format!("-{removed}")));
        let comparison = div()
            .flex()
            .flex_col()
            .child(fact("Branch", changes.map_or(String::new(), |c| c.branch.clone())))
            .child(if base == Base::Branch { fact("Into", self.against()) } else { fact("Showing", base.label()) })
            .when(base == Base::Branch, |d| d.child(fact("Commits", self.described_commits().len().to_string())))
            .child(fact("Files", files.len().to_string()))
            .child(fact("Lines", lines));
        let reviewers = div().flex().flex_col().children(reviews.iter().map(|review| {
            let by_severity = |severity: Severity| review.open_comments().filter(|c| c.severity.unwrap_or_default() == severity).count();
            let who = if review.author.is_empty() { review.agent.clone() } else { review.author.clone() };
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(z(6.0))
                .py(z(4.0))
                .text_size(z(tokens::text::BODY))
                .child(card::agent_mark(&review.agent))
                .child(div().min_w_0().truncate().child(who))
                .children(Severity::ALL.into_iter().filter(|s| by_severity(*s) > 0).map(|s| card::severity_pill(s, s.count_label(by_severity(s)))))
        }));
        let section = |first: bool, label: &'static str, body: AnyElement| {
            div().flex().flex_col().gap(z(2.0)).when(!first, |d| d.pt(z(16.0)).border_t_1().border_color(c("border"))).child(facts_heading(label)).child(body)
        };
        let quiet = |text: String| div().min_h(z(24.0)).flex().items_center().text_size(z(tokens::text::BODY)).text_color(c("dim")).child(text).into_any_element();
        div()
            .flex()
            .flex_col()
            .gap(z(16.0))
            .child(section(true, "Comparison", comparison.into_any_element()))
            .child(section(false, "Reviews", if reviews.is_empty() { quiet("None yet".into()) } else { reviewers.into_any_element() }))
            .child(section(false, "Your comments", quiet(if drafts == 0 { "None yet".into() } else { crate::confirm::count(drafts, "draft") })))
            .child(
                div()
                    .id("diff-walk-start")
                    .flex_none()
                    .when(!can_walk, |d| d.opacity(tokens::fade::DISABLED).tooltip(|_, cx| cx.new(|_| ui::Tip("Walk goes through the agents' comments in place, against the branch".into())).into()))
                    .child(ui::Button::new("diff-walk", "Walk", ui::ButtonKind::Secondary).kbd("w").grow().disabled(!can_walk).on_click(cx.listener(|this, _, _, cx| {
                        this.overview = false;
                        this.overview_settled = true;
                        this.start_walk(cx).ok();
                    }))),
            )
    }

    /// Earlier rounds, folded under one heading: the comments a later review from the same author replaced. They are history
    /// to read back, so they take no reply, resolve nothing and are not sent.
    fn overview_earlier(&self, cx: &mut Context<Self>) -> Option<Div> {
        let earlier = &self.reviews.as_ref()?.earlier;
        if earlier.is_empty() {
            return None;
        }
        let open = self.earlier_open;
        let header = div()
            .id("diff-overview-earlier")
            .debug_selector(|| "diff-overview-earlier".to_owned())
            .flex()
            .items_center()
            .gap(z(8.0))
            .cursor_pointer()
            .on_click(cx.listener(|this, _, _, cx| {
                this.earlier_open = !this.earlier_open;
                cx.notify();
            }))
            .child(ui::icon(if open { Icon::ChevronDown } else { Icon::ChevronRight }, 14.0, c("dim")))
            .child(page_heading("Earlier rounds"))
            .child(count_chip(earlier.iter().map(|r| r.comments.len()).sum()))
            .child(div().flex_1().min_w_0().truncate().text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child("Replaced by a later review from the same agent, not sent"));
        Some(div().flex().flex_col().gap(z(12.0)).child(header).when(open, |d| d.children(earlier.iter().map(|review| self.earlier_review(review)))))
    }

    fn earlier_review(&self, review: &data::Review) -> Div {
        let order = |c: &Comment| (c.path.as_ref().and_then(|p| self.files().iter().position(|f| &f.path == p)).unwrap_or(usize::MAX), c.kind != CommentKind::File, c.start_line, c.end_line);
        let mut comments: Vec<&Comment> = review.comments.iter().collect();
        comments.sort_by_key(|c| order(c));
        let who = if review.author.is_empty() { review.agent.clone() } else { review.author.clone() };
        let when = format!("reviewed {} \u{b7} {}", ui::ago_long(&review.created_at), short_id(&review.head));
        div()
            .flex()
            .flex_col()
            .gap(z(8.0))
            .opacity(tokens::fade::INACTIVE)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(z(8.0))
                    .child(card::agent_mark(&review.agent))
                    .child(div().flex_none().font_weight(FontWeight::SEMIBOLD).text_size(z(tokens::text::FIELD)).child(who))
                    .child(div().flex_1().min_w_0().truncate().text_size(z(tokens::text::BODY)).text_color(c("dim")).child(when)),
            )
            .children(comments.into_iter().map(|comment| self.earlier_comment(comment)))
    }

    fn earlier_comment(&self, comment: &Comment) -> Stateful<Div> {
        let selector = format!("diff-earlier-{}", comment.id);
        let outdated = comment.kind == CommentKind::Lines && comment.path.as_deref().is_some_and(|path| self.live_rows(path, comment).is_none());
        div()
            .id(SharedString::from(selector.clone()))
            .debug_selector(move || selector.clone())
            .flex()
            .flex_col()
            .rounded(z(tokens::radius::LG))
            .border_1()
            .border_color(c("border"))
            .overflow_hidden()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(z(8.0))
                    .h(z(36.0))
                    .px(z(12.0))
                    .bg(c("raised"))
                    .child(div().min_w_0().truncate().font_family(mono()).text_size(z(tokens::text::BODY)).child(comment.path.clone().unwrap_or_else(|| "the changes".to_owned())))
                    .child(card::severity_chip(comment.severity.unwrap_or_default()))
                    .when(outdated, |d| d.child(div().flex_none().text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child("lines changed"))),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .px(z(12.0))
                    .py(z(6.0))
                    .border_t_1()
                    .border_color(c("border"))
                    .text_size(z(tokens::text::BODY))
                    .text_color(c("muted"))
                    .children(range_words(comment).into_iter().map(|(text, token)| div().when_some(token, |d, t| d.font_family(mono()).text_color(c(t))).child(text))),
            )
            .child(div().px(z(12.0)).py(z(8.0)).border_t_1().border_color(c("border")).child(self.markdown(&earlier_key(comment))))
    }

    /// One agent review, as GitHub shows one: who reviewed and when, its verdict and summary, then each comment as a thread in
    /// walk order. A resolved thread folds to one line.
    fn overview_review(&self, i: usize, review: &data::Review, cx: &mut Context<Self>) -> Div {
        let order = |c: &Comment| (c.path.as_ref().and_then(|p| self.files().iter().position(|f| &f.path == p)).unwrap_or(usize::MAX), c.kind != CommentKind::File, c.start_line, c.end_line);
        let mut threads: Vec<&Comment> = review.comments.iter().filter(|c| c.parent.is_none() && matches!(c.status, CommentStatus::Open | CommentStatus::Dismissed)).collect();
        threads.sort_by_key(|c| order(c));
        let open: Vec<&&Comment> = threads.iter().filter(|c| c.status == CommentStatus::Open).collect();
        let by_severity = |severity: Severity| open.iter().filter(|c| c.severity.unwrap_or_default() == severity).count();
        let review_id = review.id.clone();
        let who = if review.author.is_empty() { review.agent.clone() } else { review.author.clone() };
        let when = format!("reviewed {} \u{b7} {}", ui::ago_long(&review.created_at), short_id(&review.head));
        let head_selector = format!("diff-overview-review-{i}");
        let rail_selector = format!("diff-overview-review-{i}-threads");
        div()
            .flex()
            .flex_col()
            .gap(z(8.0))
            .child(
                div()
                    .debug_selector(move || head_selector.clone())
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(z(8.0))
                    .child(card::agent_mark(&review.agent))
                    .child(div().flex_none().font_weight(FontWeight::SEMIBOLD).text_size(z(tokens::text::FIELD)).child(who))
                    .child(div().flex_1().min_w_0().truncate().text_size(z(tokens::text::BODY)).text_color(c("dim")).child(when))
                    .children(verdict(&review.summary).map(|v| ui::chip(v, None, ui::Tone::Neutral)))
                    .children(Severity::ALL.into_iter().filter(|s| by_severity(*s) > 0).map(|s| card::severity_pill(s, s.count_label(by_severity(s)))))
                    .child(card::dismiss_button(("diff-review-dismiss", i), cx.listener(move |this, _, _, cx| this.dismiss(Dismiss::Review(review_id.clone()), cx)))),
            )
            .child(
                // GitHub's timeline: the review's summary and threads hang off a rail under its mark, so the
                // review reads as one entry with its threads nested in it.
                div()
                    .debug_selector(move || rail_selector.clone())
                    .flex()
                    .flex_col()
                    .gap(z(12.0))
                    .ml(z(REVIEW_RAIL_INSET))
                    .pl(z(20.0))
                    .pb(z(4.0))
                    .border_l_2()
                    .border_color(c("border"))
                    .when(!review.summary.is_empty(), |d| d.child(self.markdown(&format!("rv:{}", review.id))))
                    .children(threads.into_iter().map(|comment| self.overview_thread(comment, review, cx))),
            )
    }

    /// One comment's thread: where it is, the rows it is about, the comment, its answers, and Reply and Resolve.
    /// The header and the line range open the comment in the diff. Resolve dismisses it, so it is not sent.
    fn overview_thread(&self, comment: &Comment, review: &data::Review, cx: &mut Context<Self>) -> Stateful<Div> {
        let id = comment.id.clone();
        let resolved = comment.status == CommentStatus::Dismissed;
        let folded = resolved && !self.open_resolved.contains(&id);
        let outdated = self.cards.iter().find(|c| c.comment.id == id).is_some_and(|c| c.outdated);
        let place = comment.path.clone().unwrap_or_else(|| "the changes".to_owned());
        let selector = format!("diff-overview-{id}");
        let header = div()
            .id(SharedString::from(format!("diff-overview-{id}-head")))
            .flex()
            .items_center()
            .gap(z(8.0))
            .h(z(36.0))
            .px(z(12.0))
            .bg(c("raised"))
            .cursor_pointer()
            .hover(|s| s.bg(c("row_step")))
            .on_click({
                let id = id.clone();
                cx.listener(move |this, _, _, cx| {
                    if resolved {
                        if !this.open_resolved.remove(&id) {
                            this.open_resolved.insert(id.clone());
                        }
                        cx.notify();
                    } else {
                        this.jump_to_comment(&id, cx);
                    }
                })
            })
            .when(resolved, |d| d.child(ui::icon(if folded { Icon::ChevronRight } else { Icon::ChevronDown }, 14.0, c("dim"))))
            .child(div().min_w_0().truncate().font_family(mono()).text_size(z(tokens::text::BODY)).text_color(c(if resolved { "muted" } else { "foreground" })).child(place))
            .when(!resolved, |d| d.child(card::severity_chip(comment.severity.unwrap_or_default())))
            .when(outdated && !resolved, |d| d.child(div().flex_none().text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child("lines changed")))
            .child(div().flex_1())
            .when(resolved, |d| {
                d.child(div().flex().flex_none().items_center().gap(z(4.0)).text_size(z(tokens::text::DETAIL)).text_color(c("dim")).child(ui::icon(Icon::Check, 12.0, c("dim"))).child("Resolved"))
            });
        let thread = div()
            .id(SharedString::from(selector.clone()))
            .debug_selector(move || selector.clone())
            .flex()
            .flex_col()
            .rounded(z(tokens::radius::LG))
            .border_1()
            .border_color(c("border"))
            .overflow_hidden()
            .child(header);
        if folded {
            return thread;
        }
        let range = {
            let id = id.clone();
            let selector = format!("diff-overview-{id}-lines");
            div()
                .id(SharedString::from(selector.clone()))
                .debug_selector(move || selector.clone())
                .flex()
                .flex_wrap()
                .px(z(12.0))
                .py(z(6.0))
                .border_t_1()
                .border_color(c("border"))
                .text_size(z(tokens::text::BODY))
                .text_color(c("muted"))
                .when(!resolved, |d| d.cursor_pointer().hover(|s| s.bg(c("row_step"))).on_click(cx.listener(move |this, _, _, cx| this.jump_to_comment(&id, cx))))
                .children(range_words(comment).into_iter().map(|(text, token)| div().when_some(token, |d, t| d.font_family(mono()).text_color(c(t))).child(text)))
        };
        let code = self.thread_code.get(&id).filter(|code| !code.rows.is_empty()).map(|code| {
            div()
                .flex()
                .flex_col()
                .border_t_1()
                .border_color(c("border"))
                .when(code.hidden > 0, |d| {
                    d.child(
                        div()
                            .pl(z(12.0))
                            .py(z(2.0))
                            .font_family(mono())
                            .text_size(z(tokens::text::DETAIL))
                            .text_color(c("dim"))
                            .child(format!("\u{22ef} {} earlier", crate::confirm::count(code.hidden, "line"))),
                    )
                })
                .children(code.rows.iter().zip(&code.spans).map(|(row, spans)| diff_row(row, spans.clone(), None, None, super::Flow::wrapped())))
        });
        let who = if review.author.is_empty() { review.agent.clone() } else { review.author.clone() };
        let replies: Vec<usize> = (0..self.drafts.len()).filter(|&i| self.drafts[i].parent.as_deref() == Some(id.as_str())).collect();
        let answers: Vec<&data::Reply> = self.reviews.iter().flat_map(|r| &r.replies).filter(|r| r.comment.parent.as_deref() == Some(id.as_str())).collect();
        let body = div()
            .flex()
            .flex_col()
            .gap(z(10.0))
            .px(z(12.0))
            .py(z(10.0))
            .border_t_1()
            .border_color(c("border"))
            .child(
                div().flex().items_start().gap(z(8.0)).child(div().pt(z(2.0)).child(card::agent_mark(&review.agent))).child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .gap(z(2.0))
                        .child(div().text_size(z(tokens::text::BODY)).font_weight(FontWeight::MEDIUM).text_color(c("muted")).child(who))
                        .child(self.markdown(&id)),
                ),
            )
            .children(answers.into_iter().map(|reply| self.thread_row(reply)))
            .children(replies.into_iter().map(|i| self.reply_row(i, cx)));
        let replying = matches!(self.composer.as_ref().map(|c| &c.purpose), Some(Purpose::Reply { parent }) if *parent == id);
        let footer = (!resolved).then(|| {
            let (reply_to, resolve) = (id.clone(), id.clone());
            div().flex().flex_wrap().items_center().gap(z(8.0)).px(z(12.0)).py(z(10.0)).border_t_1().border_color(c("border")).child(if replying {
                div().flex_1().min_w_0().child(self.composer_body(cx)).into_any_element()
            } else {
                div()
                    .flex()
                    .flex_1()
                    .min_w(z(160.0))
                    .gap(z(8.0))
                    .child(
                        div()
                            .id(SharedString::from(format!("diff-overview-{id}-reply")))
                            .debug_selector({
                                let id = id.clone();
                                move || format!("diff-overview-{id}-reply")
                            })
                            .flex()
                            .flex_1()
                            .items_center()
                            .h(z(28.0))
                            .px(z(10.0))
                            .rounded(z(tokens::radius::CONTROL))
                            .border_1()
                            .border_color(c("border"))
                            .cursor_text()
                            .text_size(z(tokens::text::BODY))
                            .text_color(c("dim"))
                            .hover(|s| s.border_color(c("focus")))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.reply_to(&reply_to, window, cx).ok();
                            }))
                            .child("Reply\u{2026}"),
                    )
                    .child(
                        ui::Button::new(SharedString::from(format!("diff-overview-{id}-resolve")), "Resolve", ui::ButtonKind::Secondary)
                            .compact()
                            .on_click(cx.listener(move |this, _, _, cx| this.dismiss(Dismiss::Comment(resolve.clone()), cx))),
                    )
                    .into_any_element()
            })
        });
        thread.child(range).children(code).child(body).children(footer)
    }

    /// A draft of the person's that the diff draws in place: on the Overview it opens there.
    fn overview_draft(&self, ix: usize, cx: &mut Context<Self>) -> Stateful<Div> {
        let comment = &self.drafts[ix];
        let place = comment.path.clone().unwrap_or_default();
        let selector = format!("diff-overview-{}", comment.id);
        div()
            .id(SharedString::from(selector.clone()))
            .debug_selector(move || selector.clone())
            .relative()
            .flex()
            .flex_col()
            .gap(z(4.0))
            .pl(z(16.0))
            .pr(z(12.0))
            .py(z(9.0))
            .rounded(z(tokens::radius::MD))
            .border_1()
            .border_color(c("border"))
            .cursor_pointer()
            .hover(|s| s.bg(c("row_step")))
            .child(div().absolute().left(z(5.0)).top(z(8.0)).bottom(z(8.0)).w(z(3.0)).rounded_full().bg(c("accent")))
            .child(
                div().flex().items_center().gap(z(8.0)).text_size(z(tokens::text::BODY)).child(div().min_w_0().truncate().font_family(mono()).text_color(c("muted")).child(place)).child(
                    div()
                        .flex_none()
                        .px(z(5.0))
                        .rounded(z(tokens::radius::SM))
                        .bg(c("chip"))
                        .text_color(c("chip_foreground"))
                        .font_family(mono())
                        .text_size(z(tokens::text::CAPTION))
                        .child(comment.lines_label()),
                ),
            )
            .child(self.markdown(&draft_key(comment)))
            .on_click(cx.listener(move |this, _, _, cx| this.jump_to_draft(ix, cx)))
    }
}

/// What the Overview says under a description written for an older or another commit: a line to read at a glance and the
/// tooltip that says what to do. None when it is for the branch's head, or the machine could not tell.
pub(super) fn stale_note(standing: Standing, commit: &str) -> Option<(String, String)> {
    match standing {
        Standing::Head | Standing::Unknown => None,
        Standing::Behind { commits } => {
            let newer = crate::confirm::count(commits as usize, "commit");
            Some((format!("Written for {commit}, {newer} behind"), format!("The branch has {newer} newer than {commit}. Clear it, or ask the agent to review the branch again.")))
        }
        Standing::Elsewhere => Some((
            format!("Written for {commit}, which is not in this branch's history"),
            "It is from another branch, or the branch was rebased or amended since. Clear it, or ask the agent to review the branch again.".to_owned(),
        )),
    }
}

/// The Markdown key of the branch's description.
pub(super) fn description_key(description: &data::Description) -> String {
    format!("desc:{}", description.review)
}

#[cfg(test)]
mod tests {
    use super::{range_words, stale_note, verdict};
    use crate::diff_view::data::{Comment, CommentKind, Side, Standing};

    #[test]
    fn a_stale_note_says_where_the_commit_stands() {
        assert_eq!(stale_note(Standing::Head, "7a42892"), None);
        assert_eq!(stale_note(Standing::Unknown, "7a42892"), None, "no word when the machine could not tell");
        assert_eq!(stale_note(Standing::Behind { commits: 1 }, "7a42892").unwrap().0, "Written for 7a42892, 1 commit behind");
        assert_eq!(stale_note(Standing::Behind { commits: 4 }, "7a42892").unwrap().0, "Written for 7a42892, 4 commits behind");
        assert_eq!(stale_note(Standing::Elsewhere, "7a42892").unwrap().0, "Written for 7a42892, which is not in this branch's history");
    }

    #[test]
    fn a_standing_reads_from_the_daemons_words_and_an_unknown_word_is_unknown() {
        let read = |v: serde_json::Value| serde_json::from_value::<Standing>(v).unwrap();
        assert_eq!(read(serde_json::json!({"at": "behind", "commits": 2})), Standing::Behind { commits: 2 });
        assert_eq!(read(serde_json::json!({"at": "elsewhere"})), Standing::Elsewhere);
        assert_eq!(read(serde_json::json!({"at": "someday"})), Standing::Unknown);
    }

    #[test]
    fn a_verdict_reads_from_the_summary_in_sentence_case() {
        assert_eq!(verdict("Two gaps. Verdict: REQUEST CHANGES.").as_deref(), Some("Request changes"));
        assert_eq!(verdict("Fine.\n\n**Verdict:** APPROVE -- ship it").as_deref(), Some("Approve"));
        assert_eq!(verdict("No verdict here."), None);
        assert_eq!(verdict("Verdict: maybe"), None);
    }

    #[test]
    fn a_range_reads_as_github_writes_it() {
        let lines =
            |start: (Side, u32), end: (Side, u32)| Comment { kind: CommentKind::Lines, start_side: Some(start.0), start_line: start.1, end_side: Some(end.0), end_line: end.1, ..Comment::default() };
        let text = |comment: &Comment| range_words(comment).into_iter().map(|(t, _)| t).collect::<String>();
        assert_eq!(text(&lines((Side::Additions, 37), (Side::Additions, 42))), "Comment on lines +37 to +42");
        assert_eq!(text(&lines((Side::Deletions, 4), (Side::Deletions, 4))), "Comment on line -4");
        assert_eq!(range_words(&lines((Side::Deletions, 4), (Side::Additions, 6)))[3], ("+6".to_owned(), Some("git_added")));
        assert_eq!(text(&Comment { kind: CommentKind::File, ..Comment::default() }), "Comment on the whole file");
    }
}
