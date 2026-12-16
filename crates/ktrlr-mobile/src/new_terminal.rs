//! Starting a plain terminal from the phone, as the desktop's Terminals section does: a machine and a folder, then that
//! machine's own shell, sent as one `terminal.run` over the hub's core channel. The labels put it in the desktop's Terminals
//! section. No session owns it, so it shows under Terminals on the phone too.

use crate::hub::Hub;
use crate::model::{HubError, command_name};
use crate::new_session::{HUB_MACHINE, decode_repos, machine_label};
use core_client::types::RunSpec;
use serde_json::{Value, json};

/// The desktop's space of plain terminals (`TERMINALS_SPACE` in `src/model.rs`). The desktop gives a tab there to a terminal
/// with this label that no pane shows.
const TERMINALS_SPACE: &str = "terminals";

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct TerminalFolder {
    pub label: String,
    /// None: the machine's home folder.
    pub path: Option<String>,
}

/// Where a terminal can start on one machine. Repositories that could not be read are empty with the error set; Home is always there.
#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct NewTerminalFolders {
    pub machine: String,
    /// Home first, then the checkouts of the machine's repositories, most recently used first.
    pub folders: Vec<TerminalFolder>,
    pub repos_error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct StartedTerminal {
    pub address: String,
    pub name: String,
}

#[uniffi::export]
pub fn terminal_home_folder() -> TerminalFolder {
    TerminalFolder { label: "Home".into(), path: None }
}

/// A folder the person typed: an absolute path of the machine, or one under its home (`~/code`). None for other text, also
/// another person's home (`~sam`), which only a shell can find.
#[uniffi::export]
pub fn new_terminal_typed_folder(text: String) -> Option<TerminalFolder> {
    let text = text.trim();
    if text == "~" || text == "~/" {
        return Some(terminal_home_folder());
    }
    (text.starts_with('/') || text.starts_with("~/") || is_windows_path(text)).then(|| TerminalFolder { label: text.to_owned(), path: Some(text.to_owned()) })
}

/// `C:\\src` or `C:/src`: a linked machine can run Windows.
fn is_windows_path(text: &str) -> bool {
    let mut chars = text.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic()) && chars.next() == Some(':') && matches!(chars.next(), Some('\\' | '/'))
}

/// Home, then each checkout of `repo.list` on `machine`. A repository with no checkout there has no folder to start in.
fn folders_from(repos: &Value, machine: &str) -> Vec<TerminalFolder> {
    let checkouts = decode_repos(repos, machine).into_iter().filter_map(|repo| Some(TerminalFolder { label: repo.label, path: Some(repo.path?) }));
    std::iter::once(terminal_home_folder()).chain(checkouts).collect()
}

/// The `cwd` of the call. The core takes `~` literally, so it is resolved here with the machine's `home`. None leaves the
/// folder to the machine's core: its home on a linked machine, but the folder the core was started in on the hub, so Home on
/// the hub names the folder whenever the daemon told it.
fn start_folder(path: Option<&str>, home: Option<&str>) -> Result<Option<String>, HubError> {
    let Some(path) = path else { return Ok(home.map(str::to_owned)) };
    let Some(under) = path.strip_prefix("~/") else { return Ok(Some(path.to_owned())) };
    let home = home.ok_or_else(|| HubError::Failed { kind: "invalid".into(), message: format!("This machine did not say where its home folder is. Type the whole path instead of {path}.") })?;
    Ok(Some(format!("{}/{under}", home.trim_end_matches('/'))))
}

/// The machine's own shell (no argv) in `cwd`, labelled for the desktop's plain terminals. `tab` is the id the desktop gives its tab.
fn run_spec(machine: &str, cwd: Option<String>, tab: String) -> RunSpec {
    let mut spec = RunSpec::new(Vec::new());
    spec.cwd = cwd;
    spec.on = (machine != HUB_MACHINE).then(|| machine.to_owned());
    spec.labels = [("ktrlr.space", TERMINALS_SPACE.to_owned()), ("ktrlr.tab", tab), ("ktrlr.seen", "0".into())].into_iter().map(|(key, value)| (key.to_owned(), value)).collect();
    spec
}

/// An id no other tab has, in the form the desktop makes its own (`Model::fresh_id`).
fn fresh_tab_id() -> String {
    use std::hash::{BuildHasher, Hasher};
    let random = || std::collections::hash_map::RandomState::new().build_hasher().finish();
    format!("tb{:016x}{:016x}", random(), random())
}

/// The core reports a missing folder as a program it cannot start, so the message names the folder.
fn start_error(kind: Option<&str>, message: String, machine: &str, cwd: Option<&str>) -> HubError {
    let kind = kind.unwrap_or("unavailable").to_owned();
    let message = match cwd.filter(|_| kind == "spawn_failed") {
        // The core blames the shell for a folder that is not there, so its words would mislead.
        Some(cwd) if message.contains("No such file") => format!("No shell could start in {cwd} on {}. Check that the folder exists.", machine_label(machine)),
        Some(cwd) => format!("No shell could start in {cwd} on {}: {message}", machine_label(machine)),
        None => message,
    };
    HubError::Failed { kind, message }
}

fn not_connected() -> HubError {
    HubError::unavailable("the hub is not connected")
}

#[uniffi::export(async_runtime = "tokio")]
impl Hub {
    /// The folders a terminal can start in on `machine`. Fails with `unavailable` only while the hub is not connected.
    pub async fn new_terminal_folders(&self, machine: String) -> Result<NewTerminalFolders, HubError> {
        let client = self.inner().client().ok_or_else(not_connected)?;
        Ok(match client.call("repo.list", json!({"machine": machine})).await {
            Ok(reply) => NewTerminalFolders { folders: folders_from(&reply, &machine), machine, repos_error: None },
            Err(error) => NewTerminalFolders { folders: vec![terminal_home_folder()], machine, repos_error: Some(error.message) },
        })
    }

    /// Starts the shell of `machine` in `path` (None: home) and reads the hub again, so the terminal is in the next snapshot.
    /// Fails with `unavailable` while the hub is not connected, and nothing is sent then; `spawn_failed` is a folder that is not there.
    pub async fn start_terminal(&self, machine: String, path: Option<String>) -> Result<StartedTerminal, HubError> {
        let client = self.inner().client().ok_or_else(not_connected)?;
        let needs_home = path.as_deref().is_none_or(|p| p.starts_with("~/"));
        let home = if needs_home { client.call("daemon.paths", json!({"machine": machine})).await.ok().and_then(|reply| reply["home"].as_str().map(str::to_owned)) } else { None };
        let cwd = start_folder(path.as_deref(), home.as_deref())?;
        let inner = self.inner().clone();
        let started = tokio::task::spawn_blocking(move || {
            let lease = inner.core_link()?;
            let spec = run_spec(&machine, cwd.clone(), fresh_tab_id());
            let address = lease.core.run(&spec).map_err(|error| start_error(core_client::error_kind(&error), format!("{error:#}"), &machine, cwd.as_deref()))?;
            let record = lease.core.call("terminal.get", json!({"terminal": address})).unwrap_or_default();
            let name = command_name(&record);
            Ok::<_, HubError>(StartedTerminal { name: if name.is_empty() { "shell".into() } else { name }, address })
        })
        .await
        .map_err(|e| HubError::unavailable(e.to_string()))??;
        // The terminal runs whatever this read says: the next one lists it.
        let _ = self.refresh().await;
        Ok(started)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(label: &str, path: Option<&str>) -> TerminalFolder {
        TerminalFolder { label: label.into(), path: path.map(str::to_owned) }
    }

    #[test]
    fn a_typed_folder_is_an_absolute_path_or_one_under_home() {
        let cases = [
            ("/srv/api", Some(folder("/srv/api", Some("/srv/api")))),
            ("  ~/code/my app ", Some(folder("~/code/my app", Some("~/code/my app")))),
            ("~", Some(folder("Home", None))),
            ("~/", Some(folder("Home", None))),
            (r"C:\src", Some(folder(r"C:\src", Some(r"C:\src")))),
            ("~sam/code", None),
            ("code/api", None),
            ("git@example.com:acme/api.git", None),
            ("", None),
        ];
        for (text, want) in cases {
            assert_eq!(new_terminal_typed_folder(text.into()), want, "{text:?}");
        }
    }

    #[test]
    fn home_comes_first_and_only_checkouts_of_the_machine_follow() {
        let reply = json!({"repos": [
            {"machine": "box", "name": "acme/api", "remote": "git@example.com:acme/api.git", "path": "/srv/api"},
            {"machine": "box", "name": "acme/web", "remote": "git@example.com:acme/web.git"},
            {"machine": "local", "name": "acme/infra", "remote": "", "path": "/home/me/infra"},
        ]});
        assert_eq!(folders_from(&reply, "box"), [folder("Home", None), folder("acme/api", Some("/srv/api"))]);
    }

    #[test]
    fn home_is_resolved_on_the_machine_that_named_it() {
        let cases = [
            (None, Some("/home/me"), Some("/home/me")),
            (None, None, None),
            (Some("~/code"), Some("/home/me"), Some("/home/me/code")),
            (Some("~/code"), Some("/"), Some("/code")),
            (Some("/srv"), None, Some("/srv")),
        ];
        for (path, home, want) in cases {
            assert_eq!(start_folder(path, home).unwrap().as_deref(), want, "{path:?} with home {home:?}");
        }
        let HubError::Failed { kind, message } = start_folder(Some("~/code"), None).unwrap_err();
        assert_eq!(kind, "invalid");
        assert!(message.contains("~/code"), "{message}");
    }

    #[test]
    fn a_start_that_fails_on_its_folder_names_the_folder() {
        let HubError::Failed { kind, message } = start_error(Some("spawn_failed"), "cannot start \"/bin/zsh\": No such file or directory".into(), "box", Some("/nope"));
        assert_eq!((kind.as_str(), message.as_str()), ("spawn_failed", "No shell could start in /nope on box. Check that the folder exists."));
        let HubError::Failed { message, .. } = start_error(Some("spawn_failed"), "Permission denied".into(), "local", Some("/root"));
        assert_eq!(message, "No shell could start in /root on Hub: Permission denied");
        let HubError::Failed { kind, message } = start_error(None, "the core is gone".into(), "local", Some("/srv"));
        assert_eq!((kind.as_str(), message.as_str()), ("unavailable", "the core is gone"));
    }

    #[test]
    fn the_call_names_a_linked_machine_and_labels_the_tab_for_the_desktop() {
        let hub = run_spec("local", Some("/home/me".into()), "tb1".into());
        assert_eq!((hub.on.as_deref(), hub.cwd.as_deref(), hub.argv.len(), hub.keep), (None, Some("/home/me"), 0, true));
        assert_eq!(hub.labels["ktrlr.space"], "terminals");
        assert_eq!(hub.labels["ktrlr.tab"], "tb1");
        assert_eq!(run_spec("box", None, "tb2".into()).on.as_deref(), Some("box"));
        assert_ne!(fresh_tab_id(), fresh_tab_id());
    }
}
