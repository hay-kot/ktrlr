//! How the daemon starts agents, chats and setup commands on Windows, where there is no POSIX login shell: through
//! PowerShell. Every script goes in `-EncodedCommand` (base64 UTF-16LE), so no quoting has to survive core's own
//! argv-to-command-line step. PowerShell loads the person's profile for each of them, as a login shell would.

use base64::Engine as _;

/// `pwsh` (PowerShell 7) when it is on PATH, else the Windows PowerShell every Windows has (Hayden, #51).
pub(crate) fn find() -> String {
    crate::machines::on_path("pwsh").unwrap_or_else(|| "powershell.exe".into())
}

/// Runs `agent` with `prompt` as its last argument and keeps PowerShell open after it, as `exec "$0" -li` does on Unix.
pub(crate) fn agent_argv(shell: &str, agent: &str, prompt: Option<&str>) -> Vec<String> {
    let mut line = command_line(agent);
    if let Some(prompt) = prompt {
        line = format!("{line} {}", quote(prompt));
    }
    let mut argv = start(shell);
    argv.extend(["-NoExit".into(), "-EncodedCommand".into(), encoded(&line)]);
    argv
}

/// Runs `command` and nothing after it: when it exits, so does the terminal.
pub(crate) fn command_argv(shell: &str, command: &str) -> Vec<String> {
    let mut argv = start(shell);
    argv.extend(["-EncodedCommand".into(), encoded(&command_line(command))]);
    argv
}

/// Runs `script` (from `setup_script`) and exits with its status.
pub(crate) fn setup_argv(shell: &str, script: &str) -> Vec<String> {
    let mut argv = start(shell);
    argv.extend(["-NonInteractive".into(), "-EncodedCommand".into(), encoded(script)]);
    argv
}

/// The shell and the flags every launch gets. Windows PowerShell 5.1 has the execution policy Restricted by default,
/// which refuses every script, an npm agent's `claude.ps1` shim and the person's profile among them; Bypass lifts
/// that for this one process only (Hayden, #51). pwsh 7 defaults to RemoteSigned, which runs them, so it keeps the
/// person's policy.
fn start(shell: &str) -> Vec<String> {
    let mut argv = vec![shell.to_owned(), "-NoLogo".to_owned()];
    if is_windows_powershell(shell) {
        argv.extend(["-ExecutionPolicy".to_owned(), "Bypass".to_owned()]);
    }
    argv
}

fn is_windows_powershell(shell: &str) -> bool {
    let name = shell.rsplit(['\\', '/']).next().unwrap_or(shell);
    let stem = name.strip_suffix(".exe").or_else(|| name.strip_suffix(".EXE")).unwrap_or(name);
    stem.eq_ignore_ascii_case("powershell")
}

/// Runs each command in order and stops at the first failure with its exit status, printing `marker`, the command's
/// 1-based number and the status first. A command is dot-sourced from its own scriptblock, as `eval` runs it on Unix:
/// a `cd` or a variable carries over to the next one, and a parse error fails that command, not the whole script.
/// A native program fails by its exit code, a cmdlet by an error, which `Stop` turns into one the script catches.
pub(crate) fn setup_script(commands: &[String], marker: &str) -> String {
    let mut script = String::from("$ErrorActionPreference = 'Stop'\n");
    for (i, command) in commands.iter().enumerate() {
        let n = i + 1;
        script.push_str(&format!(
            "Write-Output {shown}\n$global:LASTEXITCODE = 0\ntry {{ . ([scriptblock]::Create({body})); $ok = $? }} catch {{ Write-Output $_; $ok = $false }}\n\
             $status = if ($LASTEXITCODE) {{ $LASTEXITCODE }} elseif ($ok) {{ 0 }} else {{ 1 }}\n\
             if ($status -ne 0) {{ Write-Output \"{marker}{n} failed with exit code $status\"; exit $status }}\n",
            shown = quote(&format!("$ {command}")),
            body = quote(command),
        ));
    }
    script
}

/// Single-quotes `text` for PowerShell, where a quote inside is doubled.
pub(crate) fn quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}

/// A word PowerShell passes as it is, or quoted. Narrower than the POSIX set: `,` makes an array and a leading `@`
/// splats, so those words are quoted.
pub(crate) fn word(word: &str) -> String {
    let plain = !word.is_empty() && word.chars().all(|c| c.is_ascii_alphanumeric() || "_+=:./\\-".contains(c));
    if plain { word.to_owned() } else { quote(word) }
}

/// An agent line from a profile has its environment first, POSIX style (`KEY=value claude`, rules.rs
/// `profile_command`). PowerShell has no such prefix, so each becomes `$env:KEY = value;` before the command.
fn command_line(line: &str) -> String {
    let mut rest = line.trim_start();
    let mut env = String::new();
    while let Some((name, value, after)) = assignment(rest) {
        let value = if value.starts_with('\'') { value.to_owned() } else { quote(value) };
        env.push_str(&format!("$env:{name} = {value}; "));
        rest = after.trim_start();
    }
    format!("{env}{rest}")
}

/// A leading `NAME=value` word: its name, its value as written (quoted or not) and what follows it.
fn assignment(text: &str) -> Option<(&str, &str, &str)> {
    let (name, after_eq) = text.split_once('=')?;
    if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') || name.starts_with(|c: char| c.is_ascii_digit()) {
        return None;
    }
    let mut quoted = false;
    let end = after_eq
        .char_indices()
        .find(|&(_, c)| {
            if c == '\'' {
                quoted = !quoted;
            }
            !quoted && c.is_whitespace()
        })
        .map_or(after_eq.len(), |(i, _)| i);
    // `KEY=value` alone is a command PowerShell cannot run either way; only a prefix of a command is environment.
    if end == after_eq.len() {
        return None;
    }
    Some((name, &after_eq[..end], &after_eq[end..]))
}

fn encoded(script: &str) -> String {
    let utf16: Vec<u8> = script.encode_utf16().flat_map(u16::to_le_bytes).collect();
    base64::engine::general_purpose::STANDARD.encode(utf16)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decoded(argv: &[String]) -> String {
        let bytes = base64::engine::general_purpose::STANDARD.decode(argv.last().unwrap()).unwrap();
        let units: Vec<u16> = bytes.chunks(2).map(|pair| u16::from_le_bytes([pair[0], pair[1]])).collect();
        String::from_utf16(&units).unwrap()
    }

    #[test]
    fn an_agent_runs_in_powershell_with_its_prompt_and_leaves_it_open() {
        let argv = agent_argv("pwsh.exe", "claude --verbose", Some("fix 'it'"));
        assert_eq!(argv[..4], ["pwsh.exe", "-NoLogo", "-NoExit", "-EncodedCommand"]);
        assert_eq!(argv.len(), 5);
        assert_eq!(decoded(&argv), "claude --verbose 'fix ''it'''");
    }

    #[test]
    fn windows_powershell_bypasses_the_execution_policy_and_pwsh_keeps_it() {
        let bypass = ["-ExecutionPolicy".to_owned(), "Bypass".to_owned()];
        let has_bypass = |argv: &[String]| argv.windows(2).any(|pair| pair == bypass);
        for shell in [r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe", "powershell.exe", "PowerShell.EXE"] {
            assert!(has_bypass(&agent_argv(shell, "claude", None)), "{shell}");
            assert!(has_bypass(&command_argv(shell, "claude")), "{shell}");
            assert!(has_bypass(&setup_argv(shell, "echo")), "{shell}");
        }
        for shell in [r"C:\Program Files\PowerShell\7\pwsh.exe", "pwsh"] {
            assert!(!has_bypass(&agent_argv(shell, "claude", None)), "{shell}");
            assert!(!has_bypass(&command_argv(shell, "claude")), "{shell}");
            assert!(!has_bypass(&setup_argv(shell, "echo")), "{shell}");
        }
    }

    /// A script runs under powershell.exe whatever the machine's policy: the shim of an npm agent is one.
    #[cfg(windows)]
    #[test]
    fn windows_powershell_runs_a_script_under_a_restricted_policy() {
        let dir = std::env::temp_dir().join(format!("ktrlr-ps-policy-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let shim = dir.join("agent.ps1");
        std::fs::write(&shim, "Write-Output ran-the-shim").unwrap();
        let argv = command_argv("powershell.exe", &format!("& {}", quote(&shim.to_string_lossy())));
        // Restricted for the user scope, as a fresh Windows has it, for this child only.
        let restricted = |argv: &[String]| {
            spawn::output(std::process::Command::new(&argv[0]).arg("-NoProfile").args(&argv[1..]).env("PSExecutionPolicyPreference", "Restricted").stdin(std::process::Stdio::null())).unwrap()
        };
        let without_bypass: Vec<String> = argv.iter().filter(|a| *a != "-ExecutionPolicy" && *a != "Bypass").cloned().collect();
        let refused = restricted(&without_bypass);
        assert!(!String::from_utf8_lossy(&refused.stdout).contains("ran-the-shim"), "the policy must refuse the shim without Bypass, or this test checks nothing");
        let out = restricted(&argv);
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "ran-the-shim", "{}", String::from_utf8_lossy(&out.stderr));
    }

    #[test]
    fn a_chat_command_ends_with_its_terminal() {
        let argv = command_argv("powershell.exe", "codex");
        assert!(!argv.contains(&"-NoExit".to_owned()), "{argv:?}");
        assert_eq!(decoded(&argv), "codex");
    }

    #[test]
    fn a_profiles_environment_becomes_env_assignments() {
        assert_eq!(command_line("ANTHROPIC_MODEL=opus K='a b' claude --x"), "$env:ANTHROPIC_MODEL = 'opus'; $env:K = 'a b'; claude --x");
        assert_eq!(command_line("K='it''s' pi"), "$env:K = 'it''s'; pi");
        assert_eq!(command_line("claude --flag=x"), "claude --flag=x", "an = after the program is an argument");
        assert_eq!(command_line("K=v"), "K=v");
    }

    #[test]
    fn a_word_is_quoted_when_powershell_would_read_it_otherwise() {
        assert_eq!(word(r"C:\Users\me\plugin"), r"C:\Users\me\plugin");
        assert_eq!(word("a,b"), "'a,b'");
        assert_eq!(word("@args"), "'@args'");
        assert_eq!(word("it's"), "'it''s'");
        assert_eq!(word(""), "''");
    }

    #[test]
    fn the_setup_script_quotes_each_command_and_names_a_failure() {
        let script = setup_script(&["mise trust".into(), "echo 'hi'".into()], "ktrlr-setup: command ");
        assert!(script.contains("[scriptblock]::Create('mise trust')"), "{script}");
        assert!(script.contains("[scriptblock]::Create('echo ''hi''')"), "{script}");
        assert!(script.contains("ktrlr-setup: command 2 failed with exit code $status"), "{script}");
    }

    /// Runs the script in the Windows PowerShell every Windows has.
    #[cfg(windows)]
    #[test]
    fn the_setup_script_runs_in_powershell_and_stops_on_a_failure() {
        let run = |commands: &[&str]| {
            let commands: Vec<String> = commands.iter().map(|c| (*c).to_owned()).collect();
            let argv = setup_argv("powershell.exe", &setup_script(&commands, "MARK "));
            let out = spawn::output(std::process::Command::new(&argv[0]).arg("-NoProfile").args(&argv[1..]).stdin(std::process::Stdio::null())).unwrap();
            (out.status.code(), String::from_utf8_lossy(&out.stdout).into_owned())
        };
        let (code, out) = run(&["$x = 'kept'", "echo $x", "cmd /c exit 0"]);
        assert_eq!(code, Some(0), "{out}");
        assert!(out.lines().any(|l| l.trim() == "kept"), "a variable carries over: {out}");

        let (code, out) = run(&["echo a", "cmd /c exit 3", "echo never"]);
        assert_eq!(code, Some(3), "{out}");
        assert!(out.contains("MARK 2 failed with exit code 3") && !out.contains("never"), "{out}");

        let (code, out) = run(&["Get-Item C:\\no\\such\\thing", "echo never"]);
        assert_eq!(code, Some(1), "{out}");
        assert!(out.contains("MARK 1 failed with exit code 1"), "{out}");

        let (code, out) = run(&["echo (", "echo never"]);
        assert_eq!(code, Some(1), "a parse error fails its command: {out}");

        let (code, _) = run(&["exit 7", "echo never"]);
        assert_eq!(code, Some(7));
    }

    #[cfg(windows)]
    #[test]
    fn an_agent_line_runs_with_its_environment_and_prompt() {
        let argv = command_argv("powershell.exe", &format!("K={} cmd /c echo %K%", word("a b")));
        let out = spawn::output(std::process::Command::new(&argv[0]).arg("-NoProfile").args(&argv[1..]).stdin(std::process::Stdio::null())).unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "a b");
    }
}
