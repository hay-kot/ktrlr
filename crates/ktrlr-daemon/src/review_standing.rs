//! Where a branch description's commit stands in its checkout's history. `review.state` and every op that answers it read
//! it under the state lock, so they never run git: HEAD comes from git's files, a description written for HEAD is the head,
//! and any other pair comes from a cache that a worker fills with `git rev-list` off the lock. A pair the cache lacks reads
//! `unknown` until the worker has it, and the worker then sends `review.changed` so views read the state again.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use reviews::Standing;
use sessions::git;

use crate::{Inner, lock, repo_info};

/// How long one read of a description's place may take. The worker runs one at a time, off the state lock.
const READ_TIMEOUT: Duration = Duration::from_secs(10);
/// Pairs kept before the cache starts over. A pair is a few hundred bytes, and a new HEAD makes the old ones useless.
const MAX_KNOWN: usize = 512;

/// The checkout, the commit the description was written for, and the checkout's HEAD. Commit ids alone would do for a
/// commit both clones have, but a commit one clone lacks reads differently in each.
type Pair = (String, String, String);

#[derive(Default)]
struct Known {
    found: HashMap<Pair, Standing>,
    queued: HashSet<Pair>,
}

struct Job {
    pair: Pair,
    session: String,
}

#[derive(Default)]
pub(crate) struct Standings {
    known: Arc<Mutex<Known>>,
    /// None until `start` runs the worker: then a missing pair stays `unknown`.
    jobs: Option<mpsc::Sender<Job>>,
}

impl Standings {
    /// The standing of `description` in the checkout at `path`, as far as it is known now. Never runs git.
    pub(crate) fn look_up(&self, session: &str, path: &str, description: &str) -> Standing {
        if description.is_empty() || !description.chars().all(|c| c.is_ascii_hexdigit()) {
            return Standing::Unknown;
        }
        let Some(head) = git::head_commit(Path::new(path)) else {
            return Standing::Unknown;
        };
        if head == description {
            return Standing::Head;
        }
        let pair = (path.to_owned(), description.to_owned(), head);
        let mut known = lock(&self.known);
        if let Some(standing) = known.found.get(&pair) {
            return *standing;
        }
        if let Some(jobs) = &self.jobs
            && known.queued.insert(pair.clone())
            && jobs.send(Job { pair: pair.clone(), session: session.to_owned() }).is_err()
        {
            known.queued.remove(&pair);
        }
        Standing::Unknown
    }

    fn remember(&self, pair: Pair, standing: Standing) {
        let mut known = lock(&self.known);
        known.queued.remove(&pair);
        if standing == Standing::Unknown {
            return;
        }
        if known.found.len() >= MAX_KNOWN {
            known.found.clear();
        }
        known.found.insert(pair, standing);
    }
}

/// Starts the worker that reads the pairs `look_up` lacked. It ends when the daemon's state goes, which drops its queue.
pub(crate) fn start(inner: &Arc<Inner>) {
    let (jobs, queue) = mpsc::channel::<Job>();
    let known = {
        let mut state = inner.state();
        state.standings.jobs = Some(jobs);
        state.standings.known.clone()
    };
    let standings = Standings { known, jobs: None };
    let reach = Arc::downgrade(inner);
    let spawned = std::thread::Builder::new().name("review-standing".into()).spawn(move || {
        for job in queue {
            let standing = read(&job.pair);
            standings.remember(job.pair, standing);
            if standing == Standing::Unknown {
                continue;
            }
            let Some(inner) = reach.upgrade() else { return };
            crate::reviews::publish(&mut inner.state(), &job.session, None);
        }
    });
    if let Err(e) = spawned {
        tracing::warn!(error = %e, "cannot start the review standing worker; stale descriptions are not marked");
    }
}

/// One git call: `rev-list --left-right --count description...HEAD` counts the commits only the description's commit has and
/// the ones only HEAD has. A commit git does not know (gone after a rebase, or another clone's) is not in the history either.
fn read((path, description, head): &Pair) -> Standing {
    let Some((ok, out, _)) = repo_info::git_within(path, &["rev-list", "--left-right", "--count", &format!("{description}...{head}")], READ_TIMEOUT) else {
        return Standing::Unknown;
    };
    if !ok {
        return Standing::Elsewhere;
    }
    let counts: Vec<u32> = out.split_whitespace().filter_map(|n| n.parse().ok()).collect();
    match counts[..] {
        [0, 0] => Standing::Head,
        [0, commits] => Standing::Behind { commits },
        [_, _] => Standing::Elsewhere,
        _ => Standing::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn git_in(dir: &Path, args: &[&str]) -> String {
        let out = Command::new("git").arg("-C").arg(dir).args(["-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false"]).args(args).output().unwrap();
        assert!(out.status.success(), "git {args:?}");
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    }

    fn repo() -> (tempfile::TempDir, String) {
        let dir = tempfile::tempdir().unwrap();
        git_in(dir.path(), &["init", "-q", "-b", "main"]);
        git_in(dir.path(), &["commit", "-q", "--allow-empty", "-m", "one"]);
        let path = dir.path().to_string_lossy().into_owned();
        (dir, path)
    }

    fn queued() -> (Standings, mpsc::Receiver<Job>) {
        let (jobs, queue) = mpsc::channel();
        (Standings { known: Arc::default(), jobs: Some(jobs) }, queue)
    }

    #[test]
    fn a_state_read_never_queues_git_for_the_head_or_a_pair_it_knows() {
        let (dir, path) = repo();
        let first = git_in(dir.path(), &["rev-parse", "HEAD"]);
        let (standings, queue) = queued();
        assert_eq!(standings.look_up("s-1", &path, &first), Standing::Head);
        assert!(queue.try_recv().is_err(), "HEAD itself needs no git");

        git_in(dir.path(), &["commit", "-q", "--allow-empty", "-m", "two"]);
        assert_eq!(standings.look_up("s-1", &path, &first), Standing::Unknown, "a cold pair is unknown for now");
        let job = queue.try_recv().expect("the cold pair goes to the worker");
        assert_eq!(job.session, "s-1");
        assert_eq!(standings.look_up("s-1", &path, &first), Standing::Unknown);
        assert!(queue.try_recv().is_err(), "a queued pair is not queued twice");

        standings.remember(job.pair.clone(), read(&job.pair));
        assert_eq!(standings.look_up("s-1", &path, &first), Standing::Behind { commits: 1 });
        assert!(queue.try_recv().is_err(), "a warm cache runs no git");
    }

    #[test]
    fn a_new_head_is_a_new_pair_and_unknown_answers_are_not_kept() {
        let (dir, path) = repo();
        let first = git_in(dir.path(), &["rev-parse", "HEAD"]);
        git_in(dir.path(), &["commit", "-q", "--allow-empty", "-m", "two"]);
        let (standings, queue) = queued();
        standings.look_up("s-1", &path, &first);
        let job = queue.try_recv().unwrap();
        standings.remember(job.pair, Standing::Unknown);
        standings.look_up("s-1", &path, &first);
        let again = queue.try_recv().expect("a pair git could not answer is asked again");
        standings.remember(again.pair.clone(), read(&again.pair));
        git_in(dir.path(), &["commit", "-q", "--amend", "--allow-empty", "-m", "two, amended"]);
        assert_eq!(standings.look_up("s-1", &path, &first), Standing::Unknown, "the new HEAD is not cached yet");
        let moved = queue.try_recv().unwrap();
        assert_eq!(read(&moved.pair), Standing::Behind { commits: 1 });
        assert_eq!(read(&(path.clone(), "0".repeat(40), moved.pair.2.clone())), Standing::Elsewhere, "a commit git does not know");
    }
}
