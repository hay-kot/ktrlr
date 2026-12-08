//! Writes everything a workspace needs to run an agent against.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::agents::generate_agents_files;
use crate::catalog::Server;
use crate::env_refs::express;
use crate::error::Error;
use crate::fsx::{create_dir_all_private, exists_lstat, valid_slug, write_if_different};
use crate::gocompat::go_quote;
use crate::manifest::Workspace;
use crate::skills::{RenderedSkill, SKILL_FILE};
use crate::wiring::WIRINGS;

pub(crate) const INSTALLED_LIST_FILE: &str = ".ktrlr-installed";

/// Everything [`generate`] reads. It reads no clock, no environment, and no
/// filesystem beyond the files it is about to reconcile: that purity is what
/// makes the output deterministic.
pub struct GenerateInput<'a> {
    /// The absolute workspace directory. Everything the generator writes
    /// lives under it.
    pub dir: &'a Path,
    pub workspace: &'a Workspace,
    /// The enabled MCP set by the name each agent file gives it, already
    /// resolved by the store.
    pub servers: &'a BTreeMap<String, Server>,
    /// What the workspace's enabled packages select, already resolved and
    /// rendered. Packages are not a concept here: the generator installs the
    /// skills it is handed and never asks where they came from.
    pub skills: &'a [RenderedSkill],
}

/// What an open reports back to the caller.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Outcome {
    /// Enabled ids that resolve to no server. Set by the store, which
    /// resolves them; the workspace still opens without them.
    pub missing_mcps: Vec<String>,
    /// Enabled skill package names that `skills.yml` does not define. Set by
    /// the store, which resolves packages; [`generate`] leaves it empty.
    pub missing_packages: Vec<String>,
    /// Conditions that do not stop the open but that the user must see: an
    /// `.icloud` placeholder standing in for an authored file, say.
    pub problems: Vec<String>,
}

/// Writes `AGENTS.gen.md`, a `CLAUDE.md` that imports it, one MCP config per
/// known agent, the enabled skill set at both tree locations, and an empty
/// `docs/`. It reconciles rather than clears and rewrites: `.codex/` and
/// every skill it installed are owned by the generator, so a file no longer
/// in the target set is removed, and a file that is stays untouched unless
/// its bytes differ. A skill directory the generator did not install is left
/// as it is.
pub fn generate(input: &GenerateInput) -> Result<Outcome, Error> {
    let mut outcome = Outcome::default();

    if let Some(problem) =
        generate_agents_files(input.dir, &input.workspace.name, &input.workspace.context)?
    {
        outcome.problems.push(problem);
    }

    outcome.problems.extend(generate_mcp_files(input.dir, input.servers)?);

    let skill_files = skill_tree(input.skills)?;
    for skills in [input.dir.join(".claude").join("skills"), input.dir.join(".agents").join("skills")] {
        outcome.problems.extend(reconcile_skills(&skills, &skill_files)?);
    }

    let docs = input.dir.join("docs");
    create_dir_all_private(&docs)
        .map_err(|e| Error::io(format!("create docs dir {}", docs.display()), e))?;

    Ok(outcome)
}

/// Writes every known MCP config format into the workspace, whichever agent
/// the manifest's command starts. That is deliberate: a command points at
/// whichever file its CLI reads, so generating all of them is what lets an
/// agent this build has never heard of still receive the declared servers.
/// Answers the servers an agent's file had to leave out, and why.
fn generate_mcp_files(dir: &Path, servers: &BTreeMap<String, Server>) -> Result<Vec<String>, Error> {
    let mut problems = Vec::new();
    for wiring in &WIRINGS {
        let mut expressed = BTreeMap::new();
        for (id, server) in servers {
            match express(wiring.agent, server) {
                Ok(server) => {
                    expressed.insert(id.clone(), server);
                }
                Err(why) => problems.push(format!("MCP server {} is left out of {}: {why}", go_quote(id), wiring.file)),
            }
        }
        let content = (wiring.render)(&expressed)?;
        let file = Path::new(wiring.file);
        let tree_dir = file.parent().filter(|p| !p.as_os_str().is_empty());

        // A wiring that owns its subdirectory has it reconciled like the
        // skills trees, so nothing stale survives in it.
        if let (true, Some(tree_dir)) = (wiring.owns_dir, tree_dir) {
            let name = file.file_name().expect("a wiring file has a name");
            let target = BTreeMap::from([(name.to_string_lossy().into_owned(), content)]);
            reconcile_tree(&dir.join(tree_dir), &target)?;
            continue;
        }
        write_if_different(&dir.join(file), &content)?;
    }
    Ok(problems)
}

/// Maps each skill the packages selected to its `SKILL.md` body, keyed by
/// slug. The generator reads no library and expands no pattern: resolution
/// happens before it is called.
fn skill_tree(enabled: &[RenderedSkill]) -> Result<BTreeMap<String, &[u8]>, Error> {
    let mut target = BTreeMap::new();
    for skill in enabled {
        if !valid_slug(&skill.slug) {
            return Err(Error::InvalidSkillSlug(go_quote(&skill.slug)));
        }
        target.insert(skill.slug.clone(), skill.body.as_slice());
    }
    Ok(target)
}

/// Makes `dir` hold exactly the target skills among the ones the generator
/// installed, and leaves every other skill directory alone: an agent in the
/// workspace may write its own skills here. The installed-skills list records
/// the slugs the generator wrote, so a skill dropped from the target set is
/// removed and one it never wrote is not. A directory with no list yet
/// removes nothing, because it cannot tell its own skills from an agent's. A
/// target slug an agent also used is overwritten: the package wins a name
/// both claim.
/// Installs `target` into `dir` and answers the skills it left out. A slug on the installed list is ktrlr's whatever is at its
/// path now, so a symlink, a file or a broken link left there is removed before the write: a check that followed the link would
/// see nothing and the create would then fail with "File exists". A slug off the list whose path holds anything is the
/// person's and is left alone.
fn reconcile_skills(dir: &Path, target: &BTreeMap<String, &[u8]>) -> Result<Vec<String>, Error> {
    let installed = read_installed_skills(dir)?;
    for slug in &installed {
        if !valid_slug(slug) {
            continue;
        }
        let path = dir.join(slug);
        let keep = target.contains_key(slug) && fs::symlink_metadata(&path).is_ok_and(|m| m.is_dir());
        if !keep {
            remove_all(&path).map_err(|e| Error::io(format!("remove skill {slug}"), e))?;
        }
    }

    let mut problems = Vec::new();
    let mut target = target.clone();
    target.retain(|slug, _| {
        let theirs = !installed.contains(slug) && exists_lstat(&dir.join(slug)).unwrap_or(true);
        if theirs {
            problems.push(format!("skill {} is left out: {} is not ktrlr's", go_quote(slug), dir.join(slug).display()));
        }
        !theirs
    });
    let target = &target;

    // The list is written before the skills so that a write failing partway
    // cannot leave a skill the generator wrote off the list, where it would
    // pass for an agent's and never be removed. Claiming a slug whose write
    // then fails is harmless: the next open rewrites or removes it.
    let list_path = dir.join(INSTALLED_LIST_FILE);
    if target.is_empty() {
        match fs::remove_file(&list_path) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => {
                return Err(Error::io(format!("remove {}", list_path.display()), e));
            }
        }
    } else {
        let mut list = target.keys().cloned().collect::<Vec<_>>().join("\n");
        list.push('\n');
        write_if_different(&list_path, list.as_bytes())?;
    }

    for (slug, body) in target {
        let files = BTreeMap::from([(SKILL_FILE.to_owned(), body.to_vec())]);
        reconcile_tree(&dir.join(slug), &files)?;
    }
    Ok(problems)
}

fn read_installed_skills(dir: &Path) -> Result<Vec<String>, Error> {
    let data = match fs::read(dir.join(INSTALLED_LIST_FILE)) {
        Ok(data) => data,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(Error::io(format!("read {INSTALLED_LIST_FILE}"), e)),
    };
    Ok(String::from_utf8_lossy(&data)
        .split('\n')
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect())
}

/// Makes `dir` contain exactly the files in `target`, each key a path
/// relative to `dir`. `dir` is a generator-owned subtree (one installed skill
/// or `.codex/`): a file already there but not in `target` is removed, a
/// directory left empty by that removal is pruned, and a file in `target` is
/// written only when its bytes differ from what is on disk.
fn reconcile_tree(dir: &Path, target: &BTreeMap<String, Vec<u8>>) -> Result<(), Error> {
    remove_stale(dir, target)?;
    for (rel, data) in target {
        write_if_different(&dir.join(rel), data)?;
    }
    Ok(())
}

struct TreeEntry {
    rel: PathBuf,
    is_dir: bool,
}

/// Deletes every file under `dir` not present in `target`, then prunes
/// directories a removal left empty. A `dir` that does not exist yet has
/// nothing to reconcile.
fn remove_stale(dir: &Path, target: &BTreeMap<String, Vec<u8>>) -> Result<(), Error> {
    let mut entries = Vec::new();
    match list_tree(dir, Path::new(""), &mut entries) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(Error::io(format!("read {}", dir.display()), e)),
    }

    for entry in entries.iter().filter(|entry| !entry.is_dir) {
        let in_target = entry
            .rel
            .to_str()
            .is_some_and(|rel| target.contains_key(rel));
        if in_target {
            continue;
        }
        match fs::remove_file(dir.join(&entry.rel)) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => {
                return Err(Error::io(format!("remove {}", entry.rel.display()), e));
            }
        }
    }

    // Deepest first, so a parent whose only child was just emptied is
    // checked after its child.
    entries.sort_by_key(|entry| std::cmp::Reverse(entry.rel.as_os_str().len()));
    for entry in entries.iter().filter(|entry| entry.is_dir) {
        let full = dir.join(&entry.rel);
        let empty = match fs::read_dir(&full) {
            Ok(mut children) => children.next().is_none(),
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(Error::io(format!("read {}", entry.rel.display()), e)),
        };
        if !empty {
            continue;
        }
        match fs::remove_dir(&full) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => {
                return Err(Error::io(
                    format!("remove empty dir {}", entry.rel.display()),
                    e,
                ));
            }
        }
    }
    Ok(())
}

/// Lists every entry under `root.join(rel)` (not that directory itself),
/// relative to `root`, without following symlinks.
fn list_tree(root: &Path, rel: &Path, out: &mut Vec<TreeEntry>) -> io::Result<()> {
    for entry in fs::read_dir(root.join(rel))? {
        let entry = entry?;
        let child = rel.join(entry.file_name());
        let is_dir = entry.file_type()?.is_dir();
        out.push(TreeEntry {
            rel: child.clone(),
            is_dir,
        });
        if is_dir {
            list_tree(root, &child, out)?;
        }
    }
    Ok(())
}

/// `os.RemoveAll`: a missing path is not an error, and a symlink is removed
/// itself, not followed.
fn remove_all(path: &Path) -> io::Result<()> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    let result = if metadata.is_dir() {
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    };
    match result {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    fn workspace() -> Workspace {
        Workspace {
            dir: "demo".into(),
            version: 6,
            name: "Demo".into(),
            command: "claude".into(),
            ..Workspace::default()
        }
    }

    fn servers() -> BTreeMap<String, Server> {
        let mut remote = Server::stdio("", &[]);
        remote.transport = crate::catalog::Transport::Http;
        remote.url = "https://example.com/mcp".into();
        remote
            .headers
            .insert("Authorization".into(), "Bearer xyz".into());
        BTreeMap::from([
            ("zulu-remote".to_owned(), remote),
            (
                "alpha-local".to_owned(),
                Server::stdio("npx", &["-y", "@playwright/mcp@latest"]),
            ),
        ])
    }

    fn write(path: &Path, content: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    fn read(path: impl AsRef<Path>) -> String {
        String::from_utf8(fs::read(path).unwrap()).unwrap()
    }

    fn run(
        dir: &Path,
        ws: &Workspace,
        servers: &BTreeMap<String, Server>,
        skills: &[RenderedSkill],
    ) -> Result<Outcome, Error> {
        generate(&GenerateInput {
            dir,
            workspace: ws,
            servers,
            skills,
        })
    }

    fn skill(slug: &str, body: &str) -> RenderedSkill {
        RenderedSkill::new(slug, body)
    }

    /// Every regular file under `dir` with its bytes and mode, keyed by
    /// relative path.
    fn snapshot(dir: &Path) -> BTreeMap<String, (Vec<u8>, u32)> {
        let mut out = BTreeMap::new();
        let mut entries = Vec::new();
        list_tree(dir, Path::new(""), &mut entries).unwrap();
        for entry in entries.into_iter().filter(|e| !e.is_dir) {
            let path = dir.join(&entry.rel);
            let mode = crate::fsx::file_mode(&path).unwrap();
            out.insert(
                entry.rel.to_string_lossy().into_owned(),
                (fs::read(&path).unwrap(), mode),
            );
        }
        out
    }

    #[test]
    fn output_is_deterministic_across_roots() {
        let root_a = tempfile::tempdir().unwrap();
        let root_b = tempfile::tempdir().unwrap();
        let dir_a = root_a.path().join("demo");
        let dir_b = root_b.path().join("demo");
        write(&dir_a.join("AGENTS.md"), "# Demo\n");
        write(&dir_b.join("AGENTS.md"), "# Demo\n");

        let mut ws = workspace();
        ws.mcps = vec!["alpha-local".into(), "zulu-remote".into()];
        ws.skills = vec!["team".into()];
        let skills = [
            skill("team-notes", "# Team notes\n"),
            skill("team-mcp", "# MCP\n"),
        ];

        let out_a = run(&dir_a, &ws, &servers(), &skills).unwrap();
        let out_b = run(&dir_b, &ws, &servers(), &skills).unwrap();
        assert_eq!(out_a, out_b);
        assert!(out_a.missing_mcps.is_empty() && out_a.problems.is_empty());

        let snap_a = snapshot(&dir_a);
        let snap_b = snapshot(&dir_b);
        assert_eq!(snap_a, snap_b);
        for (rel, (data, _)) in &snap_a {
            let text = String::from_utf8_lossy(data);
            assert!(
                !text.contains(root_a.path().to_str().unwrap()),
                "{rel} must not embed an absolute path"
            );
        }

        let mcp_json = read(dir_a.join(".mcp.json"));
        assert!(mcp_json.find("alpha-local").unwrap() < mcp_json.find("zulu-remote").unwrap());
        let codex = read(dir_a.join(".codex/config.toml"));
        assert!(
            codex.find("mcp_servers.alpha-local").unwrap()
                < codex.find("mcp_servers.zulu-remote").unwrap()
        );
        assert_eq!(
            read(dir_a.join(".claude/skills/.ktrlr-installed")),
            "team-mcp\nteam-notes\n"
        );
    }

    #[test]
    fn unchanged_files_are_not_rewritten() {
        let dir = tempfile::tempdir().unwrap();
        write(&dir.path().join("AGENTS.md"), "# Demo\n");
        let skills = [skill("team-mcp", "# MCP\n")];
        run(dir.path(), &workspace(), &servers(), &skills).unwrap();

        let paths = [
            "AGENTS.gen.md",
            "CLAUDE.md",
            ".mcp.json",
            ".pi/mcp.json",
            ".codex/config.toml",
            ".claude/skills/team-mcp/SKILL.md",
            ".agents/skills/team-mcp/SKILL.md",
            ".claude/skills/.ktrlr-installed",
        ];
        let mtimes = |dir: &Path| -> Vec<_> {
            paths
                .iter()
                .map(|p| fs::metadata(dir.join(p)).unwrap().modified().unwrap())
                .collect()
        };
        let before = mtimes(dir.path());
        std::thread::sleep(Duration::from_millis(20));
        run(dir.path(), &workspace(), &servers(), &skills).unwrap();
        assert_eq!(before, mtimes(dir.path()));
    }

    #[test]
    fn generated_files_are_replaced_and_authored_files_survive() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        write(&d.join("AGENTS.md"), "# Demo\n");
        write(
            &d.join("agent-workspace.yaml"),
            "version: 6\nname: Demo\ncommand: claude\n",
        );
        write(&d.join("docs/notes.md"), "agent notes\n");
        run(d, &workspace(), &servers(), &[]).unwrap();

        write(&d.join("CLAUDE.md"), "hand edited\n");
        write(&d.join("AGENTS.gen.md"), "hand edited\n");
        write(&d.join(".mcp.json"), "{}");
        write(&d.join(".codex/config.toml"), "# edited\n");
        run(d, &workspace(), &servers(), &[]).unwrap();

        assert_eq!(read(d.join("CLAUDE.md")), "# Demo\n\n@AGENTS.gen.md\n");
        assert_ne!(read(d.join("AGENTS.gen.md")), "hand edited\n");
        assert_ne!(read(d.join(".mcp.json")), "{}");
        assert_ne!(read(d.join(".codex/config.toml")), "# edited\n");
        assert_eq!(read(d.join("AGENTS.md")), "# Demo\n\n@AGENTS.gen.md\n");
        assert!(read(d.join("agent-workspace.yaml")).contains("name: Demo"));
        assert_eq!(read(d.join("docs/notes.md")), "agent notes\n");
    }

    #[test]
    fn a_skill_no_longer_declared_disappears_from_both_trees() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        let empty = BTreeMap::new();
        run(d, &workspace(), &empty, &[skill("team-mcp", "# MCP\n")]).unwrap();
        assert!(d.join(".claude/skills/team-mcp/SKILL.md").is_file());
        assert!(d.join(".agents/skills/team-mcp/SKILL.md").is_file());

        run(d, &workspace(), &empty, &[]).unwrap();
        assert!(!d.join(".claude/skills/team-mcp").exists());
        assert!(!d.join(".agents/skills/team-mcp").exists());
    }

    #[test]
    fn skills_the_generator_did_not_install_are_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        let empty = BTreeMap::new();
        run(
            d,
            &workspace(),
            &empty,
            &[
                skill("team-mcp", "# MCP\n"),
                skill("team-flows", "# Flows\n"),
            ],
        )
        .unwrap();

        for tree in [".claude", ".agents"] {
            write(
                &d.join(tree).join("skills/weekly-report/SKILL.md"),
                "# mine\n",
            );
            write(
                &d.join(tree).join("skills/weekly-report/template.md"),
                "# template\n",
            );
            write(&d.join(tree).join("skills/team-mcp/stray.md"), "# stray\n");
        }

        run(d, &workspace(), &empty, &[skill("team-mcp", "# MCP\n")]).unwrap();
        for tree in [".claude", ".agents"] {
            let skills = d.join(tree).join("skills");
            assert!(skills.join("weekly-report/SKILL.md").is_file());
            assert!(skills.join("weekly-report/template.md").is_file());
            assert!(
                !skills.join("team-flows").exists(),
                "an installed and dropped skill is removed"
            );
            assert!(skills.join("team-mcp/SKILL.md").is_file());
            assert!(
                !skills.join("team-mcp/stray.md").exists(),
                "an installed skill stays owned"
            );
        }

        run(d, &workspace(), &empty, &[]).unwrap();
        assert!(d.join(".claude/skills/weekly-report/SKILL.md").is_file());
        assert!(!d.join(".claude/skills/.ktrlr-installed").exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_link_ktrlr_installed_is_replaced_and_the_persons_own_entry_is_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        let skills = d.join(".claude/skills");
        let gone = d.join("trashed/agent-feed");
        let elsewhere = d.join("elsewhere");
        write(&elsewhere.join("SKILL.md"), "# theirs\n");
        fs::create_dir_all(&skills).unwrap();
        std::os::unix::fs::symlink(&gone, skills.join("agent-feed")).unwrap();
        std::os::unix::fs::symlink(&elsewhere, skills.join("live")).unwrap();
        std::os::unix::fs::symlink(&gone, skills.join("mine")).unwrap();
        write(&skills.join(INSTALLED_LIST_FILE), "agent-feed\nlive\n");

        let outcome = run(d, &workspace(), &BTreeMap::new(), &[skill("agent-feed", "# Feed\n"), skill("live", "# Live\n"), skill("mine", "# Mine\n")]).unwrap();

        assert_eq!(read(skills.join("agent-feed/SKILL.md")), "# Feed\n", "a broken link on the list is replaced");
        assert_eq!(read(skills.join("live/SKILL.md")), "# Live\n", "a live link on the list is replaced");
        assert!(!fs::symlink_metadata(skills.join("live")).unwrap().file_type().is_symlink());
        assert_eq!(read(elsewhere.join("SKILL.md")), "# theirs\n", "the link's target is never written through");
        assert!(fs::symlink_metadata(skills.join("mine")).unwrap().file_type().is_symlink(), "an entry off the list is the person's");
        assert_eq!(read(skills.join(INSTALLED_LIST_FILE)), "agent-feed\nlive\n");
        assert!(outcome.problems.iter().any(|p| p.contains("\"mine\"")), "{:?}", outcome.problems);
    }

    #[test]
    fn a_slug_with_a_space_is_kept_whole() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        let empty = BTreeMap::new();
        let skills = [skill("weekly report", "# Weekly\n")];
        run(d, &workspace(), &empty, &skills).unwrap();
        write(&d.join(".claude/skills/report/SKILL.md"), "# mine\n");

        run(d, &workspace(), &empty, &skills).unwrap();
        assert!(d.join(".claude/skills/report/SKILL.md").is_file());

        run(d, &workspace(), &empty, &[]).unwrap();
        assert!(!d.join(".claude/skills/weekly report").exists());
        assert!(d.join(".claude/skills/report/SKILL.md").is_file());
    }

    #[test]
    fn a_tree_with_no_installed_list_removes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        write(&d.join(".claude/skills/unknown/SKILL.md"), "# ?\n");
        run(
            d,
            &workspace(),
            &BTreeMap::new(),
            &[skill("team-mcp", "# MCP\n")],
        )
        .unwrap();
        assert!(d.join(".claude/skills/unknown/SKILL.md").is_file());
        assert!(d.join(".claude/skills/team-mcp/SKILL.md").is_file());
    }

    #[test]
    fn the_generator_installs_exactly_what_it_is_handed() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("demo");
        fs::create_dir_all(&dir).unwrap();
        write(
            &crate::skills::shared_skills_dir(root.path()).join("team-notes/SKILL.md"),
            "# team notes\n",
        );
        let mut ws = workspace();
        ws.skills = vec!["team".into()];
        run(&dir, &ws, &BTreeMap::new(), &[skill("team-mcp", "# MCP\n")]).unwrap();

        assert!(dir.join(".claude/skills/team-mcp/SKILL.md").is_file());
        assert!(dir.join(".agents/skills/team-mcp/SKILL.md").is_file());
        assert!(
            !dir.join(".claude/skills/team-notes").exists(),
            "a shared skill no enabled package selected must not install"
        );
    }

    fn agents_after(dir: &Path, text: &str) -> (String, String) {
        write(&dir.join("AGENTS.md"), text);
        run(dir, &workspace(), &BTreeMap::new(), &[]).unwrap();
        (read(dir.join("AGENTS.md")), read(dir.join("CLAUDE.md")))
    }

    #[test]
    fn the_import_is_added_to_agents_md() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();

        let (agents, claude) = agents_after(d, "# Original\n\nBody.\n");
        assert_eq!(agents, "# Original\n\n@AGENTS.gen.md\n\nBody.\n");
        assert_eq!(agents, claude);

        let (agents, _) = agents_after(d, "No title.\n");
        assert_eq!(agents, "@AGENTS.gen.md\n\nNo title.\n");

        let importing = "# Inline\nSee @./AGENTS.gen.md for the framing.\n";
        let (agents, claude) = agents_after(d, importing);
        assert_eq!(
            agents, importing,
            "an AGENTS.md that imports the file is left as it is"
        );
        assert_eq!(claude, importing);

        let (agents, _) = agents_after(d, "# Fenced\n```md\n@AGENTS.gen.md\n```\n");
        assert_eq!(
            agents, "# Fenced\n\n@AGENTS.gen.md\n\n```md\n@AGENTS.gen.md\n```\n",
            "an import inside a code fence does not count"
        );

        fs::remove_file(d.join("AGENTS.md")).unwrap();
        run(d, &workspace(), &BTreeMap::new(), &[]).unwrap();
        assert!(
            !d.join("AGENTS.md").exists(),
            "a deleted AGENTS.md stays deleted"
        );
        assert_eq!(read(d.join("CLAUDE.md")), "@AGENTS.gen.md\n");
    }

    #[cfg(unix)]
    #[test]
    fn agents_md_keeps_its_mode_when_the_import_is_added() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("AGENTS.md");
        write(&path, "# Demo\n");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
        run(dir.path(), &workspace(), &BTreeMap::new(), &[]).unwrap();
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o640
        );
    }

    #[cfg(unix)]
    #[test]
    fn claude_md_carries_the_import_when_agents_md_cannot_be_edited() {
        use std::os::unix::fs::PermissionsExt;
        if is_root() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        write(&d.join("AGENTS.md"), "# Demo\n\n@AGENTS.gen.md\n");
        run(d, &workspace(), &BTreeMap::new(), &[]).unwrap();

        write(&d.join("AGENTS.md"), "# Demo\n");
        write(&d.join("CLAUDE.md"), "# Demo\n\n@AGENTS.gen.md\n");
        fs::set_permissions(d, fs::Permissions::from_mode(0o500)).unwrap();
        let outcome = run(d, &workspace(), &BTreeMap::new(), &[]);
        fs::set_permissions(d, fs::Permissions::from_mode(0o700)).unwrap();

        let outcome = outcome.unwrap();
        assert_eq!(outcome.problems.len(), 1);
        assert!(outcome.problems[0].contains("only Claude"));
        assert_eq!(read(d.join("AGENTS.md")), "# Demo\n");
    }

    #[test]
    fn agents_gen_carries_the_workspace_context() {
        let dir = tempfile::tempdir().unwrap();
        let mut ws = workspace();
        ws.context = "\nUse the team glossary.\nLinks: {{ .Name }}\n\n".into();
        run(dir.path(), &ws, &BTreeMap::new(), &[]).unwrap();
        let text = read(dir.path().join("AGENTS.gen.md"));
        assert!(text.contains("the \"Demo\" agent workspace"));
        assert!(
            text.ends_with("## Context\n\nUse the team glossary.\nLinks: {{ .Name }}\n"),
            "{text:?}"
        );

        ws.context.clear();
        run(dir.path(), &ws, &BTreeMap::new(), &[]).unwrap();
        let text = read(dir.path().join("AGENTS.gen.md"));
        assert!(!text.contains("## Context"));
        assert!(text.ends_with("sessions.\n"), "{text:?}");
    }

    #[test]
    fn an_evicted_authored_file_is_a_problem_not_an_empty_claude_md() {
        let dir = tempfile::tempdir().unwrap();
        write(&dir.path().join(".AGENTS.md.icloud"), "");
        let outcome = run(dir.path(), &workspace(), &BTreeMap::new(), &[]).unwrap();
        assert_eq!(outcome.problems.len(), 1);
        assert!(outcome.problems[0].contains("AGENTS.md"));
        assert!(!dir.path().join("CLAUDE.md").exists());
    }

    #[cfg(unix)]
    #[test]
    fn an_unwritable_workspace_reports_the_failure() {
        use std::os::unix::fs::PermissionsExt;
        if is_root() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        write(&dir.path().join("AGENTS.md"), "# Demo\n");
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o500)).unwrap();
        let result = run(dir.path(), &workspace(), &BTreeMap::new(), &[]);
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
        assert!(result.is_err());
    }

    #[cfg(unix)]
    fn is_root() -> bool {
        std::process::Command::new("id")
            .arg("-u")
            .output()
            .is_ok_and(|out| out.stdout == b"0\n")
    }

    #[test]
    fn a_traversing_skill_slug_is_refused() {
        for slug in ["../outside", "/etc/passwd", "", "..", "."] {
            let dir = tempfile::tempdir().unwrap();
            let err = run(
                dir.path(),
                &workspace(),
                &BTreeMap::new(),
                &[skill(slug, "x")],
            )
            .unwrap_err();
            assert!(matches!(err, Error::InvalidSkillSlug(_)), "{slug:?}: {err}");
            assert!(!dir.path().join(".claude/skills").exists(), "{slug:?}");
        }
    }

    #[test]
    fn docs_is_created_empty_and_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        run(d, &workspace(), &BTreeMap::new(), &[]).unwrap();
        assert!(d.join("docs").is_dir());
        assert_eq!(fs::read_dir(d.join("docs")).unwrap().count(), 0);

        write(&d.join("docs/notes.md"), "written by the agent\n");
        let before = fs::metadata(d.join("docs/notes.md"))
            .unwrap()
            .modified()
            .unwrap();
        std::thread::sleep(Duration::from_millis(20));
        run(d, &workspace(), &BTreeMap::new(), &[]).unwrap();
        assert_eq!(
            fs::metadata(d.join("docs/notes.md"))
                .unwrap()
                .modified()
                .unwrap(),
            before
        );
        assert_eq!(read(d.join("docs/notes.md")), "written by the agent\n");
    }

    #[test]
    fn pi_gets_the_mcp_config_and_keeps_the_rest_of_its_directory() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        write(&d.join(".pi/settings.json"), "{}");
        let servers =
            BTreeMap::from([("tool".to_owned(), Server::stdio("tool", &["mcp", "serve"]))]);
        run(d, &Workspace::default(), &servers, &[]).unwrap();
        assert_eq!(
            read(d.join(".pi/mcp.json")),
            read(d.join(".mcp.json")),
            "pi reads claude's format"
        );
        assert!(d.join(".pi/settings.json").is_file());
    }

    #[test]
    fn codex_dir_is_owned_and_stale_files_go() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        write(&d.join(".codex/stray.txt"), "x");
        write(&d.join(".codex/nested/deep/stray.txt"), "x");
        run(d, &workspace(), &BTreeMap::new(), &[]).unwrap();
        assert!(!d.join(".codex/stray.txt").exists());
        assert!(
            !d.join(".codex/nested").exists(),
            "emptied directories are pruned"
        );
        assert_eq!(read(d.join(".codex/config.toml")), "");
    }

    #[cfg(unix)]
    #[test]
    fn new_generated_files_are_private() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        run(d, &workspace(), &servers(), &[skill("team-mcp", "x")]).unwrap();
        for (rel, (_, mode)) in snapshot(d) {
            assert_eq!(mode & 0o077, 0, "{rel} is {mode:o}");
        }
    }
}
