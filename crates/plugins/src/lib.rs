//! Plugins: bundles of workspaces, workflows and the rest, listed in a collection's root index.
//!
//! A collection is one folder with a `ktrlr-plugins.yaml` and the plugins as folders. This crate only reads collections: it parses the index
//! entry by entry, checks each plugin's folder and `plugin.yaml` on disk, and says what is wrong where. A bad entry is a problem on
//! that entry and never stops the others from loading (plugin design doc, "Failure isolation").
//! It also keeps this machine's secret inputs ([`secrets`]).

pub mod edit;
pub mod fetch;
pub mod index;
pub mod manifest;
pub mod problem;
pub mod provides;
pub mod requires;
pub mod scan;
pub mod schema;
pub mod secrets;

pub use index::{Entry, Index, Location, Parsed};
pub use problem::Problem;
pub use provides::{DriveSpec, InboxSpec, Input, InputType, Provides};
pub use scan::{Collection, Origin, Plugin, Registry, Source, scan};

/// The root index of a collection.
pub const INDEX_FILE: &str = "ktrlr-plugins.yaml";
/// The optional file in a plugin's folder.
pub const MANIFEST_FILE: &str = "plugin.yaml";
/// The only schema of the index and of `plugin.yaml`.
pub const SCHEMA: u64 = 1;
