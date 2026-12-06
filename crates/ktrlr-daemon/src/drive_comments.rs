//! `drive.comments`, `drive.comment`, `drive.uncomment`, `drive.comments_sent`: a person's comments on a Drive document, kept in
//! `reviews.db` on the machine that holds the document. `drive.send_comments` is the hub's: the document and the session may be
//! on different machines (`machines::drive_send_comments`).

use std::sync::Arc;

use ktrlr_drive::EntryKind;
use ktrlr_ops::agent::drive::{DriveComment, DriveCommentIn, DriveComments, DriveCommentsIn, DriveCommentsOut, DriveCommentsSent, DriveSendComments, DriveUncomment};
use ktrlr_ops::core::machines::LOCAL;
use ktrlr_proto::{ErrorKind, RpcError, Topic};
use reviews::{CommentKind, DocComment, DocRef, DocState, ReviewStatus};
use serde_json::json;

use crate::drive::{error, local_project, project_id, root};
use crate::reviews::review_error;
use crate::{Ctx, Inner, Router, State};

pub fn drive_comment_handlers(router: &mut Router) {
    router.bind::<DriveComments>(|ctx: &mut Ctx, input| comments(ctx.state, &input));
    // Free: the document is read from disk before the store is written under the lock.
    router.bind_free::<DriveComment>(|inner, _, input| comment(inner, &input));
    router.bind::<DriveUncomment>(|ctx: &mut Ctx, input| {
        let doc = doc_ref(&input.project, &input.path)?;
        ctx.state.reviews.delete_doc_comment(&doc, &input.comment).map_err(review_error)?;
        changed(ctx.state, &input.project, &doc)
    });
    router.bind::<DriveCommentsSent>(|ctx: &mut Ctx, input| {
        let doc = doc_ref(&input.project, &input.path)?;
        ctx.state.reviews.mark_doc_sent(&doc, &input.review).map_err(review_error)?;
        changed(ctx.state, &input.project, &doc)
    });
    router.bind_free::<DriveSendComments>(|inner, caller, input| crate::machines::drive_send_comments(inner, caller, &input));
}

fn doc_ref(project: &str, path: &str) -> Result<DocRef, RpcError> {
    Ok(DocRef { project: local_project(project)?.to_owned(), path: path.trim_matches('/').to_owned() })
}

/// Publishes `drive.comments_changed` under the state lock, so the event never reaches a client before the write it reports,
/// and answers the document's state.
fn changed(state: &mut State, project: &str, doc: &DocRef) -> Result<DocState, RpcError> {
    publish(state, doc);
    let mut out = state.reviews.doc_state(doc).map_err(review_error)?;
    out.project = project.to_owned();
    Ok(out)
}

pub(crate) fn publish(state: &mut State, doc: &DocRef) {
    state.hub.publish(Topic::Drive, "drive.comments_changed", json!({ "machine": LOCAL, "project": project_id(&doc.project), "path": doc.path }));
}

fn comments(state: &mut State, input: &DriveCommentsIn) -> Result<DriveCommentsOut, RpcError> {
    let project = local_project(&input.project)?;
    let status: Vec<ReviewStatus> = input.status.iter().map(|s| s.status()).collect();
    let Some(path) = input.path.as_deref().map(|p| p.trim_matches('/')) else {
        let reviews = state.reviews.doc_reviews(project, None, &status).map_err(review_error)?;
        return Ok(DriveCommentsOut { project: input.project.clone(), path: None, draft: None, reviews });
    };
    let mut reviews = state.reviews.doc_reviews(project, Some(path), &status).map_err(review_error)?;
    let draft = reviews.iter().position(|r| r.status == ReviewStatus::Draft).map(|i| reviews.remove(i));
    Ok(DriveCommentsOut { project: input.project.clone(), path: Some(path.to_owned()), draft, reviews })
}

/// The quote must be in the document as it is now, so a comment never points at text that is gone. Lines arrive counted in
/// the body, as the reader and `drive.read` show it, and are kept counted in the file, as an agent that opens it sees them.
fn comment(inner: &Arc<Inner>, input: &DriveCommentIn) -> Result<DocState, RpcError> {
    let doc = doc_ref(&input.project, &input.path)?;
    let read = root(inner).read(&doc.project, &doc.path).map_err(error)?;
    if read.kind != EntryKind::Markdown {
        return Err(RpcError::new(ErrorKind::Invalid, format!("{} is not a Markdown document; only Markdown takes comments", doc.path)));
    }
    let text = input.text.trim().to_owned();
    let new = match &input.id {
        Some(id) => DocComment { id: Some(id.clone()), parent: None, kind: CommentKind::Review, lines: None, quote: String::new(), version: read.modified, text },
        None if input.quote.is_empty() => DocComment { id: None, parent: None, kind: CommentKind::Review, lines: None, quote: String::new(), version: read.modified, text },
        None => {
            let (start, end) = quote_lines(&read.body, &input.quote, input.start_line, input.end_line)?;
            let lines = Some((start + read.body_offset, end + read.body_offset));
            DocComment { id: None, parent: None, kind: CommentKind::Lines, lines, quote: input.quote.clone(), version: read.modified, text }
        }
    };
    let mut state = inner.state();
    state.reviews.upsert_doc_comment(&doc, new).map_err(review_error)?;
    changed(&mut state, &input.project, &doc)
}

/// The quote's body lines: the ones given, when the quote is in the document, else those of its first occurrence.
fn quote_lines(body: &str, quote: &str, start: Option<u32>, end: Option<u32>) -> Result<(u32, u32), RpcError> {
    let Some(at) = body.find(quote) else {
        return Err(RpcError::new(ErrorKind::Invalid, "the quoted text is not in the document: it changed since you selected it").hint("drive.read shows the document as it is now"));
    };
    let breaks = quote.trim_end_matches('\n').matches('\n').count() as u32;
    let start = start.unwrap_or_else(|| body[..at].matches('\n').count() as u32 + 1);
    let end = end.unwrap_or(start + breaks).max(start);
    let last = body.lines().count().max(1) as u32;
    if end > last {
        return Err(RpcError::new(ErrorKind::Invalid, format!("the document has {last} lines; end_line {end} is past its end")));
    }
    Ok((start, end))
}

/// A move keeps the comments of what moved: a document, or every document under a folder.
pub(crate) fn follow_move(inner: &Inner, project: &str, from: &str, to: &str) {
    let mut state = inner.state();
    match state.reviews.move_docs(project, from, to) {
        Ok(0) => {}
        Ok(_) => {
            for path in [from, to] {
                publish(&mut state, &DocRef { project: project.to_owned(), path: path.to_owned() });
            }
        }
        Err(e) => tracing::warn!(error = %e, "the comments of a moved Drive document did not move with it"),
    }
}

/// A deleted document keeps its sent reviews as history; its unsent draft can never be sent, so it is dismissed.
pub(crate) fn follow_delete(inner: &Inner, project: &str, path: &str) {
    let mut state = inner.state();
    let doc = DocRef { project: project.to_owned(), path: path.to_owned() };
    match state.reviews.dismiss_doc_draft(&doc) {
        Ok(()) => publish(&mut state, &doc),
        Err(e) => tracing::warn!(error = %e, "the draft of a deleted Drive document was not dismissed"),
    }
}

#[cfg(test)]
mod tests {
    use super::quote_lines;

    #[test]
    fn a_quote_takes_the_lines_of_its_first_occurrence_unless_lines_are_given() {
        let body = "# Title\n\nsome text\nmore text\nsome text\n";
        assert_eq!(quote_lines(body, "some text", None, None).unwrap(), (3, 3));
        assert_eq!(quote_lines(body, "some text\nmore", None, None).unwrap(), (3, 4));
        assert_eq!(quote_lines(body, "some text", Some(5), Some(5)).unwrap(), (5, 5));
        assert!(quote_lines(body, "gone", None, None).is_err());
        assert!(quote_lines(body, "some text", Some(9), Some(9)).is_err());
    }
}
