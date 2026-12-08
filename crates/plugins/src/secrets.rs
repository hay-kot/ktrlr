//! Secret inputs: per-machine values a plugin's processes get as env and nothing else ever reads back (plugin design doc,
//! "Bindings, inputs and secrets", review B2).
//!
//! Each plugin's secrets are one file, `<data_home>/secrets/<plugin>.json`, mode 0600 in a 0700 folder. The store is write-only
//! from the outside: callers set, unset and list names. A value leaves it only as `KTRLR_INPUT_<KEY>` env for a process the daemon
//! starts on this machine ([`Secrets::env`]). The values stay on this machine: nothing here is synced, and no op returns them.
//!
//! Two guards keep a value out of anything written to disk or into a prompt: [`prompt_refs`] finds `{{inputs.<key>}}` in a prompt so
//! a caller can refuse secret keys there, and [`Secrets::leak`] finds a stored value in text a caller is about to write.

use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::index::valid_name;

/// The folder under the daemon's data home.
pub const DIR: &str = "secrets";
/// The env prefix a secret reaches a process under, shared with non-secret inputs.
pub const ENV_PREFIX: &str = "KTRLR_INPUT_";
/// A value larger than this is refused: env has to carry it, and no token or key comes near it.
pub const MAX_VALUE: usize = 64 * 1024;
/// Values shorter than this are not looked for by [`Secrets::leak`]: a short value would match ordinary text, and no real token
/// is that short.
const LEAK_MIN: usize = 8;

const SCHEMA: u64 = 1;

/// Serializes every read-modify-write of the store. The daemon serves ops on many threads, and two sets for one plugin would
/// otherwise race on the temp file and could drop each other's key. One lock for the process is enough: only the daemon writes.
static WRITING: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn writing() -> std::sync::MutexGuard<'static, ()> {
    WRITING.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Why a set, unset or read was refused. Its text never holds a value.
#[derive(Debug)]
pub enum Error {
    Plugin(String),
    Key(String),
    Value(&'static str),
    Io(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Plugin(id) => write!(f, "{id:?} is not a plugin name: use lowercase letters, digits and single hyphens"),
            Error::Key(key) => write!(f, "{key:?} is not an input key: use lowercase letters, digits and _, starting with a letter"),
            Error::Value(why) => f.write_str(why),
            Error::Io(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for Error {}

/// An input key: `[a-z][a-z0-9_]*`, so its env name `KTRLR_INPUT_<KEY>` is a plain shell name.
pub fn valid_key(key: &str) -> bool {
    let mut bytes = key.bytes();
    matches!(bytes.next(), Some(b'a'..=b'z')) && bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

/// The env name an input reaches a process under: `grafana_token` is `KTRLR_INPUT_GRAFANA_TOKEN`.
pub fn env_name(key: &str) -> String {
    format!("{ENV_PREFIX}{}", key.to_ascii_uppercase())
}

/// The input keys a prompt names with `{{inputs.<key>}}`, spaces inside the braces allowed. A caller refuses the prompt when any of
/// them is a secret: a prompt goes to an agent and into its transcript.
pub fn prompt_refs(text: &str) -> Vec<String> {
    let mut keys = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find("{{") {
        rest = &rest[start + 2..];
        let Some(end) = rest.find("}}") else { break };
        if let Some(key) = rest[..end].trim().strip_prefix("inputs.")
            && valid_key(key)
            && !keys.iter().any(|k| k == key)
        {
            keys.push(key.to_owned());
        }
        rest = &rest[end + 2..];
    }
    keys
}

#[derive(Default, Serialize, Deserialize)]
struct File {
    schema: u64,
    #[serde(default)]
    secrets: BTreeMap<String, String>,
}

/// The secret store of this machine. It holds no values in memory: each call reads the plugin's file.
pub struct Secrets {
    dir: PathBuf,
}

impl fmt::Debug for Secrets {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Secrets").field("dir", &self.dir).finish()
    }
}

impl Secrets {
    /// The store under `data_home`. Nothing is created until the first set.
    pub fn new(data_home: &Path) -> Self {
        Secrets { dir: data_home.join(DIR) }
    }

    fn file(&self, plugin: &str) -> Result<PathBuf, Error> {
        if !valid_name(plugin) {
            return Err(Error::Plugin(plugin.to_owned()));
        }
        Ok(self.dir.join(format!("{plugin}.json")))
    }

    fn read(&self, plugin: &str) -> Result<File, Error> {
        let path = self.file(plugin)?;
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(File::default()),
            Err(e) => return Err(Error::Io(format!("cannot read {}: {e}", path.display()))),
        };
        // The parse error is left out on purpose: serde quotes the text around the fault, which may be a value.
        let file: File = serde_json::from_str(&text).map_err(|_| Error::Io(format!("{} is not a secrets file", path.display())))?;
        if file.schema != SCHEMA {
            return Err(Error::Io(format!("{} has schema {}: this ktrlr reads schema {SCHEMA}", path.display(), file.schema)));
        }
        Ok(file)
    }

    fn write(&self, plugin: &str, file: &File) -> Result<(), Error> {
        let path = self.file(plugin)?;
        if file.secrets.is_empty() {
            return match fs::remove_file(&path) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => Err(Error::Io(format!("cannot remove {}: {e}", path.display()))),
                _ => Ok(()),
            };
        }
        let io = |e: io::Error| Error::Io(format!("cannot write {}: {e}", path.display()));
        create_private_dir(&self.dir).map_err(io)?;
        let text = serde_json::to_vec_pretty(file).map_err(|e| Error::Io(e.to_string()))?;
        let temp = self.dir.join(format!(".{plugin}.json.tmp"));
        let _ = fs::remove_file(&temp);
        let mut out = open_private(&temp).map_err(io)?;
        out.write_all(&text).and_then(|()| out.sync_all()).map_err(io)?;
        fs::rename(&temp, &path).map_err(io)
    }

    /// Stores `value` under `plugin` and `key`, replacing an older one. The value must be non-empty, hold no NUL (env cannot carry
    /// one) and stay under [`MAX_VALUE`]. Returns whether a value was there before.
    pub fn set(&self, plugin: &str, key: &str, value: &str) -> Result<bool, Error> {
        if !valid_key(key) {
            return Err(Error::Key(key.to_owned()));
        }
        if value.is_empty() {
            return Err(Error::Value("the value is empty: use unset to remove a secret"));
        }
        if value.contains('\0') {
            return Err(Error::Value("the value holds a NUL byte, which env cannot carry"));
        }
        if value.len() > MAX_VALUE {
            return Err(Error::Value("the value is larger than 64 KiB"));
        }
        let _writing = writing();
        let mut file = self.read(plugin)?;
        file.schema = SCHEMA;
        let replaced = file.secrets.insert(key.to_owned(), value.to_owned()).is_some();
        self.write(plugin, &file)?;
        Ok(replaced)
    }

    /// Removes one secret. Returns whether it was there.
    pub fn unset(&self, plugin: &str, key: &str) -> Result<bool, Error> {
        if !valid_key(key) {
            return Err(Error::Key(key.to_owned()));
        }
        let _writing = writing();
        let mut file = self.read(plugin)?;
        if file.secrets.remove(key).is_none() {
            return Ok(false);
        }
        self.write(plugin, &file)?;
        Ok(true)
    }

    /// Removes every secret of a plugin, for an uninstall. Returns whether there were any.
    pub fn remove_plugin(&self, plugin: &str) -> Result<bool, Error> {
        let path = self.file(plugin)?;
        let _writing = writing();
        match fs::remove_file(&path) {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(Error::Io(format!("cannot remove {}: {e}", path.display()))),
        }
    }

    /// The names of a plugin's secrets, sorted. Never their values.
    pub fn names(&self, plugin: &str) -> Result<Vec<String>, Error> {
        Ok(self.read(plugin)?.secrets.into_keys().collect())
    }

    /// Every plugin with secrets on this machine and their names, sorted. A file that cannot be read is left out: one bad file must
    /// not hide the others' names.
    pub fn list(&self) -> BTreeMap<String, Vec<String>> {
        let Ok(entries) = fs::read_dir(&self.dir) else { return BTreeMap::new() };
        entries
            .flatten()
            .filter_map(|entry| entry.file_name().to_str()?.strip_suffix(".json").map(str::to_owned))
            .filter(|plugin| valid_name(plugin))
            .filter_map(|plugin| self.names(&plugin).ok().filter(|names| !names.is_empty()).map(|names| (plugin, names)))
            .collect()
    }

    /// The env a process of `plugin` gets: `KTRLR_INPUT_<KEY>=<value>` for each secret. Only the daemon calls this, for a process it
    /// starts on this machine; the result must never go into a record, an event, a log or a reply.
    pub fn env(&self, plugin: &str) -> Result<Vec<(String, String)>, Error> {
        Ok(self.read(plugin)?.secrets.into_iter().map(|(key, value)| (env_name(&key), value)).collect())
    }

    /// The first `(plugin, key)` whose value appears in `text`, for a caller about to write `text` into a plugin's folder, a
    /// generated file or a prompt. Every plugin's values are checked: a file of one plugin must not hold another's token either.
    /// Values shorter than 8 bytes are not looked for.
    pub fn leak(&self, text: &str) -> Option<(String, String)> {
        let entries = fs::read_dir(&self.dir).ok()?;
        for plugin in entries.flatten().filter_map(|entry| entry.file_name().to_str()?.strip_suffix(".json").map(str::to_owned)) {
            let Ok(file) = self.read(&plugin) else { continue };
            if let Some((key, _)) = file.secrets.iter().find(|(_, value)| value.len() >= LEAK_MIN && text.contains(value.as_str())) {
                return Some((plugin, key.clone()));
            }
        }
        None
    }
}

#[cfg(unix)]
fn create_private_dir(dir: &Path) -> io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    // A folder made earlier by something else keeps its mode through `create`; tighten it.
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
}

#[cfg(not(unix))]
fn create_private_dir(dir: &Path) -> io::Result<()> {
    fs::create_dir_all(dir)
}

#[cfg(unix)]
fn open_private(path: &Path) -> io::Result<fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(path)
}

#[cfg(not(unix))]
fn open_private(path: &Path) -> io::Result<fs::File> {
    fs::OpenOptions::new().write(true).create_new(true).open(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOKEN: &str = "glsa_0123456789abcdef";

    fn store() -> (tempfile::TempDir, Secrets) {
        let home = tempfile::tempdir().unwrap();
        let secrets = Secrets::new(home.path());
        (home, secrets)
    }

    #[test]
    fn a_set_secret_lists_by_name_and_reaches_env_under_its_input_name() {
        let (_home, secrets) = store();
        assert!(!secrets.set("homelab", "grafana_token", TOKEN).unwrap());
        assert!(secrets.set("homelab", "grafana_token", "glsa_replaced_value").unwrap());
        secrets.set("homelab", "gitea_token", "gitea-token-value").unwrap();
        assert_eq!(secrets.names("homelab").unwrap(), ["gitea_token", "grafana_token"]);
        assert_eq!(
            secrets.env("homelab").unwrap(),
            [
                ("KTRLR_INPUT_GITEA_TOKEN".to_owned(), "gitea-token-value".to_owned()),
                ("KTRLR_INPUT_GRAFANA_TOKEN".to_owned(), "glsa_replaced_value".to_owned()),
            ]
        );
        assert!(secrets.names("recipinned").unwrap().is_empty());
        assert_eq!(secrets.list(), BTreeMap::from([("homelab".to_owned(), vec!["gitea_token".to_owned(), "grafana_token".to_owned()])]));
    }

    #[cfg(unix)]
    #[test]
    fn the_file_is_private_to_the_user_and_its_folder_too() {
        use std::os::unix::fs::PermissionsExt;
        let (home, secrets) = store();
        fs::create_dir(home.path().join(DIR)).unwrap();
        fs::set_permissions(home.path().join(DIR), fs::Permissions::from_mode(0o755)).unwrap();
        secrets.set("homelab", "grafana_token", TOKEN).unwrap();
        let mode = |p: PathBuf| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(home.path().join("secrets/homelab.json")), 0o600);
        assert_eq!(mode(home.path().join(DIR)), 0o700);
        let leftovers: Vec<_> = fs::read_dir(home.path().join(DIR)).unwrap().flatten().map(|e| e.file_name()).collect();
        assert_eq!(leftovers, ["homelab.json"]);
    }

    #[test]
    fn unsetting_the_last_secret_removes_the_file() {
        let (home, secrets) = store();
        secrets.set("homelab", "grafana_token", TOKEN).unwrap();
        assert!(secrets.unset("homelab", "grafana_token").unwrap());
        assert!(!secrets.unset("homelab", "grafana_token").unwrap());
        assert!(!home.path().join("secrets/homelab.json").exists());
        assert!(secrets.list().is_empty());
        secrets.set("homelab", "grafana_token", TOKEN).unwrap();
        assert!(secrets.remove_plugin("homelab").unwrap());
        assert!(!secrets.remove_plugin("homelab").unwrap());
    }

    #[test]
    fn bad_plugins_keys_and_values_are_refused_and_no_error_holds_the_value() {
        let (home, secrets) = store();
        for plugin in ["../etc", "Homelab", "home/lab", ""] {
            assert!(matches!(secrets.set(plugin, "token", TOKEN), Err(Error::Plugin(_))), "{plugin}");
        }
        for key in ["Token", "1token", "to-ken", "", "inputs.token"] {
            assert!(matches!(secrets.set("homelab", key, TOKEN), Err(Error::Key(_))), "{key}");
        }
        for value in [String::new(), "a\0b".to_owned(), "x".repeat(MAX_VALUE + 1)] {
            let error = secrets.set("homelab", "token", &value).unwrap_err();
            assert!(matches!(error, Error::Value(_)));
        }
        assert!(!home.path().join(DIR).exists());

        secrets.set("homelab", "token", TOKEN).unwrap();
        fs::write(home.path().join("secrets/homelab.json"), format!("{{\"schema\":1,\"secrets\":{{\"token\":\"{TOKEN}\"")).unwrap();
        let error = secrets.names("homelab").unwrap_err().to_string();
        assert!(!error.contains(TOKEN), "{error}");
        assert!(format!("{secrets:?}").contains("secrets"));
    }

    #[test]
    fn parallel_sets_of_one_plugin_all_land() {
        let (home, _secrets) = store();
        for round in 0..20 {
            let threads: Vec<_> = (0..4)
                .map(|i| {
                    let home = home.path().to_owned();
                    std::thread::spawn(move || Secrets::new(&home).set("homelab", &format!("k{i}"), &format!("value-{round}-{i}-0123")))
                })
                .collect();
            for thread in threads {
                thread.join().unwrap().unwrap();
            }
        }
        assert_eq!(Secrets::new(home.path()).names("homelab").unwrap(), ["k0", "k1", "k2", "k3"]);
    }

    #[test]
    fn a_broken_file_hides_only_its_own_plugin_from_the_list() {
        let (home, secrets) = store();
        secrets.set("homelab", "token", TOKEN).unwrap();
        secrets.set("recipinned", "token", "posthog-key-value").unwrap();
        fs::write(home.path().join("secrets/homelab.json"), "not json").unwrap();
        assert_eq!(secrets.list().into_keys().collect::<Vec<_>>(), ["recipinned"]);
    }

    #[test]
    fn leak_finds_any_plugins_value_in_text_about_to_be_written() {
        let (_home, secrets) = store();
        assert_eq!(secrets.leak("anything"), None);
        secrets.set("homelab", "grafana_token", TOKEN).unwrap();
        secrets.set("recipinned", "pin", "1234").unwrap();
        let mcp = format!("{{\"env\":{{\"GRAFANA_TOKEN\":\"{TOKEN}\"}}}}");
        assert_eq!(secrets.leak(&mcp), Some(("homelab".to_owned(), "grafana_token".to_owned())));
        assert_eq!(secrets.leak("{\"env\":{\"GRAFANA_TOKEN\":\"${KTRLR_INPUT_GRAFANA_TOKEN}\"}}"), None);
        assert_eq!(secrets.leak("port 1234"), None, "values under 8 bytes are not looked for");
    }

    #[test]
    fn prompt_refs_names_each_input_a_prompt_uses_once() {
        let prompt = "Check {{inputs.gitea_repo}} with {{ inputs.gitea_token }}, then {{inbox.log}} and {{inputs.gitea_repo}}. {{inputs.";
        assert_eq!(prompt_refs(prompt), ["gitea_repo", "gitea_token"]);
        assert!(prompt_refs("no templates, ${KTRLR_INPUT_GITEA_TOKEN}").is_empty());
        assert_eq!(env_name("gitea_token"), "KTRLR_INPUT_GITEA_TOKEN");
    }
}
