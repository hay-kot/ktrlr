use serde::Serialize;

/// Stable slugs for `Problem::kind`: clients match on them.
pub mod kind {
    /// The collection's index, or the `daemon.json` entry that names the collection.
    pub const INDEX: &str = "index";
    pub const ENTRY: &str = "entry";
    pub const FOLDER_MISSING: &str = "folder_missing";
    pub const PATH_MISSING: &str = "path_missing";
    pub const UNREADABLE: &str = "unreadable";
    pub const OUTSIDE_PATH: &str = "outside_path";
    pub const PLUGIN_YAML: &str = "plugin_yaml";
    pub const DUPLICATE: &str = "duplicate";
    pub const RESERVED: &str = "reserved";
    /// A job of the plugin failed. The daemon sets these at run time; this crate never does.
    pub const JOB: &str = "job";
    /// One of the plugin's piece files does not load (a workflow that does not parse, or whose id another file holds). The daemon sets
    /// these when it reads the files; this crate never does.
    pub const PIECE: &str = "piece";
    /// `requires.ktrlr` leaves out this machine's ktrlr.
    pub const REQUIRES_KTRLR: &str = "requires_ktrlr";
    /// A plugin `requires.plugins` names is missing here or does not load. `piece` names it.
    pub const REQUIRES_PLUGIN: &str = "requires_plugin";

    pub const ALL: &[&str] = &[INDEX, ENTRY, FOLDER_MISSING, PATH_MISSING, UNREADABLE, OUTSIDE_PATH, PLUGIN_YAML, DUPLICATE, RESERVED, JOB, PIECE, REQUIRES_KTRLR, REQUIRES_PLUGIN];
}

/// What is wrong with a collection, a plugin entry or one of a plugin's pieces.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Problem {
    pub kind: String,
    pub message: String,
    /// The piece the problem is about, for a problem narrower than the plugin: a job.
    pub piece: Option<String>,
}

impl Problem {
    pub fn new(kind: &str, message: impl Into<String>) -> Self {
        Problem { kind: kind.to_owned(), message: message.into(), piece: None }
    }

    pub fn piece(mut self, piece: impl Into<String>) -> Self {
        self.piece = Some(piece.into());
        self
    }

    /// Whether the plugin cannot load because of it. A broken `plugin.yaml` and a failed job leave the plugin's pieces loadable:
    /// the manifest only adds to what the folder's conventions give, and its last good copy stays in force. A missing plugin it needs
    /// leaves the pieces that do not name it working.
    pub fn blocks(&self) -> bool {
        !matches!(self.kind.as_str(), kind::PLUGIN_YAML | kind::JOB | kind::REQUIRES_PLUGIN)
    }
}
