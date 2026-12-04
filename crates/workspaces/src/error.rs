use std::io;
use std::path::PathBuf;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{context}: {source}")]
    Io {
        context: String,
        #[source]
        source: io::Error,
    },
    /// A manifest, library or argument that fails validation. The message is
    /// written for the user and names the file it came from.
    #[error("{0}")]
    Invalid(String),
    #[error("invalid skill slug: {0}")]
    InvalidSkillSlug(String),
    #[error("workspace root unavailable: {}", .0.display())]
    RootUnavailable(PathBuf),
    #[error("workspace root is not a directory: {}", .0.display())]
    RootNotADirectory(PathBuf),
    #[error("workspace {0} not found")]
    NotFound(String),
}

impl Error {
    pub(crate) fn io(context: impl Into<String>, source: io::Error) -> Self {
        Error::Io {
            context: context.into(),
            source,
        }
    }

    pub(crate) fn invalid(message: impl Into<String>) -> Self {
        Error::Invalid(message.into())
    }

    /// True for a read that failed because the file does not exist. The store
    /// uses it to tell "no manifest yet" from a broken one.
    pub fn is_not_found(&self) -> bool {
        matches!(self, Error::Io { source, .. } if source.kind() == io::ErrorKind::NotFound)
    }
}
