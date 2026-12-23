//! What the demo shell knows how to run.

use super::files;
use super::git;
use super::style::{blue, green, wrap};
use super::world::{HOME, rfc3339};

/// Where a command runs.
pub(super) struct Context<'a> {
    /// Relative to the home folder.
    pub folder: &'a str,
    pub branch: &'a str,
    pub now_ms: i64,
}

#[derive(Debug, PartialEq)]
pub(super) enum Outcome {
    Print(Vec<String>),
    /// Lines that come one at a time, the first right away.
    Steps(Vec<String>),
    ChangeFolder(String),
    Clear,
}

const HELP: &[&str] = &[
    "This shell is part of the demo. It knows:",
    "  help                     this list",
    "  ls, cd, pwd, cat         look around the made-up files",
    "  git status, log, diff    what changed",
    "  bun test                 a short test run",
    "  clear, echo, date",
    "Ctrl-C stops a command. Close the terminal from the app.",
];

pub(super) fn run(context: &Context, line: &str) -> Outcome {
    let (name, rest) = line.split_once(char::is_whitespace).map_or((line, ""), |(name, rest)| (name, rest.trim()));
    let print = |lines: Vec<String>| Outcome::Print(lines);
    match name {
        "" => print(Vec::new()),
        "help" => print(HELP.iter().map(|line| (*line).to_owned()).collect()),
        "ls" => print(ls(context, rest)),
        "cd" => cd(context, rest),
        "pwd" => print(wrap(format!("{HOME}/{}", context.folder).trim_end_matches('/'))),
        "cat" => print(cat(context, rest)),
        "git" => print(git::run(repo(context.folder), context.branch, rest)),
        "bun" if rest.split_whitespace().next() == Some("test") => bun_test(context),
        "clear" => Outcome::Clear,
        "echo" => print(wrap(unquoted(rest))),
        "date" => print(vec![date(context.now_ms)]),
        _ => print(wrap(&format!("{name}: this is a demo shell. Type help to see what it knows."))),
    }
}

fn repo(folder: &str) -> Option<&str> {
    folder.strip_prefix("code/")?.split('/').next()
}

fn ls(context: &Context, typed: &str) -> Vec<String> {
    let target = if typed.is_empty() { Some(context.folder.to_owned()) } else { files::resolve(context.folder, typed, HOME) };
    match target {
        Some(folder) if files::is_folder(&folder) => {
            let names = files::list(&folder);
            names.chunks(3).map(|row| row.iter().map(|name| listed(name)).collect::<Vec<_>>().join("  ")).collect()
        }
        Some(file) if files::contents(&file).is_some() => wrap(typed),
        _ => wrap(&format!("ls: {typed}: no such file or folder")),
    }
}

fn listed(name: &str) -> String {
    if name.ends_with('/') { blue(name) } else { name.to_owned() }
}

fn cd(context: &Context, typed: &str) -> Outcome {
    match files::resolve(context.folder, typed, HOME).filter(|folder| files::is_folder(folder)) {
        Some(folder) => Outcome::ChangeFolder(folder),
        None => Outcome::Print(wrap(&format!("cd: {typed}: no such folder"))),
    }
}

fn cat(context: &Context, typed: &str) -> Vec<String> {
    let path = files::resolve(context.folder, typed, HOME);
    if let Some(contents) = path.as_deref().and_then(files::contents) {
        return contents.lines().map(str::to_owned).collect();
    }
    let problem = match path {
        _ if typed.is_empty() => return vec!["cat: name a file".into()],
        Some(path) if files::is_folder(&path) => "is a folder",
        _ => "no such file",
    };
    wrap(&format!("cat: {typed}: {problem}"))
}

fn unquoted(text: &str) -> &str {
    ['"', '\''].iter().find_map(|quote| text.strip_prefix(*quote)?.strip_suffix(*quote)).unwrap_or(text)
}

fn date(now_ms: i64) -> String {
    let stamp = rfc3339(now_ms);
    format!("{} {} UTC", &stamp[..10], &stamp[11..19])
}

fn bun_test(context: &Context) -> Outcome {
    let tests: [&str; 4] = match repo(context.folder) {
        Some("recipes") => ["scales cups to pints", "keeps the source link", "ranks titles first", "reads a recipe page"],
        Some("website") => ["builds every page", "shows three plans", "follows the dark theme", "links to sign up"],
        _ => return Outcome::Print(vec!["error: no tests found in this folder".into()]),
    };
    let passed = tests.iter().map(|test| format!("{} {test}", green("(pass)")));
    let summary = [format!(" {}", green("4 pass")), " 0 fail".into(), "Ran 4 tests. [1.24s]".into()];
    Outcome::Steps(std::iter::once("bun test (demo)".to_owned()).chain(passed).chain(summary).collect())
}
