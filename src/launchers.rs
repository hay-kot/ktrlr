//! Popup launchers (settings.json `launchers`): a TUI such as lazygit in a
//! large terminal over the window, started where the focused terminal works
//! and gone when the program ends. Each is the command `launcher.<id>`.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const PREFIX: &str = "launcher.";

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Launcher {
    /// For people (the palette); the id when absent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// A shell command line, run by the person's shell on that machine.
    pub command: String,
    /// Where it runs instead of the focused terminal's folder; `~` is that machine's home.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    /// What its key does while its popup shows: hide it and keep the program
    /// (true, the default), or end it (false), for a TUI that should start
    /// fresh each time.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub persist: Option<bool>,
    /// The machines it runs on, by name (`local` is this computer). Absent: any.
    /// On a machine it does not list, it runs on this computer when it lists `local`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub machines: Option<Vec<String>>,
}

impl Launcher {
    /// Where it runs when the work is on `on` (None: this computer): there, this
    /// computer instead (`Ok(None)`), or nowhere, with why.
    pub fn machine_for(&self, on: Option<&str>) -> Result<Option<String>, String> {
        let Some(listed) = &self.machines else {
            return Ok(on.map(str::to_owned));
        };
        let name = on.unwrap_or("local");
        if listed.iter().any(|m| m == name) {
            Ok(on.map(str::to_owned))
        } else if listed.iter().any(|m| m == "local") {
            Ok(None)
        } else {
            Err(format!("it runs only on {}", listed.join(", ")))
        }
    }

    /// The program its command line starts, to look for before it runs: the
    /// first word that is not an `A=b` setting.
    pub fn program(&self) -> Option<&str> {
        self.command.split_whitespace().find(|w| !w.contains('='))
    }

    pub fn persists(&self) -> bool {
        self.persist.unwrap_or(true)
    }

    pub fn label<'a>(&'a self, id: &'a str) -> &'a str {
        self.label
            .as_deref()
            .filter(|l| !l.trim().is_empty())
            .unwrap_or(id)
    }
}

/// Where a launcher starts on its machine. Its own `cwd` wins, then the
/// focused terminal's live folder, then its space's folder, else the machine's
/// home (empty). Here, a leading `~` becomes `home`; on another machine the
/// path goes as written and [`argv`] changes to it there.
pub fn cwd(
    own: Option<&str>,
    live: Option<&str>,
    space: Option<&str>,
    home: &str,
    remote: bool,
) -> String {
    let nonempty = |s: Option<&str>| {
        s.map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    if let Some(own) = nonempty(own) {
        if remote {
            return own;
        }
        return match own.strip_prefix('~') {
            Some(rest) if rest.is_empty() || rest.starts_with('/') => format!("{home}{rest}"),
            _ => own,
        };
    }
    nonempty(live)
        .or_else(|| nonempty(space))
        .unwrap_or_else(|| {
            if remote {
                String::new()
            } else {
                home.to_owned()
            }
        })
}

/// The program to start: the command line in `shell`'s interactive (login on
/// macOS) form, so it finds what the person's profile puts on PATH. It ends
/// with the command: no shell stays behind to keep the popup open. On another
/// machine, `dir` (the launcher's own cwd) is changed to there, where `~` means
/// that machine's home.
pub fn argv(command: &str, shell: &str, login: bool, remote: Option<&str>) -> Vec<String> {
    if let Some(dir) = remote {
        let line = match dir {
            "" => command.to_owned(),
            dir => format!("cd {} && {command}", remote_dir(dir)),
        };
        return crate::remote_shell::run_line(&line);
    }
    // Both separators: a Windows shell path reads the same on any host.
    let name = shell.rsplit(['/', '\\']).next().unwrap_or_default();
    if name.eq_ignore_ascii_case("pwsh.exe") || name.eq_ignore_ascii_case("powershell.exe") {
        return vec![
            shell.to_owned(),
            "-NoLogo".into(),
            "-Command".into(),
            command.to_owned(),
        ];
    }
    vec![
        shell.to_owned(),
        if login { "-lic" } else { "-ic" }.into(),
        command.to_owned(),
    ]
}

/// A folder for `cd` on a POSIX shell: quoted, with a leading `~` kept as `$HOME`.
fn remote_dir(dir: &str) -> String {
    let quote = |s: &str| format!("'{}'", s.replace('\'', "'\\''"));
    match dir.strip_prefix('~') {
        Some("") => "\"$HOME\"".into(),
        Some(rest) if rest.starts_with('/') => format!("\"$HOME\"{}", quote(rest)),
        _ => quote(dir),
    }
}

/// A launcher's popup that is running: shown, or hidden with its program kept.
#[derive(Clone, Debug, PartialEq)]
pub struct Popup {
    pub address: String,
    pub hidden: bool,
    /// The machine it runs on; None is this computer. Work on another machine starts another popup.
    pub machine: Option<String>,
    /// The terminal block that had the keyboard when it showed, to give it back.
    pub opener: Option<String>,
}

/// What a launcher's key does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Press {
    /// No popup of this launcher runs: start one.
    Start,
    /// Its popup is hidden: show the same program again.
    Show,
    /// Its popup shows: hide it and keep the program.
    Hide,
    /// Its popup shows and it doesn't persist: end it.
    Close,
}

/// One popup per launcher: its key starts it, then toggles it.
pub fn press(popup: Option<&Popup>, persist: bool) -> Press {
    match popup {
        None => Press::Start,
        Some(p) if p.hidden => Press::Show,
        Some(_) if persist => Press::Hide,
        Some(_) => Press::Close,
    }
}

/// Where the keyboard goes back to when a popup goes: the terminal that
/// opened it while it is still there, else none (the window's usual pick).
pub fn focus_back<'a>(opener: Option<&'a str>, exists: impl Fn(&str) -> bool) -> Option<&'a str> {
    opener.filter(|o| exists(o))
}

/// The ids of `launcher.<id>` commands, for keys and the palette.
pub fn command_name(id: &str) -> String {
    format!("{PREFIX}{id}")
}

// The window's launchers (settings.json), for mods' `commands()`, which run
// off the window and must not read the file on every render.
static CURRENT: std::sync::Mutex<Vec<(String, String)>> = std::sync::Mutex::new(Vec::new());

pub fn publish(all: &BTreeMap<String, Launcher>) {
    *CURRENT.lock().unwrap_or_else(|e| e.into_inner()) = all
        .iter()
        .map(|(id, l)| (id.clone(), l.label(id).to_owned()))
        .collect();
}

/// `launcher.<id>`, its label and what it does, for each launcher now.
pub fn commands() -> Vec<(String, String, String)> {
    CURRENT
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .map(|(id, label)| {
            (
                command_name(id),
                label.clone(),
                format!("Open {label} in a popup terminal, in the focused terminal's folder."),
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_launcher_names_its_program_and_the_machines_it_runs_on() {
        let l = |command: &str, machines: Option<&[&str]>| Launcher {
            command: command.into(),
            machines: machines.map(|m| m.iter().map(|s| s.to_string()).collect()),
            ..Default::default()
        };
        assert_eq!(l("lazygit", None).program(), Some("lazygit"));
        assert_eq!(l("GIT_PAGER=cat  tig --all", None).program(), Some("tig"));
        assert_eq!(l("  ", None).program(), None);

        assert_eq!(
            l("x", None).machine_for(Some("box")),
            Ok(Some("box".into())),
            "any machine by default"
        );
        assert_eq!(
            l("x", Some(&["local", "box"])).machine_for(Some("box")),
            Ok(Some("box".into()))
        );
        assert_eq!(
            l("x", Some(&["local"])).machine_for(Some("box")),
            Ok(None),
            "a local-only launcher runs here"
        );
        assert_eq!(
            l("x", Some(&["box"])).machine_for(None),
            Err("it runs only on box".into())
        );
    }

    #[test]
    fn a_launcher_starts_in_its_own_folder_then_the_terminals_then_the_spaces_then_home() {
        let home = "/Users/me";
        assert_eq!(
            cwd(
                Some("~/.config/dtop/local"),
                Some("/src/app"),
                None,
                home,
                false
            ),
            "/Users/me/.config/dtop/local"
        );
        assert_eq!(cwd(Some("~"), None, None, home, false), "/Users/me");
        assert_eq!(
            cwd(Some("~other/x"), None, None, home, false),
            "~other/x",
            "only the person's own home expands"
        );
        assert_eq!(
            cwd(None, Some("/src/app/sub"), Some("/src/app"), home, false),
            "/src/app/sub"
        );
        assert_eq!(
            cwd(None, Some("  "), Some("/src/app"), home, false),
            "/src/app"
        );
        assert_eq!(cwd(None, None, None, home, false), home);
        assert_eq!(
            cwd(None, None, None, home, true),
            "",
            "another machine's core starts in its own home"
        );
        assert_eq!(
            cwd(Some("~/x"), None, None, home, true),
            "~/x",
            "kept for argv to cd to there"
        );
    }

    #[test]
    fn a_launcher_runs_in_the_persons_shell_and_leaves_no_shell_behind() {
        assert_eq!(
            argv("lazygit", "/bin/zsh", true, None),
            ["/bin/zsh", "-lic", "lazygit"]
        );
        assert_eq!(
            argv("dtop", "/usr/bin/fish", false, None),
            ["/usr/bin/fish", "-ic", "dtop"]
        );
        assert_eq!(
            argv(
                "lazygit",
                r"C:\Program Files\PowerShell\7\pwsh.exe",
                false,
                None
            )[1..],
            ["-NoLogo", "-Command", "lazygit"]
        );
    }

    #[test]
    fn on_another_machine_a_launcher_changes_to_its_folder_there() {
        let line = |dir| {
            argv("dtop", "/bin/zsh", true, Some(dir))
                .last()
                .cloned()
                .unwrap()
        };
        assert_eq!(line(""), "dtop");
        assert_eq!(
            line("~/.config/dtop/all"),
            "cd \"$HOME\"'/.config/dtop/all' && dtop"
        );
        assert_eq!(line("/srv/it's"), "cd '/srv/it'\\''s' && dtop");
    }

    #[test]
    fn a_launcher_key_toggles_its_one_popup_instead_of_stacking() {
        let shown = Popup {
            address: "t1".into(),
            hidden: false,
            opener: Some("pane-1".into()),
            machine: None,
        };
        let hidden = Popup {
            hidden: true,
            ..shown.clone()
        };
        assert_eq!(press(None, true), Press::Start);
        assert_eq!(
            press(Some(&shown), true),
            Press::Hide,
            "a second press hides, it doesn't stack"
        );
        assert_eq!(
            press(Some(&hidden), true),
            Press::Show,
            "a third press shows the same program"
        );
        assert_eq!(
            press(Some(&shown), false),
            Press::Close,
            "persist: false ends it"
        );
        assert_eq!(press(Some(&hidden), false), Press::Show);
    }

    #[test]
    fn the_keyboard_goes_back_to_the_terminal_that_opened_the_popup() {
        assert_eq!(
            focus_back(Some("pane-1"), |p| p == "pane-1"),
            Some("pane-1")
        );
        assert_eq!(
            focus_back(Some("pane-1"), |_| false),
            None,
            "gone: the window picks the active pane"
        );
        assert_eq!(focus_back(None, |_| true), None);
    }

    #[test]
    fn settings_read_hayden_s_launchers() {
        let raw = r#"{
            "lazygit": { "label": "Lazygit", "icon": "git-branch", "command": "lazygit" },
            "dtop-local": { "cwd": "~/.config/dtop/local", "command": "dtop" },
            "dtop-all": { "cwd": "~/.config/dtop/all", "command": "dtop", "env": { "DTOP": "1" } }
        }"#;
        let all: BTreeMap<String, Launcher> = serde_json::from_str(raw).unwrap();
        assert_eq!(all["lazygit"].label("lazygit"), "Lazygit");
        assert_eq!(all["dtop-local"].label("dtop-local"), "dtop-local");
        assert_eq!(all["dtop-all"].env["DTOP"], "1");
        assert!(
            all["lazygit"].persists(),
            "hiding keeps the program by default"
        );
        assert!(
            !serde_json::from_str::<Launcher>(r#"{"command":"lazygit","persist":false}"#)
                .unwrap()
                .persists()
        );
        assert!(
            serde_json::from_str::<Launcher>(r#"{"command":"x","comand":"y"}"#).is_err(),
            "a typo is an error, not ignored"
        );
        assert_eq!(command_name("lazygit"), "launcher.lazygit");
    }
}
