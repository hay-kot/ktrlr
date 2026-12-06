//! A snapshot of the workspace root, and "regenerate on open".

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::catalog::{CatalogueEntry, Server, Transport, catalogue};
use crate::error::Error;
use crate::fsx::valid_dir_name;
use crate::generate::{GenerateInput, Outcome, generate};
use crate::gocompat::go_quote;
use crate::library::{McpLibrary, load_library};
use crate::manifest::{Workspace, load_workspace};
use crate::skills::{
    RenderedSkill, SkillLibrary, load_shared_skills, load_skill_library, select_skills,
    shared_skills_dir, skill_library_path, skill_names,
};

pub(crate) const LIBRARY_FILE: &str = "mcps.yaml";
pub const MANIFEST_FILE: &str = "agent-workspace.yaml";

/// Whether a change to `path` needs a reload. `AGENTS.md` is left out
/// because nothing reads it between opens.
pub fn is_watched_file(path: &Path) -> bool {
    let name = path.file_name().and_then(|name| name.to_str());
    matches!(
        name,
        Some(LIBRARY_FILE | crate::skills::SKILLS_LIBRARY_FILE | MANIFEST_FILE | crate::seed::SEED_MARKER)
    )
}

/// What a workspace names that its root cannot resolve.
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
    /// The key: the directory name under the root, or for an external
    /// workspace its absolute path. A path cannot collide with a folder name
    /// or with another external that ends in the same segment.
    pub dir: String,
    /// Registered in `external-workspaces.yml`, outside the root.
    pub external: bool,
    pub path: PathBuf,
    pub workspace: Option<Workspace>,
    pub error: Option<String>,
}

/// A snapshot of the workspace root. The caller reloads it with
/// [`Store::load`]; watching the root is the daemon's job, and keeping a
/// last-good value across a broken edit belongs with the watcher.
pub struct Store {
    root: PathBuf,
    library: Result<McpLibrary, String>,
    skills: Result<SkillLibrary, String>,
    statuses: BTreeMap<String, WorkspaceStatus>,
    ktrl: Option<PathBuf>,
}

impl Store {
    /// Reads `mcps.yaml`, `skills.yml`, every workspace directory under
    /// `root` and each folder in `external`. It fails only when the root
    /// itself cannot be read, and a missing root is an empty store: nothing
    /// has been created yet. Per-file failures land in the statuses and in
    /// [`library_error`](Store::library_error) and
    /// [`skills_error`](Store::skills_error). Entries that are symlinks are
    /// skipped, even when they point at a directory.
    ///
    /// An external folder without a readable manifest is a broken status,
    /// not an ignored directory: someone registered it, so it should say why
    /// it is gone.
    pub fn load(root: &Path, external: &[PathBuf]) -> Result<Store, Error> {
        let entries = match fs::read_dir(root) {
            Ok(entries) => entries.collect::<io::Result<Vec<_>>>(),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(e) => Err(e),
        }
        .map_err(|e| Error::io(format!("read workspace root {}", root.display()), e))?;

        let mut statuses = BTreeMap::new();
        for entry in entries {
            let is_dir = entry
                .file_type()
                .map_err(|e| Error::io(format!("read workspace root {}", root.display()), e))?
                .is_dir();
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            if !is_dir {
                continue;
            }
            let path = root.join(&name);
            if let Some(status) = load_status(name.clone(), path, false) {
                statuses.insert(name, status);
            }
        }
        for path in external {
            let key = path.to_string_lossy().into_owned();
            if let Some(status) = load_status(key.clone(), path.clone(), true) {
                statuses.insert(key, status);
            }
        }

        Ok(Store {
            root: root.to_owned(),
            // A missing file is a valid, empty library: both are normally
            // seeded, but nothing here depends on that.
            library: load_or_default(load_library(&root.join(LIBRARY_FILE))),
            skills: load_or_default(load_skill_library(&skill_library_path(root))),
            statuses,
            ktrl: None,
        })
    }

    /// Sets this machine's `ktrl` binary, which adds the `ktrl` server to
    /// what a workspace's `mcps` can resolve.
    pub fn with_ktrl(mut self, ktrl: Option<PathBuf>) -> Store {
        self.ktrl = ktrl;
        self
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Every recognized workspace, sorted by key, valid and broken alike.
    pub fn statuses(&self) -> impl Iterator<Item = &WorkspaceStatus> {
        self.statuses.values()
    }

    pub fn status(&self, key: &str) -> Option<&WorkspaceStatus> {
        self.statuses.get(key)
    }

    /// Why `mcps.yaml` did not load, if it did not.
    pub fn library_error(&self) -> Option<&str> {
        self.library.as_ref().err().map(String::as_str)
    }

    /// Why `skills.yml` did not load, if it did not.
    pub fn skills_error(&self) -> Option<&str> {
        self.skills.as_ref().err().map(String::as_str)
    }

    /// Regenerates the workspace's agent files: resolves its servers and
    /// skills, then runs [`generate`]. `shipped` is the caller's built-in
    /// skill set; a shared skill of the same name wins.
    ///
    /// A library that failed to load resolves as an empty one, so the
    /// workspace still opens with what it can resolve, and the failure is
    /// reported in `problems`.
    pub fn open(&self, key: &str, shipped: &[RenderedSkill]) -> Result<Outcome, Error> {
        // The folder comes from the status, so the name check only guards a
        // key that would be joined onto the root.
        let Some(status) = self.statuses.get(key) else {
            return Err(if valid_dir_name(key) || Path::new(key).is_absolute() {
                Error::NotFound(go_quote(key))
            } else {
                Error::invalid(format!(
                    "workspace {} is not a valid workspace directory name",
                    go_quote(key)
                ))
            });
        };
        let dir = key;
        let workspace = match (&status.workspace, &status.error) {
            (Some(workspace), None) => workspace,
            (_, error) => {
                return Err(Error::invalid(format!(
                    "workspace {}: {}",
                    go_quote(dir),
                    error.as_deref().unwrap_or("unreadable manifest")
                )));
            }
        };

        let (rendered, missing_packages) = self.resolve_skills(workspace, shipped)?;
        let servers = self.resolve_servers(workspace);
        let mut outcome = generate(&GenerateInput {
            dir: &status.path,
            workspace,
            servers: &servers,
            skills: &rendered,
        })?;
        outcome.missing_packages = missing_packages;
        if !workspace.mcps.is_empty() {
            outcome
                .problems
                .extend(self.library_error().map(str::to_owned));
        }
        if !workspace.skills.is_empty() {
            outcome
                .problems
                .extend(self.skills_error().map(str::to_owned));
        }
        Ok(outcome)
    }

    /// What a workspace names that this root cannot resolve, without writing
    /// anything: the MCP ids the catalogue lacks and the skill packages
    /// `skills.yml` does not define. [`Store::open`] reports the same lists
    /// after it generates; this is for a read-only view of them.
    pub fn missing(&self, key: &str) -> Result<Missing, Error> {
        let Some(workspace) = self
            .statuses
            .get(key)
            .and_then(|status| status.workspace.as_ref())
        else {
            return Err(Error::NotFound(go_quote(key)));
        };
        let servers = self.resolve_servers(workspace);
        let mut mcps: Vec<String> = workspace
            .mcps
            .iter()
            .filter(|id| !servers.contains_key(*id))
            .cloned()
            .collect();
        mcps.sort();
        let library = self.skills.as_ref().ok().cloned().unwrap_or_default();
        let mut packages: Vec<String> = workspace
            .skills
            .iter()
            .filter(|name| !library.packages.contains_key(*name))
            .cloned()
            .collect();
        packages.sort();
        Ok(Missing { mcps, packages })
    }

    /// The merged MCP catalogue this root resolves ids against, sorted by id.
    pub fn catalogue(&self) -> Vec<CatalogueEntry> {
        let library = self.library.as_ref().ok().cloned().unwrap_or_default();
        catalogue(&library, self.ktrl.as_deref())
    }

    /// Each skill package `skills.yml` defines with the skill slugs it
    /// selects, sorted by package name. A shared-skills directory that cannot
    /// be read selects from the shipped skills alone: this is a view, and
    /// [`Store::open`] is what reports that failure.
    pub fn packages(&self, shipped: &[RenderedSkill]) -> Vec<(String, Vec<String>)> {
        let shared = load_shared_skills(&shared_skills_dir(&self.root)).unwrap_or_default();
        let names = skill_names(shipped, &shared);
        let library = self.skills.as_ref().ok().cloned().unwrap_or_default();
        library
            .packages
            .iter()
            .map(|(name, package)| {
                let slugs = package.members(&names).into_iter().map(|n| n.slug).collect();
                (name.clone(), slugs)
            })
            .collect()
    }

    /// Resolves a workspace's declared MCP ids through the catalogue. An id
    /// with no catalogue entry is omitted here; [`generate`] reports it in
    /// `missing_mcps` by comparing the declared ids with this map.
    fn resolve_servers(&self, workspace: &Workspace) -> BTreeMap<String, Server> {
        let library = self.library.as_ref().ok().cloned().unwrap_or_default();
        let by_id: BTreeMap<String, Server> = catalogue(&library, self.ktrl.as_deref())
            .into_iter()
            // An http or sse entry with no url would be written out for an
            // agent that cannot reach it.
            .filter(|entry| {
                entry.server.transport == Transport::Stdio || !entry.server.url.is_empty()
            })
            .map(|entry| (entry.id, entry.server))
            .collect();
        workspace
            .mcps
            .iter()
            .filter_map(|id| by_id.get(id).map(|server| (id.clone(), server.clone())))
            .collect()
    }

    /// Expands a workspace's enabled packages into the skills they select. A
    /// shared skill installs its authored file verbatim; a shipped one comes
    /// from `shipped`. Enabled names `skills.yml` does not define are
    /// returned as missing packages: the workspace still opens, the same way
    /// a missing MCP id does not stop it.
    fn resolve_skills(
        &self,
        workspace: &Workspace,
        shipped: &[RenderedSkill],
    ) -> Result<(Vec<RenderedSkill>, Vec<String>), Error> {
        if workspace.skills.is_empty() {
            return Ok((Vec::new(), Vec::new()));
        }

        // An unreadable shared directory is an error rather than a degraded
        // read: it would generate a tree without those skills, which reads
        // as a successful open of a workspace that has quietly lost part of
        // its capability.
        let shared = load_shared_skills(&shared_skills_dir(&self.root)).map_err(|e| {
            Error::invalid(format!(
                "workspace {}: reading the shared skills: {e}",
                go_quote(&workspace.dir)
            ))
        })?;

        let library = self.skills.as_ref().ok().cloned().unwrap_or_default();
        let names = skill_names(shipped, &shared);
        let (selected, missing) = select_skills(&library, &workspace.skills, &names);

        let rendered = selected
            .iter()
            .filter_map(|name| {
                if let Some(skill) = shared.iter().find(|skill| skill.slug == name.slug) {
                    return Some(RenderedSkill::new(&skill.slug, skill.body.clone()));
                }
                shipped
                    .iter()
                    .find(|skill| skill.slug == name.slug)
                    .cloned()
            })
            .collect();
        Ok((rendered, missing))
    }
}

/// One workspace folder's status, or `None` for a root folder with no
/// manifest, which is not a workspace yet.
fn load_status(key: String, path: PathBuf, external: bool) -> Option<WorkspaceStatus> {
    let outcome = load_workspace(&path.join(MANIFEST_FILE));
    let (workspace, error) = match outcome {
        Err(e) if e.is_not_found() && !external => return None,
        Err(e) => (None, Some(e.to_string())),
        Ok(mut workspace) => {
            workspace.dir.clone_from(&key);
            (Some(workspace), None)
        }
    };
    Some(WorkspaceStatus {
        dir: key,
        external,
        path,
        workspace,
        error,
    })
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
        write(
            &path,
            &format!("version: 6\nname: {name}\ncommand: claude\n"),
        );
        path
    }

    #[test]
    fn missing_names_what_the_root_cannot_resolve_without_writing() {
        let root = tempfile::tempdir().unwrap();
        write(
            &root.path().join("a").join(MANIFEST_FILE),
            "version: 6\nname: A\ncommand: claude\nmcps: [playwright, nope]\nskills: [gone]\n",
        );
        let store = Store::load(root.path(), &[]).unwrap();
        assert_eq!(
            store.missing("a").unwrap(),
            Missing {
                mcps: vec!["nope".into()],
                packages: vec!["gone".into()]
            }
        );
        assert!(!root.path().join("a").join("docs").exists());
        assert!(store.missing("b").is_err());
    }

    #[test]
    fn broken_workspaces_are_isolated_from_good_ones() {
        let root = tempfile::tempdir().unwrap();
        write_workspace(root.path(), "a", "Alpha");
        let path_b = write_workspace(root.path(), "b", "Bravo");
        let store = Store::load(root.path(), &[]).unwrap();
        assert_eq!(
            store.status("a").unwrap().workspace.as_ref().unwrap().name,
            "Alpha"
        );
        assert_eq!(
            store.status("b").unwrap().workspace.as_ref().unwrap().name,
            "Bravo"
        );

        fs::write(&path_b, "version: 6\nfoo: bar\n").unwrap();
        write_workspace(root.path(), "a", "Alpha Prime");
        let store = Store::load(root.path(), &[]).unwrap();

        assert_eq!(
            store.status("a").unwrap().workspace.as_ref().unwrap().name,
            "Alpha Prime"
        );
        let b = store.status("b").unwrap();
        assert!(b.workspace.is_none());
        assert!(b.error.is_some());
        assert_eq!(
            store.statuses().count(),
            2,
            "the list must not blank when one workspace breaks"
        );
        assert_eq!(
            store.statuses().map(|s| s.dir.as_str()).collect::<Vec<_>>(),
            ["a", "b"]
        );
    }

    #[test]
    fn a_broken_library_leaves_workspaces_loaded() {
        let root = tempfile::tempdir().unwrap();
        write_workspace(root.path(), "a", "Alpha");
        write(&root.path().join(LIBRARY_FILE), "version: 1\nservers: {}\n");
        assert!(Store::load(root.path(), &[]).unwrap().library_error().is_none());

        write(&root.path().join(LIBRARY_FILE), "version: 1\nfoo: bar\n");
        let store = Store::load(root.path(), &[]).unwrap();
        assert!(store.library_error().is_some());
        assert!(store.status("a").is_some());
    }

    #[test]
    fn directories_without_a_manifest_are_ignored() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir_all(root.path().join("empty")).unwrap();
        write_workspace(root.path(), "a", "Alpha");
        let store = Store::load(root.path(), &[]).unwrap();
        assert!(store.status("empty").is_none());
        assert_eq!(store.statuses().count(), 1);
    }

    #[test]
    fn malformed_entries_are_reported() {
        let root = tempfile::tempdir().unwrap();
        write(&root.path().join("stray.txt"), "hello");
        fs::create_dir_all(root.path().join("weird").join(MANIFEST_FILE)).unwrap();
        let store = Store::load(root.path(), &[]).unwrap();

        assert!(
            store.status("stray.txt").is_none(),
            "a regular file is not a workspace"
        );
        let weird = store.status("weird").unwrap();
        assert!(
            weird.workspace.is_none(),
            "a directory-shaped manifest still surfaces as an entry"
        );
        assert!(weird.error.is_some());
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_directories_are_not_workspaces() {
        let root = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        write_workspace(elsewhere.path(), "real", "Real");
        std::os::unix::fs::symlink(elsewhere.path().join("real"), root.path().join("link"))
            .unwrap();
        assert_eq!(Store::load(root.path(), &[]).unwrap().statuses().count(), 0);
    }

    #[test]
    fn a_missing_root_is_an_empty_store() {
        let root = tempfile::tempdir().unwrap();
        let store = Store::load(&root.path().join("does-not-exist"), &[]).unwrap();
        assert_eq!(store.statuses().count(), 0);
        assert!(store.library_error().is_none());
        assert!(store.skills_error().is_none());
    }

    #[test]
    fn watched_files() {
        for (path, want) in [
            ("/root/mcps.yaml", true),
            ("/root/skills.yml", true),
            ("/root/ws/agent-workspace.yaml", true),
            ("/root/ws/AGENTS.md", false),
            ("/root/ws/CLAUDE.md", false),
            ("/root/ws/.mcp.json", false),
            ("/root/ws/agent-workspace.yaml.tmp", false),
        ] {
            assert_eq!(is_watched_file(Path::new(path)), want, "{path}");
        }
    }

    fn open_fixture(manifest_extra: &str) -> (tempfile::TempDir, Store) {
        let root = tempfile::tempdir().unwrap();
        write(
            &root.path().join("ws").join(MANIFEST_FILE),
            &format!("version: 6\nname: Demo\ncommand: claude\n{manifest_extra}"),
        );
        write(
            &root.path().join(LIBRARY_FILE),
            "version: 1\nservers:\n  remote:\n    type: http\n    url: https://example.com/mcp\n  playwright:\n    command: custom-playwright\n",
        );
        write(
            &root.path().join("skills.yml"),
            "version: 1\npackages:\n  infra:\n    include: [\"terraform-*\", \"ship-*\"]\n",
        );
        write(
            &shared_skills_dir(root.path()).join("terraform-plan/SKILL.md"),
            "# plan\n",
        );
        write(
            &shared_skills_dir(root.path()).join("ship-mcp/SKILL.md"),
            "# shared wins\n",
        );
        let store = Store::load(root.path(), &[]).unwrap();
        (root, store)
    }

    fn shipped() -> Vec<RenderedSkill> {
        vec![
            RenderedSkill::new("ship-mcp", "# shipped\n"),
            RenderedSkill::new("ship-flows", "# flows\n"),
        ]
    }

    #[test]
    fn open_resolves_servers_with_user_entries_shadowing_shipped() {
        let (root, store) = open_fixture("mcps: [playwright, chrome-devtools, remote, ghost]\n");
        let outcome = store.open("ws", &[]).unwrap();
        assert_eq!(outcome.missing_mcps, ["ghost"]);

        let json = fs::read_to_string(root.path().join("ws/.mcp.json")).unwrap();
        assert!(json.contains("custom-playwright"), "{json}");
        assert!(json.contains("chrome-devtools-mcp@latest"), "{json}");
        assert!(json.contains("\"type\": \"http\""), "{json}");
        assert!(!json.contains("ghost"));
    }

    #[test]
    fn open_resolves_skills_with_shared_winning_over_shipped() {
        let (root, store) = open_fixture("skills: [infra, nope]\n");
        let outcome = store.open("ws", &shipped()).unwrap();
        assert_eq!(outcome.missing_packages, ["nope"]);

        let skills = root.path().join("ws/.claude/skills");
        assert_eq!(
            fs::read_to_string(skills.join("ship-mcp/SKILL.md")).unwrap(),
            "# shared wins\n"
        );
        assert_eq!(
            fs::read_to_string(skills.join("ship-flows/SKILL.md")).unwrap(),
            "# flows\n"
        );
        assert_eq!(
            fs::read_to_string(skills.join("terraform-plan/SKILL.md")).unwrap(),
            "# plan\n"
        );
        assert_eq!(
            fs::read_to_string(skills.join(".ktrlr-installed")).unwrap(),
            "ship-flows\nship-mcp\nterraform-plan\n"
        );
    }

    #[test]
    fn open_without_skills_does_not_read_the_shared_directory() {
        let (root, store) = open_fixture("");
        let shared = root.path().join(".shared");
        fs::remove_dir_all(&shared).unwrap();
        fs::write(&shared, "a file where a directory should be").unwrap();
        store.open("ws", &[]).unwrap();
    }

    #[test]
    fn open_fails_on_an_unreadable_shared_directory() {
        let (root, store) = open_fixture("skills: [infra]\n");
        let shared = root.path().join(".shared");
        fs::remove_dir_all(&shared).unwrap();
        fs::write(&shared, "not a directory").unwrap();
        let err = store.open("ws", &[]).unwrap_err().to_string();
        assert!(err.contains("reading the shared skills"), "{err}");
    }

    #[test]
    fn open_rejects_bad_and_unknown_and_broken_workspaces() {
        let (root, _) = open_fixture("");
        write(
            &root.path().join("bad/agent-workspace.yaml"),
            "version: 1\nfoo: bar\n",
        );
        let store = Store::load(root.path(), &[]).unwrap();

        assert!(matches!(store.open("../x", &[]), Err(Error::Invalid(_))));
        assert!(matches!(store.open("", &[]), Err(Error::Invalid(_))));
        assert!(matches!(store.open("nope", &[]), Err(Error::NotFound(_))));
        let err = store.open("bad", &[]).unwrap_err().to_string();
        assert!(err.starts_with("workspace \"bad\": "), "{err}");
    }

    #[test]
    fn open_reports_a_broken_library_the_workspace_uses() {
        let (root, _) = open_fixture("mcps: [playwright]\n");
        write(&root.path().join(LIBRARY_FILE), "version: 1\nfoo: bar\n");
        let store = Store::load(root.path(), &[]).unwrap();
        let outcome = store.open("ws", &[]).unwrap();
        assert_eq!(outcome.problems.len(), 1);
        assert!(outcome.problems[0].contains("mcps.yaml"));
        let json = fs::read_to_string(root.path().join("ws/.mcp.json")).unwrap();
        assert!(
            json.contains("@playwright/mcp@latest"),
            "the shipped entry still resolves"
        );
    }

    #[test]
    fn open_drops_remote_entries_with_no_url() {
        let root = tempfile::tempdir().unwrap();
        write(
            &root.path().join("ws").join(MANIFEST_FILE),
            "version: 6\nname: Demo\ncommand: claude\nmcps: [playwright]\n",
        );
        let store = Store::load(root.path(), &[]).unwrap();
        let mut library = McpLibrary::default();
        library.servers.insert(
            "x".into(),
            crate::library::McpServer {
                r#type: "http".into(),
                ..Default::default()
            },
        );
        let servers = Store {
            library: Ok(library),
            ..store
        }
        .resolve_servers(&Workspace {
            mcps: vec!["x".into(), "playwright".into()],
            ..Workspace::default()
        });
        assert_eq!(servers.keys().collect::<Vec<_>>(), ["playwright"]);
    }

    #[test]
    fn external_workspaces_are_keyed_by_path_and_open_in_place() {
        let root = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        write_workspace(root.path(), "gtm", "Root gtm");
        let outside = elsewhere.path().join("gtm");
        write_workspace(elsewhere.path(), "gtm", "Outside gtm");
        let missing = elsewhere.path().join("moved");
        let store = Store::load(root.path(), &[outside.clone(), missing.clone()]).unwrap();

        let key = outside.to_string_lossy();
        let external = store.status(&key).unwrap();
        assert!(external.external);
        assert_eq!(external.workspace.as_ref().unwrap().dir, key);
        assert_eq!(external.workspace.as_ref().unwrap().name, "Outside gtm");
        let internal = store.status("gtm").unwrap();
        assert!(!internal.external);
        assert_eq!(internal.workspace.as_ref().unwrap().name, "Root gtm");
        assert!(
            store.status(&missing.to_string_lossy()).unwrap().error.is_some(),
            "a registered folder that lost its manifest is reported"
        );

        store.open(&key, &[]).unwrap();
        assert!(outside.join("AGENTS.gen.md").exists());
        assert!(!root.path().join("gtm/AGENTS.gen.md").exists());
        assert!(matches!(
            store.open(if cfg!(windows) { "C:/nowhere/at/all" } else { "/nowhere/at/all" }, &[]),
            Err(Error::NotFound(_))
        ));
    }

    #[test]
    fn open_resolves_the_ktrl_server_only_with_a_path() {
        let (root, store) = open_fixture("mcps: [ktrl]\n");
        assert_eq!(store.open("ws", &[]).unwrap().missing_mcps, ["ktrl"]);
        let store = store.with_ktrl(Some(PathBuf::from("/opt/ktrl")));
        assert!(store.open("ws", &[]).unwrap().missing_mcps.is_empty());
        let json = fs::read_to_string(root.path().join("ws/.mcp.json")).unwrap();
        assert!(json.contains("/opt/ktrl") && json.contains("\"mcp\""), "{json}");
    }
}
