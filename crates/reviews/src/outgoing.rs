use gitdiff::{Base, Side, Target};

use crate::feedback::FeedbackComment;
use crate::model::{Comment, CommentKind, CommentStatus, ReviewState};

/// What a send types into the agent, and the comments it covers.
#[derive(Clone, Debug, Default)]
pub struct Outgoing {
    pub comments: Vec<FeedbackComment>,
    /// The draft's comments and replies the text holds.
    pub draft: Vec<String>,
    /// The agent comments the text holds.
    pub agent: Vec<String>,
}

/// Collects what a send delivers: an optional note on the changes as a whole, the person's draft comments, and every open
/// agent comment with the person's replies under it. As in Hive, an agent comment leads with its author and severity
/// (`claude (issue): ...`) and each reply follows as `My reply: ...`, so the agent reads the thread in one place.
pub fn outgoing(state: &ReviewState, note: &str) -> Outgoing {
    let mut out = Outgoing::default();
    let note = note.trim();
    if !note.is_empty() {
        out.comments.push(FeedbackComment { kind: CommentKind::Review, text: note.to_owned(), ..FeedbackComment::default() });
    }
    let draft: Vec<&Comment> = state.draft.iter().flat_map(|d| &d.comments).filter(|c| c.status == CommentStatus::Open).collect();
    for comment in draft.iter().filter(|c| c.parent.is_none()) {
        out.comments.push(from_comment(comment, comment.text.trim().to_owned(), comment.target.as_ref()));
        out.draft.push(comment.id.clone());
    }
    for review in &state.open {
        for comment in review.comments.iter().filter(|c| c.status == CommentStatus::Open) {
            let replies: Vec<&&Comment> = draft.iter().filter(|r| r.parent.as_deref() == Some(comment.id.as_str()) && !r.text.trim().is_empty()).collect();
            let severity = comment.severity.map_or("note", |s| s.as_str());
            let mut text = format!("{} ({severity}): {}", review.author, comment.text.trim());
            for reply in &replies {
                text.push_str(&format!("\n\nMy reply: {}", reply.text.trim()));
                out.draft.push(reply.id.clone());
            }
            out.comments.push(from_comment(comment, text, Some(&review.target)));
            out.agent.push(comment.id.clone());
        }
    }
    out
}

fn from_comment(comment: &Comment, text: String, target: Option<&Target>) -> FeedbackComment {
    let commit = target.filter(|t| matches!(t.base, Base::Commit | Base::LastCommit)).and_then(|t| t.commit.clone()).unwrap_or_default();
    FeedbackComment {
        kind: comment.kind,
        path: comment.path.clone().unwrap_or_default(),
        start_side: comment.start_side.unwrap_or(Side::Additions),
        start_line: comment.start_line,
        end_side: comment.end_side.unwrap_or(Side::Additions),
        end_line: comment.end_line,
        quote: comment.quote.clone(),
        text,
        commit,
        staged: target.is_some_and(|t| t.base == Base::Staged),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::feedback::feedback;
    use crate::model::{AuthorKind, Review, ReviewStatus, Severity, Timestamp};

    fn comment(id: &str, parent: Option<&str>, path: &str, line: u32, text: &str, status: CommentStatus) -> Comment {
        Comment {
            id: id.into(),
            review: String::new(),
            parent: parent.map(Into::into),
            kind: CommentKind::Lines,
            path: Some(path.into()),
            start_side: Some(Side::Additions),
            start_line: line,
            end_side: Some(Side::Additions),
            end_line: line,
            quote: format!("+line {line}"),
            version: "v".into(),
            text: text.into(),
            severity: None,
            status,
            target: None,
        }
    }

    fn review(author: &str, status: ReviewStatus, comments: Vec<Comment>) -> Review {
        Review {
            id: "rv".into(),
            machine: "local".into(),
            session: "s-1".into(),
            repo: String::new(),
            author_kind: if status == ReviewStatus::Draft { AuthorKind::Human } else { AuthorKind::Agent },
            author: author.into(),
            agent: String::new(),
            author_session: None,
            head: String::new(),
            target: Target::default(),
            summary: String::new(),
            status,
            created_at: Timestamp(0),
            sent_at: None,
            comments,
            subject: Default::default(),
            doc: None,
        }
    }

    #[test]
    fn a_send_holds_the_note_the_draft_and_every_open_agent_comment_with_its_replies() {
        let staged = Comment { target: Some(Target { base: Base::Staged, ..Target::default() }), ..comment("rc-mine", None, "b.rs", 4, "mine", CommentStatus::Open) };
        let draft = review(
            "me",
            ReviewStatus::Draft,
            vec![staged, comment("rc-reply", Some("rc-agent"), "a.rs", 2, " agreed ", CommentStatus::Open), comment("rc-old", None, "c.rs", 1, "sent before", CommentStatus::Sent)],
        );
        let agent = Comment { severity: Some(Severity::Issue), ..comment("rc-agent", None, "a.rs", 2, "why TWO?", CommentStatus::Open) };
        let dismissed = comment("rc-gone", None, "a.rs", 9, "dismissed", CommentStatus::Dismissed);
        let state = ReviewState { draft: Some(draft), open: vec![review("claude", ReviewStatus::Open, vec![agent, dismissed])], ..ReviewState::default() };

        let out = outgoing(&state, " ship it after these ");
        assert_eq!(out.draft, ["rc-mine", "rc-reply"]);
        assert_eq!(out.agent, ["rc-agent"]);
        assert_eq!(
            feedback(&out.comments),
            "# Code Review Feedback\n\nI reviewed the changes in this session and have 3 pieces of feedback:\n\n## Overall\n> ship it after these\n\n\
             ## 1. a.rs (line 2)\n```\n+line 2\n```\n> claude (issue): why TWO?\n>\n> My reply: agreed\n\n\
             ## 2. b.rs (line 4 of the staged version)\n```\n+line 4\n```\n> mine\n"
        );
    }

    #[test]
    fn nothing_open_sends_nothing() {
        let out = outgoing(&ReviewState::default(), "  ");
        assert!(out.comments.is_empty() && out.draft.is_empty() && out.agent.is_empty());
    }

    #[test]
    fn a_comment_on_a_commit_names_it() {
        let target = Target { base: Base::LastCommit, commit: Some("0123456789abcdef".into()), ..Target::default() };
        let mine = Comment { target: Some(target), ..comment("rc-1", None, "a.rs", 3, "x", CommentStatus::Open) };
        let state = ReviewState { draft: Some(review("me", ReviewStatus::Draft, vec![mine])), ..ReviewState::default() };
        assert!(feedback(&outgoing(&state, "").comments).contains("## 1. a.rs (line 3 at commit 01234567)"));
    }
}
