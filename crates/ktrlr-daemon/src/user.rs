//! `user.show` and `user.set`: the user in this machine's daemon.json.

use ktrlr_ops::core::machines::LOCAL;
use ktrlr_ops::core::user::{UserOut, UserSet, UserShow};
use ktrlr_proto::{ErrorKind, RpcError};

use crate::config::{self, Config};
use crate::{Inner, Router, lock};

fn out(config: &Config) -> UserOut {
    UserOut { machine: LOCAL.to_owned(), user: config.user(), configured: config.user.as_deref().is_some_and(|u| !u.trim().is_empty()), login: config::login_name() }
}

pub fn user_handlers(router: &mut Router) {
    router.bind_free::<UserShow>(|inner: &std::sync::Arc<Inner>, _, _| Ok(out(&lock(&inner.config))));
    router.bind_free::<UserSet>(|inner, _, input| {
        let user = input.user.trim().to_owned();
        let config = config::write_key(&inner.options.paths.config_home, "user", &serde_json::json!(user), |c| {
            *lock(&inner.config) = c.clone();
            inner.state().user = c.user();
        })
        .map_err(|e| RpcError::new(ErrorKind::Invalid, format!("{e}; nothing changed")))?;
        Ok(out(&config))
    });
}
