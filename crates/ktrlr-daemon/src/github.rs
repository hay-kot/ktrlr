//! The daemon's GitHub GraphQL client: one per daemon, shared by every github source and the sessions' pull request poll, with `gh`
//! as its transport and its login.
//!
//! Its lock is held while `gh` runs, so the daemon sends one GitHub request at a time: GitHub penalizes concurrent requests on one
//! token. Nothing that holds the state lock may wait for it.

use std::path::Path;
use std::process::Command;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use ::inbox::github_client::{BranchRef, Client, DETAIL_MAX_AGE, ItemRef, Lookup, PullDetail, PullLookup, Pulls, Request, SearchKey};
use serde_json::Value;

use crate::lock;
use crate::machines::capture_command_capped;

const CALL_TIMEOUT: Duration = Duration::from_secs(20);
/// A write waits on GitHub longer than a lookup: a review with many comments takes a few seconds to create.
const API_TIMEOUT: Duration = Duration::from_secs(40);
/// A page of pull requests with labels and bodies is well under this; a larger answer is not a GraphQL answer.
const MAX_ANSWER: usize = 4 << 20;

#[derive(Default)]
pub(crate) struct Github {
    client: Mutex<Client>,
}

impl Github {
    /// Brings the wanted searches up to date in as few requests as they allow (`Client::prefetch`).
    pub(crate) fn prefetch(&self, gh: &Path, wanted: &[(SearchKey, Duration)], now: Instant) {
        if wanted.is_empty() {
            return;
        }
        let mut client = lock(&self.client);
        client.prefetch(wanted, now, &mut |request: &Request| graphql(gh, request.gh_args()));
        log_pauses(&mut client);
    }

    /// One search's answer, asked again when it is older than `max_age` at `now`.
    pub(crate) fn search(&self, gh: &Path, key: &SearchKey, max_age: Duration, now: Instant) -> Result<Vec<Value>, String> {
        let mut client = lock(&self.client);
        client.prefetch(&[(key.clone(), max_age)], now, &mut |request: &Request| graphql(gh, request.gh_args()));
        log_pauses(&mut client);
        client.answer(key, max_age, now)
    }

    /// The state of each item on one host (`Client::lookup`).
    pub(crate) fn lookup(&self, gh: &Path, host: Option<&str>, refs: &[ItemRef]) -> Lookup {
        let mut client = lock(&self.client);
        let lookup = client.lookup(host, refs, &mut |request: &Request| graphql(gh, request.gh_args()));
        log_pauses(&mut client);
        lookup
    }

    /// What GitHub says of each pull request on one host (`Client::pulls`).
    pub(crate) fn pulls(&self, gh: &Path, host: Option<&str>, refs: &[ItemRef]) -> Pulls {
        let mut client = lock(&self.client);
        let pulls = client.pulls(host, refs, &mut |request: &Request| graphql(gh, request.gh_args()));
        log_pauses(&mut client);
        pulls
    }
}

impl Github {
    /// One pull request's reviewers and checks, kept for `DETAIL_MAX_AGE` (`Client::pull_detail`).
    pub(crate) fn pull_detail(&self, gh: &Path, host: Option<&str>, item: &ItemRef) -> Result<PullDetail, String> {
        let mut client = lock(&self.client);
        let detail = client.pull_detail(host, item, DETAIL_MAX_AGE, Instant::now(), &mut |request: &Request| graphql(gh, request.gh_args()));
        log_pauses(&mut client);
        detail
    }

    /// The pull request of each branch on one host (`Client::pull_requests`).
    pub(crate) fn pull_requests(&self, gh: &Path, host: Option<&str>, branches: &[BranchRef]) -> PullLookup {
        let mut client = lock(&self.client);
        let lookup = client.pull_requests(host, branches, &mut |request: &Request| graphql(gh, request.gh_args()));
        log_pauses(&mut client);
        lookup
    }
}

fn log_pauses(client: &mut Client) {
    for pause in client.take_new_pauses() {
        tracing::warn!(%pause, "github requests paused");
    }
}

/// Runs one `gh api -i graphql` call and returns what it printed: the status line, the headers and the body. `gh` exits 1 for
/// any answer that carries errors, even next to full `data`, so the exit code says nothing the answer does not; an error is a call
/// that printed nothing.
pub(crate) fn graphql(gh: &Path, args: Vec<String>) -> Result<String, String> {
    let mut command = Command::new(gh);
    command.args(args).env("GH_PROMPT_DISABLED", "1");
    let answer = capture_command_capped(command, None, CALL_TIMEOUT, MAX_ANSWER).map_err(|e| format!("gh did not run: {e}"))?;
    if !answer.stdout.is_empty() {
        return Ok(String::from_utf8_lossy(&answer.stdout).into_owned());
    }
    let stderr = String::from_utf8_lossy(&answer.stderr);
    let reason = stderr.trim().lines().next().unwrap_or_default();
    Err(if reason.is_empty() { format!("gh exited with code {}", answer.code) } else { format!("gh: {reason}") })
}

/// One call of `gh api` to a REST path or to `graphql`.
pub(crate) struct ApiCall<'a> {
    pub method: &'a str,
    pub endpoint: &'a str,
    /// The `Accept` header, for an answer that is not JSON (the pull request's diff).
    pub accept: Option<&'a str>,
    /// Sent as the request body, on stdin, so it never shows in the process list.
    pub body: Option<&'a serde_json::Value>,
    pub max_answer: usize,
}

/// Runs `gh api --hostname <host>` and returns the answer's body. Unlike `graphql`, a failed call is an error: the message is GitHub's
/// own (`message` and `errors` of its JSON answer) when it sent one, else what `gh` wrote.
pub(crate) fn api(gh: &Path, host: &str, call: &ApiCall) -> Result<String, String> {
    let mut command = Command::new(gh);
    command.args(["api", "--hostname", host, "--method", call.method]).env("GH_PROMPT_DISABLED", "1");
    if let Some(accept) = call.accept {
        command.args(["-H", &format!("Accept: {accept}")]);
    }
    let input = call.body.map(|body| body.to_string().into_bytes());
    if input.is_some() {
        command.args(["--input", "-"]);
    }
    command.arg(call.endpoint);
    let answer = capture_command_capped(command, input.as_deref(), API_TIMEOUT, call.max_answer).map_err(|e| format!("gh did not run: {e}"))?;
    if answer.code == 0 {
        if answer.stdout.len() >= call.max_answer {
            return Err(format!("the answer to {} is longer than {} MiB", call.endpoint, call.max_answer >> 20));
        }
        return Ok(String::from_utf8_lossy(&answer.stdout).into_owned());
    }
    Err(api_error(&String::from_utf8_lossy(&answer.stdout), &String::from_utf8_lossy(&answer.stderr), answer.code))
}

fn api_error(stdout: &str, stderr: &str, code: i32) -> String {
    if let Some(sent) = serde_json::from_str::<serde_json::Value>(stdout).ok().and_then(|answer| {
        let message = answer["message"].as_str()?.to_owned();
        let details: Vec<String> =
            answer["errors"].as_array().into_iter().flatten().filter_map(|error| error.as_str().map(str::to_owned).or_else(|| error["message"].as_str().map(str::to_owned))).collect();
        Some(if details.is_empty() { message } else { format!("{message}: {}", details.join("; ")) })
    }) {
        return format!("GitHub: {sent}");
    }
    match stderr.trim().lines().next().filter(|line| !line.is_empty()) {
        Some(reason) => format!("gh: {reason}"),
        None => format!("gh exited with code {code}"),
    }
}

#[cfg(test)]
mod tests {
    use super::api_error;

    #[test]
    fn an_error_names_what_github_said_before_what_gh_said() {
        let stdout = r#"{"message":"Unprocessable Entity","errors":["Pull request review thread line must be part of the diff",{"message":"path is invalid"}]}"#;
        assert_eq!(api_error(stdout, "gh: Unprocessable Entity (HTTP 422)\n", 1), "GitHub: Unprocessable Entity: Pull request review thread line must be part of the diff; path is invalid");
        assert_eq!(api_error("", "gh: To use GitHub CLI, run: gh auth login\nmore", 4), "gh: gh: To use GitHub CLI, run: gh auth login");
        assert_eq!(api_error("not json", "", 1), "gh exited with code 1");
    }
}
