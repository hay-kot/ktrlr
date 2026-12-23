//! What `git` says in the demo's two repositories. A session's branch has the one change its agent is at.

use super::style::{green, red, yellow};

struct Change {
    branch: &'static str,
    file: &'static str,
    removed: &'static str,
    added: &'static str,
}

const CHANGES: &[Change] = &[
    Change { branch: "feat/import-from-url", file: "src/import/parse.ts", removed: "return toRecipe(data)", added: "return { ...toRecipe(data), sourceUrl }" },
    Change { branch: "feat/fix-unit-conversion", file: "src/units/convert.ts", removed: "return amount * by", added: "return largestUnit(amount * by)" },
    Change { branch: "feat/dark-mode", file: "src/styles/theme.css", removed: "--page: #ffffff;", added: "--page: light-dark(#fff, #121214);" },
    Change { branch: "feat/pricing-page", file: "src/pages/pricing.astro", removed: "const plans = []", added: "const plans = ['Home', 'Family']" },
];

fn change(branch: &str) -> Option<&'static Change> {
    CHANGES.iter().find(|change| change.branch == branch)
}

fn commits(repo: &str) -> [(&'static str, &'static str); 3] {
    if repo == "website" {
        [("9c41e02", "add the pricing cards"), ("51bd7a9", "move the pages to astro"), ("0e3f6d1", "start the website")]
    } else {
        [("4a7f2c1", "keep servings when scaling"), ("b02e9d4", "add search by ingredient"), ("17c5a80", "start the recipe app")]
    }
}

/// The answer to `git <arguments>` in `repo`, on `branch`. None outside a repository.
pub(super) fn run(repo: Option<&str>, branch: &str, arguments: &str) -> Vec<String> {
    let Some(repo) = repo else { return vec!["fatal: not a git repository".into()] };
    match arguments.split_whitespace().next().unwrap_or_default() {
        "status" => status(branch),
        "log" => commits(repo).iter().map(|(hash, subject)| format!("{} {subject}", yellow(hash))).collect(),
        "diff" => diff(branch),
        _ => vec!["The demo knows git status, git log and git diff.".into()],
    }
}

fn status(branch: &str) -> Vec<String> {
    let on = format!("On branch {branch}");
    let Some(change) = change(branch) else { return vec![on, "nothing to commit, working tree clean".into()] };
    vec![on, "Changes not staged for commit:".into(), format!("  {}", red(&format!("modified: {}", change.file)))]
}

fn diff(branch: &str) -> Vec<String> {
    let Some(change) = change(branch) else { return Vec::new() };
    vec![format!("--- a/{}", change.file), format!("+++ b/{}", change.file), red(&format!("-  {}", change.removed)), green(&format!("+  {}", change.added))]
}
