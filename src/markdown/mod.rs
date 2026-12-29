//! Markdown, rendered one way everywhere: gpui-base's `TextView` (markdown-rs underneath) with
//! ktrlr's extensions. Hive's fences (`hive-tree`, `hive-calls`, `hive-forge`), `ktrlr-chart` and `mermaid` cards
//! (`fences`), highlighted code blocks (`highlight`) under a header with the language, Wrap and Copy (`code_header`), wikilinks and relative
//! document links (`doc_links`), and the reader's typography (`typography`). The Drive reader is
//! `reader`. A view that shows Markdown builds it here, never with a bare `TextView::markdown`.

pub mod alerts;
pub mod body;
pub mod chart;
pub mod code_header;
#[cfg(test)]
mod depth_sources;
#[cfg(test)]
mod depth_tests;
pub mod doc_links;
pub mod fences;
#[cfg(test)]
mod gfm_tests;
pub mod glossary;
pub mod highlight;
pub mod mermaid;
pub mod reader;
pub mod typography;

use std::sync::Arc;

use gpui::{ImageSource, SharedUri};

pub use body::Body;

/// What a text view calls for each image of a document, to read a relative one.
pub type ImageResolver = Arc<dyn Fn(&SharedUri) -> ImageSource + Send + Sync>;
