//! Reviews of a session's diff: an agent or a person comments on rows of the
//! changes, and each review and comment keeps a status. This crate keeps them
//! in SQLite, one database per machine, and formats comments as the text an
//! agent reads. It reads no git and types into no terminal: the daemon does
//! that and writes what happens here.

mod cloud;
mod doc;
mod feedback;
mod model;
mod outgoing;
mod posts;
mod store;

pub use doc::{DocComment, DocState};
pub use feedback::{FeedbackComment, doc_feedback, feedback};
pub use model::{
    Anchor, AuthorKind, CloudAnchor, CloudComment, CloudCommentIn, CloudNews, CloudThread, CloudThreadIn, CloudThreads, Comment, CommentKind, CommentStatus, Description, DocRef, LOCAL_MACHINE,
    ListFilter, NewComment, NewDraftComment, NewReview, Region, Review, ReviewError, ReviewState, ReviewStatus, Severity, Standing, Subject, Summary, Viewed,
};
pub use outgoing::{Outgoing, outgoing};
pub use posts::{NewPost, Post, PostTarget, Postable};
pub use store::Store;
