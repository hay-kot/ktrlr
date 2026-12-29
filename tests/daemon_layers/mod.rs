use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use syn::visit::{self, Visit};
use syn::{Attribute, Expr, ImplItem, Item, ItemUse, Meta, Path as RustPath, Token, UseTree, punctuated::Punctuated};

use super::{files, read, root};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Role {
    Controller,
    Agent,
    Composition,
    Neutral,
}

use Role::{Agent, Composition, Controller, Neutral};

const MODULES: &[(Role, &[&str])] = &[
    (
        Controller,
        &[
            "daemon_paths",
            "daemon_update",
            "debug_profile",
            "debug_stats",
            "drive",
            "drive_comments",
            "drive_glossary",
            "drive_table",
            "drive_tags",
            "events",
            "file_watch",
            "forwards",
            "hang_watch",
            "inbox",
            "inbox_image",
            "inbox_migrate",
            "item_tags",
            "kv",
            "listening",
            "machines/catalog",
            "machines/conn",
            "machines/owner",
            "machines/queue",
            "machines/relay",
            "machines/ssh_agent",
            "machines/surfaces",
            "machines/tasks",
            "memories",
            "meter",
            "notifications",
            "op_ids",
            "pins",
            "push",
            "repeats",
            "run_service",
            "running_ops",
            "tasks",
            "terminals",
            "user",
            "watch_roots",
        ],
    ),
    (
        Agent,
        &[
            "actions",
            "agent_address",
            "agent_alerts",
            "agent_drivers",
            "agent_exits",
            "agent_launches",
            "agent_rows",
            "agent_sessions",
            "agent_trust",
            "agent_wiring",
            "agent_workspaces",
            "agent_wrappers",
            "agents",
            "built_in",
            "chats",
            "conversation",
            "diff",
            "forge",
            "github",
            "herdr_labels",
            "late_answers",
            "machines/older_agents",
            "machines/session_wait",
            "repo_changes",
            "repo_checkout",
            "repo_folders",
            "repo_info",
            "review_publish",
            "review_standing",
            "reviews",
            "rules",
            "rules_copy",
            "rules_handlers",
            "session_runs",
            "session_setup",
            "session_token",
            "setup_check",
            "share",
            "skills",
            "unattended",
        ],
    ),
    (
        Composition,
        &[
            "apps",
            "asks",
            "cloud",
            "cloud_client",
            "cloud_news",
            "cloud_uploads",
            "config",
            "config_file",
            "default_migrate",
            "jobs",
            "lib",
            "machines",
            "machines/drive_route",
            "machines/ends",
            "machines/inputs",
            "machines/install",
            "machines/link",
            "machines/memory_route",
            "machines/plugin_route",
            "machines/qualify",
            "machines/remote",
            "machines/route",
            "machines/workspace_route",
            "pieces",
            "plugin_bindings",
            "plugin_db",
            "plugin_index",
            "plugin_installs",
            "plugin_migrate",
            "plugin_mods",
            "plugin_move",
            "plugin_pieces",
            "plugin_trust",
            "plugin_updates",
            "plugins",
            "port_listening",
            "router",
            "scheduler",
            "schemas",
            "server",
            "ship",
            "surface",
            "workflow_starts",
        ],
    ),
    (Neutral, &["bounded", "contain", "errors", "logging", "paths", "platform", "powershell", "private_data", "proc_stats", "text"]),
];

// Dedicated subtrees inherit one role. The mixed machines tree lists each module separately.
const SUBTREES: &[&str] = &["conversation", "debug_profile", "platform", "proc_stats", "share"];

// Source and destination are modules, not file-wide permissions. Composition adapters can depend on both sides.
const KNOWN_EDGES: &[(&str, &str, &str)] = &[
    ("daemon_update", "session_token", "release downloads use the existing digest helper"),
    ("drive", "agent_sessions", "checkout Drive paths resolve a session reference"),
    ("drive", "ktrlr_ops::agent::drive", "the router also binds checkout-addressed Drive ops"),
    ("drive", "share", "a document move or edit refreshes its hosted share"),
    ("drive_comments", "ktrlr_ops::agent::drive", "sending document comments is an agent op"),
    ("events", "agent_sessions", "the snapshot can carry sessions"),
    ("events", "agent_workspaces", "the snapshot can carry workspaces"),
    ("events", "reviews", "the snapshot can carry reviews"),
    ("item_tags", "agent_sessions", "session tag edits publish the changed session"),
    ("item_tags", "agent_workspaces", "workspace and schedule tags check the workspace and publish its change"),
    ("machines/conn", "machines/older_agents", "remote calls translate agent addressing for older peers"),
    ("machines/tasks", "ktrlr_ops::agent::tasks", "the hub fans out task.list with its agent filters"),
    ("memories", "agent_sessions", "memory attribution and recall look up the session's context"),
    ("memories", "conversation", "a memory can name its originating conversation agent"),
    ("memories", "ktrlr_ops::agent::memory", "recall resolves coding scope"),
    ("push", "agent_alerts", "a phone push can report a waiting agent"),
    ("run_service", "session_runs", "the run service registers the session-create retry"),
    ("tasks", "ktrlr_ops::agent::tasks", "task.list supports agent-specific filters"),
    ("tasks", "share", "a task edit refreshes the tasks of its hosted share"),
    ("terminals", "agent_address", "terminal.hc can target a session's named agent"),
    ("terminals", "agent_sessions", "terminal.hc can target a session"),
    ("terminals", "ktrlr_ops::agent::terminals", "the router also binds terminal.hc"),
];

type Roles<'a> = BTreeMap<&'a str, Role>;
type RustNames = Vec<String>;

fn role<'a>(module: &'a str, roles: &Roles<'a>) -> Option<(Role, &'a str)> {
    let head = module.split('/').next()?;
    if let Some(role) = roles.get(module) {
        Some((*role, module))
    } else if SUBTREES.contains(&head) {
        roles.get(head).map(|role| (*role, head))
    } else {
        None
    }
}

fn module_of(path: &Path) -> String {
    let name = path.to_str().unwrap().replace('\\', "/");
    if let Some(module) = name.strip_suffix("/mod.rs") { module.into() } else { name.strip_suffix(".rs").unwrap().into() }
}

struct Import {
    path: RustNames,
    local: Option<String>,
}

fn imports(tree: &UseTree, mut prefix: RustNames, out: &mut Vec<Import>) {
    match tree {
        UseTree::Path(path) => {
            prefix.push(path.ident.to_string());
            imports(&path.tree, prefix, out);
        }
        UseTree::Group(group) => group.items.iter().for_each(|tree| imports(tree, prefix.clone(), out)),
        UseTree::Name(name) => {
            let name = name.ident.to_string();
            if name != "self" || prefix.is_empty() {
                prefix.push(name);
            }
            let local = prefix.last().cloned();
            out.push(Import { path: prefix, local });
        }
        UseTree::Rename(rename) => {
            if rename.ident != "self" || prefix.is_empty() {
                prefix.push(rename.ident.to_string());
            }
            out.push(Import { path: prefix, local: Some(rename.rename.to_string()) });
        }
        UseTree::Glob(_) => out.push(Import { path: prefix, local: None }),
    }
}

fn needs_test(cfg: &Meta) -> bool {
    match cfg {
        Meta::Path(path) => path.is_ident("test"),
        Meta::List(list) if list.path.is_ident("all") || list.path.is_ident("any") => {
            let Ok(parts) = list.parse_args_with(Punctuated::<Meta, Token![,]>::parse_terminated) else { return false };
            if list.path.is_ident("all") { parts.iter().any(needs_test) } else { !parts.is_empty() && parts.iter().all(needs_test) }
        }
        _ => false,
    }
}

fn test_only(attrs: &[Attribute]) -> bool {
    attrs.iter().any(|attr| attr.path().is_ident("cfg") && attr.parse_args::<Meta>().is_ok_and(|cfg| needs_test(&cfg)))
}

struct References {
    scope: RustNames,
    imports: Vec<Import>,
    paths: BTreeSet<RustNames>,
}

impl<'ast> Visit<'ast> for References {
    fn visit_item(&mut self, item: &'ast Item) {
        let attrs = match item {
            Item::Const(i) => &i.attrs,
            Item::Enum(i) => &i.attrs,
            Item::ExternCrate(i) => &i.attrs,
            Item::Fn(i) => &i.attrs,
            Item::ForeignMod(i) => &i.attrs,
            Item::Impl(i) => &i.attrs,
            Item::Macro(i) => &i.attrs,
            Item::Mod(i) => &i.attrs,
            Item::Static(i) => &i.attrs,
            Item::Struct(i) => &i.attrs,
            Item::Trait(i) => &i.attrs,
            Item::TraitAlias(i) => &i.attrs,
            Item::Type(i) => &i.attrs,
            Item::Union(i) => &i.attrs,
            Item::Use(i) => &i.attrs,
            _ => return visit::visit_item(self, item),
        };
        if !test_only(attrs) {
            visit::visit_item(self, item);
        }
    }

    fn visit_impl_item(&mut self, item: &'ast ImplItem) {
        let attrs = match item {
            ImplItem::Const(i) => &i.attrs,
            ImplItem::Fn(i) => &i.attrs,
            ImplItem::Macro(i) => &i.attrs,
            ImplItem::Type(i) => &i.attrs,
            _ => return visit::visit_impl_item(self, item),
        };
        if !test_only(attrs) {
            visit::visit_impl_item(self, item);
        }
    }

    fn visit_item_mod(&mut self, item: &'ast syn::ItemMod) {
        self.scope.push(item.ident.to_string());
        visit::visit_item_mod(self, item);
        self.scope.pop();
    }

    fn visit_path(&mut self, path: &'ast RustPath) {
        let names: RustNames = path.segments.iter().map(|segment| segment.ident.to_string()).collect();
        self.paths.insert(anchored(&names, &self.scope).unwrap_or(names));
        visit::visit_path(self, path);
    }

    fn visit_item_use(&mut self, item: &'ast ItemUse) {
        let start = self.imports.len();
        imports(&item.tree, Vec::new(), &mut self.imports);
        for import in &mut self.imports[start..] {
            if let Some(path) = anchored(&import.path, &self.scope) {
                import.path = path;
            }
        }
    }

    fn visit_item_extern_crate(&mut self, item: &'ast syn::ItemExternCrate) {
        if let Some((_, alias)) = &item.rename {
            self.imports.push(Import { path: vec![item.ident.to_string()], local: Some(alias.to_string()) });
        }
    }

    fn visit_macro(&mut self, mac: &'ast syn::Macro) {
        visit::visit_macro(self, mac);
        // Expression-argument macros hide paths from the AST until their arguments are parsed.
        if let Ok(args) = mac.parse_body_with(Punctuated::<Expr, Token![,]>::parse_terminated) {
            args.iter().for_each(|arg| self.visit_expr(arg));
        }
    }
}

fn anchored(path: &[String], scope: &[String]) -> Option<RustNames> {
    match path.first()?.as_str() {
        "crate" | "ktrlr_ops" => Some(path.to_vec()),
        "self" | "super" => {
            let parents = path.iter().take_while(|part| *part == "super").count();
            let up_to = scope.len().checked_sub(parents)?;
            let skip = parents.max(1);
            Some(std::iter::once("crate".to_owned()).chain(scope[..up_to].iter().cloned()).chain(path[skip..].iter().cloned()).collect())
        }
        _ => None,
    }
}

fn agent_destination(path: &[String], roles: &Roles) -> Option<String> {
    match path {
        [root, layer, rest @ ..] if root == "ktrlr_ops" && layer == "agent" => Some(if let Some(module) = rest.first() { format!("ktrlr_ops::agent::{module}") } else { "ktrlr_ops::agent".into() }),
        [root, rest @ ..] if root == "crate" => (1..=rest.len()).rev().find_map(|len| {
            let module = rest[..len].join("/");
            let (role, key) = role(&module, roles)?;
            (role == Agent).then(|| key.to_owned())
        }),
        _ => None,
    }
}

fn agent_references(code: &str, module: &str, roles: &Roles) -> BTreeSet<String> {
    let file = syn::parse_file(code).unwrap_or_else(|err| panic!("cannot parse daemon module {module}: {err}"));
    let mut references = References { scope: module.split('/').map(str::to_owned).collect(), imports: Vec::new(), paths: BTreeSet::new() };
    references.visit_file(&file);
    let mut aliases = BTreeMap::<String, RustNames>::new();
    let resolve = |path: &[String], aliases: &BTreeMap<String, RustNames>| {
        let (head, suffix) = path.split_first()?;
        if matches!(head.as_str(), "crate" | "ktrlr_ops") { Some(path.to_vec()) } else { Some(aliases.get(head)?.iter().chain(suffix).cloned().collect()) }
    };
    let mut pending: Vec<_> = references.imports.iter().collect();
    let mut destinations = BTreeSet::new();
    loop {
        let before = pending.len();
        pending.retain(|import| {
            let Some(path) = resolve(&import.path, &aliases) else { return true };
            destinations.extend(agent_destination(&path, roles));
            if let Some(name) = import.local.as_ref().filter(|name| *name != "_") {
                aliases.insert(name.clone(), path);
            }
            false
        });
        if pending.len() == before {
            break;
        }
    }
    destinations.extend(references.paths.iter().filter_map(|path| resolve(path, &aliases)).filter_map(|path| agent_destination(&path, roles)));
    destinations
}

#[test]
fn the_daemon_boundary_scan_resolves_import_trees_aliases_and_calls() {
    let roles = [("agent_sessions", Agent), ("agents", Agent), ("conversation", Agent), ("machines/older_agents", Agent), ("skills", Agent)].into();
    let source = r#"
use crate::{agent_sessions as s, text};
use super::{older_agents as old};
use ::ktrlr_ops as ops;
use crate as daemon;
fn sample() {
    s::start();
    old::warn();
    dbg!(daemon::conversation::read::latest());
    let _: ops::agent::setup::SetupCheck;
    let _ = "crate::agents::not_a_path";
}
// use crate::agents;
mod nested {
    use super::super::super::skills;
}
#[cfg(test)]
mod tests {
    use ktrlr_ops::agent::sessions;
}
"#;
    assert_eq!(agent_references(source, "machines/tasks", &roles), ["agent_sessions", "conversation", "ktrlr_ops::agent::setup", "machines/older_agents", "skills"].map(str::to_owned).into());
}

#[test]
fn daemon_core_modules_reach_the_agent_layer_only_where_listed() {
    let src = root().join("crates/ktrlr-daemon/src");
    let roles: Roles = MODULES.iter().flat_map(|(role, modules)| modules.iter().map(|module| (*module, *role))).collect();
    assert_eq!(roles.len(), MODULES.iter().map(|(_, modules)| modules.len()).sum::<usize>(), "each module must have one role");
    let known: BTreeMap<_, _> = KNOWN_EDGES.iter().map(|&(source, dest, why)| ((source.to_owned(), dest.to_owned()), why)).collect();
    assert_eq!(known.len(), KNOWN_EDGES.len(), "each exception must have one reason");
    let mut sources = Vec::new();
    files(&src, &["rs"], &mut sources);
    let mut classified = BTreeSet::new();
    let mut observed = BTreeSet::new();
    let mut problems = Vec::new();
    sources.sort();
    for path in sources {
        let module = module_of(path.strip_prefix(&src).unwrap());
        let Some((role, key)) = role(&module, &roles) else {
            problems.push(format!("{module}: classify this daemon module"));
            continue;
        };
        classified.insert(key.to_owned());
        if matches!(role, Controller | Neutral) {
            observed.extend(agent_references(&read(&path), &module, &roles).into_iter().map(|dest| (module.clone(), dest)));
        }
    }
    for edge @ (source, dest) in &observed {
        if !known.contains_key(edge) {
            problems.push(format!("{source} -> {dest}: controller and neutral modules must not depend on the agent layer"));
        }
    }
    for (edge @ (source, dest), why) in &known {
        if !observed.contains(edge) {
            problems.push(format!("{source} -> {dest}: remove the unused exception ({why})"));
        }
    }
    problems.extend(roles.keys().filter(|module| !classified.contains(**module)).map(|module| format!("{module}: remove the stale classification")));
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}
