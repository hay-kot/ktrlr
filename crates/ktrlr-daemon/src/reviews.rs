//! `review.*`: agent reviews of a session's diff, kept in `reviews.db` on the machine that holds the checkout.
//! The hub routes a `box/s-...` session here, so a review never lands on the wrong machine's store.

use std::path::Path;
use std::sync::Arc;

use gitdiff::{Base, FileState, GitError, Repo, Row, Side, Target, span_quote};
use ktrlr_ops::agent::reviews::{CommentInput, DraftKind, MAX_QUOTED_ROWS, NormalizedComment, ReviewClear, ReviewComment, ReviewCommentIn, ReviewSend, ReviewSendIn, ReviewSendOut, ReviewUncomment, ReviewUncommentIn, ReviewClearIn, ReviewClearOut, ReviewDismiss, ReviewDismissIn, ReviewList, ReviewListIn, ReviewListOut, ReviewPut, ReviewPutIn, ReviewReply, ReviewReplyIn, ReviewSeen, ReviewSeenIn, ReviewStateIn, ReviewStateOp, ReviewSummarize, ReviewSummarizeIn, ReviewSummarizeOut, ReviewViewed, ReviewViewedIn, DEFAULT_LIST_LIMIT, SUMMARY_AUTHOR};
use ktrlr_ops::core::machines::LOCAL;
use ktrlr_ops::core::terminals::SendText;
use ktrlr_proto::{ErrorKind, RpcError, Topic};
use reviews::{CommentKind, ListFilter, NewComment, NewDraftComment, NewReview, Review, ReviewError, ReviewState, feedback, outgoing};
use serde_json::{Value, json};
use sessions::view::Role;
use sessions::{Kind, Session};

use crate::agent_sessions::{agent_name, resolve, target};
use crate::terminals::{send_text, shown};
use crate::{Caller, Ctx, Inner, Router, State};

pub fn review_handlers(router: &mut Router) {
    // Free: git reads the diff with the state lock released. The store is written under the lock afterwards.
    router.bind_free::<ReviewPut>(|inner, caller, input| put(inner, caller, &input));
    router.bind::<ReviewList>(|ctx: &mut Ctx, input| list(ctx.state, &input));
    router.bind::<ReviewStateOp>(|ctx: &mut Ctx, input| state_of(ctx.state, &input));
    router.bind::<ReviewClear>(|ctx: &mut Ctx, input| clear(ctx.state, &input));
    router.bind::<ReviewDismiss>(|ctx: &mut Ctx, input| dismiss(ctx.state, &input));
    router.bind::<ReviewViewed>(|ctx: &mut Ctx, input| viewed(ctx.state, &input));
    // Free: a comment on lines reads the diff to quote them, and a send types into a terminal.
    router.bind_free::<ReviewComment>(|inner, _, input| comment(inner, &input));
    router.bind::<ReviewUncomment>(|ctx: &mut Ctx, input| uncomment(ctx.state, &input));
    router.bind_free::<ReviewSend>(|inner, _, input| send(inner, &input));
    router.bind::<ReviewReply>(|ctx: &mut Ctx, input| reply(ctx.state, &input));
    router.bind::<ReviewSeen>(|ctx: &mut Ctx, input| seen(ctx.state, &input));
    // Free: git reads the branch, and the prompt is typed into a terminal.
    router.bind_free::<ReviewSummarize>(|inner, _, input| summarize(inner, &input));
}

pub(crate) fn review_error(error: ReviewError) -> RpcError {
    match error {
        ReviewError::NotFound(message) => RpcError::new(ErrorKind::NotFound, message),
        ReviewError::Conflict(message) => RpcError::new(ErrorKind::Conflict, message),
        ReviewError::Invalid(message) => RpcError::new(ErrorKind::Invalid, message),
        ReviewError::TooNew => RpcError::new(ErrorKind::Unavailable, error.to_string()),
        ReviewError::Db(cause) => {
            tracing::error!(error = %cause, "review store failed");
            RpcError::new(ErrorKind::Internal, "internal error")
        }
    }
}

/// Tells subscribers that a session's reviews changed, with the counts the session tree shows. Published under the state lock, so an
/// event never reaches a client before the write it reports.
fn publish(state: &mut State, session: &str, review: Option<&str>) {
    match state.reviews.summary(session) {
        Ok(summary) => state.hub.publish(Topic::Reviews, "review.changed", json!({ "machine": LOCAL, "session": session, "review": review, "open": summary.open, "unseen": summary.unseen })),
        Err(e) => tracing::warn!(error = %e, "cannot read the review counts of a session"),
    }
}

/// The `reviews` snapshot: the summary of every live session that has something waiting.
pub(crate) fn snapshot(state: &State) -> Result<Vec<Value>, RpcError> {
    let summaries = state.reviews.summaries().map_err(review_error)?;
    Ok(summaries.into_iter().filter(|s| state.sessions.get(&s.session).is_ok()).filter_map(|s| serde_json::to_value(s).ok()).collect())
}

/// A deleted session keeps its reviews for `review.list --repo` and loses what only means something while it exists.
pub(crate) fn forget_session(state: &mut State, session: &str) {
    if let Err(e) = state.reviews.forget_session(session) {
        tracing::warn!(error = %e, "cannot forget the review marks of a deleted session");
    }
}

fn session_id(state: &State, reference: &str) -> Result<String, RpcError> {
    Ok(resolve(state, reference)?.id)
}

fn state_of(state: &mut State, input: &ReviewStateIn) -> Result<ReviewState, RpcError> {
    let session = session_id(state, &input.session)?;
    state.reviews.state(&session).map_err(review_error)
}

fn list(state: &mut State, input: &ReviewListIn) -> Result<ReviewListOut, RpcError> {
    // A session that is gone still has its history: its reference is then taken as the id.
    let session = input.session.as_deref().map(|reference| session_id(state, reference).unwrap_or_else(|_| reference.to_owned()));
    let filter = ListFilter {
        session,
        repo: input.repo.clone(),
        status: input.status.iter().map(|s| s.status()).collect(),
        author: input.author.clone(),
        limit: Some(input.limit.unwrap_or(DEFAULT_LIST_LIMIT)),
    };
    Ok(ReviewListOut { reviews: state.reviews.list(&filter).map_err(review_error)?, machines: Vec::new() })
}

fn clear(state: &mut State, input: &ReviewClearIn) -> Result<ReviewClearOut, RpcError> {
    let session = session_id(state, &input.session)?;
    let cleared = state.reviews.clear(&session, input.author.as_deref()).map_err(review_error)?;
    if cleared > 0 {
        publish(state, &session, None);
    }
    Ok(ReviewClearOut { machine: LOCAL.to_owned(), session, cleared })
}

fn dismiss(state: &mut State, input: &ReviewDismissIn) -> Result<ReviewState, RpcError> {
    let session = session_id(state, &input.session)?;
    let review = match (&input.comment, &input.review) {
        (Some(comment), _) => {
            state.reviews.dismiss_comment(&session, comment).map_err(review_error)?;
            None
        }
        (None, Some(review)) => {
            state.reviews.dismiss_review(&session, review).map_err(review_error)?;
            Some(review.as_str())
        }
        (None, None) => return Err(RpcError::new(ErrorKind::Invalid, "give exactly one of comment and review")),
    };
    publish(state, &session, review);
    state.reviews.state(&session).map_err(review_error)
}

fn viewed(state: &mut State, input: &ReviewViewedIn) -> Result<ReviewState, RpcError> {
    let session = session_id(state, &input.session)?;
    state.reviews.set_viewed(&session, input.path.trim(), &input.version, input.viewed).map_err(review_error)?;
    // Another pane of the same diff (another window, another app on the hub) shows the mark too.
    publish(state, &session, None);
    state.reviews.state(&session).map_err(review_error)
}

/// A person's comment on the diff the pane shows. Its rows are quoted from that diff now, as `put` quotes an agent's, so a
/// later edit of the file shows the comment as moved. A reply takes its file and lines from the agent comment it answers.
fn comment(inner: &Arc<Inner>, input: &ReviewCommentIn) -> Result<ReviewState, RpcError> {
    let text = input.text.trim().to_owned();
    if let Some(id) = &input.id {
        let mut state = inner.state();
        let session = session_id(&state, &input.session)?;
        state.reviews.edit_draft_comment(&session, id, &text).map_err(review_error)?;
        publish(&mut state, &session, None);
        return state.reviews.state(&session).map_err(review_error);
    }
    let session = resolve(&inner.state(), &input.session)?;
    let repo = Repo::new(checkout(&session)?);
    // A reply's lines are the agent comment's, which counts in the branch diff.
    let wanted = if input.parent.is_some() { Target { base: Base::Branch, ..Target::default() } } else { input.target.target() };
    let (changes, range) = repo.changes(&wanted).map_err(git_error)?;
    let mut new = NewDraftComment {
        session: session.id.clone(),
        repo: session.repo.clone(),
        head: changes.head.clone(),
        parent: input.parent.clone(),
        kind: input.kind.kind(),
        path: None,
        start: None,
        end: None,
        quote: String::new(),
        version: String::new(),
        text,
        target: changes.resolved.clone(),
    };
    if input.parent.is_none() && input.kind != DraftKind::Review {
        let path = input.path_text();
        if !changes.files.iter().any(|f| f.path == path) {
            return Err(RpcError::new(ErrorKind::Invalid, format!("{path} is not in the diff")));
        }
        let diff = repo.file_diffs(&range, &changes.files, std::slice::from_ref(&path)).into_iter().find(|d| d.path == path);
        let version = diff.as_ref().map(|d| d.version.clone()).unwrap_or_default();
        if let Some(read) = input.version.as_deref().filter(|v| !v.is_empty())
            && read != version
        {
            return Err(RpcError::new(ErrorKind::Conflict, format!("the diff of {path} changed since it was read; read it again and comment on the rows it shows now")));
        }
        if input.kind == DraftKind::Lines {
            let rows: Vec<Row> = diff.filter(|d| d.state == FileState::Text).map(|d| d.hunks.into_iter().flat_map(|h| h.rows).collect()).ok_or_else(|| {
                RpcError::new(ErrorKind::Invalid, format!("git shows no text diff for {path}; comment on the whole file with kind file"))
            })?;
            let (start, end) = input.span();
            let quote = span_quote(&rows, start, end).ok_or_else(|| RpcError::new(ErrorKind::Invalid, format!("{} of {path} is not a run of rows in the diff", span_label(start, end))))?;
            if quote.matches('\n').count() + 1 > MAX_QUOTED_ROWS {
                return Err(RpcError::new(ErrorKind::Invalid, format!("{} covers more than {MAX_QUOTED_ROWS} rows; comment on the whole file instead", span_label(start, end))));
            }
            (new.start, new.end, new.quote) = (Some(start), Some(end), quote);
        }
        (new.path, new.version) = (Some(path), version);
    }
    let mut state = inner.state();
    state.reviews.add_draft_comment(new).map_err(review_error)?;
    publish(&mut state, &session.id, None);
    state.reviews.state(&session.id).map_err(review_error)
}

/// An agent's answer in the thread of a comment. The comment comes back to the diff pane, so the event names its review.
fn reply(state: &mut State, input: &ReviewReplyIn) -> Result<ReviewState, RpcError> {
    let session = session_id(state, &input.session)?;
    let answer = state.reviews.add_agent_reply(&session, input.comment.trim(), input.text.trim()).map_err(review_error)?;
    publish(state, &session, Some(&answer.review));
    state.reviews.state(&session).map_err(review_error)
}

fn uncomment(state: &mut State, input: &ReviewUncommentIn) -> Result<ReviewState, RpcError> {
    let session = session_id(state, &input.session)?;
    state.reviews.delete_draft_comment(&session, &input.comment).map_err(review_error)?;
    publish(state, &session, None);
    state.reviews.state(&session).map_err(review_error)
}

/// Types the review into the agent the way `session.send` types text, then marks what it held as sent. A failure before the
/// text lands changes nothing and carries the text in `detail.text`, so the pane can offer it to copy.
fn send(inner: &Arc<Inner>, input: &ReviewSendIn) -> Result<ReviewSendOut, RpcError> {
    let (session, out) = {
        let state = inner.state();
        let session = session_id(&state, &input.session)?;
        let review = state.reviews.state(&session).map_err(review_error)?;
        (session, outgoing(&review, input.note.as_deref().unwrap_or("")))
    };
    if out.comments.is_empty() {
        return Err(RpcError::new(ErrorKind::Invalid, "there is no feedback to send: the draft is empty and no agent comment is open"));
    }
    let text = feedback(&out.comments);
    let undelivered = |e: RpcError| e.detail(json!({ "text": text }));
    let receiver = input.to.as_deref().unwrap_or(&session);
    let (_, name, address, _) = target(inner, receiver, input.terminal.as_deref()).map_err(undelivered)?;
    // The Enter after the text would answer the prompt, as in Hive.
    if shown(&inner.terminals.get(&address).map_err(undelivered)?).as_deref() == Some("blocked") {
        return Err(undelivered(RpcError::new(ErrorKind::Conflict, format!("{name} is waiting on a prompt; nothing typed"))));
    }
    send_text(inner.terminals.as_ref(), &address, &text, &SendText::default()).map_err(undelivered)?;
    let mut state = inner.state();
    if let Err(e) = state.reviews.mark_sent(&session, &out.draft, &out.agent) {
        tracing::error!(error = %e, "a sent review was not marked sent");
        return Err(RpcError::new(ErrorKind::Internal, format!("the review was typed into {name}, but marking it sent failed; the draft is kept, so a second send repeats it")));
    }
    publish(&mut state, &session, None);
    Ok(ReviewSendOut { machine: LOCAL.to_owned(), session, address, sent: out.comments.len() as u32, text })
}

/// Types the summarize prompt into the session's own agent. The agent writes the summary with `review.put`, so it lands in the
/// review store like any review and records the HEAD it read.
fn summarize(inner: &Arc<Inner>, input: &ReviewSummarizeIn) -> Result<ReviewSummarizeOut, RpcError> {
    let session = resolve(&inner.state(), &input.session)?;
    let (_, name, address, role) = target(inner, &session.id, None)?;
    if role != Role::Agent {
        return Err(RpcError::new(ErrorKind::Invalid, format!("session {} runs no agent to summarize its change", session.name)));
    }
    let against = branch_base(&session)?;
    if shown(&inner.terminals.get(&address)?).as_deref() == Some("blocked") {
        return Err(RpcError::new(ErrorKind::Conflict, format!("{name} is waiting on a prompt; nothing typed")));
    }
    let text = summary_prompt(&session.id, &against);
    send_text(inner.terminals.as_ref(), &address, &text, &SendText::default())?;
    Ok(ReviewSummarizeOut { machine: LOCAL.to_owned(), session: session.id, address, text })
}

/// What the session's branch is compared against, as `review.put` compares it, or why it has no branch to compare.
fn branch_base(session: &Session) -> Result<String, RpcError> {
    let (changes, _) = Repo::new(checkout(session)?).changes(&Target { base: Base::Branch, ..Target::default() }).map_err(git_error)?;
    if changes.resolved.base != Base::Branch {
        let why = changes.fallback.as_deref().unwrap_or("it is on the default branch, or git finds no merge base");
        return Err(RpcError::new(ErrorKind::Invalid, format!("session {} has no branch to compare against {}: {why}", session.name, or_default(&changes.default_branch, "the default branch"))));
    }
    Ok(or_default(&changes.default_branch, "the default branch").to_owned())
}

/// The prompt is fixed so every summary reads alike, and it forbids edits: the agent is mid-task in its own checkout.
fn summary_prompt(session: &str, against: &str) -> String {
    format!(
        "Summarize the change on this branch for a reviewer. Read it with `git log --oneline {against}..HEAD` and `git diff {against}...HEAD`. \
         Write Markdown, at most 8000 characters: what the change does and why in one or two sentences, then its main parts, \
         then what a reviewer should look at first. Do not change any file and do not comment on lines. Save it with:\n\n\
         ktrl review put --session {session} --author {SUMMARY_AUTHOR} --summary \"$(cat <<'EOF'\n<the summary>\nEOF\n)\""
    )
}

fn seen(state: &mut State, input: &ReviewSeenIn) -> Result<ReviewState, RpcError> {
    let session = session_id(state, &input.session)?;
    let before = state.reviews.state(&session).map_err(review_error)?;
    state.reviews.mark_seen(&session).map_err(review_error)?;
    // Only a change of `unseen` is news: the pane calls this on every open, and an event per open would wake every client.
    if before.unseen {
        publish(state, &session, None);
    }
    state.reviews.state(&session).map_err(review_error)
}

/// The folder of a session's checkout, or why a review of it makes no sense.
fn checkout(session: &Session) -> Result<&Path, RpcError> {
    let invalid = |why: String| RpcError::new(ErrorKind::Invalid, why);
    if session.kind == Kind::Chat {
        return Err(invalid("a chat has no checkout to review".to_owned()));
    }
    let path = Path::new(&session.path);
    if session.path.trim().is_empty() || !path.is_dir() {
        return Err(invalid(format!("session {} has no checkout to review", session.name)));
    }
    Ok(path)
}

fn git_error(e: GitError) -> RpcError {
    match e {
        GitError::NotARepository => RpcError::new(ErrorKind::Conflict, "the session's checkout is no git repository"),
        GitError::Timeout => RpcError::new(ErrorKind::Unavailable, "git did not finish in time"),
        GitError::Git(message) => RpcError::new(ErrorKind::Internal, message),
        GitError::Io(message) => RpcError::new(ErrorKind::Unavailable, format!("cannot run git: {message}")),
    }
}

/// The session a put reviews: the one named, else the caller's own. A caller's own session is taken only when its
/// `KTRLR_TOKEN` proved it, because the review records who wrote it.
fn target_session(inner: &Arc<Inner>, caller: Option<&Caller>, input: &ReviewPutIn) -> Result<Session, RpcError> {
    let state = inner.state();
    match (&input.session, caller) {
        (Some(reference), _) => resolve(&state, reference),
        (None, Some(caller)) if caller.verified && caller.foreign_machine.is_none() => resolve(&state, &caller.id),
        _ => Err(RpcError::new(ErrorKind::Invalid, "name the session: this caller is not a session proved by KTRLR_TOKEN").hint("ktrl review put --session <session>")),
    }
}

/// Who wrote the review, as far as this daemon can prove: a caller that proved its session on this machine gives its agent and
/// its session. Anyone else gets only the label they typed (a call forwarded from another machine carries no caller).
fn authorship(inner: &Arc<Inner>, caller: Option<&Caller>, input: &ReviewPutIn) -> (String, Option<String>) {
    let proven = caller.filter(|c| c.verified && c.foreign_machine.is_none()).and_then(|c| resolve(&inner.state(), &c.id).ok());
    match proven {
        Some(session) => (session.launch.agent.as_deref().map(|command| agent_name(command).to_lowercase()).unwrap_or_else(|| input.agent_text()), Some(session.id)),
        None => (input.agent_text(), None),
    }
}

fn put(inner: &Arc<Inner>, caller: Option<&Caller>, input: &ReviewPutIn) -> Result<Review, RpcError> {
    let session = target_session(inner, caller, input)?;
    let dir = checkout(&session)?;
    let repo = Repo::new(dir);
    let (changes, range) = repo.changes(&Target { base: Base::Branch, ..Target::default() }).map_err(git_error)?;
    if changes.resolved.base != Base::Branch {
        let why = changes.fallback.as_deref().unwrap_or("it is on the default branch, or git finds no merge base");
        return Err(RpcError::new(ErrorKind::Invalid, format!("session {} has no branch to compare against {}: {why}", session.name, or_default(&changes.default_branch, "the default branch"))));
    }
    let against = or_default(&changes.default_branch, "the default branch");

    let comments: Vec<(NormalizedComment, usize)> = input.comments.iter().map(CommentInput::normalized).zip(1..).collect();
    let changed: Vec<&str> = changes.files.iter().map(|f| f.path.as_str()).collect();
    let mut problems: Vec<String> = comments
        .iter()
        .filter(|(c, _)| !changed.contains(&c.path.as_str()))
        .map(|(c, n)| format!("comment {n} ({}): the file is not in the branch diff against {against}", c.path))
        .collect();

    let mut line_paths: Vec<String> = comments.iter().filter(|(c, _)| c.kind == CommentKind::Lines).map(|(c, _)| c.path.clone()).collect();
    line_paths.sort();
    line_paths.dedup();
    let diffs = repo.file_diffs(&range, &changes.files, &line_paths);
    let rows_of = |path: &str| -> Option<(String, Vec<Row>)> {
        let diff = diffs.iter().find(|d| d.path == path && d.state == FileState::Text)?;
        Some((diff.version.clone(), diff.hunks.iter().flat_map(|h| h.rows.iter().cloned()).collect()))
    };

    let mut stored = Vec::with_capacity(comments.len());
    // A file outside the diff was already listed as a problem; the rest are still checked, so one reply lists every problem.
    for (comment, number) in comments.iter().filter(|(c, _)| changed.contains(&c.path.as_str())) {
        let label = format!("comment {number} ({})", comment.path);
        match comment.kind {
            CommentKind::File => stored.push(new_comment(comment, None, String::new(), String::new())),
            _ => {
                let Some((version, rows)) = rows_of(&comment.path) else {
                    problems.push(format!("{label}: git shows no text diff for this file; comment on the whole file with kind file"));
                    continue;
                };
                let (start, end) = comment.span.expect("a lines comment has a span");
                let Some(quote) = span_quote(&rows, start, end) else {
                    problems.push(format!("{label}: {} is not a run of rows in the branch diff; comment on changed or context lines, or on the whole file with kind file", span_label(start, end)));
                    continue;
                };
                if quote.matches('\n').count() + 1 > MAX_QUOTED_ROWS {
                    problems.push(format!("{label}: {} covers more than {MAX_QUOTED_ROWS} rows; comment on the whole file instead", span_label(start, end)));
                    continue;
                }
                stored.push(new_comment(comment, Some((start, end)), quote, version));
            }
        }
    }
    if !problems.is_empty() {
        return Err(RpcError::new(ErrorKind::Invalid, problems.join("\n")));
    }

    let (agent, author_session) = authorship(inner, caller, input);
    let author = input.author_text().map(str::to_owned).unwrap_or_else(|| if agent.is_empty() { "agent".to_owned() } else { agent.clone() });
    let new = NewReview { session: session.id.clone(), repo: session.repo.clone(), author, agent, author_session, head: changes.head.clone(), target: changes.resolved.clone(), summary: input.summary_text().to_owned(), comments: stored };
    let mut state = inner.state();
    if new.author == SUMMARY_AUTHOR {
        state.reviews.clear(&session.id, Some(SUMMARY_AUTHOR)).map_err(review_error)?;
    }
    let review = state.reviews.insert_agent_review(new).map_err(review_error)?;
    publish(&mut state, &session.id, Some(&review.id));
    Ok(review)
}

fn new_comment(comment: &NormalizedComment, span: Option<((Side, u32), (Side, u32))>, quote: String, version: String) -> NewComment {
    NewComment {
        kind: comment.kind,
        path: Some(comment.path.clone()),
        start: span.map(|(start, _)| start),
        end: span.map(|(_, end)| end),
        quote,
        version,
        text: comment.text.clone(),
        severity: comment.severity,
    }
}

/// `L4`, `old L4-6`, `L4 to old L9`: how a run reads in a problem.
fn span_label(start: (Side, u32), end: (Side, u32)) -> String {
    let old = |side: Side| if side == Side::Deletions { "old " } else { "" };
    if start.0 != end.0 {
        format!("{}L{} to {}L{}", old(start.0), start.1, old(end.0), end.1)
    } else if start.1 == end.1 {
        format!("{}L{}", old(start.0), start.1)
    } else {
        format!("{}L{}-{}", old(start.0), start.1, end.1)
    }
}

fn or_default<'a>(text: &'a str, fallback: &'a str) -> &'a str {
    if text.is_empty() { fallback } else { text }
}
