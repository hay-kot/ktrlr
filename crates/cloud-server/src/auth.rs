//! Who is asking: emailed sign-in codes, browser sessions and API tokens, all checked against the live
//! `policies` in `cloud.json`. Emailed codes are the only way in (no OAuth, no passkeys: Hayden, approval #95).
//!
//! Every failure a caller can cause and probe for (a wrong code, an unknown email, a stale session, a token of a
//! locked account) answers with the same words, so a response never tells which emails or secrets exist.

use std::sync::Arc;

use base64::Engine;
use ktrlr_cloud_proto::{Account, ApiToken};
use rusqlite::{OptionalExtension, params};
use tokio::sync::{Notify, watch};

use crate::config::{Config, Policy, checked_email, normalize_email, policy_for};
use crate::documents::sha256_hex;
use crate::mailer::percent_encode;
use crate::store::{Store, new_id};
use crate::usercontent::{constant_time_eq, encode_hex};

pub const CODE_DIGITS: u32 = 8;
pub const CODE_TTL_MS: i64 = 10 * 60 * 1000;
/// Wrong tries one client gets at one code; past them that client cannot use the code, and others still can.
pub const CODE_MAX_ATTEMPTS: i64 = 5;
/// Wrong tries every client together gets at one code before it is closed to them. 25 guesses at 8 digits stay well under
/// a one in a million chance. A browser that signed in before has its own `CODE_MAX_ATTEMPTS` apart from these, so a few
/// addresses cannot take each new code away from the person it is for (audit M13). All such browsers together get this many
/// too: a session makes any number of marks, and nothing takes one back.
pub const CODE_MAX_TOTAL_ATTEMPTS: i64 = 25;
/// Starts the `client` of a known browser's tries. No address does.
const KNOWN_CLIENT: &str = "browser ";
/// The email and client of the placeholder row that a wrong code writes when it counts at no pending code. No address is empty.
const NO_EMAIL: &str = "";
/// The placeholder's hash: as long as a code's, and the hash of no code.
const NO_CODE: &str = "----------------------------------------------------------------";
/// How long a session lives past its last use.
pub const SESSION_TTL_MS: i64 = 30 * DAY_MS;
/// How long a session lives at most, used or not: a stolen cookie in daily use still ends (audit L5).
pub const SESSION_MAX_MS: i64 = 90 * DAY_MS;
/// How long a browser stays known to the account that signed in with it. Longer than a session, since it matters when the session is over.
pub const KNOWN_BROWSER_MS: i64 = 180 * DAY_MS;
/// Expiry and last-use writes happen at most this often, so a busy session or token is not a write per request.
const TOUCH_MS: i64 = 60 * 60 * 1000;
const DAY_MS: i64 = 24 * 60 * 60 * 1000;
pub const TOKEN_PREFIX: &str = "kc_";

/// Unix milliseconds. Tests move it by hand.
pub type Clock = Arc<dyn Fn() -> i64 + Send + Sync>;

/// The answer to an address that is not one: too long, or not one `@` with text on both sides.
pub fn not_an_email() -> AuthError {
    AuthError::Invalid("enter an email address".into())
}

/// The answer to every failed code check: a wrong, expired, used or never-sent code, or an email no policy admits.
/// It carries no tries-left count, so it never tells which emails have a code pending (audit M1).
pub const WRONG_CODE: &str = "that code is wrong or has expired: ask for a new one";

fn wrong_code() -> AuthError {
    AuthError::Unauthenticated(WRONG_CODE.into())
}

pub fn system_clock() -> Clock {
    Arc::new(|| jiff::Timestamp::now().as_millisecond())
}

#[derive(Debug)]
pub enum AuthError {
    /// Not signed in, or the proof is wrong, expired or no longer admitted. The message is safe to show.
    Unauthenticated(String),
    /// Signed in, but not allowed to do this.
    Forbidden(String),
    Invalid(String),
    NotFound(String),
    /// The thing changed under the request: read it again and retry.
    Conflict(String),
    /// The request would take the account past a quota.
    TooLarge(String),
    Internal(anyhow::Error),
}

impl std::fmt::Display for AuthError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AuthError::Unauthenticated(m) | AuthError::Forbidden(m) | AuthError::Invalid(m) | AuthError::NotFound(m) | AuthError::Conflict(m) | AuthError::TooLarge(m) => f.write_str(m),
            AuthError::Internal(e) => write!(f, "{e:#}"),
        }
    }
}

impl From<anyhow::Error> for AuthError {
    fn from(e: anyhow::Error) -> Self {
        AuthError::Internal(e)
    }
}

impl From<rusqlite::Error> for AuthError {
    fn from(e: rusqlite::Error) -> Self {
        AuthError::Internal(e.into())
    }
}

type Result<T> = std::result::Result<T, AuthError>;

/// What a token may do. A session may do everything its account may.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    /// List and read the account's documents and threads.
    Read,
    /// Read, and push documents and comments.
    Push,
}

impl Scope {
    pub fn as_str(self) -> &'static str {
        match self {
            Scope::Read => "read",
            Scope::Push => "push",
        }
    }

    pub fn parse(text: &str) -> Option<Scope> {
        match text {
            "read" => Some(Scope::Read),
            "push" => Some(Scope::Push),
            _ => None,
        }
    }

    pub fn allows(self, needed: Scope) -> bool {
        self == Scope::Push || needed == Scope::Read
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Via {
    Session,
    /// The token's name: the badge an agent's comment carries.
    Token(String),
}

/// A token's name is the badge its agent's comments carry, so it is held to a badge's length.
pub const MAX_TOKEN_NAME: usize = 64;

/// The session or API token a caller signed in with, by its row id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Credential {
    Session(String),
    Token(String),
}

/// A signed-in caller, resolved per request.
#[derive(Debug, Clone)]
pub struct Principal {
    pub account: Account,
    pub scope: Scope,
    pub via: Via,
    pub policy: String,
    pub credential: Credential,
}

impl Principal {
    pub fn require(&self, needed: Scope) -> Result<()> {
        if self.scope.allows(needed) { Ok(()) } else { Err(AuthError::Forbidden(format!("this token's scope is {}; this needs {}", self.scope.as_str(), needed.as_str()))) }
    }
}

/// A sign-in mail waiting in the outbox.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mail {
    pub id: String,
    pub to: String,
    pub subject: String,
    pub body: String,
}

#[derive(Clone)]
pub struct Auth {
    store: Store,
    config: watch::Receiver<Arc<Config>>,
    clock: Clock,
    mail_queued: Arc<Notify>,
    code_key: Arc<[u8; 32]>,
}

/// The key sign-in codes are hashed with, in the data folder beside `cloud.db`.
pub const CODE_KEY_FILE: &str = "signin.key";

/// Reads `<data>/signin.key`, or makes it (mode 0600) on the first start.
pub fn load_code_key(data: &std::path::Path) -> anyhow::Result<[u8; 32]> {
    crate::usercontent::load_or_create_key(data, CODE_KEY_FILE)
}

impl Auth {
    /// `code_key` keys the sign-in code hashes: see [`load_code_key`].
    pub fn new(store: Store, config: watch::Receiver<Arc<Config>>, clock: Clock, code_key: [u8; 32]) -> Self {
        Auth { store, config, clock, mail_queued: Arc::new(Notify::new()), code_key: Arc::new(code_key) }
    }

    /// Wakes when a sign-in mail joins the outbox.
    pub fn mail_queued(&self) -> Arc<Notify> {
        self.mail_queued.clone()
    }

    fn now(&self) -> i64 {
        (self.clock)()
    }

    fn policy(&self, email: &str) -> Option<Policy> {
        policy_for(&self.config.borrow().policies, email).cloned()
    }

    /// Queues a sign-in code for `email` when a policy admits it. Returns Ok either way, so the answer never says
    /// which addresses can sign in. A new code replaces the last one.
    pub fn start_sign_in(&self, email: &str) -> Result<()> {
        let Some(email) = checked_email(email) else {
            return Err(not_an_email());
        };
        let Some(policy) = self.policy(&email) else {
            tracing::info!("sign-in code not sent: the email matches no policy");
            return Ok(());
        };
        if !policy.sign_up && self.store.account_by_email(&email)?.is_none() {
            tracing::info!(policy = %policy.name, "sign-in code not sent: the policy has sign-up off and there is no account");
            return Ok(());
        }
        let code = new_code()?;
        let now = self.now();
        let link = match &self.config.borrow().public_url {
            Some(url) => format!(" at {}/sign-in/code?email={}", url.trim_end_matches('/'), percent_encode(&email)),
            None => String::new(),
        };
        let body = format!("Your ktrlr cloud sign-in code is:\n\n    {code}\n\nIt expires in {} minutes. Enter it{link}.\n\nIf you did not ask for it, ignore this mail.\n", CODE_TTL_MS / 60_000);
        let mail_id = new_id("m")?;
        self.store.with(|c| {
            let tx = c.unchecked_transaction()?;
            tx.execute(
                "INSERT INTO sign_in_codes (email, code_hash, attempts, expires_at) VALUES (?1, ?2, 0, ?3)
                 ON CONFLICT(email) DO UPDATE SET code_hash = excluded.code_hash, attempts = 0, expires_at = excluded.expires_at",
                params![email, self.code_hash(&email, &code), now + CODE_TTL_MS],
            )?;
            tx.execute("DELETE FROM sign_in_attempts WHERE email = ?1", [&email])?;
            tx.execute(
                "INSERT INTO mail_outbox (id, recipient, subject, body, next_at, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?5)",
                params![mail_id, email, "Your ktrlr cloud sign-in code", body, now],
            )?;
            tx.commit()
        })?;
        self.mail_queued.notify_one();
        Ok(())
    }

    /// Trades `email`'s pending code for a session and returns the cookie value. A code works once, for
    /// `CODE_TTL_MS`. `client` (the caller's address, as the rate limits key it) loses the code after
    /// `CODE_MAX_ATTEMPTS` wrong tries, and every client together after `CODE_MAX_TOTAL_ATTEMPTS`, so a guesser
    /// cannot burn a code someone else is about to enter (audit M2).
    pub fn verify(&self, email: &str, code: &str, client: &str) -> Result<String> {
        self.trade_code(email, code, client, None)
    }

    /// `verify` for a browser that [`Auth::known_browser`] named. Its wrong tries count on their own. When the ones it may
    /// use are spent it gets those of `client`, as it would without its mark: other marks must not shut a person out.
    pub fn verify_known(&self, email: &str, code: &str, browser: &str, client: &str) -> Result<String> {
        self.trade_code(email, code, client, Some(&format!("{KNOWN_CLIENT}{browser}")))
    }

    /// Only an email that may sign in has a code pending, so a wrong code must take the same time without one, and once its tries are spent.
    /// Each writes the same rows: a try that counts writes its own, and any other writes the one placeholder that every email shares.
    fn trade_code(&self, email: &str, code: &str, client: &str, known: Option<&str>) -> Result<String> {
        let email = normalize_email(email);
        let code: String = code.chars().filter(|c| !c.is_whitespace() && *c != '-').collect();
        let now = self.now();
        // A wrong code is the one write anyone can make without an account, so it must not hold the store while the disk
        // syncs: at about 3.5 ms a sync, the tries the limits admit would fill the store lock and every request would wait.
        // A right code goes the same way, so that its answer takes the same time. Its delete is durable before a session
        // is handed out: the session's own commit below is synced, and a synced WAL commit takes every earlier one with
        // it. A power cut can bring a code back only for a sign-in that never answered.
        let matched = self.store.with_unsynced(|c| {
            let tx = c.unchecked_transaction()?;
            let row: Option<(String, i64, i64)> =
                tx.query_row("SELECT code_hash, attempts, expires_at FROM sign_in_codes WHERE email = ?1", [&email], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).optional()?;
            let pending = row.filter(|(hash, _, expires_at)| hash != NO_CODE && now < *expires_at);
            let is_pending = pending.is_some();
            let (hash, attempts, _) = pending.unwrap_or_else(|| (NO_CODE.to_owned(), 0, 0));
            let tries_of = |client: &str| -> rusqlite::Result<i64> {
                Ok(tx.query_row("SELECT attempts FROM sign_in_attempts WHERE email = ?1 AND client = ?2", params![email, client], |r| r.get(0)).optional()?.unwrap_or(0))
            };
            let by_known: i64 =
                tx.query_row("SELECT COALESCE(SUM(attempts), 0) FROM sign_in_attempts WHERE email = ?1 AND client GLOB ?2", params![email, format!("{KNOWN_CLIENT}*")], |r| r.get(0))?;
            let known = match known {
                Some(browser) if by_known < CODE_MAX_TOTAL_ATTEMPTS && tries_of(browser)? < CODE_MAX_ATTEMPTS => Some(browser),
                _ => None,
            };
            let client = known.unwrap_or(client);
            let mine = tries_of(client)?;
            let spent = mine >= CODE_MAX_ATTEMPTS || (known.is_none() && attempts >= CODE_MAX_TOTAL_ATTEMPTS);
            let same = constant_time_eq(hash.as_bytes(), self.code_hash(&email, &code).as_bytes());
            let matched = is_pending && !spent && same;
            if matched {
                tx.execute("DELETE FROM sign_in_codes WHERE email = ?1", [&email])?;
                tx.execute("DELETE FROM sign_in_attempts WHERE email = ?1", [&email])?;
            } else {
                let (email, client) = if is_pending && !spent { (email.as_str(), client) } else { (NO_EMAIL, NO_EMAIL) };
                tx.execute(
                    "INSERT INTO sign_in_codes (email, code_hash, attempts, expires_at) VALUES (?1, ?2, ?3, ?4)
                     ON CONFLICT(email) DO UPDATE SET attempts = attempts + excluded.attempts",
                    params![email, NO_CODE, i64::from(known.is_none()), i64::MAX],
                )?;
                // Writes the same pages for a client's first try and its later ones: an upsert leaves the index alone on the later ones, and a
                // plain replace moves the row to another page. The placeholder is written for both kinds of try, so they must not differ.
                tx.execute(
                    "INSERT OR REPLACE INTO sign_in_attempts (rowid, email, client, attempts)
                     SELECT MAX(rowid), ?1, ?2, COALESCE(MAX(attempts), 0) + 1 FROM sign_in_attempts WHERE email = ?1 AND client = ?2",
                    params![email, client],
                )?;
            }
            tx.commit()?;
            Ok(matched)
        })?;
        if !matched {
            return Err(wrong_code());
        }

        // The policy is checked again: it may have changed while the mail was on its way.
        let Some(policy) = self.policy(&email) else {
            return Err(wrong_code());
        };
        let account = match self.store.account_by_email(&email)? {
            Some(account) => account,
            None if policy.sign_up => self.store.create_account(&email)?,
            None => return Err(wrong_code()),
        };
        if account.disabled_at.is_some() {
            return Err(wrong_code());
        }
        let at = jiff::Timestamp::from_millisecond(now).map(|t| t.to_string()).unwrap_or_default();
        self.store.with(|c| c.execute("UPDATE accounts SET last_sign_in_at = ?2 WHERE id = ?1", params![account.id, at]))?;
        self.mint_session(&account.id)
    }

    fn mint_session(&self, account_id: &str) -> Result<String> {
        let value = random_secret()?;
        let now = self.now();
        let id = new_id("ws")?;
        self.store.with(|c| {
            c.execute(
                "INSERT INTO web_sessions (id, account_id, value_hash, expires_at, created_at) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![id, account_id, sha256_hex(value.as_bytes()), now + SESSION_TTL_MS, now],
            )
        })?;
        Ok(value)
    }

    /// The caller behind a session cookie. Slides the expiry at most hourly, never past [`SESSION_MAX_MS`] from
    /// the sign-in.
    pub fn resolve_session(&self, value: &str) -> Result<Principal> {
        let invalid = || AuthError::Unauthenticated("not signed in".into());
        let now = self.now();
        let row: Option<(String, String, i64, i64)> = self.store.with(|c| {
            c.query_row("SELECT id, account_id, expires_at, created_at FROM web_sessions WHERE value_hash = ?1", [sha256_hex(value.as_bytes())], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
                .optional()
        })?;
        let Some((id, account_id, expires_at, created_at)) = row else {
            return Err(invalid());
        };
        let cap = created_at + SESSION_MAX_MS;
        if now >= expires_at || now >= cap {
            return Err(invalid());
        }
        let (account, policy) = self.admitted(&account_id)?.ok_or_else(invalid)?;
        let slid = (now + SESSION_TTL_MS).min(cap);
        if slid - expires_at >= TOUCH_MS {
            self.store.with(|c| c.execute("UPDATE web_sessions SET expires_at = ?2 WHERE id = ?1", params![id, slid]))?;
        }
        Ok(Principal { account, scope: Scope::Push, via: Via::Session, policy: policy.name, credential: Credential::Session(id) })
    }

    /// Ends every session of the account but `keep`, and answers how many ended: for a person who signed in
    /// somewhere they no longer trust (audit L5).
    pub fn sign_out_others(&self, account_id: &str, keep: &str) -> Result<usize> {
        Ok(self.store.with(|c| c.execute("DELETE FROM web_sessions WHERE account_id = ?1 AND id != ?2", params![account_id, keep]))?)
    }

    /// Ends a session. An unknown value is not an error.
    pub fn sign_out(&self, value: &str) -> Result<()> {
        self.store.with(|c| c.execute("DELETE FROM web_sessions WHERE value_hash = ?1", [sha256_hex(value.as_bytes())]))?;
        Ok(())
    }

    /// The account, when it exists, is not disabled and a policy still admits it. Checked on every request.
    fn admitted(&self, account_id: &str) -> Result<Option<(Account, Policy)>> {
        let Some(account) = self.store.account_by_id(account_id)? else {
            return Ok(None);
        };
        if account.disabled_at.is_some() {
            return Ok(None);
        }
        Ok(self.policy(&account.email).map(|p| (account, p)))
    }

    /// The account behind a shared link, when it still exists, is not disabled and a policy admits it: a link
    /// lives no longer than its owner's access.
    pub fn admits_owner(&self, account_id: &str) -> Result<Option<Account>> {
        Ok(self.admitted(account_id)?.map(|(account, _)| account))
    }

    /// Whether `credential` is still the account's and still signed in: not signed out, revoked or expired.
    pub fn credential_live(&self, account_id: &str, credential: &Credential) -> Result<bool> {
        let now = self.now();
        let live = self.store.with(|c| match credential {
            Credential::Session(id) => c.query_row("SELECT EXISTS (SELECT 1 FROM web_sessions WHERE id = ?1 AND account_id = ?2 AND expires_at > ?3)", params![id, account_id, now], |r| r.get(0)),
            Credential::Token(id) => c.query_row(
                "SELECT EXISTS (SELECT 1 FROM api_tokens WHERE id = ?1 AND account_id = ?2
                                AND (expires_at IS NULL OR expires_at > ?3))",
                params![id, account_id, now],
                |r| r.get(0),
            ),
        })?;
        Ok(live)
    }

    /// Makes a token for the account and returns its secret, shown once: only its SHA-256 is kept.
    /// `expires_in` is "", "1d", "7d", "30d", "90d" or "365d"; "" never expires.
    pub fn mint_token(&self, account_id: &str, name: &str, scope: Scope, expires_in: &str) -> Result<(String, ApiToken)> {
        let name = name.trim();
        if name.is_empty() {
            return Err(AuthError::Invalid("a token needs a name".into()));
        }
        if name.chars().count() > MAX_TOKEN_NAME || name.chars().any(char::is_control) || crate::documents::has_bidi_control(name) {
            return Err(AuthError::Invalid(format!("a token's name is one line of at most {MAX_TOKEN_NAME} characters, with no bidi control characters")));
        }
        let days = match expires_in {
            "" => None,
            "1d" => Some(1),
            "7d" => Some(7),
            "30d" => Some(30),
            "90d" => Some(90),
            "365d" => Some(365),
            _ => {
                return Err(AuthError::Invalid(r#"expires_in is "", "1d", "7d", "30d", "90d" or "365d""#.into()));
            }
        };
        let now = self.now();
        let expires_at = days.map(|d| now + d * DAY_MS);
        let secret = format!("{TOKEN_PREFIX}{}", random_secret()?);
        let id = new_id("tk")?;
        self.store.with(|c| {
            c.execute(
                "INSERT INTO api_tokens (id, account_id, name, secret_hash, scope, expires_at, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![id, account_id, name, sha256_hex(secret.as_bytes()), scope.as_str(), expires_at, now],
            )
        })?;
        let token = ApiToken { id, name: name.into(), scope: scope.as_str().into(), expires_at: expires_at.map(rfc3339), last_used_at: None, created_at: rfc3339(now) };
        Ok((secret, token))
    }

    /// The caller behind a bearer token. Records its last use at most hourly.
    pub fn resolve_token(&self, secret: &str) -> Result<Principal> {
        let invalid = || AuthError::Unauthenticated("invalid token".into());
        if !secret.starts_with(TOKEN_PREFIX) {
            return Err(invalid());
        }
        let now = self.now();
        type Row = (String, String, String, String, Option<i64>, Option<i64>);
        let row: Option<Row> = self.store.with(|c| {
            c.query_row("SELECT id, account_id, name, scope, expires_at, last_used_at FROM api_tokens WHERE secret_hash = ?1", [sha256_hex(secret.as_bytes())], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?))
            })
            .optional()
        })?;
        let Some((id, account_id, name, scope, expires_at, last_used_at)) = row else {
            return Err(invalid());
        };
        if expires_at.is_some_and(|at| now >= at) {
            return Err(invalid());
        }
        let scope = Scope::parse(&scope).ok_or_else(invalid)?;
        let (account, policy) = self.admitted(&account_id)?.ok_or_else(invalid)?;
        if last_used_at.is_none_or(|at| now - at >= TOUCH_MS) {
            self.store.with(|c| c.execute("UPDATE api_tokens SET last_used_at = ?2 WHERE id = ?1", params![id, now]))?;
        }
        Ok(Principal { account, scope, via: Via::Token(name), policy: policy.name, credential: Credential::Token(id) })
    }

    /// The account's own tokens, newest first.
    pub fn tokens(&self, account_id: &str) -> Result<Vec<ApiToken>> {
        let tokens = self.store.with(|c| {
            let mut stmt = c.prepare("SELECT id, name, scope, expires_at, last_used_at, created_at FROM api_tokens WHERE account_id = ?1 ORDER BY created_at DESC, id")?;
            let rows = stmt.query_map([account_id], |r| {
                Ok(ApiToken {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    scope: r.get(2)?,
                    expires_at: r.get::<_, Option<i64>>(3)?.map(rfc3339),
                    last_used_at: r.get::<_, Option<i64>>(4)?.map(rfc3339),
                    created_at: rfc3339(r.get(5)?),
                })
            })?;
            rows.collect::<rusqlite::Result<Vec<_>>>()
        })?;
        Ok(tokens)
    }

    /// Deletes one of the account's tokens. Another account's token id is "not found", like an unknown one.
    pub fn revoke_token(&self, account_id: &str, token_id: &str) -> Result<()> {
        let gone = self.store.with(|c| c.execute("DELETE FROM api_tokens WHERE id = ?1 AND account_id = ?2", params![token_id, account_id]))?;
        if gone == 0 {
            return Err(AuthError::NotFound("no such token".into()));
        }
        Ok(())
    }

    /// Mail waiting to go out, oldest first.
    pub fn pending_mail(&self) -> Result<Vec<Mail>> {
        let now = self.now();
        Ok(self.store.with(|c| {
            let mut stmt = c.prepare("SELECT id, recipient, subject, body FROM mail_outbox WHERE sent_at IS NULL AND next_at <= ?1 ORDER BY created_at, id")?;
            let rows = stmt.query_map([now], |r| Ok(Mail { id: r.get(0)?, to: r.get(1)?, subject: r.get(2)?, body: r.get(3)? }))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()
        })?)
    }

    /// Deletes expired codes and sessions, and unsent mail whose code has expired: a mail holds a live code, so it
    /// is kept no longer than it is useful. Sent mail is gone already: the outbox deletes it on sending.
    pub fn sweep(&self) -> Result<()> {
        let now = self.now();
        self.store.with(|c| {
            c.execute("DELETE FROM sign_in_codes WHERE expires_at <= ?1", [now])?;
            c.execute("DELETE FROM sign_in_attempts WHERE email NOT IN (SELECT email FROM sign_in_codes)", [])?;
            c.execute("DELETE FROM web_sessions WHERE expires_at <= ?1", [now])?;
            c.execute("DELETE FROM mail_outbox WHERE created_at <= ?1", [now - CODE_TTL_MS])
        })?;
        Ok(())
    }

    /// A mark for the browser that just proved it can read `email`'s mail. It signs nobody in: it only gives that browser a sign-in
    /// budget strangers cannot spend. It names the email only through the hash, so the browser's disk does not hold the address.
    pub fn mark_browser(&self, email: &str) -> Result<String> {
        let (browser, now) = (random_secret()?, self.now());
        let mac = self.browser_mac(&normalize_email(email), &browser, now);
        Ok(format!("{browser}.{now}.{mac}"))
    }

    /// The browser a mark names, when this server made it for `email` less than [`KNOWN_BROWSER_MS`] ago.
    pub fn known_browser(&self, email: &str, mark: &str) -> Option<String> {
        let mut parts = mark.split('.');
        let (Some(browser), Some(marked_at), Some(mac), None) = (parts.next(), parts.next(), parts.next(), parts.next()) else {
            return None;
        };
        let marked_at = marked_at.parse::<i64>().ok()?;
        if !constant_time_eq(mac.as_bytes(), self.browser_mac(&normalize_email(email), browser, marked_at).as_bytes()) {
            return None;
        }
        (self.now() - marked_at < KNOWN_BROWSER_MS).then(|| browser.to_owned())
    }

    /// The first field has no `@`, so no email's code hash (`code_hash`) can be a browser's mark.
    fn browser_mac(&self, email: &str, browser: &str, marked_at: i64) -> String {
        encode_hex(&crate::usercontent::hmac_sha256(&*self.code_key, format!("known browser\0{email}\0{browser}\0{marked_at}").as_bytes()))
    }

    /// Bound to the email, since two people can be sent the same eight digits, and keyed, since eight digits are
    /// a moment's offline search for whoever reads an unkeyed hash out of the database (audit L11).
    fn code_hash(&self, email: &str, code: &str) -> String {
        encode_hex(&crate::usercontent::hmac_sha256(&*self.code_key, format!("{email}\0{code}").as_bytes()))
    }
}

pub(crate) fn rfc3339(ms: i64) -> String {
    jiff::Timestamp::from_millisecond(ms).map(|t| t.to_string()).unwrap_or_default()
}

/// Eight uniform digits: rejection sampling keeps every code equally likely.
fn new_code() -> anyhow::Result<String> {
    let limit = 10u64.pow(CODE_DIGITS);
    let zone = u64::MAX - u64::MAX % limit;
    loop {
        let mut bytes = [0u8; 8];
        getrandom::fill(&mut bytes).map_err(|e| anyhow::anyhow!("no randomness: {e}"))?;
        let n = u64::from_le_bytes(bytes);
        if n < zone {
            return Ok(format!("{:0width$}", n % limit, width = CODE_DIGITS as usize));
        }
    }
}

fn random_secret() -> anyhow::Result<String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|e| anyhow::anyhow!("no randomness: {e}"))?;
    Ok(base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes))
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use rusqlite::trace::{TraceEvent, TraceEventCodes};

    use super::*;
    use crate::config::Policy;

    /// Each statement the store's connection runs from now on, with the `synchronous` it last set (`opened` before any).
    fn record_statements(store: &Store) -> Arc<Mutex<Vec<(String, String)>>> {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&seen);
        let mut synchronous = String::from("opened");
        let record = move |event: TraceEvent<'_>| {
            let TraceEvent::Stmt(_, sql) = event else { return };
            if let Some((_, setting)) = sql.split_once("synchronous") {
                if let Some(setting) = setting.trim_start().strip_prefix('=') {
                    synchronous = setting.trim().trim_matches(|c| c == '\'' || c == '"').to_uppercase();
                }
            }
            sink.lock().unwrap().push((sql.to_owned(), synchronous.clone()));
        };
        store.lock().trace_v2(TraceEventCodes::SQLITE_TRACE_STMT, Some(record)).unwrap();
        seen
    }

    fn settings_of(statements: &[(String, String)], start: &str) -> Vec<String> {
        statements.iter().filter(|(sql, _)| sql.trim_start().starts_with(start)).map(|(_, setting)| setting.clone()).collect()
    }

    #[test]
    fn code_checks_commit_unsynced_and_the_session_of_a_sign_in_synced() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let team = Policy { name: "team".into(), matches: vec!["*@example.com".into()], sign_up: true };
        let (_config, config) = watch::channel(Arc::new(Config { policies: vec![team], ..Config::default() }));
        let auth = Auth::new(store.clone(), config, Arc::new(|| 1_800_000_000_000), [7; 32]);
        auth.start_sign_in("ada@example.com").unwrap();
        let mail = auth.pending_mail().unwrap().pop().expect("a sign-in mail");
        let code = mail.body.split_whitespace().find(|w| w.len() == 8 && w.chars().all(|c| c.is_ascii_digit())).expect("a code").to_owned();
        let opened: i64 = store.with(|c| c.query_row("PRAGMA synchronous", [], |r| r.get(0))).unwrap();

        let statements = record_statements(&store);
        assert!(auth.verify("ada@example.com", "00000000", "6.6.6.6").is_err());
        assert!(auth.verify("made-up@elsewhere.org", "00000000", "6.6.6.6").is_err());
        auth.verify("ada@example.com", &code, "6.6.6.6").unwrap();
        let statements = statements.lock().unwrap();

        assert_eq!(settings_of(&statements, "INSERT OR REPLACE INTO sign_in_attempts"), ["NORMAL", "NORMAL"], "{statements:#?}");
        assert_eq!(settings_of(&statements, "DELETE FROM sign_in_codes"), ["NORMAL"], "{statements:#?}");
        assert_eq!(settings_of(&statements, "INSERT INTO web_sessions"), [opened.to_string()], "{statements:#?}");
        assert_eq!(opened, 2, "FULL: the session's commit waits for the disk");
    }
}
