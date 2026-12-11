//! `review.publish`: the person's draft comments as one GitHub review on the pull request of the session's branch.
//!
//! GitHub takes an inline comment only on a row of the pull request's own diff at its head commit, and ktrlr's diff is against the default
//! branch of a checkout that may be ahead of what was pushed. So the daemon reads the pull request and its diff through `gh` first, places each
//! comment by the rows it quoted, and puts the ones that do not fit in the review's body. `gh` runs on the session's machine with its login.

use std::sync::{Arc, Mutex};

use gitdiff::{Hunk, PatchFile, Side, parse_files, span_quote};
use ktrlr_ops::agent::reviews::{
    DiffSide, OutsideReason, PublishEvent, PublishFile, PublishInline, PublishOutside, PublishPull, PublishRequest, PublishSkipped, ReviewPublishIn, ReviewPublishOut, SkipReason,
};
use ktrlr_ops::core::machines::LOCAL;
use ktrlr_proto::{ErrorKind, RpcError};
use reviews::{AuthorKind, Comment, CommentKind, NewPost, PostTarget, Postable};
use serde_json::{Value, json};
use sessions::git;

use crate::agent_sessions::{forge_of, resolve};
use crate::errors::store_error;
use crate::forge::{Forge, github_branch};
use crate::github::{ApiCall, api};
use crate::repo_info;
use crate::reviews::{checkout, publish};
use crate::{Inner, lock};

/// A pull request's diff is a few MiB at the most GitHub serves; a larger answer is not one.
const MAX_DIFF: usize = 32 << 20;
const MAX_JSON: usize = 8 << 20;
const FALLBACK_BODY: &str = "See inline comments.";
const OUTSIDE_HEADING: &str = "### Comments outside the diff";

/// Two posts must not interleave: the second would read the comments as not posted yet and send them again.
static POSTING: Mutex<()> = Mutex::new(());

const ADD_THREAD: &str = "mutation($input: AddPullRequestReviewThreadInput!) { addPullRequestReviewThread(input: $input) { thread { id } } }";

pub(crate) fn publish_review(inner: &Arc<Inner>, input: &ReviewPublishIn) -> Result<ReviewPublishOut, RpcError> {
    let _posting = (!input.dry_run).then(|| lock(&POSTING));
    let (session, candidates) = {
        let state = inner.state();
        let session = resolve(&state, &input.session)?;
        let candidates = match input.comments.as_deref() {
            None => state.reviews.draft_comments(&session.id),
            Some([]) => Ok(Vec::new()),
            Some(ids) => state.reviews.session_comments(&session.id, &bare_ids(ids)),
        }
        .map_err(store_error)?;
        (session, candidates)
    };
    let dir = checkout(&session)?;
    let forges = lock(&inner.config).forges.clone();
    let (forge, host, remote_url) = forge_of(&session, &forges).ok_or_else(|| unsupported("the forge of the checkout's remote"))?;
    if forge != Forge::GitHub {
        return Err(unsupported(&format!("{forge:?} ({host})")));
    }
    let branch =
        git::branch(dir).ok_or_else(|| RpcError::new(ErrorKind::Invalid, format!("session {} is on a detached HEAD, so it has no pull request", session.name)).hint("check out the branch first"))?;
    let (_, branch_ref) = github_branch(&host, &remote_url, &branch).ok_or_else(|| RpcError::new(ErrorKind::Invalid, format!("the remote {remote_url:?} names no owner and repository")))?;
    let repo = format!("{}/{}", branch_ref.owner, branch_ref.name);

    let gh = &inner.options.gh_program;
    let read = |call: ApiCall| api(gh, &host, &call).map_err(|e| RpcError::new(ErrorKind::Unavailable, e).hint(format!("gh auth login --hostname {host}")));
    let list = format!("repos/{repo}/pulls?head={}:{}&state=open", branch_ref.owner, encode(&branch));
    let found = read(ApiCall { method: "GET", endpoint: &list, accept: None, body: None, max_answer: MAX_JSON })?;
    let pull = open_pull(&found, &host, &repo)?
        .ok_or_else(|| RpcError::new(ErrorKind::NotFound, format!("branch {branch} has no open pull request on {repo}")).hint("push the branch and open a pull request first"))?;
    let diff_path = format!("repos/{repo}/pulls/{}", pull.number);
    let diff_text = read(ApiCall { method: "GET", endpoint: &diff_path, accept: Some("application/vnd.github.diff"), body: None, max_answer: MAX_DIFF })?;
    let diff = PrDiff { files: parse_files(&diff_text) };

    let (local_head, unpushed) = local_position(&session.path, &pull.head_sha);
    let target = PostTarget { forge: "github".to_owned(), host: host.clone(), repo: repo.clone(), pr: pull.number as i64 };
    let ids: Vec<String> = candidates.iter().map(|c| c.comment.id.clone()).collect();
    let posted_before = inner.state().reviews.posted(&target, &ids).map_err(store_error)?;
    let fresh: Vec<Postable> = candidates.into_iter().filter(|c| !posted_before.contains(&c.comment.id)).collect();

    let plan = Plan::of(&diff, &fresh);
    let user_body = input.body.as_deref().map(str::trim).unwrap_or_default();
    if plan.is_empty() && user_body.is_empty() && input.event != PublishEvent::Approve {
        let mut why = Vec::new();
        if !posted_before.is_empty() {
            why.push(format!("{} comment(s) are on pull request #{} already", posted_before.len(), pull.number));
        }
        if !plan.skipped.is_empty() {
            why.push("a reply never goes to GitHub".to_owned());
        }
        if why.is_empty() {
            why.push("there is no comment to post".to_owned());
        }
        return Err(RpcError::new(ErrorKind::Invalid, "nothing to post").hint(why.join("; ")));
    }
    let body = plan.body(user_body, input.event);
    let head_sha = pull.head_sha.clone();
    let review = Review { repo: &repo, number: pull.number, head_sha: &head_sha, body: &body, event: input.event, plan: &plan };

    let mut out = ReviewPublishOut {
        machine: LOCAL.to_owned(),
        session: session.id.clone(),
        head_differs: local_head != pull.head_sha,
        local_head,
        unpushed,
        inline: plan.inline.iter().map(|(inline, _)| inline.clone()).collect(),
        files: plan.files.iter().map(|(file, _)| file.clone()).collect(),
        outside: plan.outside.iter().map(|(outside, _)| outside.clone()).collect(),
        skipped: plan.skipped.clone(),
        in_body: plan.review_texts.iter().map(|(id, _)| id.clone()).collect(),
        posted_before,
        body: body.clone(),
        event: input.event,
        requests: Vec::new(),
        dry_run: input.dry_run,
        review_url: None,
        pr: pull,
    };
    if input.dry_run {
        out.requests = review.requests("<review id>", "<review node id>");
        return Ok(out);
    }
    let posted = review.post(gh, &host)?;
    out.requests = posted.requests;
    out.review_url = posted.url;

    let record: Vec<NewPost> = plan
        .comment_ids()
        .into_iter()
        .map(|comment| NewPost {
            remote_id: posted.threads.iter().find(|(id, _)| *id == comment).map(|(_, thread)| thread.clone()),
            comment,
            review_id: posted.review_id,
            commit: out.pr.head_sha.clone(),
        })
        .collect();
    let mut state = inner.state();
    state.reviews.record_posts(&target, &record).map_err(|e| {
        tracing::error!(error = %e, "a posted review was not recorded");
        RpcError::new(ErrorKind::Internal, format!("the review is on GitHub ({}), but recording it failed; posting again repeats its comments", out.review_url.as_deref().unwrap_or("no link")))
    })?;
    publish(&mut state, &session.id, None);
    Ok(out)
}

fn unsupported(what: &str) -> RpcError {
    RpcError::new(ErrorKind::Unsupported, format!("posting a review needs a GitHub PR; {what} is not supported yet"))
}

/// The ids as a machine knows them: a hub forwards `box/rc-1` as `rc-1`, and a caller on the hub's own machine may name `local/rc-1`.
fn bare_ids(ids: &[String]) -> Vec<String> {
    let mut bare: Vec<String> = Vec::new();
    for id in ids {
        let id = id.trim().rsplit('/').next().unwrap_or_default().to_owned();
        if !bare.contains(&id) {
            bare.push(id);
        }
    }
    bare
}

/// A branch name as one query value: `/` stays, since GitHub reads `head=owner:feature/x` as it is.
fn encode(branch: &str) -> String {
    branch.bytes().fold(String::new(), |mut out, byte| {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => out.push(byte as char),
            _ => out.push_str(&format!("%{byte:02X}")),
        }
        out
    })
}

fn open_pull(answer: &str, host: &str, repo: &str) -> Result<Option<PublishPull>, RpcError> {
    let pulls: Value = serde_json::from_str(answer).map_err(|e| RpcError::new(ErrorKind::Unavailable, format!("GitHub's list of pull requests is not JSON: {e}")))?;
    let Some(first) = pulls.as_array().and_then(|pulls| pulls.first()) else { return Ok(None) };
    let text = |value: &Value| value.as_str().map(str::to_owned);
    let read = || {
        Some(PublishPull {
            number: first["number"].as_u64()?,
            url: text(&first["html_url"])?,
            host: host.to_owned(),
            repo: repo.to_owned(),
            base_ref: text(&first["base"]["ref"])?,
            head_sha: text(&first["head"]["sha"])?,
        })
    };
    read().map(Some).ok_or_else(|| RpcError::new(ErrorKind::Unavailable, "GitHub's pull request has no number, head or base"))
}

/// The checkout's HEAD, and how many of its commits the pull request's head lacks. None when the checkout does not have that head.
fn local_position(path: &str, pushed: &str) -> (String, Option<u32>) {
    let head = repo_info::git(path, &["rev-parse", "HEAD"]).filter(|(ok, _, _)| *ok).map(|(_, out, _)| out.trim().to_owned()).unwrap_or_default();
    let has_pushed = repo_info::git(path, &["cat-file", "-e", &format!("{pushed}^{{commit}}")]).is_some_and(|(ok, _, _)| ok);
    let unpushed = has_pushed.then(|| repo_info::git(path, &["rev-list", "--count", &format!("{pushed}..HEAD")])).flatten().filter(|(ok, _, _)| *ok).and_then(|(_, out, _)| out.trim().parse().ok());
    (head, unpushed)
}

/// The files of the pull request's diff.
pub(crate) struct PrDiff {
    pub files: Vec<PatchFile>,
}

impl PrDiff {
    fn file(&self, path: &str) -> Option<&PatchFile> {
        self.files.iter().find(|file| file.path == path)
    }
}

/// What each selected comment becomes. A comment is in exactly one of the lists.
#[derive(Debug, Default)]
pub(crate) struct Plan {
    pub inline: Vec<(PublishInline, String)>,
    pub files: Vec<(PublishFile, String)>,
    /// The id and text of each review-kind comment, for the body.
    pub review_texts: Vec<(String, String)>,
    /// With the block that goes in the body.
    pub outside: Vec<(PublishOutside, String)>,
    pub skipped: Vec<PublishSkipped>,
}

impl Plan {
    pub(crate) fn of(diff: &PrDiff, comments: &[Postable]) -> Plan {
        let mut plan = Plan::default();
        for postable in comments {
            let comment = &postable.comment;
            let id = comment.id.clone();
            if comment.parent.is_some() {
                plan.skipped.push(PublishSkipped { comment: id, reason: SkipReason::Reply });
                continue;
            }
            let text = voiced(postable);
            let path = comment.path.as_deref().map(str::to_owned);
            let outside = |reason| PublishOutside { comment: comment.id.clone(), path: path.clone(), start_line: comment.start_line, end_line: comment.end_line, reason };
            match (comment.kind, path.as_deref()) {
                (CommentKind::Review, _) => plan.review_texts.push((id, text)),
                (CommentKind::File, Some(path)) if diff.file(path).is_some() => plan.files.push((PublishFile { comment: id, path: path.to_owned() }, text)),
                (CommentKind::File, Some(_)) => {
                    let block = outside_block(comment, &text);
                    plan.outside.push((outside(OutsideReason::FileNotInDiff), block));
                }
                (CommentKind::Lines, Some(path)) => match place(diff, path, comment) {
                    Ok(inline) => plan.inline.push((inline, text)),
                    Err(reason) => {
                        let block = outside_block(comment, &text);
                        plan.outside.push((outside(reason), block));
                    }
                },
                _ => {
                    let block = outside_block(comment, &text);
                    plan.outside.push((outside(OutsideReason::NotALine), block));
                }
            }
        }
        plan
    }

    fn is_empty(&self) -> bool {
        self.inline.is_empty() && self.files.is_empty() && self.review_texts.is_empty() && self.outside.is_empty()
    }

    /// Every comment that goes in the review.
    fn comment_ids(&self) -> Vec<String> {
        let inline = self.inline.iter().map(|(c, _)| c.comment.clone());
        let files = self.files.iter().map(|(c, _)| c.comment.clone());
        let reviews = self.review_texts.iter().map(|(id, _)| id.clone());
        let outside = self.outside.iter().map(|(c, _)| c.comment.clone());
        inline.chain(files).chain(reviews).chain(outside).collect()
    }

    /// The user's summary, the review-kind comments, then the comments that did not fit the diff. GitHub refuses an empty body on a
    /// comment or a change request.
    pub(crate) fn body(&self, user: &str, event: PublishEvent) -> String {
        let mut parts: Vec<String> = Vec::new();
        if !user.is_empty() {
            parts.push(user.to_owned());
        }
        parts.extend(self.review_texts.iter().map(|(_, text)| text.clone()));
        if !self.outside.is_empty() {
            let blocks: Vec<&str> = self.outside.iter().map(|(_, block)| block.as_str()).collect();
            parts.push(format!("{OUTSIDE_HEADING}\n\n{}", blocks.join("\n\n")));
        }
        if parts.is_empty() && matches!(event, PublishEvent::Comment | PublishEvent::RequestChanges) {
            return FALLBACK_BODY.to_owned();
        }
        parts.join("\n\n")
    }
}

/// The comment's words, with whose they are when an agent wrote them.
fn voiced(postable: &Postable) -> String {
    let text = postable.comment.text.trim();
    if postable.author_kind != AuthorKind::Agent {
        return text.to_owned();
    }
    let who = if postable.agent.is_empty() { postable.author.as_str() } else { postable.agent.as_str() };
    match postable.comment.severity {
        Some(severity) => format!("{who} ({}): {text}", severity.as_str()),
        None => format!("{who}: {text}"),
    }
}

fn github_side(side: Side) -> DiffSide {
    match side {
        Side::Additions => DiffSide::Right,
        Side::Deletions => DiffSide::Left,
    }
}

/// An inline comment's place in the pull request's diff, when the rows it quoted are there as they were written.
fn place(diff: &PrDiff, path: &str, comment: &Comment) -> Result<PublishInline, OutsideReason> {
    let file = diff.file(path).ok_or(OutsideReason::FileNotInDiff)?;
    let start = (comment.start_side.unwrap_or(Side::Additions), comment.start_line);
    let end = (comment.end_side.unwrap_or(start.0), comment.end_line);
    // A run must sit in one hunk: GitHub refuses a comment whose first and last line are in different ones.
    let quotes: Vec<String> = file.hunks.iter().filter_map(|hunk: &Hunk| span_quote(&hunk.rows, start, end)).collect();
    if quotes.is_empty() {
        return Err(OutsideReason::NotInDiff);
    }
    if !quotes.contains(&comment.quote) {
        return Err(OutsideReason::Changed);
    }
    let run = comment.quote.contains('\n');
    Ok(PublishInline { comment: comment.id.clone(), path: path.to_owned(), line: end.1, side: github_side(end.0), start_line: run.then_some(start.1), start_side: run.then(|| github_side(start.0)) })
}

/// A comment that goes in the body: where it was, the rows it quoted, then its words.
fn outside_block(comment: &Comment, text: &str) -> String {
    let mut block = String::new();
    if let Some(path) = comment.path.as_deref() {
        block.push_str(&format!("**{path}**{}\n\n", lines_label(comment)));
    }
    if !comment.quote.is_empty() {
        let fence = "`".repeat(longest_backtick_run(&comment.quote).max(2) + 1);
        block.push_str(&format!("{fence}diff\n{}\n{fence}\n\n", comment.quote));
    }
    block.push_str(text);
    block
}

fn lines_label(comment: &Comment) -> String {
    if comment.kind != CommentKind::Lines || comment.start_line == 0 {
        return String::new();
    }
    let old = |side: Option<Side>| if side == Some(Side::Deletions) { "old " } else { "" };
    let (from, to) = (comment.start_line, comment.end_line);
    if (comment.start_side, from) == (comment.end_side, to) || to == 0 {
        format!(" (line {}{from})", old(comment.start_side))
    } else if comment.start_side == comment.end_side {
        format!(" (lines {}{from}-{to})", old(comment.start_side))
    } else {
        format!(" (lines {}{from} to {}{to})", old(comment.start_side), old(comment.end_side))
    }
}

fn longest_backtick_run(text: &str) -> usize {
    text.split(|c| c != '`').map(str::len).max().unwrap_or(0)
}

/// The calls that post a plan, for a dry run and for the real post alike.
struct Review<'a> {
    repo: &'a str,
    number: u64,
    head_sha: &'a str,
    body: &'a str,
    event: PublishEvent,
    plan: &'a Plan,
}

impl Review<'_> {
    fn reviews_path(&self) -> String {
        format!("repos/{}/pulls/{}/reviews", self.repo, self.number)
    }

    /// A pending review (no `event`) that holds the inline comments. File threads join it, then the event submits it.
    fn create(&self) -> PublishRequest {
        let comments: Vec<Value> = self
            .plan
            .inline
            .iter()
            .map(|(inline, text)| {
                let mut comment = json!({ "path": inline.path, "body": text, "line": inline.line, "side": inline.side });
                if let (Some(line), Some(side)) = (inline.start_line, inline.start_side) {
                    comment["start_line"] = json!(line);
                    comment["start_side"] = json!(side);
                }
                comment
            })
            .collect();
        PublishRequest { method: "POST".to_owned(), endpoint: self.reviews_path(), body: json!({ "commit_id": self.head_sha, "body": self.body, "comments": comments }) }
    }

    fn thread(&self, file: usize, review_node: &str) -> PublishRequest {
        let (file, text) = &self.plan.files[file];
        let input = json!({ "pullRequestReviewId": review_node, "path": file.path, "body": text, "subjectType": "FILE" });
        PublishRequest { method: "POST".to_owned(), endpoint: "graphql".to_owned(), body: json!({ "query": ADD_THREAD, "variables": { "input": input } }) }
    }

    fn submit(&self, review_id: &str) -> Option<PublishRequest> {
        let event = self.event.github()?;
        Some(PublishRequest { method: "POST".to_owned(), endpoint: format!("{}/{review_id}/events", self.reviews_path()), body: json!({ "event": event, "body": self.body }) })
    }

    fn requests(&self, review_id: &str, review_node: &str) -> Vec<PublishRequest> {
        let mut requests = vec![self.create()];
        requests.extend((0..self.plan.files.len()).map(|file| self.thread(file, review_node)));
        requests.extend(self.submit(review_id));
        requests
    }

    /// Creates the review, adds the file threads, submits it. Any failure after the review exists deletes it, so GitHub keeps no half of it.
    fn post(&self, gh: &std::path::Path, host: &str) -> Result<Posted, RpcError> {
        let call = |request: &PublishRequest| api(gh, host, &ApiCall { method: &request.method, endpoint: &request.endpoint, accept: None, body: Some(&request.body), max_answer: MAX_JSON });
        let mut requests = Vec::new();
        let create = self.create();
        let created = call(&create).map_err(|e| refused("create the review", &e, true))?;
        requests.push(create);
        let created: Value = serde_json::from_str(&created).map_err(|e| RpcError::new(ErrorKind::Unavailable, format!("GitHub's answer to the new review is not JSON: {e}")))?;
        let (Some(review_id), Some(node)) = (created["id"].as_i64(), created["node_id"].as_str()) else {
            return Err(RpcError::new(ErrorKind::Unavailable, "GitHub's answer to the new review has no id"));
        };
        let abandon = |step: &str, message: &str| {
            let deleted = api(gh, host, &ApiCall { method: "DELETE", endpoint: &format!("{}/{review_id}", self.reviews_path()), accept: None, body: None, max_answer: MAX_JSON });
            if let Err(e) = &deleted {
                tracing::warn!(error = %e, review_id, "a pending review that failed was not deleted");
            }
            refused(step, message, deleted.is_ok())
        };

        let mut threads = Vec::new();
        for (index, (file, _)) in self.plan.files.iter().enumerate() {
            let request = self.thread(index, node);
            let answer = call(&request).and_then(|text| thread_id(&text)).map_err(|e| abandon(&format!("add the file thread on {}", file.path), &e))?;
            threads.push((file.comment.clone(), answer));
            requests.push(request);
        }
        let mut url = created["html_url"].as_str().map(str::to_owned);
        if let Some(request) = self.submit(&review_id.to_string()) {
            let submitted = call(&request).map_err(|e| abandon("submit the review", &e))?;
            url = serde_json::from_str::<Value>(&submitted).ok().and_then(|answer| answer["html_url"].as_str().map(str::to_owned)).or(url);
            requests.push(request);
        }
        Ok(Posted { requests, review_id, url, threads })
    }
}

struct Posted {
    requests: Vec<PublishRequest>,
    review_id: i64,
    url: Option<String>,
    /// The thread GitHub made for each file comment.
    threads: Vec<(String, String)>,
}

/// `gh api graphql` may answer a failed mutation with exit code 0, so the answer is read too.
fn thread_id(answer: &str) -> Result<String, String> {
    let answer: Value = serde_json::from_str(answer).map_err(|e| format!("the answer is not JSON: {e}"))?;
    if let Some(message) = answer["errors"].as_array().and_then(|errors| errors.first()).and_then(|error| error["message"].as_str()) {
        return Err(format!("GitHub: {message}"));
    }
    answer["data"]["addPullRequestReviewThread"]["thread"]["id"].as_str().map(str::to_owned).ok_or_else(|| "GitHub made no thread".to_owned())
}

fn refused(step: &str, message: &str, clean: bool) -> RpcError {
    let kept = if clean { "nothing was posted" } else { "a pending review may remain on the pull request; delete it on GitHub" };
    RpcError::new(ErrorKind::Unavailable, format!("could not {step}: {message}; {kept}")).detail(json!({ "step": step, "github": message, "clean": clean }))
}

#[cfg(test)]
mod tests {
    use reviews::{CommentStatus, Severity};

    use super::*;

    const PR_DIFF: &str = "diff --git a/keep.txt b/keep.txt
index 1..2 100644
--- a/keep.txt
+++ b/keep.txt
@@ -1,5 +1,5 @@
 one
-two
+TWO
 three
 four
 five
diff --git a/new.txt b/new.txt
new file mode 100644
--- /dev/null
+++ b/new.txt
@@ -0,0 +1,2 @@
+a
+b
";

    fn diff() -> PrDiff {
        PrDiff { files: parse_files(PR_DIFF) }
    }

    fn comment(id: &str, kind: CommentKind, path: Option<&str>, span: ((Side, u32), (Side, u32)), quote: &str, text: &str) -> Comment {
        Comment {
            id: id.into(),
            review: "rv-1".into(),
            parent: None,
            kind,
            path: path.map(str::to_owned),
            start_side: Some(span.0.0),
            start_line: span.0.1,
            end_side: Some(span.1.0),
            end_line: span.1.1,
            quote: quote.into(),
            version: "v".into(),
            text: text.into(),
            severity: None,
            status: CommentStatus::Open,
            target: None,
            created_at: None,
            region: None,
            anchor: None,
            crop: None,
            cloud: None,
        }
    }

    fn mine(comment: Comment) -> Postable {
        Postable { comment, author_kind: AuthorKind::Human, author: "me".into(), agent: String::new() }
    }

    fn lines(id: &str, path: &str, start: (Side, u32), end: (Side, u32), quote: &str) -> Postable {
        mine(comment(id, CommentKind::Lines, Some(path), (start, end), quote, "note"))
    }

    const R: Side = Side::Additions;
    const L: Side = Side::Deletions;

    #[test]
    fn one_row_is_an_inline_comment_without_a_start() {
        let plan = Plan::of(&diff(), &[lines("rc-1", "keep.txt", (R, 2), (R, 2), "+TWO")]);
        assert_eq!(plan.inline, vec![(PublishInline { comment: "rc-1".into(), path: "keep.txt".into(), line: 2, side: DiffSide::Right, start_line: None, start_side: None }, "note".to_owned())]);
        assert!(plan.outside.is_empty() && plan.skipped.is_empty());
    }

    #[test]
    fn a_run_of_rows_keeps_its_first_line_and_side() {
        let plan = Plan::of(&diff(), &[lines("rc-1", "keep.txt", (R, 1), (R, 3), " one\n-two\n+TWO\n three")]);
        let (inline, _) = &plan.inline[0];
        assert_eq!((inline.start_line, inline.start_side, inline.line, inline.side), (Some(1), Some(DiffSide::Right), 3, DiffSide::Right));
    }

    #[test]
    fn a_run_from_a_removed_row_to_an_added_one_goes_left_to_right() {
        let plan = Plan::of(&diff(), &[lines("rc-1", "keep.txt", (L, 2), (R, 2), "-two\n+TWO")]);
        let (inline, _) = &plan.inline[0];
        assert_eq!((inline.start_line, inline.start_side, inline.line, inline.side), (Some(2), Some(DiffSide::Left), 2, DiffSide::Right));
    }

    #[test]
    fn a_removed_row_is_on_the_left() {
        let plan = Plan::of(&diff(), &[lines("rc-1", "keep.txt", (L, 2), (L, 2), "-two")]);
        let (inline, _) = &plan.inline[0];
        assert_eq!((inline.line, inline.side, inline.start_line), (2, DiffSide::Left, None));
    }

    #[test]
    fn a_comment_on_a_whole_file_in_the_diff_is_a_file_thread() {
        let whole = mine(comment("rc-1", CommentKind::File, Some("new.txt"), ((R, 0), (R, 0)), "", "needs a test"));
        let plan = Plan::of(&diff(), &[whole]);
        assert_eq!(plan.files, vec![(PublishFile { comment: "rc-1".into(), path: "new.txt".into() }, "needs a test".to_owned())]);
    }

    #[test]
    fn a_review_comment_goes_in_the_body_after_the_summary() {
        let overall = mine(comment("rc-1", CommentKind::Review, None, ((R, 0), (R, 0)), "", "nice work"));
        let plan = Plan::of(&diff(), &[overall]);
        assert_eq!(plan.review_texts, vec![("rc-1".to_owned(), "nice work".to_owned())]);
        assert_eq!(plan.body("Summary", PublishEvent::Comment), "Summary\n\nnice work");
        assert!(plan.inline.is_empty() && plan.outside.is_empty());
    }

    #[test]
    fn lines_the_pull_request_does_not_show_go_outside_as_not_in_diff() {
        let plan = Plan::of(&diff(), &[lines("rc-1", "keep.txt", (R, 40), (R, 40), "+far"), lines("rc-2", "keep.txt", (R, 2), (L, 2), "+TWO\n-two")]);
        assert_eq!(
            plan.outside.iter().map(|(o, _)| (o.comment.as_str(), o.reason)).collect::<Vec<_>>(),
            vec![("rc-1", OutsideReason::NotInDiff), ("rc-2", OutsideReason::NotInDiff)],
            "a run backwards is no run"
        );
    }

    #[test]
    fn rows_that_read_differently_go_outside_as_changed() {
        let plan = Plan::of(&diff(), &[lines("rc-1", "keep.txt", (R, 2), (R, 2), "+two again")]);
        assert_eq!(plan.outside[0].0.reason, OutsideReason::Changed);
    }

    #[test]
    fn a_run_across_two_hunks_is_not_inline() {
        let split = PrDiff { files: parse_files("diff --git a/f b/f\n--- a/f\n+++ b/f\n@@ -1,2 +1,2 @@\n a\n+b\n@@ -10,2 +10,2 @@\n c\n+d\n") };
        let plan = Plan::of(&split, &[lines("rc-1", "f", (R, 2), (R, 11), "+b\n c\n+d")]);
        assert_eq!(plan.outside[0].0.reason, OutsideReason::NotInDiff);
    }

    #[test]
    fn a_file_the_pull_request_does_not_change_goes_outside_for_lines_and_for_the_whole_file() {
        let whole = mine(comment("rc-2", CommentKind::File, Some("other.txt"), ((R, 0), (R, 0)), "", "why here"));
        let plan = Plan::of(&diff(), &[lines("rc-1", "other.txt", (R, 1), (R, 1), "+x"), whole]);
        assert_eq!(plan.outside.iter().map(|(o, _)| o.reason).collect::<Vec<_>>(), vec![OutsideReason::FileNotInDiff, OutsideReason::FileNotInDiff]);
    }

    #[test]
    fn a_comment_with_no_lines_to_place_goes_outside_as_not_a_line() {
        let region = mine(comment("rc-1", CommentKind::Region, Some("a.png"), ((R, 0), (R, 0)), "", "this corner"));
        assert_eq!(Plan::of(&diff(), &[region]).outside[0].0.reason, OutsideReason::NotALine);
        let pathless = mine(comment("rc-2", CommentKind::Lines, None, ((R, 1), (R, 1)), "+x", "where"));
        assert_eq!(Plan::of(&diff(), &[pathless]).outside[0].0.reason, OutsideReason::NotALine);
    }

    #[test]
    fn a_reply_is_skipped_even_when_its_lines_fit() {
        let mut reply = lines("rc-1", "keep.txt", (R, 2), (R, 2), "+TWO");
        reply.comment.parent = Some("rc-0".into());
        let plan = Plan::of(&diff(), &[reply]);
        assert_eq!(plan.skipped, vec![PublishSkipped { comment: "rc-1".into(), reason: SkipReason::Reply }]);
        assert!(plan.is_empty());
    }

    #[test]
    fn an_agent_comment_starts_with_who_wrote_it_and_how_much_it_matters() {
        let mut theirs = lines("rc-1", "keep.txt", (R, 2), (R, 2), "+TWO");
        theirs.author_kind = AuthorKind::Agent;
        theirs.agent = "claude".into();
        theirs.author = "reviewer".into();
        theirs.comment.severity = Some(Severity::Issue);
        theirs.comment.text = " why TWO? ".into();
        assert_eq!(Plan::of(&diff(), &[theirs.clone()]).inline[0].1, "claude (issue): why TWO?");
        theirs.agent.clear();
        theirs.comment.severity = None;
        assert_eq!(Plan::of(&diff(), &[theirs]).inline[0].1, "reviewer: why TWO?");
    }

    #[test]
    fn an_empty_body_reads_see_inline_comments_unless_the_event_needs_no_words() {
        let plan = Plan::of(&diff(), &[lines("rc-1", "keep.txt", (R, 2), (R, 2), "+TWO")]);
        assert_eq!(plan.body("", PublishEvent::Comment), "See inline comments.");
        assert_eq!(plan.body("", PublishEvent::RequestChanges), "See inline comments.");
        assert_eq!(plan.body("", PublishEvent::Approve), "");
        assert_eq!(plan.body("", PublishEvent::Pending), "");
        assert_eq!(plan.body("Looks fine", PublishEvent::Comment), "Looks fine");
    }

    #[test]
    fn comments_outside_the_diff_go_in_the_body_with_their_rows_in_a_fence_that_holds_them() {
        let mut far = lines("rc-1", "keep.txt", (R, 40), (R, 41), "+a\n+```not a fence");
        far.comment.text = "too long".into();
        let whole = mine(comment("rc-2", CommentKind::File, Some("other.txt"), ((R, 0), (R, 0)), "", "why here"));
        let plan = Plan::of(&diff(), &[far, whole]);
        assert_eq!(
            plan.body("Summary", PublishEvent::Comment),
            "Summary\n\n### Comments outside the diff\n\n**keep.txt** (lines 40-41)\n\n````diff\n+a\n+```not a fence\n````\n\ntoo long\n\n**other.txt**\n\nwhy here"
        );
    }

    #[test]
    fn the_requests_are_a_pending_review_its_file_threads_and_the_event() {
        let comments = [
            lines("rc-1", "keep.txt", (R, 2), (R, 2), "+TWO"),
            lines("rc-2", "keep.txt", (R, 1), (R, 3), " one\n-two\n+TWO\n three"),
            mine(comment("rc-3", CommentKind::File, Some("new.txt"), ((R, 0), (R, 0)), "", "needs a test")),
        ];
        let plan = Plan::of(&diff(), &comments);
        let body = plan.body("", PublishEvent::RequestChanges);
        let review = Review { repo: "o/r", number: 7, head_sha: "abc123", body: &body, event: PublishEvent::RequestChanges, plan: &plan };
        let requests = review.requests("<review id>", "<review node id>");
        assert_eq!(requests.len(), 3);
        assert_eq!((requests[0].method.as_str(), requests[0].endpoint.as_str()), ("POST", "repos/o/r/pulls/7/reviews"));
        assert_eq!(
            requests[0].body,
            json!({"commit_id": "abc123", "body": "See inline comments.", "comments": [
                {"path": "keep.txt", "body": "note", "line": 2, "side": "RIGHT"},
                {"path": "keep.txt", "body": "note", "line": 3, "side": "RIGHT", "start_line": 1, "start_side": "RIGHT"},
            ]})
        );
        assert_eq!(requests[1].endpoint, "graphql");
        assert_eq!(requests[1].body["variables"]["input"], json!({"pullRequestReviewId": "<review node id>", "path": "new.txt", "body": "needs a test", "subjectType": "FILE"}));
        assert_eq!((requests[2].endpoint.as_str(), &requests[2].body), ("repos/o/r/pulls/7/reviews/<review id>/events", &json!({"event": "REQUEST_CHANGES", "body": "See inline comments."})));
    }

    #[test]
    fn a_pending_review_has_no_event_call() {
        let plan = Plan::of(&diff(), &[lines("rc-1", "keep.txt", (R, 2), (R, 2), "+TWO")]);
        let review = Review { repo: "o/r", number: 7, head_sha: "abc", body: "", event: PublishEvent::Pending, plan: &plan };
        assert_eq!(review.requests("1", "N").len(), 1);
    }

    #[test]
    fn a_branch_is_one_query_value_and_ids_lose_their_machine() {
        assert_eq!(encode("feat/a b#1"), "feat/a%20b%231");
        assert_eq!(bare_ids(&["local/rc-1".into(), "rc-1".into(), " box/rc-2 ".into()]), vec!["rc-1".to_owned(), "rc-2".to_owned()]);
    }

    #[test]
    fn a_pull_request_answer_names_its_number_head_and_base() {
        let answer = r#"[{"number": 7, "html_url": "https://github.com/o/r/pull/7", "node_id": "PR_1", "head": {"sha": "abc"}, "base": {"ref": "main", "sha": "def"}}]"#;
        let pull = open_pull(answer, "github.com", "o/r").unwrap().unwrap();
        assert_eq!((pull.number, pull.url.as_str(), pull.base_ref.as_str(), pull.head_sha.as_str()), (7, "https://github.com/o/r/pull/7", "main", "abc"));
        assert!(open_pull("[]", "github.com", "o/r").unwrap().is_none());
        assert!(open_pull("[{}]", "github.com", "o/r").is_err());
    }
}
