//! The daemon's GitHub GraphQL client: one per daemon, shared by every github source and the sessions' pull request poll, with `gh`
//! as its transport and its login.
//!
//! Its lock is held while `gh` runs, so the daemon sends one GitHub request at a time: GitHub penalizes concurrent requests on one
//! token. Nothing that holds the state lock may wait for it.

use std::path::Path;
use std::process::Command;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use ::inbox::Observation;
use ::inbox::github_client::{BranchRef, Client, DETAIL_MAX_AGE, ItemRef, Lookup, PullDetail, PullLookup, Request, SearchKey};

use crate::lock;
use crate::machines::capture_command_capped;

const CALL_TIMEOUT: Duration = Duration::from_secs(20);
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
    pub(crate) fn search(&self, gh: &Path, key: &SearchKey, max_age: Duration, now: Instant) -> Result<Vec<Observation>, String> {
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
