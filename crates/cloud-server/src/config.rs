//! `<data>/cloud.json`: the server's settings, reloaded while it runs. A good edit applies at once and removes
//! `cloud.error`; a bad one keeps the last good settings and writes why into `cloud.error`.

use std::net::{SocketAddr, TcpListener};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde::Deserialize;
use tokio::sync::{mpsc, watch};
use tracing_subscriber::EnvFilter;

pub const FILE: &str = "cloud.json";
pub const ERROR_FILE: &str = "cloud.error";

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Config {
    /// The address the HTTP server listens on. A change moves the server to the new address.
    pub listen: String,
    /// A `tracing` env-filter string.
    pub log: String,
    /// The origin people open the web app on (`https://cloud.example.com`), for the links the server writes.
    /// None until a slice needs links.
    pub public_url: Option<String>,
    /// The origin shared HTML documents run on (`https://example-usercontent.com`): a second registrable domain, so a
    /// document's scripts never share a site with the app's cookies. Needs `public_url`, which is the only origin
    /// allowed to frame it. Without it HTML documents do not open in the reader.
    pub usercontent_url: Option<String>,
    /// Who may sign in, first match wins. No policies admits nobody. Checked on every request, so removing a
    /// policy locks its accounts out at once.
    pub policies: Vec<Policy>,
    /// The reverse proxies in front of the server, as addresses or CIDRs. A request from one of them is counted
    /// against the address its `X-Forwarded-For` names; from anywhere else the header is ignored, so a client cannot
    /// pick its own rate-limit bucket.
    pub trusted_proxies: Vec<String>,
    /// Says nothing sits in front of the server, so no `trusted_proxies` is right. An https `public_url` with neither
    /// is refused: https means a proxy ends TLS, and without its address every client counts as the proxy and shares one
    /// rate-limit budget, `/codes` included.
    pub direct: bool,
    /// The relay that sends sign-in mail. Without it (and without `dev_log_mail`) codes wait in the outbox.
    pub smtp: Option<Smtp>,
    /// Write each mail to the log instead of sending it, for development and screenshots. Never on a real server:
    /// anyone who reads the log can sign in as anyone.
    pub dev_log_mail: bool,
    /// The iPhone push relay. Without it `/push` answers 503.
    pub push: Option<Push>,
    /// What one account may keep, so no account fills the disk for everyone (audit M6).
    pub quota: Quota,
    /// How long a client may take over a request, so a slow one cannot hold a connection open for ever.
    pub timeouts: Timeouts,
}

/// Limits on a slow client, in seconds (security finding 12).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Timeouts {
    /// To send a request's headers. An edit applies to the next connection.
    pub headers: u64,
    /// From the headers to the answer's headers: the request body and the handler's work. A request past it answers
    /// 408. Live event streams are exempt, and sending an answer's body does not count.
    pub request: u64,
}

impl Default for Timeouts {
    fn default() -> Self {
        Timeouts { headers: 30, request: 60 }
    }
}

impl Timeouts {
    pub fn headers(&self) -> Duration {
        Duration::from_secs(self.headers)
    }

    pub fn request(&self) -> Duration {
        Duration::from_secs(self.request)
    }
}

/// Per-account limits a push is held to. A push past one answers 413 and stores nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Quota {
    /// The most documents an account keeps, from every machine together.
    pub documents: u64,
    /// The most bytes of document text an account keeps. Each document counts its full size, even when another
    /// account pushed the same text.
    pub bytes: u64,
}

impl Default for Quota {
    fn default() -> Self {
        Quota { documents: 2_000, bytes: 512 * 1024 * 1024 }
    }
}

/// Whether an SMTP `url` lets mail leave this machine without TLS. `tls=opportunistic` does: whoever is on the way can strip the offer.
fn mail_may_go_in_the_clear(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("smtp://") else { return false };
    let (address, query) = rest.split_once('?').unwrap_or((rest, ""));
    let authority = address.split('/').next().unwrap_or("");
    let host = authority.rsplit_once('@').map_or(authority, |(_, host)| host);
    let name = match host.strip_prefix('[') {
        Some(v6) => v6.split(']').next().unwrap_or(""),
        None => host.split(':').next().unwrap_or(""),
    };
    let here = name.eq_ignore_ascii_case("localhost") || name.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback());
    // lettre reads the first `tls` only.
    !here && query.split('&').find(|part| part.starts_with("tls=")) != Some("tls=required")
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Smtp {
    /// `smtps://user@host:465` (TLS), `smtp://user@host:587?tls=required` (STARTTLS), or `smtp://host:25` with no
    /// TLS, for a relay on the same machine. The password goes in `password_file`, never here.
    pub url: String,
    /// The sender, such as `ktrlr cloud <cloud@example.com>`.
    pub from: String,
    /// A file whose content (trimmed) is the SMTP password, relative to the data folder. Read for each batch of mail,
    /// so a rotated secret applies without an edit here.
    #[serde(default)]
    pub password_file: Option<String>,
}

/// What the push relay signs its requests to Apple with. Either environment may be left out.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Push {
    /// The iPhone app's bundle id.
    pub topic: String,
    /// The Apple developer team that owns the keys.
    pub team_id: String,
    #[serde(default)]
    pub production: Option<PushKey>,
    #[serde(default)]
    pub sandbox: Option<PushKey>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PushKey {
    pub key_id: String,
    /// Apple's `.p8` file, relative to the data folder. Read when used, so a new or replaced file applies without
    /// an edit here.
    pub key_file: String,
}

impl Push {
    fn validate(&self) -> Result<(), String> {
        // These go into a header and a signed token, and Apple's are letters, digits, dots and dashes.
        let word = |name: &str, value: &str| {
            let ok = !value.is_empty() && value.len() <= 255 && value.bytes().all(|b| b.is_ascii_alphanumeric() || b".-_".contains(&b));
            ok.then_some(()).ok_or_else(|| format!("push.{name} {value:?} is letters, digits, dots and dashes"))
        };
        word("topic", &self.topic)?;
        word("team_id", &self.team_id)?;
        for (environment, key) in [("production", &self.production), ("sandbox", &self.sandbox)] {
            if let Some(key) = key {
                word(&format!("{environment}.key_id"), &key.key_id)?;
                if key.key_file.is_empty() {
                    return Err(format!("push.{environment}.key_file names Apple's .p8 file"));
                }
            }
        }
        Ok(())
    }
}

/// A group of email addresses and what they may do.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    pub name: String,
    /// Email globs: `*` is any run of characters, `?` one character. Case is ignored.
    pub matches: Vec<String>,
    /// Whether a matching address that has no account gets one by signing in. False admits only accounts that
    /// exist already (made by the operator, or before the policy changed).
    #[serde(default = "yes")]
    pub sign_up: bool,
}

fn yes() -> bool {
    true
}

impl Policy {
    pub fn admits(&self, email: &str) -> bool {
        let email = normalize_email(email);
        self.matches.iter().any(|glob| glob_match(glob.trim().to_lowercase().as_bytes(), email.as_bytes()))
    }
}

/// The first policy that admits `email`.
pub fn policy_for<'a>(policies: &'a [Policy], email: &str) -> Option<&'a Policy> {
    policies.iter().find(|p| p.admits(email))
}

/// Email addresses compare trimmed and lowercased everywhere: in policies, codes and accounts.
pub fn normalize_email(email: &str) -> String {
    email.trim().to_lowercase()
}

/// The longest address a mail path carries (RFC 5321). A caller's address is held to it before any limiter keeps
/// it as a key or a policy glob walks it.
pub const MAX_EMAIL_BYTES: usize = 254;

/// `email` normalized, when it reads as one address: at most [`MAX_EMAIL_BYTES`], one `@` with text on both sides.
pub fn checked_email(email: &str) -> Option<String> {
    if email.len() > 4 * MAX_EMAIL_BYTES {
        return None;
    }
    let email = normalize_email(email);
    let one_address = email.len() <= MAX_EMAIL_BYTES && email.split_once('@').is_some_and(|(local, domain)| !local.is_empty() && !domain.is_empty() && !domain.contains('@'));
    one_address.then_some(email)
}

/// Whether `text` matches `glob`, where `*` is any run of bytes and `?` one byte. Iterative, with backtracking only
/// to the last `*`: O(glob x text) at worst and no recursion, since the text is the caller's.
fn glob_match(glob: &[u8], text: &[u8]) -> bool {
    let (mut g, mut t) = (0, 0);
    // Where to resume after the last `*`: the glob just past it, and the text it has swallowed up to.
    let mut last_star: Option<(usize, usize)> = None;
    while t < text.len() {
        match glob.get(g) {
            Some(b'*') => {
                g += 1;
                last_star = Some((g, t));
            }
            Some(&c) if c == b'?' || c == text[t] => {
                g += 1;
                t += 1;
            }
            _ => match last_star {
                Some((after, swallowed)) => {
                    g = after;
                    t = swallowed + 1;
                    last_star = Some((after, t));
                }
                None => return false,
            },
        }
    }
    glob[g..].iter().all(|&c| c == b'*')
}

impl Default for Config {
    fn default() -> Self {
        Config {
            listen: "127.0.0.1:8080".into(),
            log: "info".into(),
            public_url: None,
            usercontent_url: None,
            policies: Vec::new(),
            trusted_proxies: Vec::new(),
            direct: false,
            smtp: None,
            dev_log_mail: false,
            push: None,
            quota: Quota::default(),
            timeouts: Timeouts::default(),
        }
    }
}

impl Config {
    pub fn listen_addr(&self) -> Result<SocketAddr, String> {
        self.listen.parse().map_err(|_| format!("listen {:?} is not an address and port such as 127.0.0.1:8080", self.listen))
    }

    pub fn proxies(&self) -> Result<Vec<crate::guard::Prefix>, String> {
        self.trusted_proxies.iter().map(|p| crate::guard::Prefix::parse(p).ok_or_else(|| format!("trusted_proxies: {p:?} is not an address or a CIDR such as 10.0.0.0/8"))).collect()
    }

    /// Settings that load but look wrong for a server people reach over https, for the log at start and on each
    /// applied edit.
    pub fn warnings(&self) -> Vec<String> {
        let https = self.public_url.as_deref().is_some_and(|url| url.starts_with("https://"));
        let mut warnings = Vec::new();
        if https && self.dev_log_mail {
            warnings.push(
                "dev_log_mail is on for an https server: every sign-in code goes to the log, and anyone who reads \
                 the log can sign in as anyone. Turn it off and set smtp."
                    .into(),
            );
        }
        if let Some(smtp) = &self.smtp
            && mail_may_go_in_the_clear(&smtp.url)
        {
            warnings.push("smtp.url does not require TLS and names another machine: anyone on the way can read the sign-in codes. Use smtps:// or add ?tls=required.".into());
        }
        warnings
    }

    fn validate(&self) -> Result<(), String> {
        self.listen_addr()?;
        EnvFilter::try_new(&self.log).map_err(|e| format!("log {:?}: {e}", self.log))?;
        let https = self.public_url.as_deref().is_some_and(|url| url.starts_with("https://"));
        if https && self.trusted_proxies.is_empty() && !self.direct {
            return Err("public_url is https but trusted_proxies is empty: behind a reverse proxy every client shares one rate-limit budget, so one person can use up everyone's sign-in codes. List the proxy's addresses, or set \"direct\": true when no proxy sits in front of the server".into());
        }
        if let Some(url) = &self.public_url
            && !(url.starts_with("https://") || url.starts_with("http://"))
        {
            return Err(format!("public_url {url:?} starts with https:// or http://"));
        }
        if let Some(url) = &self.usercontent_url {
            let Some(host) = origin_host(url) else {
                return Err(format!("usercontent_url {url:?} is an origin such as https://example-usercontent.com, with no path"));
            };
            let Some(app) = self.public_url.as_deref() else {
                return Err("usercontent_url needs public_url: only the app may frame shared HTML".into());
            };
            if origin_host(app).is_none() {
                return Err(format!("public_url {app:?} is an origin such as https://cloud.example.com, with no path, when usercontent_url is set"));
            }
            if origin_host(app).is_some_and(|app| app.eq_ignore_ascii_case(host)) {
                return Err("usercontent_url must be another host than public_url: shared HTML must not run on the app's origin".into());
            }
        }
        self.proxies()?;
        if self.quota.documents == 0 || self.quota.bytes == 0 {
            return Err("quota.documents and quota.bytes are at least 1".into());
        }
        if self.timeouts.headers == 0 || self.timeouts.request == 0 {
            return Err("timeouts.headers and timeouts.request are at least 1 second".into());
        }
        if let Some(smtp) = &self.smtp {
            crate::mailer::check_smtp(smtp).map_err(|e| format!("smtp: {e}"))?;
        }
        if let Some(push) = &self.push {
            push.validate()?;
        }
        for (at, policy) in self.policies.iter().enumerate() {
            if policy.name.trim().is_empty() {
                return Err(format!("policies[{at}] needs a name"));
            }
            if policy.matches.iter().all(|m| m.trim().is_empty()) {
                return Err(format!("policies[{at}] ({}) needs at least one email glob in matches", policy.name));
            }
            // Without an `@`, `*example.com` would admit `evil-example.com` too.
            if let Some(glob) = policy.matches.iter().find(|m| !m.trim().is_empty() && !m.contains('@')) {
                return Err(format!("policies[{at}] ({}): {glob:?} needs an @, such as *@example.com, or *@* for every address", policy.name));
            }
        }
        Ok(())
    }
}

/// The `host[:port]` of an `http://` or `https://` origin with no path, query or user part.
pub fn origin_host(url: &str) -> Option<&str> {
    let rest = url.strip_prefix("https://").or_else(|| url.strip_prefix("http://"))?;
    let host = rest.strip_suffix('/').unwrap_or(rest);
    // Origins also go into header values and an HTML attribute (`usercontent.rs`), so no quote or bracket either.
    let ok = !host.is_empty() && !host.contains(['/', '?', '#', '@', ' ', '"', '\'', '<', '>', '\\']);
    ok.then_some(host)
}

/// Reads and checks the file. A missing file is the defaults.
pub fn load(dir: &Path) -> Result<Config, String> {
    let path = dir.join(FILE);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Config::default()),
        Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
    };
    let config: Config = serde_json::from_str(&text).map_err(|e| format!("{FILE}: {e}"))?;
    config.validate().map_err(|e| format!("{FILE}: {e}"))?;
    Ok(config)
}

/// What a reload hands the server: the settings, and a socket already bound when `listen` changed.
/// Binding inside the reload makes an address that cannot be taken a bad edit, so the server never
/// gives up the address it has for one it cannot get.
#[derive(Debug)]
pub struct Applied {
    pub config: Arc<Config>,
    pub listener: Option<TcpListener>,
}

pub fn bind(addr: SocketAddr) -> Result<TcpListener, String> {
    let listener = TcpListener::bind(addr).map_err(|e| format!("cannot listen on {addr}: {e}"))?;
    listener.set_nonblocking(true).map_err(|e| format!("cannot listen on {addr}: {e}"))?;
    Ok(listener)
}

/// Watches `<dir>/cloud.json` and sends each good edit. Dropping the returned watcher ends the watch.
pub struct Reloader {
    dir: PathBuf,
    current: Arc<Config>,
    applied: mpsc::UnboundedSender<Applied>,
    shared: watch::Sender<Arc<Config>>,
    /// Reloads that found the current config and sent nothing, so a test can wait for one instead of for time.
    #[cfg(test)]
    unchanged_reloads: Arc<std::sync::atomic::AtomicUsize>,
}

impl Reloader {
    pub fn new(dir: &Path, current: Arc<Config>, applied: mpsc::UnboundedSender<Applied>, shared: watch::Sender<Arc<Config>>) -> Self {
        Reloader {
            dir: dir.to_path_buf(),
            current,
            applied,
            shared,
            #[cfg(test)]
            unchanged_reloads: Arc::default(),
        }
    }

    /// Starts the watch, which reloads once per burst of edits: within about a second also when FSEvents is slow to
    /// start the watch or delivers its events late (ktrlr-config-watch). An edit that reaches the reload twice, through
    /// a file event and through the stat check, applies once: a reload that finds the current config sends nothing.
    pub fn start(self) -> std::io::Result<ktrlr_config_watch::Watch> {
        self.watch_files(true)
    }

    fn watch_files(mut self, file_events: bool) -> std::io::Result<ktrlr_config_watch::Watch> {
        let dir = self.dir.clone();
        ktrlr_config_watch::start("cloud-config-watch", &dir, FILE, file_events, move || self.reload())
    }

    /// False when the server is gone.
    fn reload(&mut self) -> bool {
        let error_file = self.dir.join(ERROR_FILE);
        let next = match load(&self.dir) {
            Ok(next) => next,
            Err(reason) => {
                tracing::warn!(%reason, "cloud.json refused; keeping the last good settings");
                write_error(&error_file, &reason);
                return true;
            }
        };
        let listener = if next.listen != self.current.listen {
            match next.listen_addr().and_then(bind) {
                Ok(listener) => Some(listener),
                Err(reason) => {
                    tracing::warn!(%reason, "cloud.json refused; keeping the last good settings");
                    write_error(&error_file, &format!("{FILE}: {reason}"));
                    return true;
                }
            }
        } else {
            None
        };
        clear_error(&error_file);
        if next == *self.current {
            #[cfg(test)]
            self.unchanged_reloads.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            return true;
        }
        tracing::info!("cloud.json applied");
        for warning in next.warnings() {
            tracing::warn!("{warning}");
        }
        self.current = Arc::new(next);
        self.shared.send_replace(self.current.clone());
        self.applied.send(Applied { config: self.current.clone(), listener }).is_ok()
    }
}

fn write_error(path: &Path, reason: &str) {
    if let Err(e) = std::fs::write(path, format!("{reason}\n")) {
        tracing::warn!(error = %e, path = %path.display(), "cannot write the config error file");
    }
}

fn clear_error(path: &Path) {
    if let Err(e) = std::fs::remove_file(path)
        && e.kind() != std::io::ErrorKind::NotFound
    {
        tracing::warn!(error = %e, path = %path.display(), "cannot remove the config error file");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The gate's busy Mac delivered no FSEvents for a cloud.json edit (t-z19ynwph): with the file events off, only the
    /// stat check can apply these, and each edit applies once.
    #[test]
    fn an_edit_applies_once_without_a_file_event() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(FILE), r#"{"listen": "127.0.0.1:0"}"#).unwrap();
        let current = Arc::new(load(dir.path()).unwrap());
        let (applied_tx, mut applied) = mpsc::unbounded_channel();
        let (shared, _) = watch::channel(current.clone());
        let reloader = Reloader::new(dir.path(), current, applied_tx, shared);
        let unchanged_reloads = Arc::clone(&reloader.unchanged_reloads);
        let _watch = reloader.watch_files(false).unwrap();
        let next = |applied: &mut mpsc::UnboundedReceiver<Applied>| {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
            loop {
                if let Ok(applied) = applied.try_recv() {
                    return applied.config;
                }
                assert!(std::time::Instant::now() < deadline, "the edit never applied");
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
        };
        for url in ["https://one.example.com", "https://two.example.com"] {
            std::fs::write(dir.path().join(FILE), format!(r#"{{"listen": "127.0.0.1:0", "public_url": "{url}", "direct": true}}"#)).unwrap();
            assert_eq!(next(&mut applied).public_url.as_deref(), Some(url));
        }
        // A new modified time with the same content makes the stat check reload it again, as a late file event would.
        let before = unchanged_reloads.load(std::sync::atomic::Ordering::SeqCst);
        let later = std::time::SystemTime::now() + std::time::Duration::from_secs(10);
        std::fs::File::options().write(true).open(dir.path().join(FILE)).unwrap().set_modified(later).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while unchanged_reloads.load(std::sync::atomic::Ordering::SeqCst) == before {
            assert!(std::time::Instant::now() < deadline, "the stat check never read the touched file again");
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(applied.try_recv().is_err(), "one edit applies once");
    }

    #[test]
    fn mail_that_may_go_in_the_clear_is_warned_about() {
        let warnings = |url: &str| Config { smtp: Some(Smtp { url: url.into(), from: "a@example.com".into(), password_file: None }), ..Config::default() }.warnings();
        for clear in
            ["smtp://mail.example.com:25", "smtp://me@mail.example.com:587?tls=opportunistic", "smtp://localhost.example.com", "smtp://10.0.0.2", "smtp://10.0.0.2?tls=opportunistic&tls=required"]
        {
            assert!(warnings(clear).iter().any(|w| w.contains("tls=required")), "{clear}");
        }
        for fine in ["smtps://me@mail.example.com:465", "smtp://me@mail.example.com:587?tls=required", "smtp://localhost:25", "smtp://127.0.0.1", "smtp://[::1]:25"] {
            assert_eq!(warnings(fine), Vec::<String>::new(), "{fine}");
        }
    }

    #[test]
    fn an_https_server_warns_about_logged_mail() {
        let https = Config { public_url: Some("https://cloud.example.com".into()), trusted_proxies: vec!["10.0.0.0/8".into()], ..Config::default() };
        assert!(https.warnings().is_empty());
        let logged = Config { dev_log_mail: true, ..https };
        assert!(logged.warnings()[0].contains("dev_log_mail"));
        let local = Config { public_url: Some("http://cloud.localhost:8088".into()), dev_log_mail: true, ..Config::default() };
        assert!(local.warnings().is_empty(), "plain http is for trying it out");
    }

    #[test]
    fn an_https_server_without_a_proxy_list_is_refused_unless_it_says_it_runs_direct() {
        let dir = tempfile::tempdir().unwrap();
        let write = |extra: &str| std::fs::write(dir.path().join(FILE), format!(r#"{{"public_url": "https://cloud.example.com"{extra}}}"#)).unwrap();
        write("");
        let error = load(dir.path()).unwrap_err();
        assert!(error.contains("trusted_proxies") && error.contains("direct"), "{error}");
        write(r#", "direct": false"#);
        assert!(load(dir.path()).is_err());
        write(r#", "direct": true"#);
        assert!(load(dir.path()).unwrap().direct);
        write(r#", "trusted_proxies": ["10.0.0.0/8"]"#);
        assert!(load(dir.path()).is_ok());
        std::fs::write(dir.path().join(FILE), r#"{"public_url": "http://cloud.localhost:8088"}"#).unwrap();
        assert!(load(dir.path()).is_ok(), "plain http is for trying it out");
    }

    #[test]
    fn a_missing_file_is_the_defaults() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(load(dir.path()).unwrap(), Config::default());
    }

    #[test]
    fn unknown_keys_and_bad_values_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        for (text, says) in [
            (r#"{"listne": "127.0.0.1:1"}"#, "unknown field"),
            (r#"{"listen": "localhost"}"#, "not an address"),
            (r#"{"log": "info,=["}"#, "log"),
            (r#"{"public_url": "cloud.example.com"}"#, "public_url"),
            (r#"{"usercontent_url": "https://uc.example"}"#, "needs public_url"),
            (r#"{"public_url": "https://cloud.example", "direct": true, "usercontent_url": "uc.example"}"#, "usercontent_url"),
            (r#"{"public_url": "https://cloud.example", "direct": true, "usercontent_url": "https://uc.example/raw"}"#, "no path"),
            (r#"{"public_url": "https://cloud.example/app", "direct": true, "usercontent_url": "https://uc.example"}"#, "public_url"),
            (r#"{"public_url": "https://cloud.example", "direct": true, "usercontent_url": "https://CLOUD.example/"}"#, "another host"),
            ("{", "EOF"),
            (r#"{"trusted_proxies": ["10.0.0.0/33"]}"#, "trusted_proxies"),
            (r#"{"trusted_proxies": ["proxy.local"]}"#, "trusted_proxies"),
            (r#"{"timeouts": {"request": 0}}"#, "timeouts"),
            (r#"{"timeouts": {"body": 5}}"#, "unknown field"),
            (r#"{"smtp": {"url": "http://mail", "from": "a@b.c"}}"#, "smtp"),
            (r#"{"smtp": {"url": "smtps://u:secret@mail", "from": "a@b.c"}}"#, "password_file"),
            (r#"{"smtp": {"url": "smtps://mail", "from": "not an address"}}"#, "from"),
            (r#"{"smtp": {"url": "smtps://mail"}}"#, "from"),
            (r#"{"push": {"topic": "app.ktrlr.ios"}}"#, "team_id"),
            (r#"{"push": {"topic": "app ktrlr", "team_id": "T"}}"#, "push.topic"),
            (r#"{"push": {"topic": "a", "team_id": "T", "sandbox": {"key_id": "K", "key_file": ""}}}"#, "push.sandbox.key_file"),
            (r#"{"push": {"topic": "a", "team_id": "T", "url": "https://elsewhere.example"}}"#, "unknown field"),
            (r#"{"policies": [{"name": "", "matches": ["*@*"]}]}"#, "needs a name"),
            (r#"{"policies": [{"name": "team", "matches": ["*example.com"]}]}"#, "needs an @"),
            (r#"{"policies": [{"name": "team", "matches": []}]}"#, "needs at least one"),
        ] {
            std::fs::write(dir.path().join(FILE), text).unwrap();
            let error = load(dir.path()).unwrap_err();
            assert!(error.contains(says), "{text}: {error}");
        }
    }

    #[test]
    fn origins_name_a_host_and_nothing_more() {
        assert_eq!(origin_host("https://uc.example"), Some("uc.example"));
        assert_eq!(origin_host("http://localhost:8080/"), Some("localhost:8080"));
        assert_eq!(origin_host("http://[::1]:8080"), Some("[::1]:8080"));
        for bad in ["uc.example", "https://", "https://uc.example/x", "https://u@uc.example", "https://uc.example?x", "https://uc.example\"><script>", "ftp://uc.example"] {
            assert_eq!(origin_host(bad), None, "{bad}");
        }
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(FILE), r#"{"public_url": "http://127.0.0.1:8080", "usercontent_url": "http://localhost:8080"}"#).unwrap();
        assert_eq!(load(dir.path()).unwrap().usercontent_url.as_deref(), Some("http://localhost:8080"));
    }

    #[test]
    fn policies_match_email_globs_without_case_first_match_wins() {
        let policies: Vec<Policy> = serde_json::from_str(
            r#"[{"name": "team", "matches": ["*@Example.com", "guest-??@other.org"], "sign_up": false},
                {"name": "all", "matches": ["*@*"]}]"#,
        )
        .unwrap();
        assert_eq!(policy_for(&policies, " Ada@EXAMPLE.com ").unwrap().name, "team");
        assert!(!policies[0].sign_up && policies[1].sign_up, "sign_up defaults to true");
        assert!(policies[0].admits("guest-01@other.org"));
        assert!(!policies[0].admits("guest-001@other.org"));
        assert!(!policies[0].admits("ada@example.com.evil.org"));
        assert_eq!(policy_for(&policies, "x@y.z").unwrap().name, "all");
        assert!(policy_for(&[], "ada@example.com").is_none(), "no policies admits nobody");
    }

    #[test]
    fn globs_match_stars_and_marks_like_the_shell() {
        for (glob, text, matches) in [
            ("*", "", true),
            ("*@*", "a@b", true),
            ("a*b*c", "aXbYbZc", true),
            ("a*b*c", "aXbYbZ", false),
            ("*@*.example.com", "ada@team.example.com", true),
            ("*@*.example.com", "ada@example.com", false),
            ("??@x", "ab@x", true),
            ("??@x", "abc@x", false),
            ("a**", "abc", true),
            ("", "", true),
            ("", "a", false),
            ("ab", "a", false),
        ] {
            assert_eq!(glob_match(glob.as_bytes(), text.as_bytes()), matches, "{glob} {text}");
        }
    }

    // A recursive matcher overflowed the stack on a long address, and backtracked into minutes of work with two
    // stars (the cloud security audit, H2).
    #[test]
    fn a_long_text_matches_in_linear_time_without_recursion() {
        let long = "@".repeat(100_000);
        let started = std::time::Instant::now();
        assert!(!glob_match(b"*@*.example.com", long.as_bytes()));
        assert!(glob_match(b"*@*", long.as_bytes()));
        assert!(started.elapsed() < std::time::Duration::from_millis(10), "{:?}", started.elapsed());
    }

    #[test]
    fn an_email_is_one_address_of_at_most_254_bytes() {
        assert_eq!(checked_email(" Ada@Example.COM ").as_deref(), Some("ada@example.com"));
        let longest = format!("{}@x.io", "a".repeat(MAX_EMAIL_BYTES - 5));
        assert!(checked_email(&longest).is_some());
        for bad in [format!("{}@x.io", "a".repeat(MAX_EMAIL_BYTES - 4)), "a".repeat(20_000), "ada".into(), "@example.com".into(), "ada@".into(), "a@b@c".into(), "".into()] {
            assert_eq!(checked_email(&bad), None, "{}", &bad[..bad.len().min(40)]);
        }
    }
}
