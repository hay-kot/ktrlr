use clap::{Args, ValueEnum};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::core::machines::MachineStatus;
use crate::core::tasks::is_false;
use ktrlr_proto::{ErrorKind, RpcError};

use crate::{Effect, Layer, Op, Spec, Validate};

const TOOLSET: &str = "glossary";

pub const LIST_LIMIT_DEFAULT: u32 = 200;
pub const LIST_LIMIT_MAX: u32 = 1000;
pub const DEFINE_MAX: usize = 20;
pub const MATCH_BUDGET_DEFAULT: u32 = 1500;
pub const MATCH_BUDGET_MAX: u32 = 20_000;

fn invalid(message: impl Into<String>) -> RpcError {
    RpcError::new(ErrorKind::Invalid, message)
}

/// Where a term counts, narrowest first: a narrower layer's definition wins.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema, ValueEnum)]
#[serde(rename_all = "snake_case")]
pub enum TermLayer {
    /// A `glossary` fence in one document: only that document sees it.
    Doc,
    /// The project's `glossary.md` or a Markdown file under its `glossary/` folder.
    Project,
    /// The machine's `shared/glossary.md` and `shared/glossary/`: every project of that machine sees it.
    Shared,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct GlossaryTerm {
    /// `<machine>/drive/<project>/term/<slug>`; a document's own term adds its path: `<machine>/drive/<project>/<path>#term/<slug>`.
    pub id: String,
    pub machine: String,
    /// The Drive project id of the file that defines it, `<machine>/drive/<project>`. Pass it with `path` to drive.read.
    pub project: String,
    /// The defining file, relative to the project.
    pub path: String,
    /// The line its `glossary` fence opens on.
    pub line: u32,
    pub layer: TermLayer,
    pub term: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub aliases: Vec<String>,
    /// The definition's first sentence, at most 160 characters.
    pub short: String,
    /// The whole definition. glossary.define only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub def: Option<String>,
    /// Words not to use for it. glossary.define only.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub avoid: Vec<String>,
    /// Commands, identifiers and paths that name it in code. glossary.define only.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub code: Vec<String>,
    /// Related terms. glossary.define only.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub see: Vec<String>,
    /// How many entries of its layer define the same term. More than 1 is a conflict to settle in the files: the first by path counts.
    pub definitions: u32,
    /// The words as the text writes them, at their first use. glossary.match only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub found: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct GlossaryError {
    pub machine: String,
    pub project: String,
    pub path: String,
    /// The fence's line and the entry that was left out, and why.
    pub error: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct GlossaryListIn {
    /// A Drive project id from drive.projects: its terms and its machine's shared terms, narrowest first, on that project's machine. Default: the terms of every project of every machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub project: Option<String>,
    /// Only the terms of this file of `project`: a glossary file, or any document for its own fence terms.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub source: Option<String>,
    /// Only this machine: local, or a machine's name from machine.list. Ignored with project.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub machine: Option<String>,
    /// Terms per machine. Default 200, at most 1000.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub limit: Option<u32>,
}

impl Validate for GlossaryListIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.source.is_some() && self.project.is_none() {
            return Err(invalid("source needs project"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct GlossaryListOut {
    /// By machine (this daemon first), then narrowest layer first, then file and line.
    pub terms: Vec<GlossaryTerm>,
    /// Entries the files hold but the index left out, and why.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub errors: Vec<GlossaryError>,
    /// Every machine the list asked. Empty for a list of one project.
    #[serde(default)]
    pub machines: Vec<MachineStatus>,
    /// True when the limit left terms out.
    #[serde(default, skip_serializing_if = "is_false")]
    pub truncated: bool,
}

pub struct GlossaryList;

impl Op for GlossaryList {
    const SPEC: Spec = Spec {
        name: "glossary.list",
        effect: Effect::Read,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "List the terms a Drive project's glossary defines",
        guidance: "A glossary is Markdown in Drive: `glossary` fences of YAML entries (term, def, aliases, avoid, code, see) in a project's glossary.md or any Markdown file under its glossary/ folder. \
                   shared/glossary.md (and shared/glossary/) holds the terms every project of that machine sees. A fence in any other document defines terms for that document alone. \
                   Edit the files to change a term: there is no op that writes one, and the daemon reindexes a file when it changes. \
                   With project the list holds that project's terms and its machine's shared ones, narrowest layer first, and runs on the project's machine. \
                   Without project it lists each project's own terms on every machine; --machine limits that to one. \
                   source narrows it to one file of the project; a document that is not a glossary file lists its own fence terms. \
                   Each term has its short definition, layer and file. definitions above 1 means the layer defines the term more than once: the first by path counts until someone settles it. \
                   errors lists entries the files hold that break a rule (no term or def, term over 60 characters, def over 600, a term twice in one fence).",
    };
    type In = GlossaryListIn;
    type Out = GlossaryListOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct GlossaryDefineIn {
    /// The terms or aliases to define, case aside. At most 20.
    #[arg(index = 1, required = true)]
    pub terms: Vec<String>,
    /// The Drive project whose scope answers: its glossary files, then its machine's shared ones. The call runs on its machine. Default: the shared terms of `machine`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub project: Option<String>,
    /// A document of `project` whose own fence terms come first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub doc: Option<String>,
    /// The machine whose shared terms answer when there is no project: local, or a machine's name from machine.list.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub machine: Option<String>,
}

impl Validate for GlossaryDefineIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.terms.is_empty() {
            return Err(invalid("name at least one term"));
        }
        if self.terms.len() > DEFINE_MAX {
            return Err(invalid(format!("at most {DEFINE_MAX} terms in one call")).hint("split the names over several calls"));
        }
        if self.doc.is_some() && self.project.is_none() {
            return Err(invalid("doc needs project"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct GlossaryDefinition {
    /// The name as asked.
    pub name: String,
    /// Every entry that defines it by its term or an alias, narrowest layer first: the first one counts. Empty when nothing defines it.
    pub entries: Vec<GlossaryTerm>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct GlossaryDefineOut {
    /// One per name asked, in the order asked.
    pub definitions: Vec<GlossaryDefinition>,
}

pub struct GlossaryDefine;

impl Op for GlossaryDefine {
    const SPEC: Spec = Spec {
        name: "glossary.define",
        effect: Effect::Read,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Give the full definitions of named glossary terms",
        guidance: "Look up up to 20 terms or aliases, case aside, in a project's scope: the document's own fence terms (with doc), then the project's glossary files, then its machine's shared ones. \
                   Each name gets every entry that defines it, narrowest first, with the whole def, aliases, words to avoid, code names and related terms. The first entry counts; a later one is shadowed or, with the same layer, a conflict. \
                   A name nothing defines gets no entries. Without project only the machine's shared terms answer.",
    };
    type In = GlossaryDefineIn;
    type Out = GlossaryDefineOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct GlossaryMatchIn {
    /// Text to find terms in. Give this or doc.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long, conflicts_with = "doc")]
    pub text: Option<String>,
    /// A document of `project` to find terms in, read on its machine; its own fence terms count too.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub doc: Option<String>,
    /// The Drive project whose terms count, with its machine's shared ones. The call runs on its machine. Default: the shared terms of `machine`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub project: Option<String>,
    /// The machine whose shared terms count when there is no project: local, or a machine's name from machine.list.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub machine: Option<String>,
    /// Characters of term names and short definitions to answer with. Default 1500, at most 20000.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub budget: Option<u32>,
}

impl Validate for GlossaryMatchIn {
    fn validate(&self) -> Result<(), RpcError> {
        match (&self.text, &self.doc) {
            (Some(_), Some(_)) | (None, None) => return Err(invalid("give text or doc, not both")),
            (None, Some(_)) if self.project.is_none() => return Err(invalid("doc needs project")),
            _ => {}
        }
        if self.budget.is_some_and(|b| b > MATCH_BUDGET_MAX) {
            return Err(invalid(format!("budget is at most {MATCH_BUDGET_MAX}")));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct GlossaryMatchOut {
    /// The terms the text uses, in the order of their first use, each the entry that counts in the scope.
    pub terms: Vec<GlossaryTerm>,
    /// True when the budget left terms out.
    #[serde(default, skip_serializing_if = "is_false")]
    pub truncated: bool,
}

pub struct GlossaryMatch;

impl Op for GlossaryMatch {
    const SPEC: Spec = Spec {
        name: "glossary.match",
        effect: Effect::Read,
        layer: Layer::Core,
        toolset: TOOLSET,
        summary: "Find the glossary terms a text or document uses",
        guidance: "Answer with the terms of a project's scope that appear in the text, or in a Drive document with doc, with their short definitions: call it before you act on a plan or doc that uses the project's words. \
                   A term matches as a whole word by its name or an alias. It matches in any case, except an all-caps or code-like name (with `_`, `.`, `/` or `:`), which matches only as written. \
                   Code spans and fenced code never match. Terms come in the order the text first uses them, until their names and short definitions fill budget characters; truncated says the budget cut the list. \
                   Get the whole definition, words to avoid and code names with glossary.define.",
    };
    type In = GlossaryMatchIn;
    type Out = GlossaryMatchOut;
}
