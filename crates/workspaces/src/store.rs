//! A snapshot of the workspaces in this machine's plugin folders, and "regenerate on open".

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use crate::catalog::{CatalogueEntry, Server, Transport, catalogue};
use crate::error::Error;
use crate::fsx::valid_dir_name;
use crate::generate::{GenerateInput, Outcome};
use crate::gocompat::go_quote;
use crate::library::{McpLibrary, McpServer};
use crate::manifest::{Workspace, load_workspace};
use crate::skills::{RenderedSkill, SharedSkill, SkillLibrary, load_shared_skills, load_skill_library, skill_library_path, skill_names};

pub const MANIFEST_FILE: &str = "agent-workspace.yaml";

/// Whether a change to `path` needs a reload. `AGENTS.md` is left out
/// because nothing reads it between opens.
pub fn is_watched_file(path: &Path) -> bool {
    let name = path.file_name().and_then(|name| name.to_str());
    matches!(name, Some(crate::skills::SKILLS_LIBRARY_FILE | MANIFEST_FILE))
}

/// What a workspace names that this machine cannot resolve.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Missing {
    pub mcps: Vec<String>,
    pub packages: Vec<String>,
}

/// One workspace directory's load outcome. A valid manifest carries
/// `workspace`; a broken one carries `error`, so a listing shows why it broke
/// rather than having it vanish.
#[derive(Debug, Clone)]
pub struct WorkspaceStatus {
    /// The key: `<plugin>:<name>`.
    pub dir: String,
    /// Read-only to ktrlr: the workspace at the top of a plugin's outside path.
    pub external: bool,
    /// The plugin whose folder holds it.
    pub plugin: Option<String>,
    pub path: PathBuf,
    /// Where its chats start and its files are generated: `path`, or for an installed plugin's workspace its run folder, so the
    /// installed copy stays as it was fetched.
    pub run_path: PathBuf,
    /// In an installed plugin: ktrlr reads it and never writes `path`.
    pub installed: bool,
    pub workspace: Option<Workspace>,
    pub error: Option<String>,
}

/// A snapshot of the workspaces of this machine's plugins. The caller reloads it with [`Store::new`] and
/// [`Store::with_plugins`]; watching the folders is the daemon's job.
#[derive(Default)]
pub struct Store {
    statuses: BTreeMap<String, WorkspaceStatus>,
    /// Plugin workspaces that lost their key to the one listed under it, as problems of that one.
    hidden: BTreeMap<String, Vec<String>>,
    /// Each loaded plugin's own MCP servers (`mcps:` of its `plugin.yaml`), one library per plugin so a bad one stays its own.
    plugin_servers: BTreeMap<String, PluginServers>,
    /// Each loaded plugin's skills: its folder (for `skills/`, read when a workspace opens) and its `skills.yml` packages.
    plugin_skills: BTreeMap<String, PluginSkills>,
    ktrl: Option<PathBuf>,
}

/// A plugin's skills: `skills/<name>/SKILL.md` in its folder, and the packages of its `skills.yml` (none without one).
struct PluginSkills {
    dir: PathBuf,
    packages: Result<SkillLibrary, String>,
}

/// The piece a plugin's broken `skills.yml` or unreadable `skills/` is a problem of.
pub const SKILLS_PIECE: &str = "skills:";

/// Where a selected skill comes from, for the rule on two skills of one name.
#[derive(Debug, Clone, PartialEq, Eq)]
enum SkillSource {
    /// Through a bare name, from the workspace's own plugin: it wins a name over any other source.
    Own(String),
    Plugin(String),
    Shipped,
}

impl SkillSource {
    fn label(&self) -> String {
        match self {
            SkillSource::Own(plugin) | SkillSource::Plugin(plugin) => format!("plugin {plugin}"),
            SkillSource::Shipped => "ktrlr".into(),
        }
    }

    /// The source a name lands in when two claim it, or None when neither may win.
    fn winner<'a>(a: &'a SkillSource, b: &'a SkillSource) -> Option<&'a SkillSource> {
        match (a, b) {
            (SkillSource::Own(_), _) | (_, SkillSource::Shipped) => Some(a),
            (_, SkillSource::Own(_)) | (SkillSource::Shipped, _) => Some(b),
            _ => None,
        }
    }
}

/// A workspace's skills as its agent folders get them.
#[derive(Debug, Default)]
struct SkillResolution {
    skills: Vec<RenderedSkill>,
    /// Declared names that select nothing, sorted.
    missing: Vec<String>,
    problems: Vec<String>,
}

/// A plugin's MCP servers by name, each checked on its own; the whole list is an error when `mcps:` is not a mapping.
type PluginServers = Result<BTreeMap<String, Result<Server, String>>, String>;

/// Reads the `mcps:` value of a plugin's `plugin.yaml` server by server.
fn plugin_servers(value: Option<&serde_json::Value>) -> PluginServers {
    let Some(value) = value.filter(|value| !value.is_null()) else { return Ok(BTreeMap::new()) };
    let Some(map) = value.as_object() else { return Err("plugin.yaml: mcps must be a mapping of server names to definitions".into()) };
    Ok(map.iter().map(|(name, definition)| (name.clone(), library_server(definition))).collect())
}

fn library_server(definition: &serde_json::Value) -> Result<Server, String> {
    let server: McpServer = serde_json::from_value(definition.clone()).map_err(|e| e.to_string())?;
    checked(&server)
}

fn checked(server: &McpServer) -> Result<Server, String> {
    server.validate()?;
    Ok(crate::catalog::server_from_library(server))
}

/// A workspace's MCP servers as its agent files get them, by the name each file gives the server.
#[derive(Debug, Default)]
struct Resolution {
    servers: BTreeMap<String, Server>,
    /// Declared names that resolve to no server, sorted.
    missing: Vec<String>,
    /// Why a declared server does not load, for the names that are not plainly unknown.
    problems: Vec<String>,
}

enum Lookup {
    Found(Server),
    /// Defined but unusable, or from a plugin that does not load here: the reason.
    Broken(String),
    Unknown,
}

/// A plugin whose workspaces the store reads: `workspaces/<name>/` in its folder, and for an outside path a workspace at the folder's
/// top. Its workspaces are keyed `<plugin>:<name>`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PluginFolder {
    pub plugin: String,
    pub folder: PathBuf,
    /// Listed by `path:` in the index. Only such a folder can be one workspace at its top.
    pub outside: bool,
    /// The `mcps:` value of its `plugin.yaml`, as read.
    pub mcps: Option<serde_json::Value>,
    /// Names under its `workspaces/` that this machine removed: they do not load. Only the built-in plugin has any, since its
    /// folder is rewritten from the binary and a delete there would not stick.
    pub removed: Vec<String>,
    /// Set for an installed plugin, whose folder is a read-only copy: each workspace `<name>` runs in `<run_root>/<name>`, where its
    /// generated files and its agents' files go.
    pub run_root: Option<PathBuf>,
}

/// The built-in plugin's name. `<this>:<name>` and a bare name nothing else holds select its skill packages, then a shipped skill.
pub const BUILT_IN_PLUGIN: &str = "ktrlr";

/// The prefix of a plugin's MCP server as a piece of the plugin, which its problems name.
pub const MCP_PIECE: &str = "mcp:";

/// The folder of a plugin's convention workspaces.
pub const PLUGIN_WORKSPACES: &str = "workspaces";

/// The key of workspace `name` of `plugin`.
pub fn plugin_key(plugin: &str, name: &str) -> String {
    format!("{plugin}:{name}")
}

/// The Drive project of a workspace key: `workspaces/<key>`, with `:` written `--` so the folder name works on every system.
/// A path key, which only an old `external-workspaces.yml` entry had, has none.
pub fn drive_project(key: &str) -> Option<String> {
    (!key.is_empty() && !Path::new(key).is_absolute() && !key.starts_with('/')).then(|| format!("workspaces/{}", key.replace(':', "--")))
}

impl Store {
    /// An empty store: no plugin's workspaces yet.
    pub fn new() -> Store {
        Store::default()
    }

    /// Adds the workspaces of `plugins`. A key an earlier plugin already holds stays theirs, and the one that lost is
    /// a problem of the holder ([`hidden`](Store::hidden)). A folder whose name holds `:` cannot be a key and is skipped. A plugin
    /// folder that cannot be listed adds nothing: the plugin's own problem row says why.
    pub fn with_plugins(mut self, plugins: &[PluginFolder]) -> Store {
        for plugin in plugins {
            self.plugin_servers.entry(plugin.plugin.clone()).or_insert_with(|| plugin_servers(plugin.mcps.as_ref()));
            self.plugin_skills
                .entry(plugin.plugin.clone())
                .or_insert_with(|| PluginSkills { dir: plugin.folder.join(crate::skills::SKILLS_DIR), packages: load_or_default(load_skill_library(&skill_library_path(&plugin.folder))) });
            if plugin.outside && plugin.folder.join(MANIFEST_FILE).is_file() {
                let key = plugin_key(&plugin.plugin, &plugin.plugin);
                self.add_plugin_status(plugin, key, plugin.folder.clone(), true);
            }
            let Ok(entries) = fs::read_dir(plugin.folder.join(PLUGIN_WORKSPACES)) else { continue };
            let mut names: Vec<String> = entries.flatten().filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir())).filter_map(|entry| entry.file_name().into_string().ok()).collect();
            names.sort();
            for name in names {
                let path = plugin.folder.join(PLUGIN_WORKSPACES).join(&name);
                if !path.join(MANIFEST_FILE).exists() {
                    continue;
                }
                if !valid_dir_name(&name) || name.contains(':') || plugin.removed.contains(&name) {
                    continue;
                }
                self.add_plugin_status(plugin, plugin_key(&plugin.plugin, &name), path, false);
            }
        }
        self
    }

    fn add_plugin_status(&mut self, plugin: &PluginFolder, key: String, path: PathBuf, external: bool) {
        if self.statuses.contains_key(&key) {
            self.hidden.entry(key).or_default().push(format!("plugin {} has a workspace of this key at {}, which does not load", plugin.plugin, path.display()));
            return;
        }
        if let Some(mut status) = load_status(key.clone(), path, true) {
            status.external = external;
            status.plugin = Some(plugin.plugin.clone());
            if let Some(run_root) = &plugin.run_root {
                let name = status.path.file_name().map(PathBuf::from).unwrap_or_default();
                status.run_path = run_root.join(name);
                status.installed = true;
            }
            self.statuses.insert(key, status);
        }
    }

    /// Why plugin workspaces that `key` hides do not load.
    pub fn hidden(&self, key: &str) -> &[String] {
        self.hidden.get(key).map_or(&[], Vec::as_slice)
    }

    /// Sets this machine's `ktrl` binary, which adds the `ktrl` server to
    /// what a workspace's `mcps` can resolve.
    pub fn with_ktrl(mut self, ktrl: Option<PathBuf>) -> Store {
        self.ktrl = ktrl;
        self
    }

    /// Every recognized workspace, sorted by key, valid and broken alike.
    pub fn statuses(&self) -> impl Iterator<Item = &WorkspaceStatus> {
        self.statuses.values()
    }

    pub fn status(&self, key: &str) -> Option<&WorkspaceStatus> {
        self.statuses.get(key)
    }

    /// Regenerates the workspace's agent files: resolves its servers and
    /// skills, then runs [`generate`]. `shipped` is the caller's built-in
    /// skill set; a shared skill of the same name wins.
    ///
    /// A library that failed to load resolves as an empty one, so the
    /// workspace still opens with what it can resolve, and the failure is
    /// reported in `problems`.
    pub fn open(&self, key: &str, shipped: &[RenderedSkill]) -> Result<Outcome, Error> {
        self.open_for(key, shipped, &crate::driver::built_ins().iter().collect::<Vec<_>>())
    }

    pub fn open_for(&self, key: &str, shipped: &[RenderedSkill], drivers: &[&crate::driver::Driver]) -> Result<Outcome, Error> {
        // The folder comes from the status, so the name check only guards a
        // key that would be joined onto the root.
        let Some(status) = self.statuses.get(key) else {
            return Err(if valid_dir_name(key) || Path::new(key).is_absolute() {
                Error::NotFound(go_quote(key))
            } else {
                Error::invalid(format!("workspace {} is not a valid workspace directory name", go_quote(key)))
            });
        };
        let dir = key;
        let workspace = match (&status.workspace, &status.error) {
            (Some(workspace), None) => workspace,
            (_, error) => {
                return Err(Error::invalid(format!("workspace {}: {}", go_quote(dir), error.as_deref().unwrap_or("unreadable manifest"))));
            }
        };

        let skills = self.resolve_skills(status, workspace, shipped)?;
        let servers = self.resolve_servers(status, workspace);
        if status.installed {
            prepare_run_folder(&status.path, &status.run_path)?;
        }
        let mut outcome = crate::generate::generate_for(&GenerateInput { dir: &status.run_path, workspace, servers: &servers.servers, skills: &skills.skills, ktrl: self.ktrl.as_deref() }, drivers)?;
        outcome.missing_packages = skills.missing;
        outcome.missing_mcps = servers.missing;
        outcome.problems.splice(0..0, servers.problems.into_iter().chain(skills.problems));
        Ok(outcome)
    }

    /// What a workspace names that this machine cannot resolve, without
    /// writing anything: the MCP ids the catalogue lacks and the skill
    /// packages no `skills.yml` defines. [`Store::open`] reports the same lists
    /// after it generates; this is for a read-only view of them.
    pub fn missing(&self, key: &str, shipped: &[RenderedSkill]) -> Result<Missing, Error> {
        let Some((status, workspace)) = self.statuses.get(key).and_then(|status| Some((status, status.workspace.as_ref()?))) else {
            return Err(Error::NotFound(go_quote(key)));
        };
        let mcps = self.resolve_servers(status, workspace).missing;
        // An unreadable shared skills folder is one of the workspace's problems; it names nothing missing.
        let packages = self.resolve_skills(status, workspace, shipped).map(|resolution| resolution.missing).unwrap_or_default();
        Ok(Missing { mcps, packages })
    }

    /// The shipped MCP catalogue, sorted by id, then each loaded plugin's own servers as
    /// `<plugin>:<server>` (the ones that are defined well enough to load).
    pub fn catalogue(&self) -> Vec<CatalogueEntry> {
        let mut entries = catalogue(&McpLibrary::default(), self.ktrl.as_deref());
        for (plugin, servers) in &self.plugin_servers {
            for (name, server) in servers.iter().flatten() {
                let Ok(server) = server else { continue };
                let id = format!("{plugin}:{name}");
                entries.push(CatalogueEntry { id: id.clone(), title: id, description: String::new(), shipped: false, stability: None, shadows: None, server: server.clone() });
            }
        }
        entries
    }

    /// The plugins' own MCP servers that do not load, as (plugin, piece, why) with piece `mcp:<server>`, or `mcp:*` when the
    /// whole `mcps:` list is unreadable.
    pub fn plugin_server_problems(&self) -> Vec<(String, String, String)> {
        let mut problems = Vec::new();
        for (plugin, servers) in &self.plugin_servers {
            match servers {
                Err(why) => problems.push((plugin.clone(), format!("{MCP_PIECE}*"), why.clone())),
                Ok(servers) => problems.extend(
                    servers.iter().filter_map(|(name, server)| Some((plugin.clone(), format!("{MCP_PIECE}{name}"), format!("plugin.yaml: MCP server {}: {}", go_quote(name), server.as_ref().err()?)))),
                ),
            }
        }
        problems
    }

    /// The plugins whose `skills.yml` does not load, as (plugin, `skills:skills.yml`, why).
    pub fn plugin_skill_problems(&self) -> Vec<(String, String, String)> {
        self.plugin_skills.iter().filter_map(|(plugin, skills)| Some((plugin.clone(), format!("{SKILLS_PIECE}skills.yml"), skills.packages.as_ref().err()?.clone()))).collect()
    }

    /// Why the workspace's declared skills do not all install, without writing anything.
    pub fn skill_problems(&self, key: &str, shipped: &[RenderedSkill]) -> Vec<String> {
        let Some((status, workspace)) = self.statuses.get(key).and_then(|status| Some((status, status.workspace.as_ref()?))) else { return Vec::new() };
        self.resolve_skills(status, workspace, shipped).map_or_else(|e| vec![e.to_string()], |resolution| resolution.problems)
    }

    /// Why the workspace's declared MCP servers do not all load, without writing anything: what [`Store::open`] reports
    /// beside the files it writes, less what only an agent's own file cannot carry.
    pub fn mcp_problems(&self, key: &str) -> Vec<String> {
        let Some((status, workspace)) = self.statuses.get(key).and_then(|status| Some((status, status.workspace.as_ref()?))) else { return Vec::new() };
        self.resolve_servers(status, workspace).problems
    }

    /// Each plugin's skill packages as `<plugin>:<name>` with the skill slugs each selects. A skills folder that cannot be read
    /// selects from the shipped skills alone: this is a view, and [`Store::open`] is what reports that failure.
    pub fn packages(&self, shipped: &[RenderedSkill]) -> Vec<(String, Vec<String>)> {
        let mut out = Vec::new();
        for (plugin, skills) in &self.plugin_skills {
            let Ok(library) = &skills.packages else { continue };
            let names = skill_names(shipped, &load_shared_skills(&skills.dir).unwrap_or_default());
            for (name, package) in &library.packages {
                out.push((format!("{plugin}:{name}"), package.members(&names).into_iter().map(|n| n.slug).collect()));
            }
        }
        out
    }

    /// Resolves the workspace's `mcps`. A bare name is its own `mcp_servers` entry, then its plugin's, then the shipped catalogue;
    /// `<plugin>:<server>` is that plugin's. Each agent file names a
    /// server by its own part, so a bare name wins over another plugin's server of the same name.
    fn resolve_servers(&self, status: &WorkspaceStatus, workspace: &Workspace) -> Resolution {
        let mut resolution = Resolution::default();
        let (bare, scoped): (Vec<&String>, Vec<&String>) = workspace.mcps.iter().partition(|id| !id.contains(':'));
        for id in bare.into_iter().chain(scoped) {
            let (lookup, name) = match id.split_once(':') {
                Some((plugin, name)) => (self.plugin_lookup(id, plugin, name), name),
                None => (self.bare_lookup(status, workspace, id), id.as_str()),
            };
            match lookup {
                Lookup::Found(_) if resolution.servers.contains_key(name) => {
                    resolution.missing.push(id.clone());
                    resolution.problems.push(format!("MCP server {} is left out: another server this workspace loads is also named {}", go_quote(id), go_quote(name)));
                }
                Lookup::Found(server) => {
                    resolution.servers.insert(name.to_owned(), server);
                }
                Lookup::Broken(why) => {
                    resolution.missing.push(id.clone());
                    resolution.problems.push(why);
                }
                Lookup::Unknown => resolution.missing.push(id.clone()),
            }
        }
        resolution.missing.sort();
        resolution
    }

    fn bare_lookup(&self, status: &WorkspaceStatus, workspace: &Workspace, name: &str) -> Lookup {
        if let Some(server) = workspace.mcp_servers.get(name) {
            return match checked(server) {
                Ok(server) => Lookup::Found(server),
                Err(why) => Lookup::Broken(format!("MCP server {} in this workspace's mcp_servers: {why}", go_quote(name))),
            };
        }
        if let Some(plugin) = &status.plugin {
            match self.plugin_servers.get(plugin) {
                Some(Ok(servers)) => match servers.get(name) {
                    Some(Ok(server)) => return Lookup::Found(server.clone()),
                    Some(Err(why)) => return Lookup::Broken(format!("MCP server {} of plugin {plugin}: {why}", go_quote(name))),
                    None => {}
                },
                Some(Err(why)) => {
                    if let Lookup::Found(server) = self.shipped_lookup(name) {
                        return Lookup::Found(server);
                    }
                    return Lookup::Broken(format!("MCP server {}: the servers of plugin {plugin} do not load: {why}", go_quote(name)));
                }
                None => {}
            }
        }
        self.shipped_lookup(name)
    }

    fn shipped_lookup(&self, name: &str) -> Lookup {
        catalogue(&McpLibrary::default(), self.ktrl.as_deref())
            .into_iter()
            // An http or sse entry with no url would be written out for an agent that cannot reach it.
            .find(|entry| entry.id == name && (entry.server.transport == Transport::Stdio || !entry.server.url.is_empty()))
            .map_or(Lookup::Unknown, |entry| Lookup::Found(entry.server))
    }

    fn plugin_lookup(&self, id: &str, plugin: &str, name: &str) -> Lookup {
        if plugin == "ktrlr" {
            return match crate::catalog::shipped(self.ktrl.as_deref()).remove(name) {
                Some(descriptor) => Lookup::Found(descriptor.server),
                None => Lookup::Unknown,
            };
        }
        match self.plugin_servers.get(plugin) {
            None => Lookup::Broken(format!("MCP server {} is not available here: plugin {plugin} does not load on this machine", go_quote(id))),
            Some(Err(why)) => Lookup::Broken(format!("MCP server {}: the servers of plugin {plugin} do not load: {why}", go_quote(id))),
            Some(Ok(servers)) => match servers.get(name) {
                Some(Ok(server)) => Lookup::Found(server.clone()),
                Some(Err(why)) => Lookup::Broken(format!("MCP server {}: {why}", go_quote(id))),
                None => Lookup::Broken(format!("plugin {plugin} has no MCP server {}", go_quote(name))),
            },
        }
    }

    /// Resolves the workspace's `skills`. Each name is a package (of a `skills.yml`) or one skill. A bare name is its plugin's
    /// package or skill, then a shipped skill of that name; `<plugin>:<name>` is that plugin's. A package selects from its own source's skills and the
    /// shipped ones. Two sources that install a skill of one name: the workspace's own plugin wins, a shipped one loses, and
    /// otherwise neither installs, with a problem.
    ///
    /// A plugin's skills folder that cannot be read is a problem of the names that need it.
    fn resolve_skills(&self, status: &WorkspaceStatus, workspace: &Workspace, shipped: &[RenderedSkill]) -> Result<SkillResolution, Error> {
        let mut resolution = SkillResolution::default();
        if workspace.skills.is_empty() {
            return Ok(resolution);
        }
        let mut picked: BTreeMap<String, (RenderedSkill, SkillSource)> = BTreeMap::new();
        let mut refused: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for id in &workspace.skills {
            let found: Result<Option<(Vec<RenderedSkill>, SkillSource)>, String> = match id.split_once(':') {
                Some((BUILT_IN_PLUGIN, name)) => self.built_in_pick(name, shipped).map(|found| found.map(|skills| (skills, SkillSource::Shipped))),
                Some((plugin, name)) => match self.plugin_skill_pick(plugin, name, shipped) {
                    Err(why) => Err(why),
                    Ok(Some(skills)) => Ok(Some((skills, SkillSource::Plugin(plugin.to_owned())))),
                    Ok(None) if self.plugin_skills.contains_key(plugin) => Err(format!("plugin {plugin} has no skill or skill package {}", go_quote(name))),
                    Ok(None) => Err(format!("skill {} is not available here: plugin {plugin} does not load on this machine", go_quote(id))),
                },
                None => {
                    let mut own_error = None;
                    let mut found = None;
                    if let Some(plugin) = &status.plugin {
                        match self.plugin_skill_pick(plugin, id, shipped) {
                            Ok(Some(skills)) => found = Some((skills, SkillSource::Own(plugin.clone()))),
                            Ok(None) => {}
                            Err(why) => own_error = Some(why),
                        }
                    }
                    if found.is_none() {
                        match self.built_in_pick(id, shipped) {
                            Ok(skills) => found = skills.map(|skills| (skills, SkillSource::Shipped)),
                            Err(why) => own_error = own_error.or(Some(why)),
                        }
                    }
                    match (found, own_error) {
                        (Some(found), _) => Ok(Some(found)),
                        (None, Some(why)) => Err(why),
                        (None, None) => Ok(None),
                    }
                }
            };
            match found {
                Ok(Some((skills, source))) => {
                    for skill in skills {
                        if refused.contains_key(&skill.slug) {
                            refused.get_mut(&skill.slug).expect("present").push(source.label());
                            continue;
                        }
                        let Some((held_skill, held)) = picked.get(&skill.slug) else {
                            picked.insert(skill.slug.clone(), (skill, source.clone()));
                            continue;
                        };
                        // Two packages that select one shipped skill, say, install the same file.
                        if held.label() == source.label() || held_skill.body == skill.body {
                            continue;
                        }
                        match SkillSource::winner(held, &source) {
                            Some(winner) if winner == held => {}
                            Some(_) => {
                                picked.insert(skill.slug.clone(), (skill, source.clone()));
                            }
                            None => {
                                let (_, held) = picked.remove(&skill.slug).expect("present");
                                refused.insert(skill.slug.clone(), vec![held.label(), source.label()]);
                            }
                        }
                    }
                }
                Ok(None) => resolution.missing.push(id.clone()),
                Err(why) => {
                    resolution.missing.push(id.clone());
                    resolution.problems.push(why);
                }
            }
        }
        for (slug, sources) in refused {
            resolution.problems.push(format!("skill {} is not installed: {} each have one of that name", go_quote(&slug), sources.join(" and ")));
        }
        resolution.skills = picked.into_values().map(|(skill, _)| skill).collect();
        resolution.missing.sort();
        Ok(resolution)
    }

    /// `name` in the built-in plugin: one of its packages, else the shipped skill of that name.
    fn built_in_pick(&self, name: &str, shipped: &[RenderedSkill]) -> Result<Option<Vec<RenderedSkill>>, String> {
        if let Some(skills) = self.plugin_skill_pick(BUILT_IN_PLUGIN, name, shipped)? {
            return Ok(Some(skills));
        }
        Ok(shipped.iter().find(|skill| skill.slug == name).map(|skill| vec![skill.clone()]))
    }

    /// `name` in a plugin: one of its `skills.yml` packages, else its skill of that name. None when the plugin has neither or
    /// does not load here.
    fn plugin_skill_pick(&self, plugin: &str, name: &str, shipped: &[RenderedSkill]) -> Result<Option<Vec<RenderedSkill>>, String> {
        let Some(skills) = self.plugin_skills.get(plugin) else { return Ok(None) };
        let library = skills.packages.as_ref().map_err(|why| format!("skill {}: the skills.yml of plugin {plugin} does not load: {why}", go_quote(name)))?;
        let own = load_shared_skills(&skills.dir).map_err(|e| format!("skill {}: the skills of plugin {plugin} cannot be read: {e}", go_quote(name)))?;
        Ok(pick(Some(library), &own, name, shipped))
    }
}

/// `name` from one source: its package in `library` (members over `own` and `shipped`, an own skill winning a name), else its
/// skill in `own`.
fn pick(library: Option<&SkillLibrary>, own: &[SharedSkill], name: &str, shipped: &[RenderedSkill]) -> Option<Vec<RenderedSkill>> {
    if let Some(package) = library.and_then(|library| library.packages.get(name)) {
        let members = package.members(&skill_names(shipped, own));
        let rendered = members
            .iter()
            .filter_map(|member| {
                own.iter()
                    .find(|skill| skill.slug == member.slug)
                    .map(|skill| RenderedSkill::new(&skill.slug, skill.body.clone()))
                    .or_else(|| shipped.iter().find(|skill| skill.slug == member.slug).cloned())
            })
            .collect();
        return Some(rendered);
    }
    own.iter().find(|skill| skill.slug == name).map(|skill| vec![RenderedSkill::new(&skill.slug, skill.body.clone())])
}

/// Makes the run folder of an installed workspace and gives it the copy's `AGENTS.md`, which the generator then imports
/// `AGENTS.gen.md` into there. The copy itself is never written.
fn prepare_run_folder(copy: &Path, run: &Path) -> Result<(), Error> {
    crate::fsx::create_dir_all_private(run).map_err(|e| Error::io(format!("create run folder {}", run.display()), e))?;
    let (authored, there) = (copy.join(crate::agents::AGENTS_FILE), run.join(crate::agents::AGENTS_FILE));
    match fs::read(&authored) {
        Ok(text) => crate::fsx::write_if_different(&there, &text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => match fs::remove_file(&there) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(Error::io(format!("remove {}", there.display()), e)),
            _ => Ok(()),
        },
        Err(e) => Err(Error::io(format!("read {}", authored.display()), e)),
    }
}

/// One workspace folder's status, or `None` for a folder with no manifest,
/// which is not a workspace yet. With `required`, a missing manifest is a
/// broken status instead: a plugin names that folder.
fn load_status(key: String, path: PathBuf, required: bool) -> Option<WorkspaceStatus> {
    let outcome = load_workspace(&path.join(MANIFEST_FILE));
    let (workspace, error) = match outcome {
        Err(e) if e.is_not_found() && !required => return None,
        Err(e) => (None, Some(e.to_string())),
        Ok(mut workspace) => {
            workspace.dir.clone_from(&key);
            (Some(workspace), None)
        }
    };
    Some(WorkspaceStatus { dir: key, external: false, plugin: None, run_path: path.clone(), path, installed: false, workspace, error })
}

fn load_or_default<T: Default>(loaded: Result<T, Error>) -> Result<T, String> {
    match loaded {
        Ok(value) => Ok(value),
        Err(e) if e.is_not_found() => Ok(T::default()),
        Err(e) => Err(e.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, content: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    fn write_workspace(root: &Path, dir: &str, name: &str) -> PathBuf {
        let path = root.join(dir).join(MANIFEST_FILE);
        write(&path, &format!("version: 6\nname: {name}\ncommand: claude\n"));
        path
    }

    /// A workspace of plugin `p` whose folder is `folder`.
    fn write_plugin_workspace(folder: &Path, dir: &str, name: &str) -> PathBuf {
        write_workspace(&folder.join(PLUGIN_WORKSPACES), dir, name)
    }

    fn plugin_folder(plugin: &str, folder: &Path, mcps: &str) -> PluginFolder {
        let mcps: Option<serde_json::Value> = serde_yaml::from_str(mcps).unwrap();
        PluginFolder { plugin: plugin.into(), folder: folder.to_owned(), outside: false, mcps, removed: Vec::new(), run_root: None }
    }

    fn load(folder: &Path) -> Store {
        Store::new().with_plugins(&[plugin_folder("p", folder, "null")])
    }

    #[test]
    fn missing_names_what_the_plugin_cannot_resolve_without_writing() {
        let root = tempfile::tempdir().unwrap();
        write(&root.path().join("workspaces/a").join(MANIFEST_FILE), "version: 6\nname: A\ncommand: claude\nmcps: [playwright, nope]\nskills: [gone]\n");
        let store = load(root.path());
        assert_eq!(store.missing("p:a", &[]).unwrap(), Missing { mcps: vec!["nope".into()], packages: vec!["gone".into()] });
        assert!(!root.path().join("workspaces/a/docs").exists());
        assert!(store.missing("p:b", &[]).is_err());
    }

    #[test]
    fn broken_workspaces_are_isolated_from_good_ones() {
        let root = tempfile::tempdir().unwrap();
        write_plugin_workspace(root.path(), "a", "Alpha");
        let path_b = write_plugin_workspace(root.path(), "b", "Bravo");
        let store = load(root.path());
        assert_eq!(store.status("p:a").unwrap().workspace.as_ref().unwrap().name, "Alpha");
        assert_eq!(store.status("p:b").unwrap().workspace.as_ref().unwrap().name, "Bravo");

        fs::write(&path_b, "version: 6\nfoo: bar\n").unwrap();
        write_plugin_workspace(root.path(), "a", "Alpha Prime");
        let store = load(root.path());

        assert_eq!(store.status("p:a").unwrap().workspace.as_ref().unwrap().name, "Alpha Prime");
        let b = store.status("p:b").unwrap();
        assert!(b.workspace.is_none());
        assert!(b.error.is_some());
        assert_eq!(store.statuses().count(), 2, "the list must not blank when one workspace breaks");
        assert_eq!(store.statuses().map(|s| s.dir.as_str()).collect::<Vec<_>>(), ["p:a", "p:b"]);
    }

    #[test]
    fn a_broken_mcps_list_leaves_workspaces_loaded() {
        let root = tempfile::tempdir().unwrap();
        write_plugin_workspace(root.path(), "a", "Alpha");
        let store = Store::new().with_plugins(&[plugin_folder("p", root.path(), "{}")]);
        assert!(store.plugin_server_problems().is_empty());

        let store = Store::new().with_plugins(&[plugin_folder("p", root.path(), "[a, b]")]);
        assert_eq!(store.plugin_server_problems().len(), 1);
        assert!(store.status("p:a").is_some());
    }

    #[test]
    fn directories_without_a_manifest_are_ignored() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir_all(root.path().join("workspaces/empty")).unwrap();
        write_plugin_workspace(root.path(), "a", "Alpha");
        let store = load(root.path());
        assert!(store.status("p:empty").is_none());
        assert_eq!(store.statuses().count(), 1);
    }

    #[test]
    fn malformed_entries_are_reported() {
        let root = tempfile::tempdir().unwrap();
        write(&root.path().join("workspaces/stray.txt"), "hello");
        fs::create_dir_all(root.path().join("workspaces/weird").join(MANIFEST_FILE)).unwrap();
        let store = load(root.path());

        assert!(store.status("p:stray.txt").is_none(), "a regular file is not a workspace");
        let weird = store.status("p:weird").unwrap();
        assert!(weird.workspace.is_none(), "a directory-shaped manifest still surfaces as an entry");
        assert!(weird.error.is_some());
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_directories_are_not_workspaces() {
        let root = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        write_workspace(elsewhere.path(), "real", "Real");
        fs::create_dir_all(root.path().join(PLUGIN_WORKSPACES)).unwrap();
        std::os::unix::fs::symlink(elsewhere.path().join("real"), root.path().join("workspaces/link")).unwrap();
        assert_eq!(load(root.path()).statuses().count(), 0);
    }

    #[test]
    fn a_missing_plugin_folder_adds_nothing() {
        let root = tempfile::tempdir().unwrap();
        let store = load(&root.path().join("does-not-exist"));
        assert_eq!(store.statuses().count(), 0);
        assert!(store.plugin_server_problems().is_empty());
        assert!(store.plugin_skill_problems().is_empty());
    }

    #[test]
    fn watched_files() {
        for (path, want) in [
            ("/plugin/skills.yml", true),
            ("/plugin/workspaces/ws/agent-workspace.yaml", true),
            ("/plugin/mcps.yaml", false),
            ("/plugin/workspaces/ws/AGENTS.md", false),
            ("/plugin/workspaces/ws/CLAUDE.md", false),
            ("/plugin/workspaces/ws/.mcp.json", false),
            ("/plugin/workspaces/ws/agent-workspace.yaml.tmp", false),
        ] {
            assert_eq!(is_watched_file(Path::new(path)), want, "{path}");
        }
    }

    const FIXTURE_KEY: &str = "p:ws";

    fn fixture_dir(root: &tempfile::TempDir) -> PathBuf {
        root.path().join("workspaces/ws")
    }

    fn open_fixture(manifest_extra: &str) -> (tempfile::TempDir, Store) {
        let root = tempfile::tempdir().unwrap();
        write(&fixture_dir(&root).join(MANIFEST_FILE), &format!("version: 6\nname: Demo\ncommand: claude\n{manifest_extra}"));
        write(&root.path().join("skills.yml"), "version: 1\npackages:\n  infra:\n    include: [\"terraform-*\", \"ship-*\"]\n");
        write(&root.path().join("skills/terraform-plan/SKILL.md"), "# plan\n");
        write(&root.path().join("skills/ship-mcp/SKILL.md"), "# plugin wins\n");
        let mcps = "remote:\n  type: http\n  url: https://example.com/mcp\nplaywright:\n  command: custom-playwright\n";
        let store = Store::new().with_plugins(&[plugin_folder("p", root.path(), mcps)]);
        (root, store)
    }

    fn shipped() -> Vec<RenderedSkill> {
        vec![RenderedSkill::new("ship-mcp", "# shipped\n"), RenderedSkill::new("ship-flows", "# flows\n")]
    }

    #[test]
    fn open_resolves_servers_with_plugin_entries_shadowing_shipped() {
        let (root, store) = open_fixture("mcps: [playwright, chrome-devtools, remote, ghost]\n");
        let outcome = store.open(FIXTURE_KEY, &[]).unwrap();
        assert_eq!(outcome.missing_mcps, ["ghost"]);

        let json = fs::read_to_string(fixture_dir(&root).join(".mcp.json")).unwrap();
        assert!(json.contains("custom-playwright"), "{json}");
        assert!(json.contains("chrome-devtools-mcp@latest"), "{json}");
        assert!(json.contains("\"type\": \"http\""), "{json}");
        assert!(!json.contains("ghost"));
    }

    #[test]
    fn open_resolves_skills_with_plugin_skills_winning_over_shipped() {
        let (root, store) = open_fixture("skills: [infra, nope]\n");
        let outcome = store.open(FIXTURE_KEY, &shipped()).unwrap();
        assert_eq!(outcome.missing_packages, ["nope"]);

        let skills = fixture_dir(&root).join(".claude/skills");
        assert_eq!(fs::read_to_string(skills.join("ship-mcp/SKILL.md")).unwrap(), "# plugin wins\n");
        assert_eq!(fs::read_to_string(skills.join("ship-flows/SKILL.md")).unwrap(), "# flows\n");
        assert_eq!(fs::read_to_string(skills.join("terraform-plan/SKILL.md")).unwrap(), "# plan\n");
        assert_eq!(fs::read_to_string(skills.join(".ktrlr-installed")).unwrap(), "ship-flows\nship-mcp\nterraform-plan\n");
    }

    #[test]
    fn open_without_skills_does_not_read_the_skills_directory() {
        let (root, store) = open_fixture("");
        let skills = root.path().join("skills");
        fs::remove_dir_all(&skills).unwrap();
        fs::write(&skills, "a file where a directory should be").unwrap();
        store.open(FIXTURE_KEY, &[]).unwrap();
    }

    #[test]
    fn open_reports_an_unreadable_skills_directory_as_a_problem() {
        let (root, store) = open_fixture("skills: [infra]\n");
        let skills = root.path().join("skills");
        fs::remove_dir_all(&skills).unwrap();
        fs::write(&skills, "not a directory").unwrap();
        let outcome = store.open(FIXTURE_KEY, &[]).unwrap();
        assert_eq!(outcome.missing_packages, ["infra"]);
        assert!(outcome.problems.iter().any(|p| p.contains("the skills of plugin p cannot be read")), "{:?}", outcome.problems);
    }

    #[test]
    fn open_rejects_bad_and_unknown_and_broken_workspaces() {
        let (root, _) = open_fixture("");
        write(&root.path().join("workspaces/bad/agent-workspace.yaml"), "version: 1\nfoo: bar\n");
        let store = load(root.path());

        assert!(matches!(store.open("../x", &[]), Err(Error::Invalid(_))));
        assert!(matches!(store.open("", &[]), Err(Error::Invalid(_))));
        assert!(matches!(store.open("nope", &[]), Err(Error::NotFound(_))));
        let err = store.open("p:bad", &[]).unwrap_err().to_string();
        assert!(err.starts_with("workspace \"p:bad\": "), "{err}");
    }

    #[test]
    fn open_reports_a_broken_mcps_list_the_workspace_uses() {
        let (root, _) = open_fixture("mcps: [playwright, mine]\n");
        let store = Store::new().with_plugins(&[plugin_folder("p", root.path(), "[a]")]);
        let outcome = store.open(FIXTURE_KEY, &[]).unwrap();
        assert_eq!(outcome.problems.len(), 1);
        assert!(outcome.problems[0].contains("plugin.yaml"));
        let json = fs::read_to_string(fixture_dir(&root).join(".mcp.json")).unwrap();
        assert!(json.contains("@playwright/mcp@latest"), "the shipped entry still resolves");
    }

    #[test]
    fn a_remote_server_with_no_url_is_left_out() {
        let root = tempfile::tempdir().unwrap();
        write(&fixture_dir(&root).join(MANIFEST_FILE), "version: 6\nname: Demo\ncommand: claude\nmcps: [x, playwright]\n");
        let store = Store::new().with_plugins(&[plugin_folder("p", root.path(), "x: { type: http }")]);
        let status = store.status(FIXTURE_KEY).unwrap();
        let servers = store.resolve_servers(status, status.workspace.as_ref().unwrap());
        assert_eq!(servers.servers.keys().collect::<Vec<_>>(), ["playwright"]);
        assert_eq!(servers.missing, ["x"]);
    }

    #[test]
    fn plugin_workspaces_are_keyed_by_plugin_and_a_repeated_key_stays_with_the_first() {
        let plugins = tempfile::tempdir().unwrap();
        let lab = plugins.path().join("lab");
        write_plugin_workspace(&lab, "ops", "Lab ops");
        write_plugin_workspace(&lab, "notes", "Lab notes");
        fs::create_dir_all(lab.join("workspaces/empty")).unwrap();
        let lab_again = plugins.path().join("lab-again");
        write_plugin_workspace(&lab_again, "notes", "Again notes");
        let scratch = plugins.path().join("scratch");
        write_plugin_workspace(&scratch, "notes", "Scratch notes");
        write_plugin_workspace(&scratch, "loose", "Loose");
        let orc = plugins.path().join("orc");
        write_workspace(plugins.path(), "orc", "Orchestrator");
        let folder_plugin_with_top = plugins.path().join("top");
        write_workspace(plugins.path(), "top", "Not a workspace");
        let folders = [
            PluginFolder { plugin: "lab".into(), folder: lab.clone(), ..PluginFolder::default() },
            PluginFolder { plugin: "lab".into(), folder: lab_again, ..PluginFolder::default() },
            PluginFolder { plugin: "scratch".into(), folder: scratch.clone(), ..PluginFolder::default() },
            PluginFolder { plugin: "orchestration".into(), folder: orc.clone(), outside: true, ..PluginFolder::default() },
            PluginFolder { plugin: "top".into(), folder: folder_plugin_with_top, ..PluginFolder::default() },
            PluginFolder { plugin: "gone".into(), folder: plugins.path().join("gone"), outside: true, ..PluginFolder::default() },
        ];
        let store = Store::new().with_plugins(&folders);

        let keys: Vec<&str> = store.statuses().map(|s| s.dir.as_str()).collect();
        assert_eq!(keys, ["lab:notes", "lab:ops", "orchestration:orchestration", "scratch:loose", "scratch:notes"]);
        let ops = store.status("lab:ops").unwrap();
        assert_eq!((ops.plugin.as_deref(), ops.external, ops.workspace.as_ref().unwrap().name.as_str()), (Some("lab"), false, "Lab ops"));
        assert_eq!(ops.workspace.as_ref().unwrap().dir, "lab:ops");
        let orchestration = store.status("orchestration:orchestration").unwrap();
        assert_eq!((orchestration.external, orchestration.path.as_path()), (true, orc.as_path()));
        assert_eq!(store.status("lab:notes").unwrap().workspace.as_ref().unwrap().name, "Lab notes", "the first folder keeps the key");
        assert_eq!(store.hidden("lab:notes").len(), 1);
        assert!(store.hidden("lab:notes")[0].contains("plugin lab"), "{:?}", store.hidden("lab:notes"));

        store.open("lab:ops", &[]).unwrap();
        assert!(lab.join("workspaces/ops/AGENTS.gen.md").exists());
        store.open("orchestration:orchestration", &[]).unwrap();
        assert!(orc.join("AGENTS.gen.md").exists());
    }

    #[test]
    fn a_drive_project_writes_the_plugin_separator_as_two_dashes() {
        assert_eq!(drive_project("notes").as_deref(), Some("workspaces/notes"));
        assert_eq!(drive_project("orchestration:orchestration").as_deref(), Some("workspaces/orchestration--orchestration"));
        assert_eq!(drive_project("/Users/me/gtm"), None);
        assert_eq!(drive_project(""), None);
    }

    #[test]
    fn open_resolves_the_ktrl_server_only_with_a_path() {
        let (root, store) = open_fixture("mcps: [ktrl]\n");
        assert_eq!(store.open(FIXTURE_KEY, &[]).unwrap().missing_mcps, ["ktrl"]);
        let store = store.with_ktrl(Some(PathBuf::from("/opt/ktrl")));
        assert!(store.open(FIXTURE_KEY, &[]).unwrap().missing_mcps.is_empty());
        let json = fs::read_to_string(fixture_dir(&root).join(".mcp.json")).unwrap();
        assert!(json.contains("/opt/ktrl") && json.contains("\"mcp\""), "{json}");
    }

    #[test]
    fn a_workspace_loads_servers_from_its_manifest_its_plugin_and_another_plugin_into_every_agent_file() {
        let plugins = tempfile::tempdir().unwrap();
        let printing = plugins.path().join("printing");
        write(
            &printing.join("workspaces/3d-printing").join(MANIFEST_FILE),
            "version: 6\nname: 3D Printing\ncommand: claude\nmcps: [homelab:grafana, solidcraft, slicer, playwright, gone:x, homelab:nope]\nmcp_servers:\n  solidcraft:\n    command: uvx\n    args: [solidcraft@0.53.0, mcp, --allow-path, \"${KTRLR_WORKSPACE_PATH}\"]\n",
        );
        let homelab = plugins.path().join("homelab");
        write(&homelab.join("workspaces/ops").join(MANIFEST_FILE), "version: 6\nname: Ops\ncommand: claude\nmcps: [grafana]\n");
        let bad = plugins.path().join("bad");
        write(&bad.join("workspaces/broken").join(MANIFEST_FILE), "version: 6\nname: Broken\ncommand: claude\nmcps: [oops, playwright]\n");
        let folders = [
            plugin_folder("printing", &printing, "slicer: { command: slicer-mcp }"),
            plugin_folder("homelab", &homelab, "grafana: { command: uvx, args: [mcp-grafana], env: { GRAFANA_TOKEN: \"${KTRLR_INPUT_GRAFANA_TOKEN}\" } }"),
            plugin_folder("bad", &bad, "oops: { type: http }"),
        ];
        let store = Store::new().with_plugins(&folders);

        let outcome = store.open("printing:3d-printing", &[]).unwrap();
        assert_eq!(outcome.missing_mcps, ["gone:x", "homelab:nope"]);
        // Windows has no shell to expand a ${...} reference, so codex and pi leave out the two servers that hold one, each a
        // problem of its own (env_refs.rs).
        let (expanded, left_out) = if cfg!(windows) { (vec!["playwright", "slicer"], 4) } else { (vec!["grafana", "playwright", "slicer", "solidcraft"], 0) };
        assert_eq!(outcome.problems.len(), 2 + left_out, "{:?}", outcome.problems);
        assert!(outcome.problems[0].contains("not available here: plugin gone does not load"), "{:?}", outcome.problems);
        assert!(outcome.problems[1].contains("plugin homelab has no MCP server \"nope\""), "{:?}", outcome.problems);
        // mcp_problems leaves out what only an agent's own file cannot carry, so on Windows it lacks the left-out servers.
        assert_eq!(store.mcp_problems("printing:3d-printing"), outcome.problems[..2]);

        let dir = printing.join("workspaces/3d-printing");
        let read = |file: &str| fs::read_to_string(dir.join(file)).unwrap();
        for (file, servers) in [(".mcp.json", vec!["grafana", "playwright", "slicer", "solidcraft"]), (".pi/mcp.json", expanded.clone())] {
            let json: serde_json::Value = serde_json::from_str(&read(file)).unwrap();
            let names: Vec<&str> = json["mcpServers"].as_object().unwrap().keys().map(String::as_str).collect();
            assert_eq!(names, servers, "{file}");
        }
        let claude = read(".mcp.json");
        assert!(claude.contains("\"${KTRLR_WORKSPACE_PATH}\"") && claude.contains("${KTRLR_INPUT_GRAFANA_TOKEN}"), "claude expands references itself: {claude}");
        let codex = read(".codex/config.toml");
        for table in &expanded {
            assert!(codex.contains(&format!("[mcp_servers.{table}]")), "{codex}");
        }
        if cfg!(unix) {
            assert!(codex.contains("env_vars = [\"KTRLR_WORKSPACE_PATH\"]") && codex.contains("env_vars = [\"KTRLR_INPUT_GRAFANA_TOKEN\"]"), "{codex}");
            assert!(!read(".pi/mcp.json").contains("\"uvx\""), "pi gets the sh form");
        }
        assert!(!claude.contains(&dir.to_string_lossy().into_owned()), "no machine path in a generated file");

        // A bad definition in one plugin is that plugin's problem and the problem of the workspace that loads it, nobody else's.
        let ops = store.open("homelab:ops", &[]).unwrap().problems;
        // The Windows problems are the left-out grafana server again, which homelab's own definition does not cause.
        assert!(ops.iter().all(|p| cfg!(windows) && p.contains("on Windows cannot expand ${KTRLR_INPUT_GRAFANA_TOKEN}")), "{ops:?}");
        assert!(store.mcp_problems("homelab:ops").is_empty());
        let broken = store.open("bad:broken", &[]).unwrap();
        assert_eq!(broken.missing_mcps, ["oops"]);
        assert!(broken.problems.iter().any(|p| p.contains("MCP server \"oops\" of plugin bad: http requires url")), "{:?}", broken.problems);
        assert_eq!(store.plugin_server_problems(), [("bad".to_owned(), "mcp:oops".to_owned(), "plugin.yaml: MCP server \"oops\": http requires url".to_owned())]);
    }

    /// The helper reads the secret from a file, so a generated file that holds the secret would mean ktrlr ran it.
    #[cfg(unix)]
    #[test]
    fn a_headers_helper_reaches_each_agents_file_as_a_command_and_never_as_its_output() {
        let plugins = tempfile::tempdir().unwrap();
        let notes = plugins.path().join("notes");
        let secret = plugins.path().join("headers.json");
        write(&secret, r#"{"Authorization":"Bearer s3cr3t"}"#);
        let helper = format!("cat '{}'", secret.display());
        write(
            &notes.join("workspaces/daily").join(MANIFEST_FILE),
            &format!(
                "version: 7\nname: Daily\nmcps: [own, shared, both]\nmcp_servers:\n  own:\n    type: http\n    url: https://x/mcp\n    headers: {{ X-Org: acme }}\n    headers_helper: {helper}\n  both:\n    type: http\n    url: https://x/mcp\n    headers: {{ authorization: static }}\n    headers_helper: {helper}\n"
            ),
        );
        let folders = [plugin_folder("notes", &notes, &format!("shared: {{ type: http, url: https://y/mcp, headers_helper: \"{helper}\" }}"))];
        let store = Store::new().with_plugins(&folders);

        let outcome = store.with_ktrl(Some(PathBuf::from("/opt/k trl"))).open("notes:daily", &[]).unwrap();
        assert_eq!(outcome.missing_mcps, ["both"]);
        assert!(outcome.problems.len() == 1 && outcome.problems[0].contains("keep one of them"), "{:?}", outcome.problems);

        let read = |file: &str| fs::read_to_string(notes.join("workspaces/daily").join(file)).unwrap();
        let claude: serde_json::Value = serde_json::from_str(&read(".mcp.json")).unwrap();
        let pi: serde_json::Value = serde_json::from_str(&read(".pi/mcp.json")).unwrap();
        let codex = read(".codex/config.toml");
        let pi_command = format!(r"!'/opt/k trl' mcp-header Authorization 'cat '\''{}'\'''", secret.display());
        assert_eq!(claude["mcpServers"]["own"], serde_json::json!({ "type": "http", "url": "https://x/mcp", "headers": { "X-Org": "acme" }, "headersHelper": helper }));
        assert_eq!(claude["mcpServers"]["shared"], serde_json::json!({ "type": "http", "url": "https://y/mcp", "headersHelper": helper }));
        assert_eq!(pi["mcpServers"]["own"], serde_json::json!({ "type": "http", "url": "https://x/mcp", "headers": { "X-Org": "acme", "Authorization": pi_command } }));
        assert_eq!(pi["mcpServers"]["shared"]["headers"], serde_json::json!({ "Authorization": pi_command }));
        assert_eq!(
            codex,
            format!(
                "[mcp_servers.own]\nurl = \"https://x/mcp\"\nhttp_headers = {{ X-Org = \"acme\" }}\nhttp_headers_helper = \"{helper}\"\n\n[mcp_servers.shared]\nurl = \"https://y/mcp\"\nhttp_headers_helper = \"{helper}\"\n"
            )
        );
        for file in [".mcp.json", ".pi/mcp.json", ".codex/config.toml"] {
            assert!(!read(file).contains("s3cr3t"), "{file}");
        }

        let unhelped = Store::new().with_plugins(&folders).open("notes:daily", &[]).unwrap();
        assert!(unhelped.problems.iter().any(|p| p.contains("left out of .pi/mcp.json") && p.contains("ktrl's path is not known")), "{:?}", unhelped.problems);
    }

    #[test]
    fn a_bare_name_means_the_own_plugin_and_a_scoped_name_means_that_plugin() {
        let plugins = tempfile::tempdir().unwrap();
        let lab = plugins.path().join("lab");
        write(&lab.join("workspaces/ops").join(MANIFEST_FILE), "version: 6\nname: Ops\ncommand: claude\nmcps: [mine, scratch:mine, tool]\nmcp_servers:\n  tool: { command: own-tool }\n");
        let scratch = plugins.path().join("scratch");
        write(&scratch.join("workspaces/note").join(MANIFEST_FILE), "version: 6\nname: Note\ncommand: claude\nmcps: [mine, tool]\n");
        let folders = [plugin_folder("lab", &lab, "tool: { command: lab-tool }"), plugin_folder("scratch", &scratch, "mine: { command: mine-mcp }\ntool: { command: scratch-tool }")];
        let store = Store::new().with_plugins(&folders);

        assert!(store.missing("scratch:note", &[]).unwrap().mcps.is_empty());
        assert_eq!(store.missing("lab:ops", &[]).unwrap().mcps, ["mine"], "inside a plugin, bare is not another plugin's server");
        store.open("lab:ops", &[]).unwrap();
        let ops = fs::read_to_string(lab.join("workspaces/ops/.mcp.json")).unwrap();
        assert!(ops.contains("own-tool") && !ops.contains("lab-tool"), "the workspace's own definition wins: {ops}");
        assert!(ops.contains("mine-mcp"), "scratch:mine reaches the other plugin's server: {ops}");
        store.open("scratch:note", &[]).unwrap();
        assert!(fs::read_to_string(scratch.join("workspaces/note/.mcp.json")).unwrap().contains("scratch-tool"));
    }

    #[test]
    fn a_plugins_unreadable_mcps_list_is_its_own_problem() {
        let plugins = tempfile::tempdir().unwrap();
        let lab = plugins.path().join("lab");
        write(&lab.join("workspaces/ops").join(MANIFEST_FILE), "version: 6\nname: Ops\ncommand: claude\nmcps: [grafana, playwright]\n");
        let store = Store::new().with_plugins(&[plugin_folder("lab", &lab, "[a, b]")]);
        let problems = store.mcp_problems("lab:ops");
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(problems[0].contains("the servers of plugin lab do not load"));
        assert_eq!(store.plugin_server_problems()[0].1, "mcp:*");
        assert_eq!(store.missing("lab:ops", &[]).unwrap().mcps, ["grafana"]);
    }

    fn skill_file(dir: &Path, slug: &str, body: &str) {
        write(&dir.join("skills").join(slug).join("SKILL.md"), body);
    }

    #[test]
    fn a_workspace_installs_its_plugins_packages_and_another_plugins_skill_and_shipped_ones() {
        let plugins = tempfile::tempdir().unwrap();
        let printing = plugins.path().join("printing");
        let feed = plugins.path().join("feed");
        let other = plugins.path().join("other");
        write(
            &printing.join("workspaces/3d-printing").join(MANIFEST_FILE),
            "version: 6\nname: 3D Printing\ncommand: claude\nskills: [solidcraft, feed:agent-feed, ktrlr-setup, gone:x, feed:nope, other:clash, notes]\n",
        );
        write(&printing.join("skills.yml"), "version: 1\npackages:\n  solidcraft:\n    include: [\"solidcraft-*\"]\n");
        skill_file(&printing, "solidcraft-modeling", "model");
        skill_file(&printing, "solidcraft-editing", "edit");
        skill_file(&printing, "notes", "printing notes");
        skill_file(&feed, "agent-feed", "feed");
        skill_file(&other, "notes", "other notes");
        skill_file(&other, "clash", "other clash");
        write(&other.join("workspaces/b").join(MANIFEST_FILE), "version: 6\nname: B\ncommand: claude\nskills: [feed:agent-feed, printing:notes, clash]\n");
        skill_file(&feed, "clash", "feed clash");
        write(&other.join("workspaces/c").join(MANIFEST_FILE), "version: 6\nname: C\ncommand: claude\nskills: [feed:clash, printing:notes, other:clash, other:notes]\n");
        let folders = [plugin_folder("printing", &printing, "null"), plugin_folder("feed", &feed, "null"), plugin_folder("other", &other, "null")];
        let store = Store::new().with_plugins(&folders);
        let shipped = [RenderedSkill::new("ktrlr-setup", "shipped setup")];

        let outcome = store.open("printing:3d-printing", &shipped).unwrap();
        assert_eq!(outcome.missing_packages, ["feed:nope", "gone:x"]);
        assert_eq!(outcome.problems.len(), 2, "{:?}", outcome.problems);
        let installed = |dir: &Path| -> Vec<String> {
            let mut names: Vec<String> = fs::read_dir(dir.join(".claude/skills")).into_iter().flatten().flatten().filter(|e| e.path().is_dir()).map(|e| e.file_name().into_string().unwrap()).collect();
            names.sort();
            names
        };
        let dir = printing.join("workspaces/3d-printing");
        assert_eq!(installed(&dir), ["agent-feed", "clash", "ktrlr-setup", "notes", "solidcraft-editing", "solidcraft-modeling"]);
        assert_eq!(fs::read_to_string(dir.join(".claude/skills/notes/SKILL.md")).unwrap(), "printing notes", "the own plugin wins a name");

        // Two other plugins that install one name: neither does, and the workspace says why.
        let c = store.open("other:c", &shipped).unwrap();
        assert!(c.problems.iter().any(|p| p.contains("\"clash\" is not installed: plugin feed and plugin other")), "{:?}", c.problems);
        assert!(c.problems.iter().any(|p| p.contains("\"notes\" is not installed")), "{:?}", c.problems);
        assert!(!installed(&other.join("workspaces/c")).contains(&"clash".to_owned()));
        // Through a bare name the own plugin wins over another plugin's skill of the same name.
        let b = store.open("other:b", &shipped).unwrap();
        assert!(b.problems.is_empty(), "{:?}", b.problems);
        assert_eq!(fs::read_to_string(other.join("workspaces/b/.claude/skills/clash/SKILL.md")).unwrap(), "other clash");
        assert_eq!(store.skill_problems("other:b", &shipped), Vec::<String>::new());
        assert!(store.packages(&shipped).iter().any(|(name, slugs)| name == "printing:solidcraft" && slugs == &["solidcraft-editing", "solidcraft-modeling"]));
    }

    #[test]
    fn the_built_in_plugins_packages_serve_its_own_workspace_ktrlr_names_and_bare_names_nothing_else_holds() {
        let plugins = tempfile::tempdir().unwrap();
        let built_in = plugins.path().join("ktrlr");
        let lab = plugins.path().join("lab");
        write(&built_in.join("skills.yml"), "version: 1\npackages:\n  ktrlr:\n    include: [\"ktrlr-*\"]\n");
        write(&built_in.join("workspaces/ktrlr").join(MANIFEST_FILE), "version: 6\nname: Ktrlr\ncommand: claude\nskills: [ktrlr]\n");
        write(&built_in.join("workspaces/old").join(MANIFEST_FILE), "version: 6\nname: Old\ncommand: claude\n");
        write(&lab.join("workspaces/a").join(MANIFEST_FILE), "version: 6\nname: A\ncommand: claude\nskills: [ktrlr:ktrlr, ktrlr:ktrl-only]\n");
        write(&lab.join("workspaces/b").join(MANIFEST_FILE), "version: 6\nname: B\ncommand: claude\nskills: [ktrlr]\n");
        let mut built = plugin_folder(BUILT_IN_PLUGIN, &built_in, "null");
        built.removed = vec!["old".into()];
        let store = Store::new().with_plugins(&[plugin_folder("lab", &lab, "null"), built]);
        let shipped = [RenderedSkill::new("ktrlr-setup", "setup"), RenderedSkill::new("ktrlr-mcp", "mcp"), RenderedSkill::new("ktrl-only", "only")];

        assert!(store.status("ktrlr:old").is_none(), "a removed workspace does not load");
        let installed = |dir: &Path| -> Vec<String> {
            let mut names: Vec<String> = fs::read_dir(dir.join(".claude/skills")).into_iter().flatten().flatten().filter(|e| e.path().is_dir()).map(|e| e.file_name().into_string().unwrap()).collect();
            names.sort();
            names
        };
        for (key, dir, want) in [
            ("ktrlr:ktrlr", built_in.join("workspaces/ktrlr"), vec!["ktrlr-mcp", "ktrlr-setup"]),
            ("lab:a", lab.join("workspaces/a"), vec!["ktrl-only", "ktrlr-mcp", "ktrlr-setup"]),
            ("lab:b", lab.join("workspaces/b"), vec!["ktrlr-mcp", "ktrlr-setup"]),
        ] {
            let outcome = store.open(key, &shipped).unwrap();
            assert!(outcome.missing_packages.is_empty() && outcome.problems.is_empty(), "{key}: {outcome:?}");
            assert_eq!(installed(&dir), want, "{key}");
        }
        assert!(store.packages(&shipped).iter().any(|(name, slugs)| name == "ktrlr:ktrlr" && slugs == &["ktrlr-mcp", "ktrlr-setup"]));
    }

    #[test]
    fn a_plugins_broken_skills_yml_is_its_problem_and_the_problem_of_the_workspaces_that_use_it_only() {
        let plugins = tempfile::tempdir().unwrap();
        let bad = plugins.path().join("bad");
        let good = plugins.path().join("good");
        write(&bad.join("skills.yml"), "version: 1\npackages: [nope\n");
        write(&bad.join("workspaces/a").join(MANIFEST_FILE), "version: 6\nname: A\ncommand: claude\nskills: [pkg]\n");
        skill_file(&good, "tool", "t");
        write(&good.join("workspaces/b").join(MANIFEST_FILE), "version: 6\nname: B\ncommand: claude\nskills: [tool]\n");
        write(&good.join("workspaces/c").join(MANIFEST_FILE), "version: 6\nname: C\ncommand: claude\nskills: [bad:pkg]\n");
        let store = Store::new().with_plugins(&[plugin_folder("bad", &bad, "null"), plugin_folder("good", &good, "null")]);
        assert!(store.skill_problems("good:b", &[]).is_empty());
        assert!(store.skill_problems("bad:a", &[])[0].contains("the skills.yml of plugin bad does not load"));
        assert!(store.skill_problems("good:c", &[])[0].contains("the skills.yml of plugin bad does not load"));
        let problems = store.plugin_skill_problems();
        assert_eq!((problems.len(), problems[0].0.as_str(), problems[0].1.as_str()), (1, "bad", "skills:skills.yml"));
        assert_eq!(store.missing("good:c", &[]).unwrap().packages, ["bad:pkg"]);
    }
}
