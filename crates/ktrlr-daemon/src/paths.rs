use std::path::PathBuf;

/// `~` and `~/rest` resolve against this process's home; any other path is kept as given.
pub(crate) fn expand_home(path: &str) -> PathBuf {
    ::plugins::index::expand_home(path, &std::env::home_dir().unwrap_or_else(|| "/".into()))
}
