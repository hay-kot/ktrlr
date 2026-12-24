//! Sign-in codes, sessions, tokens and policies, on a real database with a clock the tests move.

use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};

use ktrlr_cloud_server::auth::Auth;
use ktrlr_cloud_server::auth::{AuthError, CODE_MAX_ATTEMPTS, CODE_MAX_TOTAL_ATTEMPTS, CODE_TTL_MS, Credential, KNOWN_BROWSER_MS, SESSION_TTL_MS, Scope, Via, WRONG_CODE};
use ktrlr_cloud_server::config::{Config, Policy};
use ktrlr_cloud_server::store::Store;
use tokio::sync::watch;

const T0: i64 = 1_800_000_000_000;

struct Env {
    auth: Auth,
    store: Store,
    clock: Arc<AtomicI64>,
    config: watch::Sender<Arc<Config>>,
    _dir: tempfile::TempDir,
}

fn policy(name: &str, matches: &[&str], sign_up: bool) -> Policy {
    Policy { name: name.into(), matches: matches.iter().map(|m| m.to_string()).collect(), sign_up }
}

fn env(policies: Vec<Policy>) -> Env {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let clock = Arc::new(AtomicI64::new(T0));
    let config = Config { policies, public_url: Some("https://cloud.example.com".into()), ..Config::default() };
    let (tx, rx) = watch::channel(Arc::new(config));
    let now = clock.clone();
    let auth = Auth::new(store.clone(), rx, Arc::new(move || now.load(Ordering::SeqCst)), [7; 32]);
    Env { auth, store, clock, config: tx, _dir: dir }
}

impl Env {
    fn advance(&self, ms: i64) {
        self.clock.fetch_add(ms, Ordering::SeqCst);
    }

    fn set_policies(&self, policies: Vec<Policy>) {
        self.config.send_modify(|c| Arc::make_mut(c).policies = policies);
    }

    /// Asks for a code and reads it from the newest mail to `email`.
    fn code(&self, email: &str) -> String {
        // Mail sorts by when it was queued: a tick apart keeps "the newest" well defined.
        self.advance(1);
        self.auth.start_sign_in(email).unwrap();
        let to = email.trim().to_lowercase();
        let mail = self.auth.pending_mail().unwrap().into_iter().rev().find(|m| m.to == to).expect("a sign-in mail");
        assert!(mail.body.contains("https://cloud.example.com/sign-in/code?email="), "{}", mail.body);
        mail.body.split_whitespace().find(|w| w.len() == 8 && w.chars().all(|c| c.is_ascii_digit())).expect("an 8-digit code").to_owned()
    }

    fn count(&self, table: &str) -> i64 {
        self.store.with(|c| c.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))).unwrap()
    }

    fn sign_in(&self, email: &str) -> String {
        let code = self.code(email);
        self.auth.verify(email, &code, "1.1.1.1").unwrap()
    }
}

fn unauthenticated<T: std::fmt::Debug>(result: Result<T, AuthError>) -> String {
    match result {
        Err(AuthError::Unauthenticated(m)) => m,
        other => panic!("expected unauthenticated, got {other:?}"),
    }
}

#[test]
fn a_code_signs_in_once_and_makes_the_account() {
    let env = env(vec![policy("team", &["*@example.com"], true)]);
    let code = env.code("Ada@Example.com");
    assert!(env.store.account_by_email("ada@example.com").unwrap().is_none(), "no account before the code is used");

    let session = env.auth.verify(" ADA@example.com ", &format!("{}-{}", &code[..4], &code[4..]), "1.1.1.1").unwrap();
    let who = env.auth.resolve_session(&session).unwrap();
    assert_eq!((who.account.email.as_str(), who.scope, who.via.clone(), who.policy.as_str()), ("ada@example.com", Scope::Push, Via::Session, "team"));
    assert!(who.account.last_sign_in_at.is_some());

    unauthenticated(env.auth.verify("ada@example.com", &code, "1.1.1.1"));
}

#[test]
fn every_failed_code_check_answers_the_same() {
    let env = env(vec![policy("team", &["*@example.com"], true)]);
    env.code("ada@example.com");
    let pending = unauthenticated(env.auth.verify("ada@example.com", "00000000", "1.1.1.1"));
    let unknown = unauthenticated(env.auth.verify("eve@elsewhere.org", "00000000", "1.1.1.1"));
    let code = env.code("bob@example.com");
    env.advance(CODE_TTL_MS);
    let expired = unauthenticated(env.auth.verify("bob@example.com", &code, "1.1.1.1"));
    for answer in [&pending, &unknown, &expired] {
        assert_eq!(answer, WRONG_CODE);
    }
}

/// The time of an answer follows its writes, and a code is pending only for an email that may sign in.
#[test]
fn a_wrong_code_costs_the_same_writes_whether_a_code_is_pending_spent_or_absent() {
    let env = env(vec![policy("team", &["*@example.com"], true)]);
    env.code("expired@example.com");
    env.advance(CODE_TTL_MS);
    env.code("pending@example.com");
    env.auth.start_sign_in("refused@elsewhere.org").unwrap();
    let writes = |email: &str| -> Vec<u64> {
        let done = || env.store.with(|c| Ok(c.total_changes())).unwrap();
        let strangers = (0..CODE_MAX_TOTAL_ATTEMPTS + 2 * CODE_MAX_ATTEMPTS).map(|n| (format!("6.6.6.{}", n / (CODE_MAX_ATTEMPTS + 1)), false));
        let known = (0..CODE_MAX_ATTEMPTS + 2).map(|_| ("7.7.7.7".to_owned(), true));
        strangers
            .chain(known)
            .map(|(client, known)| {
                let before = done();
                let answer = if known { env.auth.verify_known(email, "00000000", "laptop", &client) } else { env.auth.verify(email, "00000000", &client) };
                assert_eq!(unauthenticated(answer), WRONG_CODE);
                done() - before
            })
            .collect()
    };
    for email in ["pending@example.com", "refused@elsewhere.org", "never-asked@example.com", "expired@example.com"] {
        let writes = writes(email);
        assert_eq!(writes, vec![2; writes.len()], "{email}");
    }
}

#[test]
fn a_wrong_code_writes_the_same_pages_at_a_first_try_a_later_one_and_with_no_code() {
    let env = env(vec![policy("team", &["*@example.com"], true)]);
    env.code("pending@example.com");
    unauthenticated(env.auth.verify("never@example.com", "00000000", "1.1.1.1"));
    let wal = format!("{}-wal", env.store.path().display());
    let written = |email: &str| {
        env.store.with(|c| c.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))).unwrap();
        unauthenticated(env.auth.verify(email, "00000000", "6.6.6.6"));
        std::fs::metadata(&wal).unwrap().len()
    };
    let absent = written("never@example.com");
    assert!(absent > 0, "a wrong code is written");
    assert_eq!(written("pending@example.com"), absent, "a client's first try");
    assert_eq!(written("pending@example.com"), absent, "a later try");
}

#[test]
fn wrong_codes_for_made_up_emails_do_not_grow_the_database() {
    let env = env(vec![policy("team", &["*@example.com"], true)]);
    for n in 0..200 {
        unauthenticated(env.auth.verify(&format!("made-up{n}@elsewhere.org"), "00000000", &format!("6.6.6.{n}")));
    }
    assert!(env.count("sign_in_codes") <= 1 && env.count("sign_in_attempts") <= 1);
    env.advance(CODE_TTL_MS);
    env.auth.sweep().unwrap();
    unauthenticated(env.auth.verify("", "00000000", "1.1.1.1"));
    assert!(env.count("sign_in_codes") <= 1 && env.count("sign_in_attempts") <= 1);
}

#[test]
fn a_try_before_a_code_was_asked_for_takes_nothing_from_the_code() {
    let env = env(vec![policy("team", &["*@example.com"], true)]);
    for _ in 0..CODE_MAX_ATTEMPTS + 1 {
        unauthenticated(env.auth.verify("ada@example.com", "00000000", "1.1.1.1"));
    }
    env.sign_in("ada@example.com");
}

#[test]
fn a_code_expires() {
    let env = env(vec![policy("team", &["*@example.com"], true)]);
    let code = env.code("ada@example.com");
    env.advance(CODE_TTL_MS);
    assert_eq!(unauthenticated(env.auth.verify("ada@example.com", &code, "1.1.1.1")), WRONG_CODE);
}

#[test]
fn wrong_tries_from_one_client_do_not_burn_the_code_for_another() {
    let env = env(vec![policy("team", &["*@example.com"], true)]);
    let code = env.code("ada@example.com");
    for _ in 0..CODE_MAX_ATTEMPTS + 3 {
        unauthenticated(env.auth.verify("ada@example.com", "00000000", "6.6.6.6"));
    }
    // The guesser is out, even with the right code; the owner's address still gets in.
    unauthenticated(env.auth.verify("ada@example.com", &code, "6.6.6.6"));
    env.auth.verify("ada@example.com", &code, "1.1.1.1").unwrap();
}

#[test]
fn a_code_closes_after_the_total_attempt_limit_and_a_new_code_replaces_it() {
    let env = env(vec![policy("team", &["*@example.com"], true)]);
    let code = env.code("ada@example.com");
    for n in 0..CODE_MAX_TOTAL_ATTEMPTS {
        let client = format!("6.6.6.{}", n / CODE_MAX_ATTEMPTS);
        assert_eq!(unauthenticated(env.auth.verify("ada@example.com", "00000000", &client)), WRONG_CODE);
    }
    unauthenticated(env.auth.verify("ada@example.com", &code, "1.1.1.1"));

    // A new code starts every client's count again.
    let first = env.code("ada@example.com");
    for _ in 0..CODE_MAX_ATTEMPTS {
        unauthenticated(env.auth.verify("ada@example.com", "00000000", "1.1.1.1"));
    }
    let second = env.code("ada@example.com");
    if first != second {
        unauthenticated(env.auth.verify("ada@example.com", &first, "1.1.1.1"));
    }
    env.auth.verify("ada@example.com", &second, "1.1.1.1").unwrap();
}

#[test]
fn strangers_who_spend_the_tries_at_a_code_leave_it_to_a_known_browser_with_tries_of_its_own() {
    let env = env(vec![policy("team", &["*@example.com"], true)]);
    let spend = || {
        for n in 0..CODE_MAX_TOTAL_ATTEMPTS + 5 {
            unauthenticated(env.auth.verify("ada@example.com", "00000000", &format!("6.6.6.{}", n / CODE_MAX_ATTEMPTS)));
        }
    };
    let code = env.code("ada@example.com");
    spend();
    unauthenticated(env.auth.verify("ada@example.com", &code, "1.1.1.1"));
    for _ in 1..CODE_MAX_ATTEMPTS {
        unauthenticated(env.auth.verify_known("ada@example.com", "00000000", "laptop", "2.2.2.2"));
    }
    env.auth.verify_known("ada@example.com", &code, "laptop", "2.2.2.2").unwrap();
    unauthenticated(env.auth.verify_known("ada@example.com", &code, "laptop", "2.2.2.2"));

    let code = env.code("ada@example.com");
    for _ in 0..CODE_MAX_ATTEMPTS {
        unauthenticated(env.auth.verify_known("ada@example.com", "00000000", "laptop", "2.2.2.2"));
    }
    env.auth.verify("ada@example.com", &code, "1.1.1.1").expect("a known browser's wrong tries are not everyone's");

    let code = env.code("ada@example.com");
    for _ in 0..2 * CODE_MAX_ATTEMPTS {
        unauthenticated(env.auth.verify_known("ada@example.com", "00000000", "laptop", "2.2.2.2"));
    }
    unauthenticated(env.auth.verify_known("ada@example.com", &code, "laptop", "2.2.2.2"));
    env.auth.verify_known("ada@example.com", &code, "phone", "2.2.2.2").expect("another known browser at that address has its own tries");
}

/// Whoever holds a session for a moment can collect any number of marks, and nothing takes a mark back.
#[test]
fn marks_that_spend_the_known_tries_leave_a_known_browser_those_of_a_stranger_and_no_more() {
    let env = env(vec![policy("team", &["*@example.com"], true)]);
    let wrong = |n: i64| unauthenticated(env.auth.verify_known("ada@example.com", "00000000", &format!("mark{n}"), &format!("6.6.6.{n}")));
    let code = env.code("ada@example.com");
    for n in 0..CODE_MAX_TOTAL_ATTEMPTS {
        wrong(n);
    }
    env.auth.verify_known("ada@example.com", &code, "laptop", "1.1.1.1").expect("the browser is let in as a stranger is");

    let code = env.code("ada@example.com");
    for n in 0..2 * CODE_MAX_TOTAL_ATTEMPTS {
        wrong(n);
    }
    unauthenticated(env.auth.verify_known("ada@example.com", &code, "laptop", "1.1.1.1"));
    unauthenticated(env.auth.verify("ada@example.com", &code, "1.1.1.1"));

    let code = env.code("ada@example.com");
    for n in 1..CODE_MAX_TOTAL_ATTEMPTS {
        wrong(n);
    }
    // This address has no tries of its own left, so only the last known one can let it in.
    for _ in 0..CODE_MAX_ATTEMPTS {
        unauthenticated(env.auth.verify("ada@example.com", "00000000", "1.1.1.1"));
    }
    env.auth.verify_known("ada@example.com", &code, "laptop", "1.1.1.1").expect("a new code starts the count again, and one known try is left");
}

#[test]
fn a_browsers_mark_counts_for_its_email_only_until_it_is_too_old_or_changed() {
    let env = env(vec![policy("team", &["*@example.com"], true)]);
    let mark = env.auth.mark_browser("zoe@example.com").unwrap();
    assert!(!mark.contains("example.com"), "the mark holds the address: {mark}");
    let browser = env.auth.known_browser(" ZOE@example.com ", &mark).expect("the browser that signed in");
    assert_ne!(env.auth.mark_browser("zoe@example.com").unwrap(), mark, "each browser has its own");
    assert_eq!(env.auth.known_browser("bob@example.com", &mark), None);

    let [id, at, mac] = mark.split('.').collect::<Vec<_>>()[..] else { panic!("{mark}") };
    let later = at.parse::<i64>().unwrap() + 1;
    for changed in [format!("other.{at}.{mac}"), format!("{id}.{later}.{mac}"), format!("{id}.{at}."), format!("{id}.{at}"), format!("{mark}.x"), String::new()] {
        assert_eq!(env.auth.known_browser("zoe@example.com", &changed), None, "{changed}");
    }

    env.advance(KNOWN_BROWSER_MS - 1);
    assert_eq!(env.auth.known_browser("zoe@example.com", &mark), Some(browser));
    env.advance(1);
    assert_eq!(env.auth.known_browser("zoe@example.com", &mark), None);
}

#[test]
fn a_code_for_one_email_does_not_work_for_another() {
    let env = env(vec![policy("team", &["*@example.com"], true)]);
    let code = env.code("ada@example.com");
    env.code("bob@example.com");
    unauthenticated(env.auth.verify("bob@example.com", &code, "1.1.1.1"));
}

#[test]
fn an_email_no_policy_admits_gets_no_mail_and_the_same_answer() {
    let env = env(vec![policy("team", &["*@example.com"], true)]);
    env.auth.start_sign_in("eve@elsewhere.org").unwrap();
    assert!(env.auth.pending_mail().unwrap().is_empty());
    let unknown = unauthenticated(env.auth.verify("eve@elsewhere.org", "12345678", "1.1.1.1"));
    let code = env.code("ada@example.com");
    env.auth.verify("ada@example.com", &code, "1.1.1.1").unwrap();
    let used = unauthenticated(env.auth.verify("ada@example.com", &code, "1.1.1.1"));
    assert_eq!(unknown, used, "an unknown email and a used code read the same");
}

#[test]
fn sign_up_off_admits_only_existing_accounts() {
    let env = env(vec![policy("closed", &["*@example.com"], false)]);
    env.auth.start_sign_in("new@example.com").unwrap();
    assert!(env.auth.pending_mail().unwrap().is_empty(), "no code for an address without an account");

    env.store.create_account("old@example.com").unwrap();
    env.sign_in("old@example.com");

    // A code sent while sign-up was open does not make an account after it closes.
    env.set_policies(vec![policy("open", &["*@example.com"], true)]);
    let code = env.code("late@example.com");
    env.set_policies(vec![policy("closed", &["*@example.com"], false)]);
    unauthenticated(env.auth.verify("late@example.com", &code, "1.1.1.1"));
    assert!(env.store.account_by_email("late@example.com").unwrap().is_none());
}

#[test]
fn removing_a_policy_locks_its_sessions_and_tokens_out_at_once() {
    let env = env(vec![policy("team", &["*@example.com"], true), policy("guests", &["*@guest.org"], true)]);
    let ada = env.sign_in("ada@example.com");
    let gus = env.sign_in("gus@guest.org");
    let gus_id = env.auth.resolve_session(&gus).unwrap().account.id;
    let (token, _) = env.auth.mint_token(&gus_id, "laptop", Scope::Push, "").unwrap();

    env.set_policies(vec![policy("team", &["*@example.com"], true)]);
    unauthenticated(env.auth.resolve_session(&gus));
    unauthenticated(env.auth.resolve_token(&token));
    env.auth.resolve_session(&ada).unwrap();

    // Putting the policy back lets them in again: nothing was deleted.
    env.set_policies(vec![policy("team", &["*@example.com"], true), policy("guests", &["*@guest.org"], true)]);
    env.auth.resolve_session(&gus).unwrap();
    env.auth.resolve_token(&token).unwrap();
}

#[test]
fn a_disabled_account_is_locked_out() {
    let env = env(vec![policy("team", &["*@example.com"], true)]);
    let session = env.sign_in("ada@example.com");
    env.store.with(|c| c.execute("UPDATE accounts SET disabled_at = 'now'", [])).unwrap();
    unauthenticated(env.auth.resolve_session(&session));
    let code = env.code("ada@example.com");
    unauthenticated(env.auth.verify("ada@example.com", &code, "1.1.1.1"));
}

#[test]
fn sessions_slide_and_expire_and_sign_out_ends_them() {
    let env = env(vec![policy("team", &["*@example.com"], true)]);
    let session = env.sign_in("ada@example.com");
    // Used once a day, a session outlives its first 30 days.
    for _ in 0..40 {
        env.advance(24 * 60 * 60 * 1000);
        env.auth.resolve_session(&session).unwrap();
    }
    env.advance(SESSION_TTL_MS);
    unauthenticated(env.auth.resolve_session(&session));

    let session = env.sign_in("ada@example.com");
    env.auth.sign_out(&session).unwrap();
    unauthenticated(env.auth.resolve_session(&session));
    unauthenticated(env.auth.resolve_session("made-up"));
}

#[test]
fn a_session_in_daily_use_still_ends_90_days_after_sign_in() {
    let env = env(vec![policy("team", &["*@example.com"], true)]);
    let session = env.sign_in("ada@example.com");
    let day = 24 * 60 * 60 * 1000;
    for _ in 0..89 {
        env.advance(day);
        env.auth.resolve_session(&session).unwrap();
    }
    env.advance(day);
    unauthenticated(env.auth.resolve_session(&session));
}

#[test]
fn signing_out_other_sessions_keeps_this_one_and_other_accounts() {
    let env = env(vec![policy("team", &["*@example.com"], true)]);
    let here = env.sign_in("ada@example.com");
    let laptop = env.sign_in("ada@example.com");
    let phone = env.sign_in("ada@example.com");
    let bo = env.sign_in("bo@example.com");
    let me = env.auth.resolve_session(&here).unwrap();
    let Credential::Session(keep) = me.credential else { panic!("a session") };
    assert_eq!(env.auth.sign_out_others(&me.account.id, &keep).unwrap(), 2);
    env.auth.resolve_session(&here).unwrap();
    env.auth.resolve_session(&bo).unwrap();
    unauthenticated(env.auth.resolve_session(&laptop));
    unauthenticated(env.auth.resolve_session(&phone));
    assert_eq!(env.auth.sign_out_others(&me.account.id, &keep).unwrap(), 0);
}

#[test]
fn sign_in_codes_are_stored_under_a_keyed_hash() {
    use sha2::{Digest, Sha256};
    let env = env(vec![policy("team", &["*@example.com"], true)]);
    let code = env.code("ada@example.com");
    let stored: String = env.store.with(|c| c.query_row("SELECT code_hash FROM sign_in_codes WHERE email = 'ada@example.com'", [], |r| r.get(0))).unwrap();
    let unkeyed: String = Sha256::digest(format!("ada@example.com\0{code}").as_bytes()).iter().map(|b| format!("{b:02x}")).collect();
    assert_ne!(stored, unkeyed, "eight digits under a bare hash are a quick offline search");
    assert!(!stored.contains(&code));
    env.auth.verify("ada@example.com", &code, "1.1.1.1").unwrap();
}

#[test]
fn token_scopes_limit_what_a_token_may_do() {
    let env = env(vec![policy("team", &["*@example.com"], true)]);
    let id = env.auth.resolve_session(&env.sign_in("ada@example.com")).unwrap().account.id;
    let (read, _) = env.auth.mint_token(&id, "reader", Scope::Read, "").unwrap();
    let (push, made) = env.auth.mint_token(&id, "daemon", Scope::Push, "30d").unwrap();
    assert!(push.starts_with("kc_") && made.expires_at.is_some() && made.scope == "push");

    let reader = env.auth.resolve_token(&read).unwrap();
    reader.require(Scope::Read).unwrap();
    assert!(matches!(reader.require(Scope::Push), Err(AuthError::Forbidden(_))));
    let pusher = env.auth.resolve_token(&push).unwrap();
    pusher.require(Scope::Push).unwrap();
    pusher.require(Scope::Read).unwrap();
    assert_eq!(pusher.via, Via::Token("daemon".into()));

    env.advance(30 * 24 * 60 * 60 * 1000);
    unauthenticated(env.auth.resolve_token(&push));
    env.auth.resolve_token(&read).unwrap();

    assert!(matches!(env.auth.mint_token(&id, " ", Scope::Read, ""), Err(AuthError::Invalid(_))));
    assert!(matches!(env.auth.mint_token(&id, "x", Scope::Read, "2d"), Err(AuthError::Invalid(_))));
    assert!(Scope::parse("admin").is_none());
}

#[test]
fn bad_token_secrets_all_read_the_same() {
    let env = env(vec![policy("team", &["*@example.com"], true)]);
    let id = env.auth.resolve_session(&env.sign_in("ada@example.com")).unwrap().account.id;
    let (secret, made) = env.auth.mint_token(&id, "laptop", Scope::Read, "").unwrap();
    let wrong_prefix = unauthenticated(env.auth.resolve_token("hds_whatever"));
    let unknown = unauthenticated(env.auth.resolve_token("kc_whatever"));
    env.auth.revoke_token(&id, &made.id).unwrap();
    let revoked = unauthenticated(env.auth.resolve_token(&secret));
    assert!(wrong_prefix == unknown && unknown == revoked);
}

// ---- Isolation between accounts (Hive's isolation_test.go, the parts about accounts) ----------------

#[test]
fn isolation_a_session_resolves_only_to_its_own_account() {
    let env = env(vec![policy("team", &["*@example.com"], true)]);
    let ada = env.sign_in("ada@example.com");
    let bob = env.sign_in("bob@example.com");
    let (a, b) = (env.auth.resolve_session(&ada).unwrap().account, env.auth.resolve_session(&bob).unwrap().account);
    assert_ne!(a.id, b.id);
    assert_eq!((a.email.as_str(), b.email.as_str()), ("ada@example.com", "bob@example.com"));
}

#[test]
fn isolation_tokens_are_listed_and_revoked_only_by_their_owner() {
    let env = env(vec![policy("team", &["*@example.com"], true)]);
    let ada = env.auth.resolve_session(&env.sign_in("ada@example.com")).unwrap().account.id;
    let bob = env.auth.resolve_session(&env.sign_in("bob@example.com")).unwrap().account.id;
    let (ada_secret, ada_token) = env.auth.mint_token(&ada, "ada laptop", Scope::Push, "").unwrap();
    env.auth.mint_token(&bob, "bob laptop", Scope::Push, "").unwrap();

    assert_eq!(env.auth.tokens(&ada).unwrap().iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["ada laptop"]);
    assert_eq!(env.auth.tokens(&bob).unwrap().iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["bob laptop"]);

    // Bob cannot revoke Ada's token, and the refusal reads like an unknown id.
    let foreign = env.auth.revoke_token(&bob, &ada_token.id).unwrap_err().to_string();
    let unknown = env.auth.revoke_token(&bob, "tk-nothing").unwrap_err().to_string();
    assert_eq!(foreign, unknown);
    assert_eq!(env.auth.resolve_token(&ada_secret).unwrap().account.id, ada);
}

#[test]
fn isolation_a_locked_account_does_not_lock_out_another() {
    let env = env(vec![policy("team", &["ada@example.com", "bob@example.com"], true)]);
    let ada = env.sign_in("ada@example.com");
    let bob = env.sign_in("bob@example.com");
    env.set_policies(vec![policy("team", &["bob@example.com"], true)]);
    unauthenticated(env.auth.resolve_session(&ada));
    env.auth.resolve_session(&bob).unwrap();
}

#[test]
fn sweep_deletes_expired_codes_with_their_tries_sessions_and_mail() {
    let env = env(vec![policy("team", &["*@example.com"], true)]);
    env.code("ada@example.com");
    unauthenticated(env.auth.verify("ada@example.com", "00000000", "1.1.1.1"));
    let session = env.sign_in("bob@example.com");
    env.advance(SESSION_TTL_MS);
    env.auth.sweep().unwrap();
    assert_eq!((env.count("web_sessions"), env.count("mail_outbox")), (0, 0), "unsent mail goes once its code has expired");
    let left = |table: &str| env.store.with(|c| c.query_row(&format!("SELECT count(*) FROM {table} WHERE email = 'ada@example.com'"), [], |r| r.get::<_, i64>(0))).unwrap();
    assert_eq!((left("sign_in_codes"), left("sign_in_attempts")), (0, 0), "tries go with their code");
    unauthenticated(env.auth.resolve_session(&session));
}
