use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ::workspaces::driver::{Driver, Integration, Registry};
use ktrlr_ops::agent::driver_ops::{AgentCheck, AgentCheckIn, AgentCheckOut, AgentRender, AgentRenderIn, AgentRenderOut, DriverCheck, SandboxNeeds};
use ktrlr_ops::core::machines::LOCAL;
use ktrlr_proto::{ErrorKind, RpcError, Topic};
use serde_json::json;

use crate::{Inner, lock};

const FOLDER: &str = "agents";
const MAX_FILE_BYTES: u64 = 128 * 1024;

pub(crate) struct Runtime {
    snapshot: Mutex<Snapshot>,
}

struct Snapshot {
    registry: Arc<Registry>,
    plugin_folders: Vec<PathBuf>,
    input: Option<Result<Files, String>>,
    error: Option<String>,
}

#[derive(PartialEq, Eq)]
struct Files {
    plugins: Vec<(String, String)>,
    machine: Vec<(String, String)>,
}

impl Default for Runtime {
    fn default() -> Self {
        Self { snapshot: Mutex::new(Snapshot { registry: built_ins(), plugin_folders: vec![], input: None, error: None }) }
    }
}

fn built_ins() -> Arc<Registry> {
    Arc::new(Registry::load(&[], &[]).expect("built-in drivers must load"))
}

impl Runtime {
    pub(crate) fn registry(&self) -> Arc<Registry> {
        Arc::clone(&lock(&self.snapshot).registry)
    }

    fn reload(&self, machine: &Path, plugin_folders: Vec<PathBuf>) -> Option<Option<String>> {
        let mut snapshot = lock(&self.snapshot);
        let input = read_files(machine, &plugin_folders);
        let plugin_set_changed = snapshot.plugin_folders != plugin_folders;
        if !plugin_set_changed && snapshot.input.as_ref() == Some(&input) {
            return None;
        }
        let result = match &input {
            Ok(files) => load(&files.plugins, &files.machine),
            Err(error) => Err(error.clone()),
        };
        let error = match result {
            Ok(registry) => {
                snapshot.registry = registry;
                None
            }
            Err(error) => {
                if plugin_set_changed {
                    // Turning off a plugin must also remove its drivers, even when another file is invalid.
                    snapshot.registry = read_dir(machine).and_then(|files| load(&[], &files)).unwrap_or_else(|_| built_ins());
                }
                Some(error)
            }
        };
        snapshot.plugin_folders = plugin_folders;
        snapshot.input = Some(input);
        snapshot.error.clone_from(&error);
        Some(error)
    }
}

fn load(plugins: &[(String, String)], machine: &[(String, String)]) -> Result<Arc<Registry>, String> {
    fn borrowed(files: &[(String, String)]) -> Vec<(&str, &str)> {
        files.iter().map(|(path, file)| (path.as_str(), file.as_str())).collect()
    }
    Registry::load(&borrowed(plugins), &borrowed(machine)).map(Arc::new).map_err(|err| err.to_string())
}

fn read_files(machine: &Path, plugin_folders: &[PathBuf]) -> Result<Files, String> {
    let mut plugins = Vec::new();
    for folder in plugin_folders {
        plugins.extend(read_dir(folder)?);
    }
    Ok(Files { plugins, machine: read_dir(machine)? })
}

fn read_dir(folder: &Path) -> Result<Vec<(String, String)>, String> {
    let entries = match fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("cannot read {}: {e}", folder.display())),
    };
    let mut files = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| format!("cannot read {}: {e}", folder.display()))?;
        let path = entry.path();
        if !matches!(path.extension().and_then(|ext| ext.to_str()), Some("yaml" | "yml")) {
            continue;
        }
        if !entry.file_type().map_err(|e| format!("cannot read {}: {e}", path.display()))?.is_file() {
            continue;
        }
        let label = path.display().to_string();
        let mut text = String::new();
        let bytes = fs::File::open(&path).and_then(|file| file.take(MAX_FILE_BYTES + 1).read_to_string(&mut text)).map_err(|e| format!("cannot read {label}: {e}"))?;
        if bytes as u64 > MAX_FILE_BYTES {
            return Err(format!("{label}: agent driver exceeds {MAX_FILE_BYTES} bytes"));
        }
        files.push((label, text));
    }
    files.sort_unstable_by(|left, right| left.0.cmp(&right.0));
    Ok(files)
}

fn reload(inner: &Inner) {
    let home = &inner.options.paths.config_home;
    let machine = home.join(FOLDER);
    let plugin_folders = crate::plugins::agent_driver_folders(inner);
    let Some(error) = inner.agent_drivers.reload(&machine, plugin_folders) else { return };
    let error_file = home.join("agents.error");
    let event = if let Some(reason) = &error {
        crate::config_file::write_error(&machine, &error_file, reason);
        "config.invalid"
    } else {
        crate::config_file::clear_error(&machine, &error_file);
        "config.changed"
    };
    inner.state().hub.publish(Topic::Config, event, json!({ "machine": LOCAL, "file": FOLDER, "error": error }));
}

pub(crate) fn start(inner: &Arc<Inner>) {
    reload(inner);
    let reach = Arc::downgrade(inner);
    std::thread::spawn(move || {
        while let Some(inner) = reach.upgrade() {
            inner.nap(Duration::from_secs(2));
            if inner.stopping.load(std::sync::atomic::Ordering::SeqCst) {
                break;
            }
            reload(&inner);
        }
    });
}

pub(crate) fn handlers(router: &mut crate::Router) {
    router.bind_free::<AgentCheck>(|inner, _, input| check(inner, input));
    router.bind_free::<AgentRender>(|inner, _, input| render(inner, input));
}

fn local(machine: &str) -> Result<(), RpcError> {
    if machine == LOCAL { Ok(()) } else { Err(RpcError::new(ErrorKind::Invalid, format!("this daemon serves machine {LOCAL}, not {machine:?}"))) }
}

fn select<'a>(registry: &'a Registry, name: &str) -> Result<&'a Driver, RpcError> {
    registry.select(name).map(|(driver, _)| driver).map_err(|error| RpcError::new(ErrorKind::Invalid, error.to_string()))
}

fn check(inner: &Inner, input: AgentCheckIn) -> Result<AgentCheckOut, RpcError> {
    local(&input.machine)?;
    let (registry, error) = {
        let snapshot = lock(&inner.agent_drivers.snapshot);
        (Arc::clone(&snapshot.registry), snapshot.error.clone())
    };
    let drivers = match input.name.as_deref() {
        Some(name) => vec![select(&registry, name)?],
        None => registry.iter().collect(),
    };
    let agents = lock(&inner.config).agents.clone();
    let programs: Vec<_> = drivers.iter().map(|d| agents.profiles.get(&d.name).map(|p| executable(&p.command)).unwrap_or_else(|| d.command.clone())).collect();
    let found = crate::machines::which_all(&programs).map_err(|e| RpcError::new(ErrorKind::Unavailable, e))?;
    let drivers = drivers
        .into_iter()
        .zip(programs)
        .zip(found)
        .map(|((driver, command), found)| DriverCheck {
            launch: crate::conversation::resolve_agent(inner, &agents, &driver.name)
                .map(|(line, _)| ::workspaces::command::split_words(&crate::conversation::terminal_start(driver, &line, None)))
                .unwrap_or_else(|_| vec![command.clone()]),
            name: driver.name.clone(),
            command,
            found,
            integration: match driver.integration {
                Integration::Claude => "claude",
                Integration::Codex => "codex",
                Integration::Pi => "pi",
                Integration::Acp => "acp",
                Integration::None => "none",
            }
            .to_owned(),
            inherits: registry.bases(&driver.name).map(str::to_owned).collect(),
            variants: driver.variants.keys().cloned().collect(),
            permissions: driver.permissions.keys().cloned().collect(),
            workspace_mcp: !driver.mcp.file.is_empty(),
            session_mcp: !driver.mcp.session_args.is_empty(),
            session_skills: !driver.skills.session_args.is_empty(),
        })
        .collect();
    Ok(AgentCheckOut { machine: LOCAL.to_owned(), drivers, error })
}

fn executable(command: &str) -> String {
    ::workspaces::command::program_word(command).and_then(|word| ::workspaces::command::split_words(word).into_iter().next()).unwrap_or_else(|| command.to_owned())
}

fn render(inner: &Arc<Inner>, input: AgentRenderIn) -> Result<AgentRenderOut, RpcError> {
    local(&input.machine)?;
    let registry = inner.agent_drivers.registry();
    let driver = select(&registry, &input.agent)?;
    let agents = lock(&inner.config).agents.clone();
    let (line, identity) = crate::conversation::resolve_agent_with_wrapper(inner, &agents, &input.agent, input.wrap.as_deref())?;
    let mut layers = vec![format!("driver:{}", driver.name)];
    layers.extend(registry.bases(&driver.name).map(|base| format!("inherit:{base}")));
    if agents.profiles.contains_key(&driver.name) {
        layers.push(format!("profile:{}", driver.name));
    }
    if agents.settings.contains_key(&driver.name) {
        layers.push(format!("settings:{}", driver.name));
    }
    let variant = identity.as_ref().and_then(|i| i.variant.clone());
    if let Some(variant) = &variant {
        layers.push(format!("variant:{variant}"));
    }
    let id = "00000000-0000-0000-0000-000000000000";
    let (line, cwd, mut files) = if let Some(key) = &input.workspace {
        let key = crate::agent_workspaces::canonical_key(inner, key);
        let workspace = crate::agent_workspaces::chat_workspace(inner, &key, Some(&input.agent), input.wrap.as_deref(), false)?;
        let line = crate::chats::preview(&workspace, &key, id)?;
        let files = [driver.mcp.file.as_str(), &driver.skills.dir, &driver.instructions].into_iter().filter(|p| !p.is_empty()).map(|p| workspace.dir.join(p).display().to_string()).collect();
        layers.push(format!("workspace:{key}"));
        (line, Some(workspace.dir.display().to_string()), files)
    } else {
        let line = crate::conversation::fresh_line(inner, identity.as_ref(), &line, id).unwrap_or(line);
        (line, None, vec![])
    };
    let hooks_dir = crate::agent_wiring::session_hooks_dir(&crate::agent_wiring::dir(&inner.options.paths.data_home), driver);
    let line = crate::conversation::terminal_start(driver, &line, hooks_dir.as_deref());
    let wrapper = identity.as_ref().and_then(|identity| identity.wrapper.clone());
    if let Some(name) = &wrapper {
        layers.push(format!("wrapper:{name}"));
    }
    let wrapped = crate::agent_wrappers::preview(inner, identity.as_ref(), Path::new(cwd.as_deref().unwrap_or("{workdir}")), &line)?;
    files.extend(wrapped.files);
    let (env, argv) = crate::agent_wrappers::split(&wrapped.line);
    let sandbox = wrapped.needs.map(|needs| SandboxNeeds {
        read: needs.read.into_iter().collect(),
        write: needs.write.into_iter().collect(),
        deny_write: needs.deny_write.into_iter().collect(),
        sockets: needs.sockets.into_iter().collect(),
        env: needs.env.into_iter().collect(),
        domains: needs.domains.into_iter().collect(),
    });
    Ok(AgentRenderOut { machine: LOCAL.to_owned(), driver: driver.name.clone(), variant, argv, env, cwd, files, layers, wrapper, sandbox })
}

#[cfg(test)]
mod tests {
    use super::*;
    use test_support::wait_for;

    #[test]
    fn a_running_daemon_applies_driver_edits_and_keeps_the_last_good_registry() {
        let scratch = tempfile::tempdir().unwrap();
        let daemon = crate::Daemon::open_for_test(scratch.path());
        let inner = &daemon.inner;
        let folder = inner.options.paths.config_home.join(FOLDER);
        fs::create_dir_all(&folder).unwrap();
        let file = folder.join("my-pi.yaml");
        let binary = || inner.agent_drivers.registry().get("my-pi").map(|driver| driver.command.clone());
        let rejected = inner.options.paths.config_home.join("agents.error");

        fs::write(&file, "version: 1\nname: my-pi\ninherit: pi\ncommand: first-pi\n").unwrap();
        wait_for("driver is installed", || binary().as_deref() == Some("first-pi"));
        fs::write(&file, "version: 1\nname: my-pi\ninherit: missing\n").unwrap();
        wait_for("invalid driver file is reported", || fs::read_to_string(&rejected).is_ok_and(|error| error.contains("inherits unknown driver")));
        assert_eq!(binary().as_deref(), Some("first-pi"));
        fs::write(&file, "version: 1\nname: my-pi\ninherit: pi\ncommand: second-pi\n").unwrap();
        wait_for("driver edit applies", || binary().as_deref() == Some("second-pi") && !rejected.exists());
        fs::remove_file(&file).unwrap();
        wait_for("driver is removed", || binary().is_none());
        daemon.stop();
    }
}
