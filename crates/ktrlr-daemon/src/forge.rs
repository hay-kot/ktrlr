//! Which forge hosts a session's remote, and the pull request of its branch there.
//! A forge is one variant of `Forge`; a new one adds a variant, its lookup and its entry in `pull_request`.

use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use serde::Deserialize;
use sessions::pr::{self, PullRequest};
use sessions::remote;

use crate::DaemonOptions;
use crate::machines::capture_command_capped;

const GITHUB_HOST: &str = "github.com";
const LOOKUP_TIMEOUT: Duration = Duration::from_secs(20);
/// `gh pr view` prints a few KiB; a larger answer is not one.
const MAX_ANSWER: usize = 1 << 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Forge {
    GitHub,
    /// Gitea and Forgejo: Forgejo keeps Gitea's API.
    Gitea,
}

impl Forge {
    /// The value a `forges` entry of daemon.json takes.
    pub(crate) fn parse(name: &str) -> Result<Forge, String> {
        match name {
            "github" => Ok(Forge::GitHub),
            "gitea" => Ok(Forge::Gitea),
            other => Err(format!("{other:?} is not a forge ktrlr knows; it reads \"github\" or \"gitea\"")),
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

/// The pull request of `branch` in the checkout at `path`, whose remote is `remote`. None when there is none, and when the forge's CLI or login is missing or slow:
/// all of those look the same to a view, and a machine without `gh` must not flood the log.
pub(crate) fn pull_request(forge: Forge, host: &str, remote: &str, path: &Path, branch: &str, options: &DaemonOptions) -> Option<PullRequest> {
    match forge {
        Forge::GitHub => github(host, path, branch, &options.gh_program),
        Forge::Gitea => gitea(host, remote, branch, options),
    }
}

fn github(host: &str, path: &Path, branch: &str, gh: &Path) -> Option<PullRequest> {
    let mut command = Command::new(gh);
    command.current_dir(path).args(["pr", "view", branch, "--json", "number,url,state,isDraft,statusCheckRollup,title,additions,deletions"]).env("GH_PROMPT_DISABLED", "1");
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

#[derive(Deserialize)]
struct TeaConfig {
    #[serde(default)]
    logins: Vec<TeaLogin>,
}

#[derive(Deserialize)]
struct TeaLogin {
    #[serde(default)]
    url: String,
    #[serde(default)]
    token: String,
}

/// The tea login for `host`: the credentials stay on the session's machine, where tea wrote them. None without a login or a token.
fn tea_login(config: &Path, host: &str) -> Option<TeaLogin> {
    let text = match std::fs::read_to_string(config) {
        Ok(text) => text,
        Err(e) => {
            tracing::debug!(error = %e, config = %config.display(), "no tea config");
            return None;
        }
    };
    let parsed: TeaConfig = match serde_yaml::from_str(&text) {
        Ok(parsed) => parsed,
        Err(e) => {
            tracing::debug!(error = %e, config = %config.display(), "tea config does not parse");
            return None;
        }
    };
    let login = parsed.logins.into_iter().find(|login| remote::host(&login.url).is_some_and(|login_host| login_host == host));
    if login.is_none() {
        tracing::debug!(host, config = %config.display(), "tea has no login for the host");
    }
    login.filter(|login| !login.token.is_empty())
}

/// One GET against the Gitea API. The token goes to curl on stdin (`-H @-`), so it never shows in the process list.
fn gitea_get(curl: &Path, token: &str, url: &str) -> Option<String> {
    let mut command = Command::new(curl);
    command.args(["-fsS", "--max-time", "15", "-H", "@-", url]);
    let header = format!("Authorization: token {token}\n");
    let answer = match capture_command_capped(command, Some(header.as_bytes()), LOOKUP_TIMEOUT, MAX_ANSWER) {
        Ok(answer) => answer,
        Err(e) => {
            tracing::debug!(error = %e, url, "curl did not run");
            return None;
        }
    };
    if answer.code != 0 {
        tracing::debug!(code = answer.code, url, stderr = %String::from_utf8_lossy(&answer.stderr).trim(), "gitea call failed");
        return None;
    }
    Some(String::from_utf8_lossy(&answer.stdout).into_owned())
}

fn gitea(host: &str, remote: &str, branch: &str, options: &DaemonOptions) -> Option<PullRequest> {
    let login = tea_login(&options.tea_config, host)?;
    let repo = remote::owner_repo(remote);
    if repo.is_empty() {
        return None;
    }
    let base = format!("{}/api/v1/repos/{repo}", login.url.trim_end_matches('/'));
    let pulls = gitea_get(&options.curl_program, &login.token, &format!("{base}/pulls?state=all&sort=recentupdate&limit=50"))?;
    let pull = pr::gitea_pull_for_branch(&pulls, branch)?;
    let checks = gitea_get(&options.curl_program, &login.token, &format!("{base}/commits/{}/status", pull.sha)).and_then(|status| pr::gitea_checks(&status));
    Some(pull.with_checks(checks))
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
        assert_eq!(Forge::parse("gitea"), Ok(Forge::Gitea));
        assert!(Forge::parse("gitlab").is_err());
    }

    #[test]
    fn the_tea_login_is_the_one_whose_url_host_matches() {
        let dir = std::env::temp_dir().join(format!("ktrlr-tea-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let config = dir.join("config.yml");
        std::fs::write(&config, "logins:\n- name: a\n  url: https://other.example.com\n  token: t1\n  default: true\n- name: b\n  url: https://Code.Example.com:3000/gitea/\n  token: t2\n- name: c\n  url: https://empty.example.com\n  token: \"\"\npreferences:\n  editor: false\n").unwrap();
        assert_eq!(tea_login(&config, "code.example.com").map(|l| l.token).as_deref(), Some("t2"));
        assert!(tea_login(&config, "empty.example.com").is_none(), "a login without a token cannot call the API");
        assert!(tea_login(&config, "unknown.example.com").is_none());
        assert!(tea_login(&dir.join("missing.yml"), "code.example.com").is_none());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
