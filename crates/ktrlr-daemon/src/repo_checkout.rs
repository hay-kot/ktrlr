//! `repo_checkout.show` and `repo_checkout.set`: how new sessions of a repository check it out on this machine, from the
//! repository's `repos` entry in daemon.json over the rules.

use ktrlr_ops::agent::repos::{CopyOnWriteApplied, RepoCheckoutOut, RepoCheckoutSet, RepoCheckoutSetIn, RepoCheckoutShow, RepoCheckoutShowIn};
use ktrlr_ops::agent::sessions::CloneStrategy;
use ktrlr_ops::core::machines::LOCAL;
use ktrlr_proto::{ErrorKind, RpcError};
use sessions::{cow, remote};

use crate::config::{Config, RepoEntry};
use crate::{Inner, Router, config, lock, rules};

fn this_machine(machine: &str) -> Result<(), RpcError> {
    if machine != LOCAL {
        return Err(RpcError::new(ErrorKind::Invalid, format!("this daemon serves machine {LOCAL}, not {machine:?}")).hint("the hub forwards a repo_checkout op to its machine"));
    }
    Ok(())
}

/// Whether `entry` is the repository `wanted` names, as a remote or as `owner/repo`.
fn names(entry: &str, wanted: &str) -> bool {
    let canonical = rules::canonical(wanted);
    remote::equivalent(entry, wanted) || (!canonical.is_empty() && rules::canonical(entry) == canonical)
}

fn show(config: &Config, wanted: &str) -> RepoCheckoutOut {
    let entry = config.repos.iter().find(|e| names(&e.remote, wanted));
    let remote = entry.map_or(wanted, |e| e.remote.as_str());
    let resolved = rules::resolve(&config.rules, &config.agents, LOCAL, remote);
    let own_cow = entry.map(|e| e.copy_on_write).unwrap_or_default();
    let applied = own_cow.over(resolved.copy_on_write);
    RepoCheckoutOut {
        machine: LOCAL.to_owned(),
        repo: rules::canonical(remote),
        remote: entry.map(|e| e.remote.clone()),
        clone: entry.and_then(|e| e.clone),
        copy_on_write: own_cow,
        applied_clone: entry.and_then(|e| e.clone).or(resolved.clone_strategy).unwrap_or_default(),
        applied_copy_on_write: CopyOnWriteApplied { full: applied.applies(CloneStrategy::Full), worktree: applied.applies(CloneStrategy::Worktree) },
        copy_on_write_supported: cow::supported(),
    }
}

/// The remote a new `repos` entry gets: the one a stored session of the repository cloned, else `wanted` when it is a
/// remote rather than `owner/repo`.
fn remote_for(inner: &Inner, wanted: &str) -> Result<String, RpcError> {
    let sessions = inner.state().sessions.list().map_err(crate::errors::store_error)?;
    if let Some(session) = sessions.iter().find(|s| !s.remote.is_empty() && names(&s.remote, wanted)) {
        return Ok(session.remote.clone());
    }
    if !remote::identity(wanted).is_empty() && wanted.contains([':', '.']) {
        return Ok(wanted.to_owned());
    }
    Err(RpcError::new(ErrorKind::Invalid, format!("this machine knows no remote for {wanted}; nothing changed")).hint("give the repository's git remote"))
}

fn set(inner: &Inner, input: RepoCheckoutSetIn) -> Result<RepoCheckoutOut, RpcError> {
    this_machine(&input.machine)?;
    let wanted = input.remote.trim();
    let mut repos = lock(&inner.config).repos.clone();
    let at = match repos.iter().position(|e| names(&e.remote, wanted)) {
        Some(at) => at,
        None => {
            repos.push(RepoEntry { remote: remote_for(inner, wanted)?, path: None, clone: None, copy_on_write: Default::default() });
            repos.len() - 1
        }
    };
    let entry = &mut repos[at];
    entry.clone = input.clone.or(entry.clone);
    entry.copy_on_write.full = input.copy_on_write_full.or(entry.copy_on_write.full);
    entry.copy_on_write.worktree = input.copy_on_write_worktree.or(entry.copy_on_write.worktree);
    let value = serde_json::to_value(&repos).map_err(|e| RpcError::new(ErrorKind::Internal, format!("cannot write repos: {e}")))?;
    let applied =
        config::write_key(&inner.options.paths.config_home, "repos", &value, |c| *lock(&inner.config) = c.clone()).map_err(|e| RpcError::new(ErrorKind::Invalid, format!("{e}; nothing changed")))?;
    Ok(show(&applied, wanted))
}

pub fn repo_checkout_handlers(router: &mut Router) {
    router.bind_free::<RepoCheckoutShow>(|inner, _, input: RepoCheckoutShowIn| {
        this_machine(&input.machine)?;
        Ok(show(&lock(&inner.config), input.remote.trim()))
    });
    router.bind_free::<RepoCheckoutSet>(|inner, _, input| set(inner, input));
}

#[cfg(test)]
mod tests {
    use ktrlr_ops::agent::rules::Rule;
    use ktrlr_ops::agent::sessions::CopyOnWrite;

    use super::*;

    #[test]
    fn the_entry_wins_over_the_rules_field_by_field_and_matches_any_spelling() {
        let mut config = Config::default();
        config.rules = vec![Rule { pattern: "acme/*".into(), clone_strategy: Some(CloneStrategy::Worktree), copy_on_write: CopyOnWrite { full: Some(true), worktree: Some(true) }, ..Rule::default() }];
        config.repos = vec![RepoEntry { remote: "git@github.com:acme/app.git".into(), path: None, clone: None, copy_on_write: CopyOnWrite { full: None, worktree: Some(false) } }];
        for wanted in ["acme/app", "https://github.com/acme/app", "git@github.com:acme/app.git"] {
            let out = show(&config, wanted);
            assert_eq!(out.remote.as_deref(), Some("git@github.com:acme/app.git"), "{wanted}");
            assert_eq!((out.applied_clone, out.applied_copy_on_write), (CloneStrategy::Worktree, CopyOnWriteApplied { full: true, worktree: false }));
        }
        let other = show(&config, "other/thing");
        assert_eq!((other.remote, other.applied_clone, other.applied_copy_on_write), (None, CloneStrategy::Full, CopyOnWriteApplied { full: false, worktree: false }), "off by default");
    }
}
