//! What runs in a terminal, as people see it: a name, an icon and a tile.
//! One table for every mod: `defaults/programs.json` (built in), with the
//! person's `programs.json` in the home folder on top (entry by entry). The
//! shipped icons are written to `icons/` in the home folder (the app's;
//! rewritten when they change). Mods read the result as `program` on
//! panes, agents and terminals.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::cell::RefCell;
use std::collections::BTreeMap;

const BUILT_IN: &str = include_str!("../defaults/programs.json");
include!(concat!(env!("OUT_DIR"), "/default_icons.rs"));
include!(concat!(env!("OUT_DIR"), "/ui_icons.rs"));

#[derive(Deserialize, Default)]
struct Table {
    #[serde(default)]
    shells: Vec<String>,
    #[serde(default)]
    interpreters: Vec<String>,
    #[serde(default)]
    programs: BTreeMap<String, Entry>,
}

#[derive(Deserialize, Serialize, Default, Clone)]
struct Entry {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    /// A path in the home folder.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    icon: Option<String>,
    /// A one-color glyph, drawn in `color` (or the text color); else a picture.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tint: Option<bool>,
    /// A picture for the agent's family of models, which the conversation's model chip draws in the picture's own
    /// colours in place of `icon` (claude: the Claude spark in its orange, not Claude Code's mascot).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    model_icon: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tile: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    color: Option<String>,
    /// Other process names (or agents' 7501 app names) for this entry.
    #[serde(default, rename = "match", skip_serializing_if = "Vec::is_empty")]
    also: Vec<String>,
}

impl Entry {
    fn over(&mut self, mine: Entry) {
        self.name = mine.name.or(self.name.take());
        self.icon = mine.icon.or(self.icon.take());
        self.tint = mine.tint.or(self.tint);
        self.model_icon = mine.model_icon.or(self.model_icon.take());
        self.tile = mine.tile.or(self.tile.take());
        self.color = mine.color.or(self.color.take());
        if !mine.also.is_empty() {
            self.also = mine.also;
        }
    }
}

/// The agents people pick most, first in menus; the rest follow by name.
const AGENTS_FIRST: &[&str] = &["claude", "codex", "pi", "opencode", "cursor", "copilot", "amp", "gemini", "grok"];

/// Names, icons and tiles of every program, so a worker thread can draw a machine's agents (the table lives on the
/// window thread).
pub fn catalog() -> BTreeMap<String, Value> {
    TABLE.with(|t| t.borrow().programs.iter().map(|(key, entry)| (key.clone(), shown(key, entry, None, false, true))).collect())
}

/// The agents `on` (default this machine) can start, most picked first: that machine's agent drivers (`agent.check`),
/// drawn with `catalog`. `run` starts one in a plain terminal there and `installed` says whether it has the program.
pub fn machine_agents(on: Option<&str>, catalog: &BTreeMap<String, Value>) -> Result<Vec<Value>, String> {
    // Windows runs no ktrl daemon yet (src/daemon.rs): the app checks the shipped drivers in this computer's shell.
    let reply = if cfg!(windows) && on.is_none() { shipped_drivers()? } else { crate::daemon::call("agent.check", json!({ "machine": on.unwrap_or("local") })).map_err(|e| e.to_string())? };
    Ok(agent_rows(&reply, catalog))
}

/// A machine's `agent.check` answer as menu rows: drawn with `catalog`, most picked first.
pub fn agent_rows(reply: &Value, catalog: &BTreeMap<String, Value>) -> Vec<Value> {
    let mut rows: Vec<Value> = reply["drivers"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|driver| {
            let key = driver["name"].as_str()?;
            let mut row = catalog.get(key).cloned().unwrap_or_else(|| {
                let mut generic = catalog.get("agent").cloned().unwrap_or_else(|| json!({ "tint": true, "shell": false, "agent": true }));
                generic["name"] = json!(key);
                generic
            });
            row["key"] = json!(key);
            row["run"] = driver["launch"].clone();
            row["installed"] = json!(driver["found"].as_str().is_some_and(|found| !found.is_empty()));
            Some(row)
        })
        .collect();
    rows.sort_by_key(|row| {
        let key = row["key"].as_str().unwrap_or_default().to_owned();
        (AGENTS_FIRST.iter().position(|first| *first == key).unwrap_or(AGENTS_FIRST.len()), key)
    });
    rows
}

/// The daemon's built-in drivers, for the Windows check. `shipped_drivers_match_the_daemons` keeps the list whole.
const SHIPPED_DRIVERS: &[&str] = &[
    include_str!("../crates/workspaces/drivers/amp.yaml"),
    include_str!("../crates/workspaces/drivers/antigravity.yaml"),
    include_str!("../crates/workspaces/drivers/claude.yaml"),
    include_str!("../crates/workspaces/drivers/codex.yaml"),
    include_str!("../crates/workspaces/drivers/copilot.yaml"),
    include_str!("../crates/workspaces/drivers/crush.yaml"),
    include_str!("../crates/workspaces/drivers/cursor.yaml"),
    include_str!("../crates/workspaces/drivers/dsh-tui.yaml"),
    include_str!("../crates/workspaces/drivers/gemini.yaml"),
    include_str!("../crates/workspaces/drivers/grok.yaml"),
    include_str!("../crates/workspaces/drivers/hermes.yaml"),
    include_str!("../crates/workspaces/drivers/kimi.yaml"),
    include_str!("../crates/workspaces/drivers/kiro.yaml"),
    include_str!("../crates/workspaces/drivers/omp.yaml"),
    include_str!("../crates/workspaces/drivers/opencode.yaml"),
    include_str!("../crates/workspaces/drivers/pi.yaml"),
    include_str!("../crates/workspaces/drivers/pig.yaml"),
    include_str!("../crates/workspaces/drivers/qoder.yaml"),
];

fn shipped_drivers() -> Result<Value, String> {
    #[derive(Deserialize)]
    struct Terminal {
        #[serde(default)]
        args: Vec<String>,
    }
    #[derive(Deserialize)]
    struct Driver {
        name: String,
        command: String,
        #[serde(default)]
        terminal: Option<Terminal>,
    }
    let drivers: Vec<Driver> = SHIPPED_DRIVERS.iter().map(|text| serde_yaml::from_str(text).map_err(|e| e.to_string())).collect::<Result<_, _>>()?;
    let commands: Vec<String> = drivers.iter().map(|driver| driver.command.clone()).collect();
    let found = installed_by_shell(&commands, None)?;
    let rows: Vec<Value> = drivers
        .into_iter()
        .map(|driver| {
            let launch: Vec<String> = std::iter::once(driver.command.clone()).chain(driver.terminal.map(|t| t.args).unwrap_or_default()).collect();
            json!({ "name": driver.name, "launch": launch, "found": found.contains(&driver.command).then_some(driver.command) })
        })
        .collect();
    Ok(json!({ "drivers": rows }))
}

/// The app's own check, for machines with no daemon to ask (Windows).
fn installed_by_shell(commands: &[String], on: Option<&str>) -> Result<Vec<String>, String> {
    // Each found one as a marked line: an interactive shell may print its own
    // things (a prompt's escapes, a greeting) around the answer.
    let result = match on {
        Some(m) => {
            let argv = crate::remote_shell::check(commands);
            let result = match crate::mods::run_remote(m, &argv[0], &argv[1..], None) {
                Err(e) if e.contains("cannot start sh: program not found") => crate::mods::run_remote(m, "powershell.exe", &installed_powershell(commands), None),
                r => r,
            };
            result.map(|(code, out, err)| (code, String::from_utf8_lossy(&out).into_owned(), String::from_utf8_lossy(&err).into_owned()))
        }
        None if cfg!(windows) && crate::wsl::active().is_none() => {
            // The core refreshes user/system PATH; the app may have inherited only the system PATH.
            let mut args = vec!["exec".into(), "--".into(), crate::window::shell()];
            args.extend(installed_powershell(commands));
            crate::mods::run_blocking(&crate::core_bin::path().to_string_lossy(), &args, None, std::time::Duration::from_secs(30))
        }
        None => return installed_here(&crate::window::shell(), commands),
    };
    installed_result(commands, result)
}

fn installed_here(shell: &str, commands: &[String]) -> Result<Vec<String>, String> {
    let limit = std::time::Duration::from_secs(30);
    let mode = if cfg!(target_os = "macos") || crate::wsl::active().is_some() { "-lic" } else { "-ic" };
    let line = installed_line(commands, base(shell) == "fish");
    installed_result(commands, crate::mods::run_blocking(shell, &[mode.into(), line], None, limit)).or_else(|err| {
        // A shell that can't run the check (nushell): sh searches the runtime PATH,
        // which is where agents for such shells start (`window::unix_agent_argv`).
        let sh = crate::mods::run_blocking("/bin/sh", &["-c".into(), installed_line(commands, false)], None, limit);
        installed_result(commands, sh).map_err(|_| err)
    })
}

fn installed_result(commands: &[String], result: Result<(i32, String, String), String>) -> Result<Vec<String>, String> {
    let (code, out, err) = result?;
    if code != 0 || !out.lines().any(|line| line == "ktrlr-check-complete") {
        return Err(format!("could not check installed agents (exit {code}): {}", err.trim()));
    }
    let found: std::collections::HashSet<&str> = out.split("ktrlr-has:").skip(1).filter_map(|s| s.split_whitespace().next()).collect();
    Ok(commands.iter().filter(|c| found.contains(c.as_str())).cloned().collect())
}

fn installed_powershell(commands: &[String]) -> Vec<String> {
    let list = commands.iter().map(|c| powershell_quote(c)).collect::<Vec<_>>().join(",");
    let script = format!(
        "[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false); foreach($c in @({list})){{ if(Get-Command $c -ErrorAction SilentlyContinue){{ \"ktrlr-has:$c\" }} }}; \"ktrlr-check-complete\""
    );
    vec!["-NoLogo".into(), "-Command".into(), script]
}

/// Check in the shell itself for functions, but not aliases (`"$@"` cannot run them).
fn installed_line(commands: &[String], fish: bool) -> String {
    let checks = commands
        .iter()
        .map(|c| {
            let word = format!("'{}'", c.replace('\'', "'\\''"));
            let unalias = if fish { String::new() } else { format!("unalias -- {word} 2>/dev/null; ") };
            format!("{unalias}command -v {word} >/dev/null 2>&1 && printf 'ktrlr-has:%s\\n' {word};")
        })
        .collect::<Vec<_>>()
        .join(" ");
    format!("{checks} printf '\\nktrlr-check-complete\\n'")
}

thread_local! {
    static TABLE: RefCell<Table> = RefCell::new(serde_json::from_str(BUILT_IN).expect("defaults/programs.json"));
}

pub fn path() -> std::path::PathBuf {
    crate::mods::app_dir().join("programs.json")
}

/// Writes the shipped icons into the home folder: program icons in `icons/`, the icons mods and
/// frames share in `icons/ui/` (a mod's `svg("icons/ui/<name>.svg")`).
pub fn install_icons() {
    let dir = crate::mods::app_dir().join("icons");
    install_into(&dir, DEFAULT_ICONS);
    install_into(&dir.join("ui"), UI_ICONS);
}

fn install_into(dir: &std::path::Path, icons: &[(&str, &[u8])]) {
    let _ = std::fs::create_dir_all(dir);
    for (name, bytes) in icons {
        let file = dir.join(name);
        if std::fs::read(&file).ok().as_deref() != Some(*bytes) {
            let _ = crate::persist::write_atomic(&file, bytes);
        }
    }
}

/// Reads the person's table on top of the built-in one. Err: what's wrong with their file.
pub fn load() -> Result<(), String> {
    let mut table: Table = serde_json::from_str(BUILT_IN).expect("defaults/programs.json");
    let result = match std::fs::read_to_string(path()) {
        Err(_) => Ok(()),
        Ok(text) => match serde_json::from_str::<Table>(&text) {
            Err(e) => Err(format!("programs.json: {e}")),
            Ok(mine) => {
                table.shells.extend(mine.shells);
                table.interpreters.extend(mine.interpreters);
                for (key, entry) in mine.programs {
                    table.programs.entry(key).or_default().over(entry);
                }
                Ok(())
            }
        },
    };
    TABLE.with(|t| *t.borrow_mut() = table);
    result
}

/// How a terminal shows: from the agent's own report (`app`), else the
/// program it runs (`argv`). `{ key, name, icon, tint, tile, color, shell, agent }`.
pub fn of(app: Option<&str>, argv: &[String]) -> Value {
    TABLE.with(|t| resolve(&t.borrow(), app, argv))
}

/// How the app calls an agent ("Kiro finished"), from its 7501 `app`: the
/// name `of` shows for it (the person's `programs.json` included), else the `app`.
pub fn name(app: &str) -> String {
    TABLE.with(|t| find(&t.borrow(), app).map(|(key, e)| e.name.clone().unwrap_or_else(|| key.to_owned()))).unwrap_or_else(|| app.to_owned())
}

fn base(s: &str) -> &str {
    let s = s.rsplit(['/', '\\']).next().unwrap_or(s);
    let s = s.trim_start_matches('-');
    // Windows: `pwsh.exe` is `pwsh`.
    match s.len().checked_sub(4) {
        Some(i) if s.is_char_boundary(i) && s[i..].eq_ignore_ascii_case(".exe") => &s[..i],
        _ => s,
    }
}

/// PowerShell's single quotes, which include the curly ones.
const PS_QUOTES: [char; 5] = ['\'', '\u{2018}', '\u{2019}', '\u{201A}', '\u{201B}'];

/// `& 'prog' 'arg 1'`: a command for PowerShell's `-Command`, each word quoted.
pub fn powershell_line(cmd: &[String]) -> String {
    format!("& {}", cmd.iter().map(|w| powershell_quote(w)).collect::<Vec<_>>().join(" "))
}

pub(crate) fn powershell_quote(word: &str) -> String {
    let mut s = String::from("'");
    for ch in word.chars() {
        if PS_QUOTES.contains(&ch) {
            s.push(ch);
        }
        s.push(ch);
    }
    s + "'"
}

/// The words back from `powershell_line`.
fn powershell_words(line: &str) -> Option<Vec<String>> {
    let mut chars = line.strip_prefix("& ")?.chars().peekable();
    let mut words = Vec::new();
    while let Some(c) = chars.next() {
        if c == ' ' {
            continue;
        }
        if !PS_QUOTES.contains(&c) {
            return None;
        }
        let mut w = String::new();
        while let Some(ch) = chars.next() {
            if PS_QUOTES.contains(&ch) {
                if chars.peek().is_some_and(|n| PS_QUOTES.contains(n)) {
                    w.push(chars.next().unwrap_or(ch));
                    continue;
                }
                break;
            }
            w.push(ch);
        }
        words.push(w);
    }
    Some(words)
}

fn find<'a>(t: &'a Table, name: &str) -> Option<(&'a str, &'a Entry)> {
    let lower = name.to_lowercase();
    let by_key = t.programs.iter().find(|(k, _)| k.as_str() == name || k.to_lowercase() == lower);
    let by_match = t.programs.iter().find(|(_, e)| e.also.iter().any(|a| a == name || a.to_lowercase() == lower));
    // An explicit key wins — including a person's own `programs.json` entry —
    // except the generic `agent` fallback, which yields to a `match` (Cursor's
    // CLI process is named `agent`).
    match (by_key, by_match) {
        (Some((k, _)), Some((mk, me))) if k.as_str() == "agent" => Some((mk.as_str(), me)),
        (Some((k, e)), _) => Some((k.as_str(), e)),
        (None, Some((k, e))) => Some((k.as_str(), e)),
        (None, None) => None,
    }
}

fn resolve(t: &Table, app: Option<&str>, argv: &[String]) -> Value {
    if let Some(app) = app.filter(|a| !a.is_empty()) {
        return match find(t, app) {
            Some((key, e)) => shown(key, e, None, false, true),
            None => shown("agent", t.programs.get("agent").unwrap_or(&Entry::default()), Some(app), false, true),
        };
    }
    // The app starts commands in the person's shell: `zsh -ic '"$@"; exec "$0" -i' zsh <cmd>...`,
    // or fish's `command $argv[2..]; exec $argv[1] -i`; on macOS both as login shells (`-lic`, `-li`).
    if argv.len() > 4
        && t.shells.iter().any(|s| s == base(&argv[0]))
        && argv[1].starts_with('-')
        && argv[1].ends_with('c')
        && (argv[2].contains("\"$@\"") || matches!(argv[2].as_str(), "command $argv[2..]; exec $argv[1] -i" | "command $argv[2..]; exec $argv[1] -li"))
    {
        return resolve(t, None, &argv[4..]);
    }
    // On Windows: `pwsh -NoExit -Command "& 'codex' ..."`.
    if argv.len() == 4
        && t.shells.iter().any(|s| s == base(&argv[0]))
        && argv[1] == "-NoExit"
        && argv[2] == "-Command"
        && let Some(words) = powershell_words(&argv[3])
    {
        return resolve(t, None, &words);
    }
    let Some(first) = argv.first().map(|a| base(a)) else {
        return shown("shell", t.programs.get("shell").unwrap_or(&Entry::default()), None, true, false);
    };
    // `node .../vite.js dev`, `npx vite`, `uv run pytest`: the program they run, when it's known.
    if t.interpreters.iter().any(|i| i == first) {
        for arg in argv[1..].iter().filter(|a| !a.starts_with('-')) {
            // A script's name without its extension (`vite.js`), never a module path (`http.server`).
            let name = base(arg);
            let stem = [".js", ".mjs", ".cjs", ".ts", ".py", ".rb"].iter().find_map(|x| name.strip_suffix(x)).unwrap_or(name);
            if let Some((key, e)) = find(t, stem).filter(|(k, _)| !t.interpreters.iter().any(|i| i == k)) {
                return shown(key, e, None, false, false);
            }
        }
    }
    if let Some((key, e)) = find(t, first) {
        return shown(key, e, None, false, false);
    }
    if t.shells.iter().any(|s| s == first) {
        return shown("shell", t.programs.get("shell").unwrap_or(&Entry::default()), Some(first), true, false);
    }
    let mut e = t.programs.get("program").cloned().unwrap_or_default();
    e.tile = Some(hash_color(first).into());
    e.color = Some("#ffffff".into());
    shown("program", &e, Some(first), false, false)
}

fn shown(key: &str, e: &Entry, name: Option<&str>, shell: bool, agent: bool) -> Value {
    json!({
        "key": key,
        "name": name.map(str::to_owned).or_else(|| e.name.clone()).unwrap_or_else(|| key.to_owned()),
        "icon": e.icon,
        "tint": e.tint.unwrap_or(true),
        "model_icon": e.model_icon,
        "tile": e.tile,
        "color": e.color,
        "shell": shell,
        "agent": agent,
    })
}

/// A color for a program nobody listed, the same every time.
fn hash_color(s: &str) -> &'static str {
    const PALETTE: [&str; 8] = ["#6d5bd0", "#2f80ed", "#0f9d8a", "#d9822b", "#c2417d", "#3a7d44", "#8a5a44", "#4e5d94"];
    let h = s.bytes().fold(2166136261u32, |h, b| (h ^ b as u32).wrapping_mul(16777619));
    PALETTE[(h % PALETTE.len() as u32) as usize]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t() -> Table {
        serde_json::from_str(BUILT_IN).unwrap()
    }

    /// t-sw2c3w6b: the model chip shows the mark of the model's family. claude's is the Claude spark, which keeps
    /// its brand orange in every theme, and a person's `programs.json` can set one for any agent.
    #[test]
    fn an_entry_can_name_the_mark_of_its_models_maker() {
        let mut table = t();
        assert_eq!(resolve(&table, Some("claude"), &[])["model_icon"], "icons/claude-mark.svg");
        assert!(include_str!("../defaults/icons/claude-mark.svg").contains(r##"fill="#D97757""##));
        assert!(resolve(&table, Some("pi"), &[])["model_icon"].is_null());
        let mine: Entry = serde_json::from_str(r#"{"model_icon": "my-icons/maker.svg"}"#).unwrap();
        table.programs.get_mut("pi").unwrap().over(mine);
        let pi = resolve(&table, Some("pi"), &[]);
        assert_eq!((pi["model_icon"].as_str(), pi["icon"].as_str()), (Some("my-icons/maker.svg"), Some("icons/pi.svg")));
    }
    fn key(app: Option<&str>, argv: &[&str]) -> String {
        let argv: Vec<String> = argv.iter().map(|s| s.to_string()).collect();
        resolve(&t(), app, &argv)["key"].as_str().unwrap().to_owned()
    }

    #[test]
    fn powershell_words_survive_quotes() {
        let words: Vec<String> = ["pi", "it's \u{2019}fine\u{2019}", "", "a  b"].map(String::from).to_vec();
        let line = powershell_line(&words);
        assert_eq!(line, "& 'pi' 'it''s \u{2019}\u{2019}fine\u{2019}\u{2019}' '' 'a  b'");
        assert_eq!(powershell_words(&line), Some(words));
    }

    #[test]
    fn powershell_checks_keep_command_names_literal() {
        let argv = installed_powershell(&["claude".into(), "missing'command; $x".into(), "O’Brien".into()]);
        assert_eq!(argv[..2], ["-NoLogo", "-Command"]);
        assert!(argv[2].contains("@('claude','missing''command; $x','O’’Brien')"));
        assert!(argv[2].contains("[Console]::OutputEncoding"));
    }

    #[cfg(windows)]
    #[test]
    fn powershell_finds_installed_commands() {
        let commands = ["cmd.exe".into(), "ktrlr_missing_agent_440".into()];
        let result = crate::mods::run_blocking("powershell.exe", &installed_powershell(&commands), None, std::time::Duration::from_secs(30));
        assert_eq!(installed_result(&commands, result).unwrap(), ["cmd.exe"]);
    }

    #[test]
    fn a_machines_drivers_are_drawn_with_the_table_most_picked_first() {
        let catalog = catalog();
        let reply = json!({"drivers": [
            {"name": "my-agent", "launch": ["my-agent"], "found": null},
            {"name": "codex", "launch": ["codex", "--no-daemon"], "found": "/bin/codex"},
            {"name": "claude", "launch": ["claude"], "found": "/bin/claude"},
        ]});
        let rows = agent_rows(&reply, &catalog);
        assert_eq!(rows.iter().map(|r| r["key"].as_str().unwrap()).collect::<Vec<_>>(), ["claude", "codex", "my-agent"]);
        assert_eq!((rows[1]["name"].as_str(), rows[1]["run"].clone(), rows[1]["installed"].as_bool()), (Some("Codex"), json!(["codex", "--no-daemon"]), Some(true)));
        assert_eq!((rows[2]["name"].as_str(), rows[2]["installed"].as_bool()), (Some("my-agent"), Some(false)));
    }

    #[test]
    fn shipped_drivers_match_the_daemons() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("crates/workspaces/drivers");
        let files = std::fs::read_dir(dir).unwrap().filter(|e| e.as_ref().unwrap().path().extension().is_some_and(|x| x == "yaml")).count();
        assert_eq!(SHIPPED_DRIVERS.len(), files, "add the new driver file to SHIPPED_DRIVERS");
    }

    #[test]
    fn agents_shells_tools_and_what_interpreters_run() {
        assert_eq!(key(Some("claude-code"), &["/bin/zsh"]), "claude");
        assert_eq!(key(Some("grok-build"), &["/bin/zsh"]), "grok");
        assert_eq!(key(Some("dsh-tui"), &["/bin/zsh"]), "dsh-tui");
        assert_eq!(key(None, &["dsh-tui"]), "dsh-tui");
        assert_eq!(key(None, &["agent"]), "cursor");
        assert_eq!(key(Some("agent"), &[]), "cursor");
        assert_eq!(key(Some("cursor-agent"), &[]), "cursor");
        assert_eq!(key(Some("newagent"), &[]), "agent");
        // A person's own key still beats a built-in `match` (python matches python3).
        let mut personal = t();
        personal.programs.insert("python3".into(), Entry { name: Some("Project Python".into()), ..Entry::default() });
        assert_eq!(resolve(&personal, None, &["python3".into()])["key"], "python3");
        assert_eq!(resolve(&personal, None, &["python3".into()])["name"], "Project Python");
        assert_eq!(key(None, &["/bin/zsh"]), "shell");
        assert_eq!(key(None, &["-zsh"]), "shell");
        assert_eq!(key(None, &["nvim", "x.rs"]), "nvim");
        assert_eq!(key(None, &["vi"]), "vim");
        assert_eq!(key(None, &["node", "/x/node_modules/.bin/vite", "dev"]), "vite");
        assert_eq!(key(None, &["npx", "vitest"]), "vitest");
        assert_eq!(key(None, &["node", "server.js"]), "node");
        assert_eq!(key(None, &["python3", "-m", "http.server", "8799"]), "python");
        assert_eq!(key(None, &["uv", "run", "pytest"]), "pytest");
        assert_eq!(key(None, &["mytool"]), "program");
        assert_eq!(key(None, &["/bin/zsh", "-ic", "\"$@\"; exec \"$0\" -i", "/bin/zsh", "vi", "x"]), "vim");
        assert_eq!(key(None, &["/usr/bin/fish", "-ic", "command $argv[2..]; exec $argv[1] -i", "/usr/bin/fish", "vi", "x"]), "vim");
        // macOS starts agents from a login shell (`-lic`, then `exec fish -li`).
        assert_eq!(key(None, &["/bin/zsh", "-lic", "\"$@\"; exec \"$0\" -li", "/bin/zsh", "cursor-agent"]), "cursor");
        assert_eq!(key(None, &["/opt/homebrew/bin/fish", "-lic", "command $argv[2..]; exec $argv[1] -li", "/opt/homebrew/bin/fish", "cursor-agent"]), "cursor");
        let line = powershell_line(&["codex".into(), "fix it".into()]);
        assert_eq!(key(None, &["pwsh.exe", "-NoExit", "-Command", &line]), "codex");
        assert_eq!(key(None, &[r"C:\Program Files\PowerShell\7\pwsh.exe", "-NoExit", "-Command", &line]), "codex");
        assert_eq!(key(None, &[r"C:\Program Files\PowerShell\7\pwsh.exe"]), "shell");
        assert_eq!(key(None, &[r"C:\Windows\powershell.exe"]), "shell");
    }

    #[cfg(unix)]
    #[test]
    fn installed_checks_functions_and_quoted_names_but_not_aliases() {
        let commands = ["issue57_function", "issue57_alias", "printf", "missing'command; false"].map(String::from);
        let line = installed_line(&commands, false);
        let out = std::process::Command::new("sh").args(["-c", &format!("issue57_function() {{ :; }}; alias issue57_alias='printf alias'; {line}")]).output().unwrap();
        assert!(out.status.success());
        assert_eq!(installed_result(&commands, Ok((0, String::from_utf8(out.stdout).unwrap(), String::new()))).unwrap(), ["issue57_function", "printf"]);
    }

    #[cfg(unix)]
    #[test]
    fn the_check_runs_in_the_persons_shell_and_falls_back_to_sh_only_when_it_cannot() {
        use std::os::unix::fs::PermissionsExt;
        let temp = if cfg!(target_os = "linux") { std::path::PathBuf::from("/var/tmp") } else { std::env::temp_dir() };
        let dir = temp.join(format!("ktrlr-other-shell-check-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("rc")).unwrap();
        let script = |name: &str, body: &str| {
            let path = dir.join(name);
            std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
            path.to_string_lossy().into_owned()
        };
        // Only the person's shell can find it: its rc adds `rc` to PATH.
        script("rc/issue240-rc-agent", "");
        // A sh-compatible shell under a name nothing knows; and nushell, which rejects sh syntax.
        let posix = script("mksh-custom", &format!("PATH={}:$PATH exec /bin/sh \"$@\"", dir.join("rc").display()));
        let nu = script("nu", "echo \"Error: nu::parser::shell_outerr\" >&2\nexit 1");
        let commands = ["sh", "issue240-rc-agent", "issue240-missing-agent"].map(String::from);
        let (posix, nu) = (installed_here(&posix, &commands), installed_here(&nu, &commands));
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(posix.unwrap(), ["sh", "issue240-rc-agent"]);
        assert_eq!(nu.unwrap(), ["sh"]);
    }

    #[test]
    fn installed_check_failures_are_not_missing_agents() {
        let commands = ["claude".into()];
        assert_eq!(installed_result(&commands, Ok((0, "\nktrlr-check-complete\n".into(), String::new()))).unwrap(), Vec::<String>::new());
        assert!(installed_result(&commands, Err("machine offline".into())).unwrap_err().contains("machine offline"));
        for (code, output) in [(1, "ktrlr-check-complete\n"), (0, ""), (0, "ktrlr-has:claude\n")] {
            assert!(installed_result(&commands, Ok((code, output.into(), "shell failed".into()))).is_err());
        }
    }

    #[test]
    fn every_entry_has_its_icon() {
        for (k, e) in t().programs {
            let icon = e.icon.unwrap_or_else(|| panic!("{k} has no icon"));
            let file = icon.strip_prefix("icons/").unwrap();
            assert!(DEFAULT_ICONS.iter().any(|(n, _)| *n == file), "{k}: {icon} not shipped");
        }
    }
}
