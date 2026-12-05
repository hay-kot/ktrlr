//! `rules.resolve`: what this machine's rules would do for a repository.

use ktrlr_ops::agent::rules::{RulesResolve, RulesResolveIn, RulesResolveOut};
use ktrlr_ops::core::machines::LOCAL;
use ktrlr_proto::{ErrorKind, RpcError};
use sessions::git::{self, SYSTEM};

use crate::agent_sessions::expand_home;
use crate::{Inner, Router, lock, rules};

fn resolve(inner: &Inner, input: &RulesResolveIn) -> Result<RulesResolveOut, RpcError> {
    if input.machine != LOCAL {
        return Err(RpcError::new(ErrorKind::Invalid, format!("this daemon serves machine {LOCAL}, not {:?}", input.machine)).hint("the hub forwards a rules read to its machine"));
    }
    let remote = match (&input.remote, &input.path) {
        (Some(remote), _) => remote.trim().to_owned(),
        (None, Some(path)) => {
            let folder = std::fs::canonicalize(expand_home(path)).ok().filter(|p| p.is_dir()).ok_or_else(|| RpcError::new(ErrorKind::Invalid, format!("{path} is not a folder on this machine")))?;
            git::origin(&SYSTEM, &folder).unwrap_or_default()
        }
        (None, None) => return Err(RpcError::new(ErrorKind::Invalid, "give remote or path")),
    };
    let config = lock(&inner.config).clone();
    Ok(rules::resolve(&config.rules, &config.agents, LOCAL, &remote))
}

pub fn rules_handlers(router: &mut Router) {
    router.bind_free::<RulesResolve>(|inner, _, input| resolve(inner, &input));
}
