//! `drive.comments`, `drive.comment`, `drive.uncomment`, `drive.comments_sent`, `drive.discard_comments`: a person's comments on a Drive document, kept in
//! `reviews.db` on the machine that holds the document. `drive.send_comments` is the hub's: the document and the session may be
//! on different machines (`machines::drive_send_comments`).
//!
//! A comment on an image covers a region in the image's own pixels. Its pixels are kept as a PNG crop under the data home
//! (`drive-crops/<comment>.png`), written when the comment is, so the crop shows the image as the person saw it. A review with
//! regions also gets a copy of the image with each region outlined and numbered (`drive-crops/<review>-<hash>.png`).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use ktrlr_drive::EntryKind;
use ktrlr_drive::picture::{self, Rect};
use ktrlr_ops::agent::drive::{
    DriveCloudThreads, DriveCloudThreadsOut, DriveComment, DriveCommentIn, DriveComments, DriveCommentsIn, DriveCommentsOut, DriveCommentsSent, DriveDiscardComments, DriveSendComments, DriveUncomment,
};
use ktrlr_ops::core::machines::LOCAL;
use ktrlr_proto::{ErrorKind, RpcError, Topic};
use reviews::{Anchor, CommentKind, DocComment, DocRef, DocState, Region, Review, ReviewStatus};
use serde_json::json;
use sha2::{Digest, Sha256};

use crate::drive::{error_at, local_project, project_id, root};
use crate::errors::store_error;
use crate::{Ctx, Inner, Router, State};

pub fn drive_comment_handlers(router: &mut Router) {
    // Free: crops are read and written on disk outside the lock.
    router.bind_free::<DriveComments>(|inner, _, input| {
        let mut out = comments(&mut inner.state(), &input)?;
        let crops = Crops::new(inner, local_project(&input.project)?);
        for review in out.draft.iter_mut().chain(out.reviews.iter_mut()) {
            crops.attach(review);
        }
        Ok(out)
    });
    // Free: the document is read from disk before the store is written under the lock.
    router.bind_free::<DriveComment>(|inner, _, input| comment(inner, &input));
    router.bind_free::<DriveUncomment>(|inner, _, input| {
        let doc = doc_ref(&input.project, &input.path)?;
        let mut state = inner.state();
        state.reviews.delete_doc_comment(&doc, &input.comment).map_err(store_error)?;
        let out = changed(&mut state, &input.project, &doc)?;
        drop(state);
        // A reply to it went too, but replies have no region, so no crop.
        let _ = std::fs::remove_file(Crops::new(inner, &doc.project).dir.join(format!("{}.png", bare(&input.comment))));
        Ok(out)
    });
    router.bind::<DriveCommentsSent>(|ctx: &mut Ctx, input| {
        let doc = doc_ref(&input.project, &input.path)?;
        ctx.state.reviews.mark_doc_sent(&doc, &input.review).map_err(store_error)?;
        changed(ctx.state, &input.project, &doc)
    });
    router.bind::<DriveDiscardComments>(|ctx: &mut Ctx, input| {
        let doc = doc_ref(&input.project, &input.path)?;
        ctx.state.reviews.dismiss_doc_draft(&doc).map_err(store_error)?;
        changed(ctx.state, &input.project, &doc)
    });
    router.bind::<DriveCloudThreads>(|ctx: &mut Ctx, input| {
        let doc = doc_ref(&input.project, &input.path)?;
        let news = ctx.state.reviews.sync_cloud_threads(&doc, &input.threads).map_err(store_error)?;
        publish(ctx.state, &doc);
        Ok(DriveCloudThreadsOut { project: input.project.clone(), path: doc.path, threads: input.threads.threads.len() as u32, news })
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
    let mut out = state.reviews.doc_state(doc).map_err(store_error)?;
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
        let reviews = state.reviews.doc_reviews(project, None, &status).map_err(store_error)?;
        return Ok(DriveCommentsOut { project: input.project.clone(), path: None, draft: None, reviews });
    };
    let mut reviews = state.reviews.doc_reviews(project, Some(path), &status).map_err(store_error)?;
    let draft = reviews.iter().position(|r| r.status == ReviewStatus::Draft).map(|i| reviews.remove(i));
    Ok(DriveCommentsOut { project: input.project.clone(), path: Some(path.to_owned()), draft, reviews })
}

/// The quote must be in the document as it is now, so a comment never points at text that is gone. Lines arrive counted in
/// the body, as the reader and `drive.read` show it, and are kept counted in the file, as an agent that opens it sees them.
fn comment(inner: &Arc<Inner>, input: &DriveCommentIn) -> Result<DocState, RpcError> {
    let doc = doc_ref(&input.project, &input.path)?;
    let read = root(inner).read(&doc.project, &doc.path).map_err(error_at(&doc.project, &doc.path))?;
    let whole = DocComment {
        id: None,
        parent: None,
        kind: CommentKind::Review,
        lines: None,
        quote: String::new(),
        version: read.modified.clone(),
        text: input.text.trim().to_owned(),
        region: None,
        anchor: None,
    };
    let new = match (&input.id, read.kind) {
        (Some(id), _) => DocComment { id: Some(id.clone()), ..whole },
        (None, EntryKind::Markdown) if input.region.is_some() => {
            return Err(RpcError::new(ErrorKind::Invalid, format!("{} is a Markdown document: comment on its text with quote, not a region", doc.path)));
        }
        (None, EntryKind::Markdown) if input.quote.is_empty() => whole,
        (None, EntryKind::Markdown) => {
            let (start, end) = quote_lines(&read.body, &input.quote, input.start_line, input.end_line)?;
            let lines = Some((start + read.body_offset, end + read.body_offset));
            DocComment { kind: CommentKind::Lines, lines, quote: input.quote.clone(), ..whole }
        }
        (None, EntryKind::Image) if !input.quote.is_empty() => return Err(RpcError::new(ErrorKind::Invalid, format!("{} is an image: comment on a region of it, not a quote", doc.path))),
        (None, EntryKind::Image) => match input.region {
            Some(region) => {
                let Some((width, height)) = read.pixels else {
                    return Err(RpcError::new(ErrorKind::Invalid, format!("{} is not an image this build reads", doc.path)));
                };
                if !rect(region).fits(width, height) {
                    return Err(RpcError::new(ErrorKind::Invalid, format!("the region {}x{} at {},{} is not inside the {width}x{height} image", region.w, region.h, region.x, region.y))
                        .hint("regions count in the image's own pixels, as drive.read gives its width and height"));
                }
                DocComment { kind: CommentKind::Region, region: Some(region), ..whole }
            }
            None => whole,
        },
        (None, EntryKind::Html) if input.region.is_some() => {
            return Err(RpcError::new(ErrorKind::Invalid, format!("{} is an HTML document: comment on its text with quote, or on an element with selector, not a region", doc.path)));
        }
        (None, EntryKind::Html) if input.quote.is_empty() && input.selector.trim().is_empty() => whole,
        (None, EntryKind::Html) => html_comment(&read.body, read.body_offset, input, whole)?,
        (None, _) => return Err(RpcError::new(ErrorKind::Invalid, format!("{} is not a Markdown or HTML document or an image; only those take comments", doc.path))),
    };
    let region = new.region;
    let mut state = inner.state();
    let id = state.reviews.upsert_doc_comment(&doc, new).map_err(store_error)?;
    let out = changed(&mut state, &input.project, &doc)?;
    drop(state);
    if let Some(region) = region {
        Crops::new(inner, &doc.project).write(&doc.path, &id, region);
    }
    Ok(out)
}

fn rect(region: Region) -> Rect {
    Rect { x: region.x, y: region.y, w: region.w, h: region.h }
}

/// Where a project's region crops and marked copies go, and how they are made.
struct Crops {
    dir: PathBuf,
    project: Option<PathBuf>,
}

impl Crops {
    fn new(inner: &Inner, project: &str) -> Crops {
        Crops { dir: inner.options.paths.data_home.join("drive-crops"), project: root(inner).project_path(project).ok() }
    }

    fn image(&self, path: &str) -> Option<PathBuf> {
        self.project.as_ref().map(|dir| dir.join(path))
    }

    /// A failed crop leaves the comment without one; `attach` tries again on the next read.
    fn write(&self, path: &str, comment: &str, region: Region) -> Option<PathBuf> {
        let out = self.dir.join(format!("{}.png", bare(comment)));
        let image = self.image(path)?;
        match picture::crop(&image, rect(region)).map_err(|e| e.to_string()).and_then(|png| save(&out, &png)) {
            Ok(()) => Some(out),
            Err(e) => {
                tracing::warn!(error = %e, comment, "a region comment's crop was not written");
                None
            }
        }
    }

    /// Fills in the crop of each region comment and the review's marked copy, making those that are missing from the image
    /// as it is now.
    fn attach(&self, review: &mut Review) {
        let Some(path) = review.doc.as_ref().map(|d| d.path.clone()) else { return };
        let mut rects = Vec::new();
        for comment in review.comments.iter_mut().filter(|c| c.kind == CommentKind::Region) {
            let Some(region) = comment.region else { continue };
            rects.push(rect(region));
            let crop = self.dir.join(format!("{}.png", bare(&comment.id)));
            let crop = if crop.is_file() { Some(crop) } else { self.write(&path, &comment.id, region) };
            comment.crop = crop.map(|p| p.to_string_lossy().into_owned());
        }
        if !rects.is_empty() {
            review.marked = self.marked(&path, bare(&review.id), &rects).map(|p| p.to_string_lossy().into_owned());
        }
    }

    /// The copy is named by a hash of the regions and the image's modified time, so a changed review or image makes a new
    /// one; the review's older copies are removed.
    fn marked(&self, path: &str, review: &str, rects: &[Rect]) -> Option<PathBuf> {
        let image = self.image(path)?;
        let modified = std::fs::metadata(&image).and_then(|m| m.modified()).ok()?;
        let mut hash = Sha256::new();
        hash.update(format!("{modified:?}"));
        for r in rects {
            hash.update(format!("{},{},{},{};", r.x, r.y, r.w, r.h));
        }
        let digest: String = hash.finalize().iter().take(6).map(|b| format!("{b:02x}")).collect();
        let out = self.dir.join(format!("{review}-{digest}.png"));
        if out.is_file() {
            return Some(out);
        }
        let png = picture::marked(&image, rects).map_err(|e| tracing::warn!(error = %e, review, "a review's marked image was not written")).ok()?;
        save(&out, &png).map_err(|e| tracing::warn!(error = %e, review, "a review's marked image was not written")).ok()?;
        let stale = format!("{review}-");
        for entry in std::fs::read_dir(&self.dir).into_iter().flatten().flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with(&stale) && entry.path() != out {
                let _ = std::fs::remove_file(entry.path());
            }
        }
        Some(out)
    }
}

/// A comment or review id as the store knows it: a hub forwards `box/rc-1` as `rc-1`, but a reply names its machine.
fn bare(id: &str) -> &str {
    id.rsplit('/').next().unwrap_or(id)
}

/// Writes under a temporary name first, so a reader never sees half a PNG.
fn save(out: &Path, png: &[u8]) -> Result<(), String> {
    let dir = out.parent().ok_or("no folder")?;
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let partial = out.with_extension("png.partial");
    std::fs::write(&partial, png).map_err(|e| format!("{}: {e}", partial.display()))?;
    std::fs::rename(&partial, out).map_err(|e| format!("{}: {e}", out.display()))
}

/// The quote's body lines: the ones given, when the quote is in the document, else those of its first occurrence.
/// An HTML comment is on the page as it renders. Its lines are those of the quote in the source when the source spells the
/// quote the same way; a quote with tags or entities inside has none, and the anchor carries the place. A quote with no
/// selector must be in the source, as a Markdown quote must, since nothing else could find it again.
fn html_comment(source: &str, offset: u32, input: &DriveCommentIn, whole: DocComment) -> Result<DocComment, RpcError> {
    let selector = input.selector.trim();
    let lines = if input.quote.is_empty() {
        None
    } else if selector.is_empty() {
        Some(quote_lines(source, &input.quote, input.start_line, input.end_line)?)
    } else {
        quote_lines(source, &input.quote, input.start_line, input.end_line).ok()
    }
    .map(|(start, end)| (start + offset, end + offset));
    let anchor = (!selector.is_empty()).then(|| Anchor { selector: selector.to_owned(), tag: input.tag.trim().to_ascii_lowercase(), prefix: input.prefix.clone(), suffix: input.suffix.clone() });
    Ok(DocComment { kind: CommentKind::Element, lines, quote: input.quote.clone(), anchor, ..whole })
}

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
