//! What a guest reads of the diff of a shared session.

use clap::Args;
use ktrlr_proto::RpcError;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::share::JoinedRef;
use crate::invalid;
use crate::{Effect, Layer, Op, Spec, Validate};

const TOOLSET: &str = "share";

/// The most files one `share.joined_diff_files` asks for: the daemon holds 16 open.
pub const MAX_JOINED_DIFF_ASK: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum JoinedDiffStatus {
    /// New, untracked files too.
    Added,
    Modified,
    Deleted,
    Renamed,
    TypeChanged,
    Other,
}

/// One changed file of the host's diff.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct JoinedDiffFile {
    /// The id the host made for this share. It means nothing in another share.
    pub id: String,
    /// Relative to the host's checkout.
    pub path: String,
    /// The earlier path of a renamed file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_path: Option<String>,
    pub status: JoinedDiffStatus,
    pub additions: u32,
    pub deletions: u32,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub binary: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct JoinedDiff {
    pub joined: String,
    pub machine: String,
    /// In the host's order, at most 5000.
    pub files: Vec<JoinedDiffFile>,
    /// How many changed files the host has past the ones it lists.
    #[serde(default)]
    pub left_out: usize,
    /// False until the host's list came: `files` is empty because it is on its way.
    pub listed: bool,
    /// `diff_revision` of the joined share when this was read.
    pub revision: u64,
}

pub struct ShareJoinedDiff;

impl Op for ShareJoinedDiff {
    const SPEC: Spec = Spec {
        name: "share.joined_diff",
        effect: Effect::Read,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "List the changed files of the diff a joined share shows",
        guidance: "The files the host's session changed, while the share's parts list diff: path, how it changed, and the id share.joined_diff_files takes. \
                   Empty until the host's first list came. diff_revision of the joined share rises when the list changes, and share.joined.diff says so; read it again then.",
    };
    type In = JoinedRef;
    type Out = JoinedDiff;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct JoinedDiffFilesIn {
    /// The joined share's id, `sj-1a2b3c4d`, or with its machine, `box/sj-1a2b3c4d`.
    #[arg(index = 1)]
    pub joined: String,
    /// The files' ids, from `share.joined_diff`.
    #[arg(index = 2, num_args = 1..)]
    pub files: Vec<String>,
}

impl Validate for JoinedDiffFilesIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.joined.trim().is_empty() {
            return Err(invalid("give the joined share's id"));
        }
        if self.files.is_empty() || self.files.len() > MAX_JOINED_DIFF_ASK {
            return Err(invalid(format!("give 1 to {MAX_JOINED_DIFF_ASK} file ids")));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum JoinedDiffState {
    /// The host was asked and has not answered yet.
    Loading,
    /// `hunks` hold the rows; none for a pure rename.
    Text,
    Binary,
    /// Past git's limits for one file.
    Truncated,
    /// Too big to send.
    TooBig,
    /// No text to show, or held back by the host.
    Unavailable,
    /// No longer in the diff.
    Gone,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum JoinedDiffRowKind {
    Context,
    Addition,
    Deletion,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct JoinedDiffRow {
    pub kind: JoinedDiffRowKind,
    /// The line in the file as the diff started from; 0 on an addition.
    pub old: u32,
    /// The line in the file as it is now; 0 on a deletion.
    pub new: u32,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct JoinedDiffHunk {
    /// The `@@ -a,b +c,d @@` line.
    pub header: String,
    pub rows: Vec<JoinedDiffRow>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct JoinedDiffFileRead {
    pub id: String,
    pub state: JoinedDiffState,
    /// The version of the file's diff that share.joined_thread start_diff names. Empty unless `state` is `text`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub version: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hunks: Vec<JoinedDiffHunk>,
    /// Rises each time the host sent the file.
    pub revision: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct JoinedDiffFiles {
    pub joined: String,
    pub machine: String,
    /// In the order asked.
    pub files: Vec<JoinedDiffFileRead>,
}

pub struct ShareJoinedDiffFiles;

impl Op for ShareJoinedDiffFiles {
    const SPEC: Spec = Spec {
        name: "share.joined_diff_files",
        effect: Effect::Read,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Read the rows of files of the diff a joined share shows",
        guidance: "The first read of a file asks the host and answers state loading; share.joined.diff says when it came, then read it again. The host sends a file again each time it changes. \
                   This daemon holds the 16 files read last; one that fell out is asked for again. An id the list does not have answers gone. The first read also starts the comment threads of the diff: share.joined_threads --diff. \
                   Fails with kind conflict when the host shares no diff.",
    };
    type In = JoinedDiffFilesIn;
    type Out = JoinedDiffFiles;
}

#[cfg(test)]
mod tests {
    use super::super::share_threads::{ThreadPoint, ThreadSide};

    #[test]
    fn a_row_on_the_command_line_names_its_side_and_a_line_from_one() {
        assert_eq!("new:12".parse::<ThreadPoint>(), Ok(ThreadPoint { side: ThreadSide::New, line: 12 }));
        assert_eq!("old:1".parse::<ThreadPoint>(), Ok(ThreadPoint { side: ThreadSide::Old, line: 1 }));
        for bad in ["12", "new:0", "base:3", "new:-1", "new:", ""] {
            assert!(bad.parse::<ThreadPoint>().is_err(), "{bad:?}");
        }
    }
}
