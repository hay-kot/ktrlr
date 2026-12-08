//! The drop-default migration (`.hive/plans/2026-12-08-drop-the-default-plugin.md`): every piece gets a `<plugin>:<name>` id, and
//! loose pieces move into one target plugin. This module only computes the plan. `plugin.migration` shows it, and nothing here
//! writes.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use ktrlr_ops::agent::plugins::{MigrationIn, MigrationMove, MigrationOut, MigrationSkip, PluginMigration};
use ktrlr_ops::core::machines::LOCAL;
use ktrlr_proto::{ErrorKind, RpcError};
use sessions::{Kind, State};

use crate::inbox::{DIR as WORKFLOWS_DIR, WORKFLOW_EXTENSION};
use crate::plugin_mods::{PLUGIN_LAYOUTS, PLUGIN_MODS, valid_name};
use crate::plugins::{PLUGIN_WORKFLOWS, with_db, with_registry};
use crate::{Inner, Router};

/// The `plugin_meta` key that marks the migration as done on this machine.
pub(crate) const DONE_KEY: &str = "default_migrated";

/// The name of the plugin that takes the loose pieces when there is no old default to take them.
const PERSONAL: &str = "personal";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kinds {
    Workflow,
    Workspace,
    Mod,
    Layout,
}

impl Kinds {
    fn label(self) -> &'static str {
        match self {
            Kinds::Workflow => "workflow",
            Kinds::Workspace => "workspace",
            Kinds::Mod => "mod",
            Kinds::Layout => "layout",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Target {
    Existing(String),
    New(String),
}

impl Target {
    pub(crate) fn name(&self) -> &str {
        match self {
            Target::Existing(name) | Target::New(name) => name,
        }
    }
}

/// A piece of the old default plugin that gets its `<plugin>:` id where it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct IdMove {
    pub kind: Kinds,
    pub from: String,
    pub to: String,
}

/// A loose piece and the id it has in the target plugin. Mods and layouts are not here: the app owns them.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) enum LooseMove {
    Workspace { key: String, dir: PathBuf, to: String },
    Workflow { stem: String, file: PathBuf, to: String },
    Mcp { name: String, to: String },
    Package { name: String, to: String },
    SharedSkill { name: String, to: String },
}

impl LooseMove {
    fn shown(&self) -> MigrationMove {
        let (kind, from, to) = match self {
            LooseMove::Workspace { key, to, .. } => ("workspace", key, to),
            LooseMove::Workflow { stem, to, .. } => ("workflow", stem, to),
            LooseMove::Mcp { name, to } => ("mcp", name, to),
            LooseMove::Package { name, to } => ("skill-package", name, to),
            LooseMove::SharedSkill { name, to } => ("shared-skill", name, to),
        };
        MigrationMove { kind: kind.to_owned(), from: from.clone(), to: to.clone() }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Skip {
    pub id: String,
    pub why: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Plan {
    pub target: Target,
    pub ids: Vec<IdMove>,
    pub loose: Vec<LooseMove>,
    pub skipped: Vec<Skip>,
}

/// The first collection's old `default:` plugin, when it is the person's own and loads: its pieces have bare ids.
struct OldDefault {
    name: String,
    folder: PathBuf,
    /// A folder plugin of the collection, which can take the loose pieces. An outside `path:` cannot.
    can_take_pieces: bool,
}

fn old_default(inner: &Inner) -> Option<OldDefault> {
    with_registry(inner, |registry| {
        let name = registry.collections.first()?.default.clone()?;
        let plugin = registry.plugin(&name)?;
        if plugin.origin != ::plugins::Origin::Mine || !plugin.loadable {
            return None;
        }
        Some(OldDefault { name, folder: plugin.folder.clone(), can_take_pieces: plugin.entry.get("path").is_none() && plugin.folder.is_dir() })
    })
}

/// A plugin name that no plugin holds yet: `personal`, `personal-2`, and so on.
fn free_plugin_name(inner: &Inner) -> String {
    let taken: BTreeSet<String> = with_registry(inner, |registry| registry.plugins.iter().map(|plugin| plugin.name.clone()).collect());
    let mut name = PERSONAL.to_owned();
    let mut n = 2;
    while taken.contains(&name) {
        name = format!("{PERSONAL}-{n}");
        n += 1;
    }
    name
}

/// File stems of `dir` with `extension`, sorted. Hidden files and folders are not pieces.
fn stems(dir: &Path, extension: &str) -> Vec<(String, PathBuf)> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut out: Vec<(String, PathBuf)> = entries
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            let name = path.file_name()?.to_str()?;
            if name.starts_with('.') || path.is_dir() || path.extension()? != extension {
                return None;
            }
            Some((path.file_stem()?.to_str()?.to_owned(), path))
        })
        .collect();
    out.sort();
    out
}

fn folder_names(dir: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut out: Vec<String> = entries.flatten().filter(|entry| entry.path().is_dir()).filter_map(|entry| entry.file_name().into_string().ok()).filter(|name| !name.starts_with('.') && valid_name(name)).collect();
    out.sort();
    out
}

/// The name a loose piece gets in the target: its own, else `<name>-root`, `<name>-root-2`, and so on. The name is then taken.
fn free_name(taken: &mut BTreeSet<String>, name: &str) -> String {
    let mut chosen = name.to_owned();
    let mut n = 1;
    while taken.contains(&chosen) {
        n += 1;
        chosen = if n == 2 { format!("{name}-root") } else { format!("{name}-root-{}", n - 1) };
    }
    taken.insert(chosen.clone());
    chosen
}

fn live_chat_workspaces(inner: &Inner) -> BTreeSet<String> {
    let state = inner.state();
    state
        .sessions
        .list()
        .unwrap_or_default()
        .into_iter()
        .filter(|session| session.kind == Kind::Chat && matches!(session.state, State::Active | State::Creating))
        .filter_map(|session| session.workspace)
        .collect()
}

/// What the migration would do on this machine.
///
/// A chat counts as running when its session is Active or Creating: the sessions store has no finer sign of a live agent process.
pub(crate) fn plan(inner: &Inner) -> Result<Plan, RpcError> {
    let old = old_default(inner);
    let target = match &old {
        Some(old) if old.can_take_pieces => Target::Existing(old.name.clone()),
        _ => Target::New(free_plugin_name(inner)),
    };
    let inventory = crate::agent_workspaces::root_inventory(inner);
    let config_home = &inner.options.paths.config_home;
    let live = live_chat_workspaces(inner);
    let mut skipped = Vec::new();

    // Bare ids today: a loose piece owns its bare name, and the default plugin's piece of that name is shadowed.
    let default_workflows: Vec<String> = old.as_ref().map(|old| stems(&old.folder.join(PLUGIN_WORKFLOWS), WORKFLOW_EXTENSION).into_iter().map(|(stem, _)| stem).collect()).unwrap_or_default();
    let default_workspaces: Vec<String> = match &old {
        Some(old) => inventory.keys.iter().filter(|(key, plugin)| !key.contains(':') && plugin.as_deref() == Some(old.name.as_str())).map(|(key, _)| key.clone()).collect(),
        None => Vec::new(),
    };
    let loose_workflows = stems(&config_home.join(WORKFLOWS_DIR), WORKFLOW_EXTENSION);

    // Names the target holds already, by kind. A new plugin holds none.
    let held_by_target = |kind: Kinds| -> BTreeSet<String> {
        match (&target, &old) {
            (Target::Existing(_), Some(_)) => match kind {
                Kinds::Workflow => default_workflows.iter().cloned().collect(),
                Kinds::Workspace => default_workspaces.iter().cloned().collect(),
                Kinds::Mod | Kinds::Layout => BTreeSet::new(),
            },
            _ => BTreeSet::new(),
        }
    };
    let target_prefix = format!("{}:", target.name());
    let held_names = |names: &[String]| -> BTreeSet<String> { names.iter().filter_map(|id| id.strip_prefix(&target_prefix)).map(str::to_owned).collect() };
    let target_is_old = matches!(target, Target::Existing(_));
    let held_mcps = if target_is_old { held_names(&inventory.mcps) } else { BTreeSet::new() };
    let held_packages = if target_is_old { held_names(&inventory.packages) } else { BTreeSet::new() };
    let held_skills: BTreeSet<String> = match &old {
        Some(old) if target_is_old => ::workspaces::skills::load_shared_skills(&old.folder.join(::workspaces::skills::SKILLS_DIR)).unwrap_or_default().into_iter().map(|skill| skill.slug).collect(),
        _ => BTreeSet::new(),
    };

    let mut loose = Vec::new();
    let plugin = target.name().to_owned();

    let mut taken = held_by_target(Kinds::Workspace);
    for (key, dir) in &inventory.workspaces {
        if live.contains(key) {
            skipped.push(Skip { id: key.clone(), why: "a chat is running".to_owned() });
            continue;
        }
        let name = free_name(&mut taken, key);
        loose.push(LooseMove::Workspace { key: key.clone(), dir: dir.clone(), to: format!("{plugin}:{name}") });
    }

    let mut taken = held_by_target(Kinds::Workflow);
    for (stem, file) in &loose_workflows {
        let name = free_name(&mut taken, stem);
        loose.push(LooseMove::Workflow { stem: stem.clone(), file: file.clone(), to: format!("{plugin}:{name}") });
    }

    let root_mcps = inventory.mcps.iter().filter(|id| !id.contains(':'));
    let mut taken = held_mcps;
    for name in root_mcps {
        let chosen = free_name(&mut taken, name);
        loose.push(LooseMove::Mcp { name: name.clone(), to: format!("{plugin}:{chosen}") });
    }
    let mut taken = held_packages;
    for name in inventory.packages.iter().filter(|name| !name.contains(':')) {
        let chosen = free_name(&mut taken, name);
        loose.push(LooseMove::Package { name: name.clone(), to: format!("{plugin}:{chosen}") });
    }
    let mut taken = held_skills;
    for name in &inventory.shared_skills {
        let chosen = free_name(&mut taken, name);
        loose.push(LooseMove::SharedSkill { name: name.clone(), to: format!("{plugin}:{chosen}") });
    }

    // The daemon only knows plugin folders. Shipped mods and layouts sit beside the person's own in the config home, and nothing marks
    // which is which, so the app does the moving and the daemon lists no mod or layout as loose.
    if [PLUGIN_MODS, PLUGIN_LAYOUTS].iter().any(|dir| std::fs::read_dir(config_home.join(dir)).is_ok_and(|mut entries| entries.next().is_some())) {
        skipped.push(Skip { id: "mods and layouts".to_owned(), why: "the app migrates personal mods".to_owned() });
    }

    // Step 1: the old default's pieces. A loose piece of the same name keeps the bare rows, so the default's one starts fresh.
    let mut ids = Vec::new();
    if let Some(old) = &old {
        let loose_workspace_keys: BTreeSet<&str> = inventory.workspaces.iter().map(|(key, _)| key.as_str()).collect();
        let loose_workflow_stems: BTreeSet<&str> = loose_workflows.iter().map(|(stem, _)| stem.as_str()).collect();
        let mut add = |kind: Kinds, name: &str, shadowed: bool| {
            let to = format!("{}:{name}", old.name);
            if shadowed {
                skipped.push(Skip { id: to.clone(), why: format!("shadowed by a loose piece; starts fresh as {to}") });
            } else {
                ids.push(IdMove { kind, from: name.to_owned(), to });
            }
        };
        for name in &default_workflows {
            add(Kinds::Workflow, name, loose_workflow_stems.contains(name.as_str()));
        }
        for name in &default_workspaces {
            add(Kinds::Workspace, name, loose_workspace_keys.contains(name.as_str()));
        }
        for name in folder_names(&old.folder.join(PLUGIN_MODS)) {
            add(Kinds::Mod, &name, false);
        }
        for (name, _) in stems(&old.folder.join(PLUGIN_LAYOUTS), "json") {
            if valid_name(&name) {
                add(Kinds::Layout, &name, false);
            }
        }
    }
    Ok(Plan { target, ids, loose, skipped })
}

fn done(inner: &Inner) -> bool {
    with_db(inner, |db| db.meta(DONE_KEY)).ok().flatten().is_some()
}

fn shown(inner: &Inner, input: &MigrationIn) -> Result<MigrationOut, RpcError> {
    if input.machine != LOCAL {
        return Err(RpcError::new(ErrorKind::Invalid, format!("this daemon serves machine {LOCAL}, not {:?}", input.machine)).hint("the hub forwards a read to its machine"));
    }
    let plan = plan(inner)?;
    Ok(MigrationOut {
        machine: LOCAL.to_owned(),
        done: done(inner),
        backup: None,
        target: plan.target.name().to_owned(),
        ids: plan.ids.iter().map(|m| MigrationMove { kind: m.kind.label().to_owned(), from: m.from.clone(), to: m.to.clone() }).collect(),
        loose: plan.loose.iter().map(LooseMove::shown).collect(),
        skipped: plan.skipped.iter().map(|s| MigrationSkip { id: s.id.clone(), why: s.why.clone() }).collect(),
    })
}

pub(crate) fn handlers(router: &mut Router) {
    router.bind_free::<PluginMigration>(|inner, _, input| shown(inner, &input));
}
