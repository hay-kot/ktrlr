use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// Where the daemon and its clients keep things. Both sides resolve the same
/// rules, so a client finds the socket its daemon bound.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paths {
    /// `KTRLR_APP_HOME`, else `$XDG_CONFIG_HOME/ktrlr`, else `~/.config/ktrlr`:
    /// the app's own rule (`mods::app_dir`), so both share one home.
    pub config_home: PathBuf,
    /// `KTRLR_DATA_HOME`, else `$KTRLR_APP_HOME/data`, else
    /// `$XDG_DATA_HOME/ktrlr`, else `~/.local/share/ktrlr`.
    pub data_home: PathBuf,
    /// Locks and, by default, the socket.
    pub run_dir: PathBuf,
    pub socket: PathBuf,
}

impl Paths {
    pub fn from_env() -> Self {
        let home = std::env::home_dir().unwrap_or_else(|| "/".into());
        Self::from_lookup(|key| std::env::var_os(key), &home)
    }

    /// Resolves the paths with `env` in place of the process environment.
    /// Empty values count as unset.
    pub fn from_lookup(env: impl Fn(&str) -> Option<OsString>, home: &Path) -> Self {
        let var = |key: &str| env(key).filter(|v| !v.is_empty()).map(PathBuf::from);
        let config_home = var("KTRLR_APP_HOME").unwrap_or_else(|| var("XDG_CONFIG_HOME").unwrap_or_else(|| home.join(".config")).join("ktrlr"));
        // A home of its own (tests, the capture scratch app, experiments)
        // keeps its data too, so it never meets the real daemon.
        let own_data = var("KTRLR_DATA_HOME").or_else(|| var("KTRLR_APP_HOME").map(|home| home.join("data")));
        let data_home = own_data.clone().unwrap_or_else(|| var("XDG_DATA_HOME").unwrap_or_else(|| home.join(".local/share")).join("ktrlr"));
        // A data home of its own (tests, experiments) keeps its socket too, so
        // two of them never meet in one XDG_RUNTIME_DIR.
        let run_dir = match (own_data, var("XDG_RUNTIME_DIR")) {
            (None, Some(runtime)) => runtime.join("ktrlr"),
            _ => data_home.join("run"),
        };
        let socket = var("KTRLR_SOCKET").unwrap_or_else(|| run_dir.join("daemon.sock"));
        Paths { config_home, data_home, run_dir, socket }
    }

    /// Everything under one folder, for tests.
    pub fn under(root: &Path) -> Self {
        let run_dir = root.join("run");
        Paths { config_home: root.join("config"), data_home: root.join("data"), socket: run_dir.join("daemon.sock"), run_dir }
    }

    pub fn database(&self) -> PathBuf {
        self.data_home.join("ktrlr.db")
    }

    pub fn log(&self) -> PathBuf {
        self.data_home.join("daemon.log")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn paths(vars: &[(&str, &str)]) -> Paths {
        let vars: HashMap<String, OsString> = vars.iter().map(|(k, v)| (k.to_string(), OsString::from(v))).collect();
        Paths::from_lookup(|key| vars.get(key).cloned(), Path::new("/home/u"))
    }

    #[test]
    fn defaults_live_in_the_home() {
        let p = paths(&[]);
        assert_eq!(p.config_home, Path::new("/home/u/.config/ktrlr"));
        assert_eq!(p.data_home, Path::new("/home/u/.local/share/ktrlr"));
        assert_eq!(p.socket, Path::new("/home/u/.local/share/ktrlr/run/daemon.sock"));
    }

    #[test]
    fn xdg_dirs_apply_and_empty_values_do_not() {
        let p = paths(&[("XDG_CONFIG_HOME", "/c"), ("XDG_DATA_HOME", "/d"), ("XDG_RUNTIME_DIR", "/r"), ("KTRLR_APP_HOME", "")]);
        assert_eq!((p.config_home.as_path(), p.data_home.as_path(), p.socket.as_path()), (Path::new("/c/ktrlr"), Path::new("/d/ktrlr"), Path::new("/r/ktrlr/daemon.sock")));
    }

    #[test]
    fn ktrlr_overrides_win_and_an_own_data_home_keeps_its_socket() {
        let p = paths(&[("KTRLR_APP_HOME", "/a"), ("KTRLR_DATA_HOME", "/t"), ("XDG_RUNTIME_DIR", "/r")]);
        assert_eq!((p.config_home.as_path(), p.socket.as_path()), (Path::new("/a"), Path::new("/t/run/daemon.sock")));
        let p = paths(&[("KTRLR_SOCKET", "/s.sock")]);
        assert_eq!(p.socket, Path::new("/s.sock"));
    }

    #[test]
    fn an_app_home_of_its_own_keeps_its_data_and_socket() {
        let p = paths(&[("KTRLR_APP_HOME", "/a"), ("XDG_RUNTIME_DIR", "/r"), ("XDG_DATA_HOME", "/d")]);
        assert_eq!((p.data_home.as_path(), p.socket.as_path()), (Path::new("/a/data"), Path::new("/a/data/run/daemon.sock")));
    }
}
