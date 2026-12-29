//! The op catalog. An op is declared once as a type: its `In` struct drives the
//! clap CLI, the RPC params and the MCP input schema.

pub mod agent;
pub mod cli;
pub mod core;
pub mod mcp;

#[cfg(test)]
mod tests;

use ktrlr_proto::{ErrorKind, RpcError};
use schemars::JsonSchema;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

pub(crate) fn invalid(message: impl Into<String>) -> RpcError {
    RpcError::new(ErrorKind::Invalid, message)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effect {
    Read,
    Write,
}

/// Which layer an op belongs to. Core ops are domain-agnostic; agent ops build on core.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layer {
    Core,
    Agent,
}

impl Layer {
    pub const ALL: [Layer; 2] = [Layer::Core, Layer::Agent];

    pub fn as_str(self) -> &'static str {
        match self {
            Layer::Core => "core",
            Layer::Agent => "agent",
        }
    }
}

impl Effect {
    pub fn as_str(self) -> &'static str {
        match self {
            Effect::Read => "read",
            Effect::Write => "write",
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Spec {
    /// `<resource>.<verb>`: the RPC method. The MCP tool name replaces `.` with `_`.
    pub name: &'static str,
    pub effect: Effect,
    pub layer: Layer,
    pub toolset: &'static str,
    /// One line, no period: the CLI `about` and the start of the MCP description.
    pub summary: &'static str,
    /// The CLI `long_about` and the end of the MCP description. May be empty.
    pub guidance: &'static str,
}

/// One op. `In` is the single declaration of its arguments: serde for RPC,
/// schemars for MCP, clap::Args for the CLI. Doc comments on its fields feed
/// both clap help and the JSON schema.
///
/// `Out` is the reply's wire shape, served to the app, mods, the CLI and MCP.
/// Prefer a reply struct declared next to the op. An `Out` that reuses a domain
/// record (`SessionView`, `Memory`, `Review`, `Notification`, `Item`, ...) makes
/// that record's serde shape public API: renaming or retyping one of its fields
/// is a protocol change for every op that returns it.
pub trait Op: 'static {
    const SPEC: Spec;
    type In: Serialize + DeserializeOwned + JsonSchema + clap::Args + Validate;
    type Out: Serialize + DeserializeOwned + JsonSchema;
}

pub trait Validate {
    fn validate(&self) -> Result<(), RpcError> {
        Ok(())
    }
}

#[derive(Clone)]
pub struct OpInfo {
    pub spec: Spec,
    pub input_schema: fn() -> Value,
    pub output_schema: fn() -> Value,
    pub cli_args: fn(clap::Command) -> clap::Command,
    pub cli_input: fn(&clap::ArgMatches) -> Result<Value, RpcError>,
}

/// The dotted paths of every property an input schema names, through `$ref`s into its `$defs` and through
/// `allOf`, `anyOf` and `oneOf`, sorted.
fn field_paths(schema: &Value) -> Vec<String> {
    fn walk(node: &Value, defs: &Value, prefix: &str, seen: &mut Vec<String>, out: &mut std::collections::BTreeSet<String>) {
        if let Some(name) = node.get("$ref").and_then(Value::as_str).and_then(|r| r.rsplit('/').next()) {
            // A recursive type would walk forever.
            if seen.iter().any(|s| s == name) {
                return;
            }
            seen.push(name.to_owned());
            walk(&defs[name], defs, prefix, seen, out);
            seen.pop();
        }
        for key in ["allOf", "anyOf", "oneOf"] {
            for branch in node.get(key).and_then(Value::as_array).into_iter().flatten() {
                walk(branch, defs, prefix, seen, out);
            }
        }
        for (name, property) in node.get("properties").and_then(Value::as_object).into_iter().flatten() {
            let path = format!("{prefix}{name}");
            walk(property, defs, &format!("{path}."), seen, out);
            out.insert(path);
        }
    }
    let defs = schema.get("$defs").or_else(|| schema.get("definitions")).cloned().unwrap_or(Value::Null);
    let mut out = std::collections::BTreeSet::new();
    walk(schema, &defs, "", &mut Vec::new(), &mut out);
    out.into_iter().collect()
}

fn schema_value<T: JsonSchema>() -> Value {
    serde_json::to_value(schemars::schema_for!(T)).expect("a schema is JSON")
}

fn cli_input<I>(matches: &clap::ArgMatches) -> Result<Value, RpcError>
where
    I: Serialize + clap::FromArgMatches + Validate,
{
    let input = I::from_arg_matches(matches).map_err(|e| RpcError::new(ErrorKind::Invalid, e.to_string()))?;
    input.validate()?;
    serde_json::to_value(&input).map_err(|e| RpcError::new(ErrorKind::Internal, e.to_string()))
}

pub fn info<O: Op>() -> OpInfo {
    OpInfo { spec: O::SPEC, input_schema: schema_value::<O::In>, output_schema: schema_value::<O::Out>, cli_args: <O::In as clap::Args>::augment_args, cli_input: cli_input::<O::In> }
}

pub struct Catalog {
    ops: Vec<OpInfo>,
}

impl Catalog {
    pub fn all() -> Self {
        Catalog {
            ops: vec![
                info::<core::tasks::TaskCreate>(),
                info::<agent::tasks::TaskList>(),
                info::<core::tasks::TaskShow>(),
                info::<core::tasks::TaskUpdate>(),
                info::<core::tasks::TaskDelete>(),
                info::<core::tasks::TaskPrune>(),
                info::<core::tasks::TaskArchive>(),
                info::<core::tasks::TaskRestore>(),
                info::<core::tasks::TaskComment>(),
                info::<core::tasks::TaskNext>(),
                info::<core::tasks::TaskGroupSet>(),
                info::<core::tasks::TaskGroupDelete>(),
                info::<core::tasks::TaskGroupList>(),
                info::<core::memory::MemoryAdd>(),
                info::<core::memory::MemoryShow>(),
                info::<core::memory::MemoryList>(),
                info::<core::memory::MemorySearch>(),
                info::<core::memory::MemoryEdit>(),
                info::<core::memory::MemoryRetire>(),
                info::<core::memory::MemoryRestore>(),
                info::<core::memory::MemoryDelete>(),
                info::<core::memory::MemoryFeedback>(),
                info::<core::memory::MemoryApprove>(),
                info::<core::memory::MemoryRevisions>(),
                info::<core::memory::MemoryUses>(),
                info::<agent::memory::MemoryRecall>(),
                info::<core::memory::MemoryGraph>(),
                info::<core::memory::MemoryCopy>(),
                info::<core::user::UserShow>(),
                info::<core::user::UserSet>(),
                info::<core::runs::RunList>(),
                info::<core::runs::RunShow>(),
                info::<core::runs::RunLogs>(),
                info::<core::runs::RunCancel>(),
                info::<core::runs::RunRetry>(),
                info::<core::runs::RunExec>(),
                info::<core::terminals::TerminalList>(),
                info::<core::terminals::TerminalRead>(),
                info::<core::terminals::TerminalSend>(),
                info::<core::terminals::TerminalKeys>(),
                info::<agent::terminals::TerminalHc>(),
                info::<core::drive::DriveProjects>(),
                info::<core::drive::DriveList>(),
                info::<core::drive::DriveRead>(),
                info::<core::drive::DriveFile>(),
                info::<core::drive::DriveTable>(),
                info::<core::drive::FileRead>(),
                info::<core::drive::FileBytes>(),
                info::<core::drive::FileList>(),
                info::<core::drive::FileWatch>(),
                info::<core::drive::DriveUpload>(),
                info::<core::drive::DriveMkdir>(),
                info::<core::drive::DriveMove>(),
                info::<core::drive::DriveDelete>(),
                info::<core::drive::DriveSearch>(),
                info::<core::drive::DriveResolve>(),
                info::<core::glossary::GlossaryList>(),
                info::<core::glossary::GlossaryDefine>(),
                info::<core::glossary::GlossaryMatch>(),
                info::<core::machines::MachineList>(),
                info::<core::machines::MachineAdd>(),
                info::<core::machines::MachineUpdate>(),
                info::<core::machines::MachineRemove>(),
                info::<core::machines::MachineConnect>(),
                info::<core::machines::MachineRename>(),
                info::<core::machines::MachineWhich>(),
                info::<core::machines::MachineSurface>(),
                info::<core::paths::DaemonPaths>(),
                info::<core::update::DaemonUpdate>(),
                info::<core::debug::DebugStats>(),
                info::<core::debug::DebugProfile>(),
                info::<core::debug::DebugTerminalCpu>(),
                info::<core::ports::PortForward>(),
                info::<core::ports::PortList>(),
                info::<core::ports::PortClose>(),
                info::<core::ports::PortListening>(),
                info::<core::inbox::InboxList>(),
                info::<core::inbox::InboxCreate>(),
                info::<core::inbox::InboxUpdate>(),
                info::<core::inbox::InboxDelete>(),
                info::<core::inbox::InboxFolderCreate>(),
                info::<core::inbox::InboxFolderUpdate>(),
                info::<core::inbox::InboxFolderDelete>(),
                info::<core::inbox::InboxItemList>(),
                info::<core::inbox::InboxItemShow>(),
                info::<core::inbox::InboxItemArchive>(),
                info::<core::inbox::InboxItemMark>(),
                info::<core::inbox::InboxItemPost>(),
                info::<core::inbox::InboxItemPr>(),
                info::<core::inbox::InboxItemImage>(),
                info::<core::inbox::InboxSeen>(),
                info::<core::inbox::InboxArchiveRead>(),
                info::<agent::actions::ActionList>(),
                info::<agent::actions::ActionRun>(),
                info::<core::workflow::WorkflowList>(),
                info::<core::workflow::WorkflowCreate>(),
                info::<core::workflow::WorkflowDelete>(),
                info::<core::workflow::WorkflowRename>(),
                info::<core::workflow::WorkflowGet>(),
                info::<core::workflow::WorkflowPut>(),
                info::<core::workflow::WorkflowChange>(),
                info::<core::workflow::WorkflowNodeTypes>(),
                info::<core::workflow::WorkflowRefresh>(),
                info::<core::workflow::WorkflowRun>(),
                info::<core::workflow::WorkflowPreview>(),
                info::<core::workflow::WorkflowMigrate>(),
                info::<core::kv::KvGet>(),
                info::<core::kv::KvSet>(),
                info::<core::kv::KvDelete>(),
                info::<core::kv::KvList>(),
                info::<agent::sessions::SessionCreate>(),
                info::<agent::sessions::SessionList>(),
                info::<agent::sessions::SessionShow>(),
                info::<agent::sessions::SessionUpdate>(),
                info::<agent::sessions::SessionStop>(),
                info::<agent::sessions::SessionSwitch>(),
                info::<agent::sessions::SessionEnd>(),
                info::<agent::sessions::SessionRevive>(),
                info::<agent::sessions::SessionStart>(),
                info::<agent::sessions::SessionOpen>(),
                info::<agent::sessions::SessionRisk>(),
                info::<agent::asks::AskCreate>(),
                info::<agent::asks::AskWait>(),
                info::<agent::asks::AskAnswer>(),
                info::<agent::asks::AskReply>(),
                info::<agent::asks::AskCancel>(),
                info::<agent::asks::AskWithdraw>(),
                info::<agent::asks::AskList>(),
                info::<agent::conversation::ConversationShow>(),
                info::<agent::conversation::ConversationSwitch>(),
                info::<agent::conversation::ConversationSend>(),
                info::<agent::conversation::ConversationShell>(),
                info::<agent::conversation::ConversationAnswer>(),
                info::<agent::conversation::ConversationDismiss>(),
                info::<agent::conversation::ConversationInterrupt>(),
                info::<agent::conversation::ConversationQueue>(),
                info::<agent::conversation::ConversationQueueMove>(),
                info::<agent::conversation::ConversationQueueRemove>(),
                info::<agent::conversation::ConversationQueueSend>(),
                info::<agent::conversation::ConversationMode>(),
                info::<agent::conversation::ConversationModel>(),
                info::<agent::conversation::ConversationAttach>(),
                info::<agent::conversation::ConversationFiles>(),
                info::<agent::conversation::ConversationHistory>(),
                info::<agent::conversation::ConversationPast>(),
                info::<agent::conversation::ConversationImageShow>(),
                info::<agent::conversation::ConversationTaskOutputShow>(),
                info::<agent::conversation::ConversationTaskStop>(),
                info::<agent::conversation::ConversationSubagentStop>(),
                info::<agent::conversation::ConversationSubagentShow>(),
                info::<agent::conversation::ConversationClose>(),
                info::<agent::conversation::ConversationNew>(),
                info::<agent::conversation::ConversationAdopt>(),
                info::<agent::sessions::SessionRecycle>(),
                info::<agent::sessions::SessionDelete>(),
                info::<agent::sessions::SessionRead>(),
                info::<agent::sessions::SessionSend>(),
                info::<agent::sessions::SessionWait>(),
                info::<agent::sessions::SessionPrune>(),
                info::<agent::repos::RepoList>(),
                info::<agent::repos::RepoInfo>(),
                info::<agent::repos::RepoStatus>(),
                info::<agent::diff::DiffChanges>(),
                info::<agent::diff::DiffFiles>(),
                info::<agent::diff::DiffContext>(),
                info::<agent::diff::DiffBranches>(),
                info::<agent::diff::DiffLocate>(),
                info::<agent::diff::BranchList>(),
                info::<agent::diff::BranchSwitch>(),
                info::<agent::diff::BranchPush>(),
                info::<agent::diff::BranchSync>(),
                info::<agent::ship::SessionShip>(),
                info::<agent::ship::PrDraftSet>(),
                info::<agent::ship::PrOpen>(),
                info::<agent::reviews::ReviewPut>(),
                info::<agent::reviews::ReviewList>(),
                info::<agent::reviews::ReviewStateOp>(),
                info::<agent::reviews::ReviewClear>(),
                info::<agent::reviews::ReviewClearDescription>(),
                info::<agent::reviews::ReviewDismiss>(),
                info::<agent::reviews::ReviewViewed>(),
                info::<agent::reviews::ReviewComment>(),
                info::<agent::reviews::ReviewUncomment>(),
                info::<agent::reviews::ReviewSend>(),
                info::<agent::reviews::ReviewPublish>(),
                info::<agent::reviews::ReviewSeen>(),
                info::<agent::reviews::ReviewReply>(),
                info::<agent::repos::RepoDiff>(),
                info::<agent::repos::RepoCommit>(),
                info::<agent::repos::RepoSuggestFolders>(),
                info::<agent::repos::RepoSetFolders>(),
                info::<agent::repos::RepoCheckoutShow>(),
                info::<agent::repos::RepoCheckoutSet>(),
                info::<agent::rules::RulesResolve>(),
                info::<core::tags::TagEdit>(),
                info::<core::tags::TagSet>(),
                info::<core::tags::TagList>(),
                info::<agent::agents::AgentDetect>(),
                info::<agent::agents::AgentSet>(),
                info::<agent::agents::AgentWire>(),
                info::<agent::agents::AgentViewSet>(),
                info::<agent::share::ShareSettings>(),
                info::<agent::share::ShareCreate>(),
                info::<agent::share::ShareList>(),
                info::<agent::share::ShareShow>(),
                info::<agent::share::ShareDecisions>(),
                info::<agent::share::ShareAllow>(),
                info::<agent::share::ShareDeny>(),
                info::<agent::share::ShareInvite>(),
                info::<agent::share::ShareRemove>(),
                info::<agent::share::ShareSetRole>(),
                info::<agent::share_documents::ShareParts>(),
                info::<agent::share_documents::ShareDiffShow>(),
                info::<agent::share::ShareUninvite>(),
                info::<agent::share::ShareLink>(),
                info::<agent::share::ShareTyping>(),
                info::<agent::share::ShareChat>(),
                info::<agent::share_threads::ShareThreads>(),
                info::<agent::share_threads::ShareComment>(),
                info::<agent::share_threads::ShareReply>(),
                info::<agent::share_threads::ShareResolve>(),
                info::<agent::share_threads::ShareEditComment>(),
                info::<agent::share_threads::ShareDeleteComment>(),
                info::<agent::share_threads::ShareSendThreads>(),
                info::<agent::share_threads::ShareJoinedThreads>(),
                info::<agent::share_threads::ShareJoinedThread>(),
                info::<agent::share::ShareExtend>(),
                info::<agent::share::ShareStop>(),
                info::<agent::share::ShareApprove>(),
                info::<agent::share::ShareReject>(),
                info::<agent::share::ShareJoin>(),
                info::<agent::share::ShareJoined>(),
                info::<agent::share::ShareJoinedImage>(),
                info::<agent::share_documents::ShareJoinedDocuments>(),
                info::<agent::share_documents::ShareJoinedDocument>(),
                info::<agent::share_diff::ShareJoinedDiff>(),
                info::<agent::share_diff::ShareJoinedDiffFiles>(),
                info::<agent::share_tasks::ShareJoinedTasks>(),
                info::<agent::share::ShareLeave>(),
                info::<agent::share::SharePropose>(),
                info::<agent::share::ShareWithdraw>(),
                info::<agent::share::ShareJoinedTyping>(),
                info::<agent::share::ShareJoinedChat>(),
                info::<agent::share::ShareJoinedStop>(),
                info::<agent::share_commands::ShareLevel>(),
                info::<agent::share_commands::ShareAnswer>(),
                info::<agent::driver_ops::AgentCheck>(),
                info::<agent::driver_ops::AgentRender>(),
                info::<agent::setup::SetupCheck>(),
                info::<core::pins::PinAdd>(),
                info::<core::pins::PinRemove>(),
                info::<core::pins::PinMove>(),
                info::<core::pins::PinList>(),
                info::<core::notifications::NotificationRaise>(),
                info::<core::notifications::NotificationList>(),
                info::<core::notifications::NotificationRead>(),
                info::<core::notifications::InputActive>(),
                info::<core::push::PushRegister>(),
                info::<core::push::PushUnregister>(),
                info::<core::push::PushTest>(),
                info::<core::push::PushList>(),
                info::<agent::workspaces::WorkspaceList>(),
                info::<agent::workspaces::WorkspaceShow>(),
                info::<agent::workspaces::WorkspaceLibrary>(),
                info::<agent::workspaces::WorkspaceCreate>(),
                info::<agent::workspaces::WorkspaceUpdate>(),
                info::<agent::workspaces::WorkspaceDelete>(),
                info::<agent::pieces::PieceRename>(),
                info::<agent::plugins::PluginList>(),
                info::<agent::plugins::PluginShow>(),
                info::<agent::plugins::PluginPieces>(),
                info::<agent::plugins::PluginEnable>(),
                info::<agent::plugins::PluginDisable>(),
                info::<agent::plugins::PluginAdd>(),
                info::<agent::plugins::PluginNew>(),
                info::<agent::plugins::PluginSetTitle>(),
                info::<agent::plugins::PluginMigration>(),
                info::<agent::plugins::PluginMove>(),
                info::<agent::plugins::PluginCopy>(),
                info::<agent::plugins::PluginCollectionList>(),
                info::<agent::plugins::PluginCollectionAdd>(),
                info::<agent::plugins::PluginCollectionRemove>(),
                info::<agent::plugins::PluginJobList>(),
                info::<agent::plugins::PluginJobSet>(),
                info::<agent::plugins::PluginModRoots>(),
                info::<agent::plugin_bindings::PluginBindingList>(),
                info::<agent::plugin_bindings::PluginBindingSet>(),
                info::<agent::plugin_bindings::PluginBindingUnset>(),
                info::<agent::plugin_bindings::PluginInputList>(),
                info::<agent::plugin_bindings::PluginInputSet>(),
                info::<agent::plugin_installs::PluginInstall>(),
                info::<agent::plugin_installs::PluginUpdate>(),
                info::<agent::plugin_installs::PluginPin>(),
                info::<agent::plugin_installs::PluginRemove>(),
                info::<agent::plugin_installs::PluginCatalog>(),
                info::<agent::plugin_installs::PluginVersions>(),
                info::<agent::plugin_installs::PluginCheckUpdates>(),
                info::<agent::plugin_installs::PluginSourceList>(),
                info::<agent::plugin_installs::PluginSourceTrust>(),
                info::<agent::plugin_installs::PluginSourceDismiss>(),
                info::<agent::plugin_installs::PluginSourceUntrust>(),
                info::<agent::cloud::CloudLogin>(),
                info::<agent::cloud::CloudLogout>(),
                info::<agent::cloud::CloudStatus>(),
                info::<agent::cloud::CloudPush>(),
                info::<agent::cloud::CloudShare>(),
                info::<agent::cloud::CloudUnshare>(),
                info::<agent::cloud::CloudDelete>(),
                info::<agent::cloud::CloudShares>(),
                info::<agent::cloud::CloudPullComments>(),
                info::<agent::cloud::CloudReply>(),
                info::<agent::cloud::CloudResolve>(),
                info::<agent::schedules::ScheduleList>(),
                info::<agent::schedules::SchedulePause>(),
                info::<agent::schedules::ScheduleResume>(),
                info::<agent::schedules::ScheduleRun>(),
                info::<agent::schedules::SchedulePreview>(),
                info::<agent::drive::DriveShow>(),
                info::<agent::drive::DrivePath>(),
                info::<agent::drive::DriveInit>(),
                info::<agent::drive::DriveComments>(),
                info::<agent::drive::DriveComment>(),
                info::<agent::drive::DriveUncomment>(),
                info::<agent::drive::DriveSendComments>(),
                info::<agent::drive::DriveCommentsSent>(),
                info::<agent::drive::DriveDiscardComments>(),
                info::<agent::drive::DriveCloudThreads>(),
            ],
        }
    }

    /// Keeps the ops of the named toolsets or layers. An unknown name is an error so a typo in `--tools` fails at startup.
    /// The ops of the named toolsets and layers, plus two names of sets: `default` (`mcp::DEFAULT_OPS`) and `all`.
    pub fn select(&self, names: &[String]) -> Result<Catalog, RpcError> {
        let is_layer = |name: &str| Layer::ALL.iter().any(|layer| layer.as_str() == name);
        let is_set = |name: &str| name == "default" || name == "all";
        for name in names {
            if !is_set(name) && !is_layer(name) && !self.ops.iter().any(|op| op.spec.toolset == name) {
                return Err(RpcError::new(ErrorKind::Invalid, format!("unknown toolset {name:?}: name a toolset, a layer (core, agent), default or all")));
            }
        }
        let wanted = |op: &&OpInfo| names.iter().any(|n| n == "all" || (n == "default" && mcp::DEFAULT_OPS.contains(&op.spec.name)) || n == op.spec.toolset || n == op.spec.layer.as_str());
        Ok(Catalog { ops: self.ops.iter().filter(wanted).cloned().collect() })
    }

    /// The whole catalog as JSON, sorted by op name. Clients and the checked-in catalog file read this,
    /// so the output must stay deterministic: schemars sorts nothing, and serde_json keeps object keys sorted.
    pub fn describe(&self) -> Value {
        let mut ops: Vec<&OpInfo> = self.ops.iter().collect();
        ops.sort_by_key(|op| op.spec.name);
        Value::Array(
            ops.into_iter()
                .map(|op| {
                    serde_json::json!({
                        "name": op.spec.name,
                        "layer": op.spec.layer.as_str(),
                        "toolset": op.spec.toolset,
                        "effect": op.spec.effect.as_str(),
                        "summary": op.spec.summary,
                        "guidance": op.spec.guidance,
                        "input_schema": (op.input_schema)(),
                        "output_schema": (op.output_schema)(),
                    })
                })
                .collect(),
        )
    }

    /// The published op catalog: the protocol generation and [`Catalog::describe`].
    /// `ktrl ops` prints it and `api/ktrl-ops.json` locks it.
    pub fn document(&self) -> Value {
        sorted_keys(serde_json::json!({"generation": ktrlr_proto::GENERATION, "capabilities": ktrlr_proto::surface::CAPABILITIES, "ops": self.describe()}))
    }

    /// What a daemon built with this catalog accepts: each op with the dotted paths of its input fields, and the
    /// capabilities. A hub checks a forwarded call against the remote's.
    pub fn surface(&self) -> ktrlr_proto::surface::Surface {
        let ops = self.ops.iter().map(|op| (op.spec.name.to_owned(), field_paths(&(op.input_schema)()))).collect();
        ktrlr_proto::surface::Surface { ops, capabilities: ktrlr_proto::surface::CAPABILITIES.iter().map(|c| (*c).to_owned()).collect() }
    }

    pub fn get(&self, name: &str) -> Option<&OpInfo> {
        self.ops.iter().find(|op| op.spec.name == name)
    }

    pub fn iter(&self) -> impl Iterator<Item = &OpInfo> {
        self.ops.iter()
    }
}

/// Rebuilds every object with its keys in sorted order. serde_json keeps
/// insertion order when any crate in the build turns on `preserve_order`
/// (gpui does), so without this the catalog's bytes depend on which crates
/// are built together, and the lock in `api/ktrl-ops.json` breaks.
fn sorted_keys(value: Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut entries: Vec<(String, Value)> = map.into_iter().collect();
            entries.sort_by(|a, b| a.0.cmp(&b.0));
            Value::Object(entries.into_iter().map(|(k, v)| (k, sorted_keys(v))).collect())
        }
        Value::Array(items) => Value::Array(items.into_iter().map(sorted_keys).collect()),
        other => other,
    }
}
