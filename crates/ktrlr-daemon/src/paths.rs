use std::path::PathBuf;

/// `~` and `~/rest` resolve against this process's home; any other path is kept as given.
pub(crate) fn expand_home(path: &str) -> PathBuf {
    match path.strip_prefix('~') {
        Some("") => std::env::home_dir().unwrap_or_else(|| "/".into()),
        Some(rest) if rest.starts_with('/') => std::env::home_dir().unwrap_or_else(|| "/".into()).join(rest.trim_start_matches('/')),
        _ => PathBuf::from(path),
    }
}
