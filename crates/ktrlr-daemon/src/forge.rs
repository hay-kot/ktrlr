//! Which forge hosts a session's remote, and the pull request of its branch there.
//! A forge is one variant of `Forge`; a second one adds a variant, its CLI call and its entry in `pull_request`.

use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use sessions::pr::{self, PullRequest};

use crate::machines::capture_command_capped;

const GITHUB_HOST: &str = "github.com";
const LOOKUP_TIMEOUT: Duration = Duration::from_secs(20);
/// `gh pr view` prints a few KiB; a larger answer is not one.
const MAX_ANSWER: usize = 1 << 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Forge {
    GitHub,
}

impl Forge {
    /// The value a `forges` entry of daemon.json takes.
    pub(crate) fn parse(name: &str) -> Result<Forge, String> {
        match name {
            "github" => Ok(Forge::GitHub),
            other => Err(format!("{other:?} is not a forge ktrlr knows; it reads \"github\"")),
        }
    }

    /// The forge for `host`: the `forges` entry, else github for github.com, else None (no lookup).
    pub(crate) fn for_host(host: &str, forges: &BTreeMap<String, String>) -> Option<Forge> {
        let host = host.to_lowercase();
        match forges.iter().find(|(configured, _)| configured.to_lowercase() == host) {
            Some((_, name)) => Forge::parse(name).ok(),
            None => (host == GITHUB_HOST).then_some(Forge::GitHub),
        }
    }
}

/// The pull request of `branch` in the checkout at `path`. None when there is none, and when the forge's CLI is missing, logged out or slow:
/// all of those look the same to a view, and a machine without `gh` must not flood the log.
pub(crate) fn pull_request(forge: Forge, host: &str, path: &Path, branch: &str, gh: &Path) -> Option<PullRequest> {
    match forge {
        Forge::GitHub => github(host, path, branch, gh),
    }
}

fn github(host: &str, path: &Path, branch: &str, gh: &Path) -> Option<PullRequest> {
    let mut command = Command::new(gh);
    command.current_dir(path).args(["pr", "view", branch, "--json", "number,url,state,isDraft,statusCheckRollup"]).env("GH_PROMPT_DISABLED", "1");
    if host != GITHUB_HOST {
        command.env("GH_HOST", host);
    }
    let answer = match capture_command_capped(command, None, LOOKUP_TIMEOUT, MAX_ANSWER) {
        Ok(answer) => answer,
        Err(e) => {
            tracing::debug!(error = %e, path = %path.display(), "gh did not run");
            return None;
        }
    };
    if answer.code != 0 {
        tracing::debug!(code = answer.code, path = %path.display(), stderr = %String::from_utf8_lossy(&answer.stderr).trim(), "gh found no pull request");
        return None;
    }
    pr::from_gh_json(&String::from_utf8_lossy(&answer.stdout))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn forges(entries: &[(&str, &str)]) -> BTreeMap<String, String> {
        entries.iter().map(|(host, name)| ((*host).to_owned(), (*name).to_owned())).collect()
    }

    #[test]
    fn github_com_is_github_without_config_and_other_hosts_need_an_entry() {
        assert_eq!(Forge::for_host("github.com", &forges(&[])), Some(Forge::GitHub));
        assert_eq!(Forge::for_host("GitHub.com", &forges(&[])), Some(Forge::GitHub));
        assert_eq!(Forge::for_host("gitlab.com", &forges(&[])), None);
        assert_eq!(Forge::for_host("github.example.com", &forges(&[("github.example.com", "github")])), Some(Forge::GitHub));
    }

    #[test]
    fn an_unknown_forge_name_is_refused() {
        assert_eq!(Forge::parse("github"), Ok(Forge::GitHub));
        assert!(Forge::parse("gitea").is_err());
    }
}
