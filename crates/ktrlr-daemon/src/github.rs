//! The daemon's GitHub GraphQL client: one per daemon, shared by every github source, with `gh` as its transport and its login.
//!
//! Its lock is held while `gh` runs, so the daemon sends one GitHub request at a time: GitHub penalizes concurrent requests on one
//! token. Nothing that holds the state lock may wait for it.

use std::path::Path;
use std::process::Command;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use ::inbox::Observation;
use ::inbox::github_client::{Client, ItemRef, Lookup, Request, SearchKey};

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
        lock(&self.client).prefetch(wanted, now, &mut |request: &Request| graphql(gh, request.gh_args()));
    }

    /// One search's answer, asked again when it is older than `max_age` at `now`.
    pub(crate) fn search(&self, gh: &Path, key: &SearchKey, max_age: Duration, now: Instant) -> Result<Vec<Observation>, String> {
        let mut client = lock(&self.client);
        client.prefetch(&[(key.clone(), max_age)], now, &mut |request: &Request| graphql(gh, request.gh_args()));
        client.search(key).unwrap_or_else(|| Err("the search was not asked".to_owned()))
    }
}

impl Github {
    /// The state of each item on one host (`Client::lookup`).
    pub(crate) fn lookup(&self, gh: &Path, host: Option<&str>, refs: &[ItemRef]) -> Lookup {
        lock(&self.client).lookup(host, refs, &mut |request: &Request| graphql(gh, request.gh_args()))
    }
}

/// Runs one `gh api graphql` call and returns the answer it printed.
///
/// `gh` exits 1 whenever the answer carries `errors`, even next to full `data`: a search that matches a pull request in an
/// organization that enforces SAML SSO gets a FORBIDDEN error for that one node, and a lookup of a deleted repository a NOT_FOUND
/// for its alias. An answer with `data` is still an answer, and the parsers skip the parts the errors name.
pub(crate) fn graphql(gh: &Path, args: Vec<String>) -> Result<String, String> {
    let mut command = Command::new(gh);
    command.args(args).env("GH_PROMPT_DISABLED", "1");
    let answer = capture_command_capped(command, None, CALL_TIMEOUT, MAX_ANSWER).map_err(|e| format!("gh did not run: {e}"))?;
    let stdout = String::from_utf8_lossy(&answer.stdout).into_owned();
    if answer.code == 0 || ::inbox::github::has_data(&stdout) {
        return Ok(stdout);
    }
    let stderr = String::from_utf8_lossy(&answer.stderr);
    let reason = stderr.trim().lines().next().unwrap_or_default();
    Err(if reason.is_empty() { format!("gh exited with code {}", answer.code) } else { format!("gh: {reason}") })
}
