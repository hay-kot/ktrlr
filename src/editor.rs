//! Opening a file at a line in the person's editor (`file.edit`).

use serde::{Deserialize, Serialize};

/// `settings.json` `editor`: where `file.edit` opens a file.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Editor {
    /// `$VISUAL` or `$EDITOR` in a pane beside, on the file's machine.
    #[default]
    Terminal,
    Zed,
    Code,
}

impl Editor {
    pub fn is_terminal(&self) -> bool {
        *self == Self::Terminal
    }
}

/// `settings.json` `editor_line`: how a terminal editor takes the line to open at.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EditorLine {
    /// By the editor's program name: `file:line` for helix, `+line file` for the rest.
    #[default]
    Auto,
    /// `+line file`: vi, vim, nvim, emacs, nano, micro, kakoune.
    Plus,
    /// `file:line`: helix.
    Colon,
}

impl EditorLine {
    pub fn is_auto(&self) -> bool {
        *self == Self::Auto
    }

    fn word(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Plus => "plus",
            Self::Colon => "colon",
        }
    }
}

/// The command of a terminal editor pane, run in the checkout on the file's machine, inside
/// that machine's login and interactive shell (so `$EDITOR` from an rc file is set).
/// The editor is only known there, so the script picks the line form from its program name.
/// `$e` is left unquoted on purpose: `EDITOR="nvim -p"` must split into its words.
/// The `./` keeps a file named like `-x` from reading as an option.
pub fn terminal_argv(style: EditorLine, line: Option<u32>, relative: &str) -> Vec<String> {
    let script = r#"e=${VISUAL:-${EDITOR:-vi}}
style=$1
if [ "$style" = auto ]; then
  name=${e%% *}
  case ${name##*/} in hx|helix) style=colon ;; *) style=plus ;; esac
fi
if [ -z "$2" ]; then exec $e "$3"; fi
if [ "$style" = colon ]; then exec $e "$3:$2"; fi
exec $e "+$2" "$3""#;
    let line = line
        .filter(|l| *l > 0)
        .map(|l| l.to_string())
        .unwrap_or_default();
    [
        "sh",
        "-c",
        script,
        "edit",
        style.word(),
        &line,
        &format!("./{relative}"),
    ]
    .map(str::to_owned)
    .to_vec()
}

/// `argv` as one line for a machine's own shell (`remote_shell::run_line`): every word single-quoted,
/// which sh, bash, zsh and fish read the same way (fish alone also unescapes a backslash in quotes).
pub fn shell_line(argv: &[String]) -> String {
    argv.iter()
        .map(|w| format!("'{}'", w.replace('\'', r"'\''")))
        .collect::<Vec<_>>()
        .join(" ")
}

/// The URL a GUI editor opens `file` (a full path on its machine) with. `ssh` is the ssh target
/// of the machine the file is on, None for this computer.
pub fn gui_url(editor: Editor, ssh: Option<&str>, file: &str, line: Option<u32>) -> Option<String> {
    let file = encode_path(file);
    let at = line
        .filter(|l| *l > 0)
        .map(|l| format!(":{l}"))
        .unwrap_or_default();
    match (editor, ssh) {
        (Editor::Terminal, _) => None,
        (Editor::Code, None) => Some(format!("vscode://file{file}{at}")),
        (Editor::Code, Some(host)) => Some(format!(
            "vscode://vscode-remote/ssh-remote+{}{file}{at}",
            encode_path(host)
        )),
        (Editor::Zed, None) => Some(format!("zed://file{file}{at}")),
        // Zed reads its ssh URL's path as a plain path, so a line there would become part of the name.
        (Editor::Zed, Some(host)) => Some(format!("zed://ssh/{}{file}", encode_path(host))),
    }
}

/// Percent-encodes everything but unreserved characters, `/`, `@` and `:`, which the editors read as path and host syntax.
fn encode_path(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~/@:".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gui_urls_name_the_file_and_line_and_the_machine_when_it_is_another() {
        assert_eq!(
            gui_url(Editor::Code, None, "/w/a b.rs", Some(12)).unwrap(),
            "vscode://file/w/a%20b.rs:12"
        );
        assert_eq!(
            gui_url(Editor::Code, Some("me@box"), "/w/a.rs", None).unwrap(),
            "vscode://vscode-remote/ssh-remote+me@box/w/a.rs"
        );
        assert_eq!(
            gui_url(Editor::Zed, None, "/w/a.rs", Some(3)).unwrap(),
            "zed://file/w/a.rs:3"
        );
        assert_eq!(
            gui_url(Editor::Zed, Some("box"), "/w/a.rs", Some(3)).unwrap(),
            "zed://ssh/box/w/a.rs",
            "zed takes no line over ssh"
        );
        assert_eq!(gui_url(Editor::Terminal, None, "/w/a.rs", Some(3)), None);
        assert_eq!(
            gui_url(Editor::Code, None, "/w/a.rs", Some(0)).unwrap(),
            "vscode://file/w/a.rs",
            "no line 0"
        );
    }

    #[test]
    fn editor_setting_reads_lowercase_and_defaults_to_terminal() {
        assert_eq!(
            serde_json::from_str::<Editor>("\"zed\"").unwrap(),
            Editor::Zed
        );
        assert!(
            serde_json::from_str::<Editor>("\"vim\"").is_err(),
            "only real options"
        );
        assert!(Editor::default().is_terminal());
    }

    #[cfg(unix)]
    #[test]
    fn the_terminal_editor_gets_the_line_in_its_own_form_and_the_file() {
        let dir = std::env::temp_dir().join(format!("ktrlr-editor-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let out = dir.join("args");
        let stub = dir.join("stub-editor");
        std::fs::write(
            &stub,
            format!("#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\n", out.display()),
        )
        .unwrap();
        std::fs::set_permissions(&stub, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .unwrap();
        // As a pane runs it: one line in the machine's own shell, here plain sh with no profiles.
        let run = |style: EditorLine, line: Option<u32>, editor: &str| {
            let argv = crate::remote_shell::run_line(&shell_line(&terminal_argv(
                style,
                line,
                "src/a b's.rs",
            )));
            let mut cmd = std::process::Command::new(&argv[0]);
            cmd.args(&argv[1..])
                .env("SHELL", "/bin/sh")
                .env("HOME", &dir)
                .env_remove("VISUAL")
                .env("EDITOR", editor);
            assert!(cmd.status().unwrap().success());
            std::fs::read_to_string(&out).unwrap()
        };
        let stub_p = format!("{} -p", stub.display());
        assert_eq!(
            run(EditorLine::Auto, Some(12), &stub_p),
            "-p\n+12\n./src/a b's.rs\n",
            "words split, +line"
        );
        assert_eq!(
            run(EditorLine::Auto, None, &stub_p),
            "-p\n./src/a b's.rs\n",
            "no line, no +"
        );
        assert_eq!(
            run(EditorLine::Colon, Some(4), &stub_p),
            "-p\n./src/a b's.rs:4\n",
            "the setting wins"
        );
        let hx = dir.join("bin").join("hx");
        std::fs::create_dir_all(hx.parent().unwrap()).unwrap();
        std::fs::copy(&stub, &hx).unwrap();
        assert_eq!(
            run(EditorLine::Auto, Some(7), &hx.display().to_string()),
            "./src/a b's.rs:7\n",
            "helix by its name"
        );
        assert_eq!(
            run(EditorLine::Plus, Some(7), &hx.display().to_string()),
            "+7\n./src/a b's.rs\n"
        );
        let visual = {
            let argv = crate::remote_shell::run_line(&shell_line(&terminal_argv(
                EditorLine::Auto,
                Some(4),
                "a.rs",
            )));
            let mut cmd = std::process::Command::new(&argv[0]);
            cmd.args(&argv[1..])
                .env("SHELL", "/bin/sh")
                .env("HOME", &dir)
                .env("VISUAL", &hx)
                .env("EDITOR", &stub);
            assert!(cmd.status().unwrap().success());
            std::fs::read_to_string(&out).unwrap()
        };
        assert_eq!(visual, "./a.rs:4\n", "VISUAL wins over EDITOR");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
