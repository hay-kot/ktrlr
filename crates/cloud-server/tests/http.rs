//! Sign-in, sessions, tokens and the request guards over real sockets.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::Path;
use std::time::{Duration, Instant};

use ktrlr_cloud_proto::{Account, ApiToken, TokenCreated};
use ktrlr_cloud_server::Server;
use ktrlr_cloud_server::config::FILE;

/// FSEvents can take seconds to deliver when the machine is busy.
const PATIENCE: Duration = Duration::from_secs(20);

const TEAM: &str = r#"[{"name": "team", "matches": ["*@example.com"]}]"#;

fn write_config(dir: &Path, json: &str) {
    let tmp = dir.join("cloud.json.tmp");
    std::fs::write(&tmp, json).unwrap();
    std::fs::rename(tmp, dir.join(FILE)).unwrap();
}

async fn start(dir: &Path, extra: &str) -> Server {
    write_config(
        dir,
        &format!(r#"{{"listen": "127.0.0.1:0", "policies": {TEAM}{extra}}}"#),
    );
    Server::start(dir, None).await.unwrap()
}

struct Resp {
    status: u16,
    headers: Vec<(String, String)>,
    body: String,
}

impl Resp {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    fn json<T: serde::de::DeserializeOwned>(&self) -> T {
        serde_json::from_str(&self.body).unwrap_or_else(|e| panic!("{e}: {}", self.body))
    }

    /// The `name=value` part of the Set-Cookie header.
    fn cookie(&self) -> String {
        let set = self.header("set-cookie").expect("a Set-Cookie header");
        set.split(';').next().unwrap().to_owned()
    }
}

fn send(addr: SocketAddr, method: &str, path: &str, headers: &[(&str, &str)], body: &str) -> Resp {
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(5)).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut req = format!("{method} {path} HTTP/1.1\r\nConnection: close\r\n");
    if !headers.iter().any(|(n, _)| n.eq_ignore_ascii_case("host")) {
        req.push_str(&format!("Host: {addr}\r\n"));
    }
    for (name, value) in headers {
        req.push_str(&format!("{name}: {value}\r\n"));
    }
    if !body.is_empty() {
        req.push_str("Content-Type: application/json\r\n");
    }
    req.push_str(&format!("Content-Length: {}\r\n\r\n{body}", body.len()));
    stream.write_all(req.as_bytes()).unwrap();
    let mut raw = String::new();
    stream.read_to_string(&mut raw).unwrap();
    let (head, body) = raw.split_once("\r\n\r\n").unwrap_or((&raw, ""));
    let mut lines = head.lines();
    let status = lines
        .next()
        .and_then(|l| l.split(' ').nth(1))
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let headers = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(n, v)| (n.trim().to_owned(), v.trim().to_owned()))
        .collect();
    Resp {
        status,
        headers,
        body: body.to_owned(),
    }
}

/// A client of one server. Writes say they come from the same origin, as the web app's do.
struct Client {
    addr: SocketAddr,
}

impl Client {
    async fn call(&self, method: &str, path: &str, headers: &[(&str, &str)], body: &str) -> Resp {
        let addr = self.addr;
        let (method, path, body) = (method.to_owned(), path.to_owned(), body.to_owned());
        let headers: Vec<(String, String)> = headers
            .iter()
            .map(|(n, v)| (n.to_string(), v.to_string()))
            .collect();
        tokio::task::spawn_blocking(move || {
            let headers: Vec<(&str, &str)> = headers
                .iter()
                .map(|(n, v)| (n.as_str(), v.as_str()))
                .collect();
            send(addr, &method, &path, &headers, &body)
        })
        .await
        .unwrap()
    }

    async fn post(&self, path: &str, headers: &[(&str, &str)], body: &str) -> Resp {
        let mut all = vec![("Sec-Fetch-Site", "same-origin")];
        all.extend_from_slice(headers);
        self.call("POST", path, &all, body).await
    }

    async fn get(&self, path: &str, headers: &[(&str, &str)]) -> Resp {
        self.call("GET", path, headers, "").await
    }
}

/// Signs `email` in through the API and returns the session's `name=value` cookie.
async fn sign_in(server: &Server, client: &Client, email: &str) -> String {
    let before = mails_to(server, email);
    let asked = client
        .post(
            "/api/v1/auth/code",
            &[],
            &format!(r#"{{"email": "{email}"}}"#),
        )
        .await;
    assert_eq!(asked.status, 202, "{}", asked.body);
    let code = mailed_code(server, email, &before).await;
    let verified = client
        .post(
            "/api/v1/auth/verify",
            &[],
            &format!(r#"{{"email": "{email}", "code": "{code}"}}"#),
        )
        .await;
    assert_eq!(verified.status, 200, "{}", verified.body);
    verified.cookie()
}

fn mails_to(server: &Server, email: &str) -> Vec<String> {
    server
        .auth()
        .pending_mail()
        .unwrap()
        .into_iter()
        .filter(|m| m.to == email)
        .map(|m| m.body)
        .collect()
}

/// The code in the mail to `email` that `before` (its earlier mails) does not hold. The server queues a code after
/// it answers, so this waits for the mail. Mails of one millisecond list in no set order, so the new one is found by
/// what it is not, not by its place.
async fn mailed_code(server: &Server, email: &str, before: &[String]) -> String {
    let new = || {
        mails_to(server, email)
            .into_iter()
            .find(|m| !before.contains(m))
    };
    eventually("a sign-in mail", async || new().is_some()).await;
    new()
        .unwrap()
        .split_whitespace()
        .find(|w| w.len() == 8 && w.chars().all(|c| c.is_ascii_digit()))
        .unwrap()
        .to_owned()
}

async fn eventually(what: &str, mut check: impl AsyncFnMut() -> bool) {
    let start = Instant::now();
    while !check().await {
        assert!(start.elapsed() < PATIENCE, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

async fn make_token(client: &Client, cookie: &str, scope: &str) -> TokenCreated {
    let made = client
        .post(
            "/api/v1/tokens",
            &[("Cookie", cookie)],
            &format!(r#"{{"name": "laptop", "scope": "{scope}", "expires_in": "30d"}}"#),
        )
        .await;
    assert_eq!(made.status, 201, "{}", made.body);
    made.json()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_code_signs_in_and_the_session_cookie_reaches_the_account() {
    let dir = tempfile::tempdir().unwrap();
    let server = start(dir.path(), "").await;
    let client = Client {
        addr: server.local_addr(),
    };

    // An address no policy admits gets the same answer and no mail.
    let outsider = client
        .post(
            "/api/v1/auth/code",
            &[],
            r#"{"email": "eve@elsewhere.org"}"#,
        )
        .await;
    assert_eq!(outsider.status, 202);
    let bad = client
        .post("/api/v1/auth/code", &[], r#"{"email": "nobody"}"#)
        .await;
    assert_eq!(bad.status, 400, "{}", bad.body);

    assert_eq!(
        client
            .post("/api/v1/auth/code", &[], r#"{"email": "Ada@Example.com"}"#)
            .await
            .status,
        202
    );
    let wrong = client
        .post(
            "/api/v1/auth/verify",
            &[],
            r#"{"email": "ada@example.com", "code": "00000000"}"#,
        )
        .await;
    assert_eq!(wrong.status, 401);
    assert!(wrong.header("set-cookie").is_none());
    let unknown = client
        .post(
            "/api/v1/auth/verify",
            &[],
            r#"{"email": "eve@elsewhere.org", "code": "00000000"}"#,
        )
        .await;
    assert_eq!(
        (unknown.status, &unknown.body),
        (401, &wrong.body),
        "an unknown email and a wrong code read the same"
    );

    let code = mailed_code(&server, "ada@example.com", &[]).await;
    assert!(mails_to(&server, "eve@elsewhere.org").is_empty());
    let verified = client
        .post(
            "/api/v1/auth/verify",
            &[],
            &format!(r#"{{"email": "ada@example.com", "code": "{code}"}}"#),
        )
        .await;
    assert_eq!(verified.status, 200, "{}", verified.body);
    assert_eq!(verified.json::<Account>().email, "ada@example.com");
    // Plain-http loopback: no Secure, so no __Host- prefix either.
    let set = verified.header("set-cookie").unwrap();
    assert!(set.starts_with("ktrlr_cloud_session="), "{set}");
    for attr in ["HttpOnly", "SameSite=Lax", "Path=/", "Max-Age=2592000"] {
        assert!(set.contains(attr), "{set} lacks {attr}");
    }
    assert!(!set.contains("Secure"), "{set}");
    let cookie = verified.cookie();

    let me = client.get("/api/v1/me", &[("Cookie", &cookie)]).await;
    assert_eq!(me.status, 200);
    assert_eq!(me.json::<Account>().email, "ada@example.com");
    assert_eq!(me.cookie(), cookie, "a session in use renews its cookie");
    assert_eq!(client.get("/api/v1/me", &[]).await.status, 401);

    let named = client
        .call(
            "PATCH",
            "/api/v1/me",
            &[("Cookie", &cookie), ("Sec-Fetch-Site", "same-origin")],
            r#"{"display_name": "  Ada L.  "}"#,
        )
        .await;
    assert_eq!(named.status, 200, "{}", named.body);
    assert_eq!(
        named.json::<Account>().display_name.as_deref(),
        Some("Ada L.")
    );
    for bad in [
        "x".repeat(65),
        "two\nlines".to_string(),
        "Ada\u{202E}L".to_string(),
    ] {
        let refused = client
            .call(
                "PATCH",
                "/api/v1/me",
                &[("Cookie", &cookie), ("Sec-Fetch-Site", "same-origin")],
                &serde_json::json!({ "display_name": bad }).to_string(),
            )
            .await;
        assert_eq!(refused.status, 400, "{bad:?}: {}", refused.body);
    }
    let cleared = client
        .call(
            "PATCH",
            "/api/v1/me",
            &[("Cookie", &cookie), ("Sec-Fetch-Site", "same-origin")],
            r#"{"display_name": ""}"#,
        )
        .await;
    assert_eq!(cleared.json::<Account>().display_name, None);

    let out = client
        .post("/api/v1/auth/sign-out", &[("Cookie", &cookie)], "")
        .await;
    assert_eq!(out.status, 204);
    assert!(out.header("set-cookie").unwrap().contains("Max-Age=0"));
    assert_eq!(
        client
            .get("/api/v1/me", &[("Cookie", &cookie)])
            .await
            .status,
        401
    );
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn on_https_the_cookie_is_host_only_and_secure() {
    let dir = tempfile::tempdir().unwrap();
    let server = start(dir.path(), r#", "public_url": "https://cloud.example.com""#).await;
    let client = Client {
        addr: server.local_addr(),
    };
    let cookie = sign_in(&server, &client, "ada@example.com").await;
    let (name, value) = cookie.split_once('=').unwrap();
    assert_eq!(name, "__Host-ktrlr_cloud_session");
    assert_eq!(
        client
            .get("/api/v1/me", &[("Cookie", &cookie)])
            .await
            .status,
        200
    );
    // The plain name could come from a sibling subdomain, so it does not count here.
    let planted = format!("ktrlr_cloud_session={value}");
    assert_eq!(
        client
            .get("/api/v1/me", &[("Cookie", &planted)])
            .await
            .status,
        401
    );
    let me = client.get("/api/v1/me", &[("Cookie", &cookie)]).await;
    assert!(me.header("set-cookie").unwrap().contains("; Secure"));
    assert_eq!(
        me.header("strict-transport-security"),
        Some("max-age=31536000")
    );
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn tokens_are_made_only_from_a_session_and_a_bearer_beats_the_cookie() {
    let dir = tempfile::tempdir().unwrap();
    let server = start(dir.path(), "").await;
    let client = Client {
        addr: server.local_addr(),
    };
    let ada = sign_in(&server, &client, "ada@example.com").await;
    let bob = sign_in(&server, &client, "bob@example.com").await;

    let made = make_token(&client, &ada, "read").await;
    assert!(made.secret.starts_with("kc_"));
    let bearer = format!("Bearer {}", made.secret);
    let me = client
        .get("/api/v1/me", &[("Authorization", &bearer)])
        .await;
    assert_eq!(me.json::<Account>().email, "ada@example.com");
    assert!(me.header("set-cookie").is_none());

    // Bob's browser holding Ada's token acts as the token says.
    let both = client
        .get(
            "/api/v1/me",
            &[("Authorization", &bearer), ("Cookie", &bob)],
        )
        .await;
    assert_eq!(both.json::<Account>().email, "ada@example.com");
    // A bad bearer fails even beside a good cookie: it is never quietly ignored.
    for wrong in ["Bearer kc_nope", "Basic abc"] {
        let r = client
            .get("/api/v1/me", &[("Authorization", wrong), ("Cookie", &bob)])
            .await;
        assert_eq!(r.status, 401, "{wrong}");
    }

    // A token, even a push token, manages neither tokens nor the account.
    let push = make_token(&client, &ada, "push").await;
    let push_bearer = format!("Bearer {}", push.secret);
    for (method, path, body) in [
        (
            "POST",
            "/api/v1/tokens",
            r#"{"name": "more", "scope": "push"}"#,
        ),
        ("GET", "/api/v1/tokens", ""),
        ("PATCH", "/api/v1/me", r#"{"display_name": "Mallory"}"#),
        ("DELETE", &format!("/api/v1/tokens/{}", made.token.id), ""),
    ] {
        let r = client
            .call(method, path, &[("Authorization", &push_bearer)], body)
            .await;
        assert_eq!(r.status, 403, "{method} {path}: {}", r.body);
    }

    let bad_scope = client
        .post(
            "/api/v1/tokens",
            &[("Cookie", &ada)],
            r#"{"name": "x", "scope": "admin"}"#,
        )
        .await;
    assert_eq!(bad_scope.status, 400);
    for name in [
        "x".repeat(65),
        "two\nlines".into(),
        "mac\u{2067}book".into(),
    ] {
        let bad_name = client
            .post(
                "/api/v1/tokens",
                &[("Cookie", &ada)],
                &serde_json::json!({ "name": name, "scope": "read" }).to_string(),
            )
            .await;
        assert_eq!(bad_name.status, 400, "{name:?}: {}", bad_name.body);
    }

    // Each account sees and revokes only its own tokens; another's id is "not found", like an unknown one.
    let listed: Vec<ApiToken> = client
        .get("/api/v1/tokens", &[("Cookie", &ada)])
        .await
        .json();
    assert_eq!(listed.len(), 2);
    assert!(
        !client
            .get("/api/v1/tokens", &[("Cookie", &ada)])
            .await
            .body
            .contains("kc_")
    );
    let bobs: Vec<ApiToken> = client
        .get("/api/v1/tokens", &[("Cookie", &bob)])
        .await
        .json();
    assert!(bobs.is_empty());
    let path = format!("/api/v1/tokens/{}", made.token.id);
    let foreign = client
        .call(
            "DELETE",
            &path,
            &[("Cookie", &bob), ("Sec-Fetch-Site", "same-origin")],
            "",
        )
        .await;
    assert_eq!(foreign.status, 404);
    let unknown = client
        .call(
            "DELETE",
            "/api/v1/tokens/tk-unknown",
            &[("Cookie", &bob), ("Sec-Fetch-Site", "same-origin")],
            "",
        )
        .await;
    assert_eq!((unknown.status, unknown.body), (404, foreign.body));
    assert_eq!(
        client
            .get("/api/v1/me", &[("Authorization", &bearer)])
            .await
            .status,
        200
    );

    let gone = client
        .call(
            "DELETE",
            &path,
            &[("Cookie", &ada), ("Sec-Fetch-Site", "same-origin")],
            "",
        )
        .await;
    assert_eq!(gone.status, 204);
    assert_eq!(
        client
            .get("/api/v1/me", &[("Authorization", &bearer)])
            .await
            .status,
        401
    );

    // A token revokes itself and nothing else; a session has no token to revoke there.
    let session_self = client
        .call(
            "DELETE",
            "/api/v1/tokens/self",
            &[("Cookie", &ada), ("Sec-Fetch-Site", "same-origin")],
            "",
        )
        .await;
    assert_eq!(session_self.status, 400, "{}", session_self.body);
    let reader = make_token(&client, &ada, "read").await;
    let reader_bearer = format!("Bearer {}", reader.secret);
    for (bearer, revoked) in [(&push_bearer, &push), (&reader_bearer, &reader)] {
        let own = client
            .call(
                "DELETE",
                "/api/v1/tokens/self",
                &[("Authorization", bearer)],
                "",
            )
            .await;
        assert_eq!(own.status, 204, "{}: {}", revoked.token.scope, own.body);
        let again = client
            .call(
                "DELETE",
                "/api/v1/tokens/self",
                &[("Authorization", bearer)],
                "",
            )
            .await;
        assert_eq!(again.status, 401, "a revoked token is refused at once");
    }
    let left: Vec<ApiToken> = client
        .get("/api/v1/tokens", &[("Cookie", &ada)])
        .await
        .json();
    assert!(left.is_empty(), "{left:?}");
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn cross_site_cookie_writes_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    let server = start(dir.path(), "").await;
    let client = Client {
        addr: server.local_addr(),
    };
    let cookie = sign_in(&server, &client, "ada@example.com").await;
    let host = server.local_addr().to_string();
    let same_origin = format!("http://{host}");
    let body = r#"{"name": "x", "scope": "push"}"#;

    for headers in [
        vec![("Sec-Fetch-Site", "cross-site")],
        vec![("Sec-Fetch-Site", "same-site")],
        vec![("Origin", "https://evil.example")],
        vec![("Origin", "null")],
    ] {
        let mut all = vec![("Cookie", cookie.as_str())];
        all.extend(headers.iter().copied());
        let r = client.call("POST", "/api/v1/tokens", &all, body).await;
        assert_eq!(r.status, 403, "{headers:?}: {}", r.body);
        assert!(r.body.contains("cross-origin"), "{}", r.body);
        // The sign-in routes too: a forged sign-in would put the victim in the attacker's account.
        let r = client
            .call(
                "POST",
                "/api/v1/auth/code",
                &headers,
                r#"{"email": "ada@example.com"}"#,
            )
            .await;
        assert_eq!(r.status, 403, "{headers:?}");
    }
    for headers in [
        vec![("Sec-Fetch-Site", "same-origin")],
        vec![("Sec-Fetch-Site", "none")],
        vec![("Origin", same_origin.as_str())],
        vec![],
    ] {
        let mut all = vec![("Cookie", cookie.as_str())];
        all.extend(headers.iter().copied());
        let r = client.call("POST", "/api/v1/tokens", &all, body).await;
        assert_eq!(r.status, 201, "{headers:?}: {}", r.body);
    }
    // A bearer carries its own proof: a cross-site page cannot set Authorization.
    let token = make_token(&client, &cookie, "read").await;
    let bearer = format!("Bearer {}", token.secret);
    let r = client
        .call(
            "POST",
            "/api/v1/auth/sign-out",
            &[("Authorization", &bearer), ("Sec-Fetch-Site", "cross-site")],
            "",
        )
        .await;
    assert_eq!(r.status, 204);
    // Reads are never refused for where they come from.
    let r = client
        .get(
            "/api/v1/me",
            &[("Cookie", &cookie), ("Sec-Fetch-Site", "cross-site")],
        )
        .await;
    assert_eq!(r.status, 200);
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn every_answer_carries_the_security_headers() {
    let dir = tempfile::tempdir().unwrap();
    let server = start(dir.path(), "").await;
    let client = Client {
        addr: server.local_addr(),
    };
    for path in [
        "/",
        "/d/deep/link",
        "/api/v1/me",
        "/api/nothing",
        "/healthz",
    ] {
        let r = client.get(path, &[]).await;
        let csp = r.header("content-security-policy").unwrap_or_default();
        assert!(
            csp.contains("default-src 'self'") && csp.contains("frame-ancestors 'none'"),
            "{path}: {csp}"
        );
        assert_eq!(
            r.header("x-content-type-options"),
            Some("nosniff"),
            "{path}"
        );
        assert_eq!(r.header("referrer-policy"), Some("no-referrer"), "{path}");
        assert!(
            r.header("permissions-policy")
                .is_some_and(|p| p.contains("camera=()")),
            "{path}"
        );
        assert_eq!(
            r.header("strict-transport-security"),
            None,
            "{path}: plain http sends no HSTS"
        );
        if path.starts_with("/api") {
            assert_eq!(r.header("cache-control"), Some("no-store"), "{path}");
        }
    }
    server.stop().await;
}

// One request with a long address used to crash the server through the policy glob (the cloud security audit,
// H2): an address is held to 254 bytes and a sign-in body to 4 KiB before any limiter or policy sees it.
#[tokio::test(flavor = "multi_thread")]
async fn a_sign_in_takes_only_a_short_address_and_a_small_body() {
    let dir = tempfile::tempdir().unwrap();
    let server = start(dir.path(), "").await;
    let client = Client {
        addr: server.local_addr(),
    };
    let long = format!("{}@example.com", "a".repeat(20_000));
    for path in ["/api/v1/auth/code", "/api/v1/auth/verify"] {
        let asked = client
            .post(
                path,
                &[],
                &format!(
                    r#"{{"email": "{}@example.com", "code": "1"}}"#,
                    "a".repeat(1_000)
                ),
            )
            .await;
        assert_eq!(asked.status, 400, "{path}: {}", asked.body);
        assert!(
            asked.body.contains("enter an email address"),
            "{}",
            asked.body
        );
        let huge = client
            .post(path, &[], &format!(r#"{{"email": "{long}", "code": "1"}}"#))
            .await;
        assert_eq!(huge.status, 413, "{path}: {}", huge.body);
    }
    for bad in ["ada", "a@b@example.com", "@example.com"] {
        let asked = client
            .post(
                "/api/v1/auth/code",
                &[],
                &format!(r#"{{"email": "{bad}"}}"#),
            )
            .await;
        assert_eq!(asked.status, 400, "{bad}: {}", asked.body);
    }
    assert_eq!(client.get("/healthz", &[]).await.status, 200);
    let asked = client
        .post("/api/v1/auth/code", &[], r#"{"email": "ada@example.com"}"#)
        .await;
    assert_eq!(asked.status, 202, "{}", asked.body);
}

#[tokio::test(flavor = "multi_thread")]
async fn sign_in_is_rate_limited_per_client_and_email_and_trusted_proxies_reload_live() {
    let dir = tempfile::tempdir().unwrap();
    let server = start(dir.path(), "").await;
    let client = Client {
        addr: server.local_addr(),
    };
    let ask = async |email: &str, xff: Option<&str>| {
        let mut headers = vec![];
        if let Some(xff) = xff {
            headers.push(("X-Forwarded-For", xff));
        }
        client
            .post(
                "/api/v1/auth/code",
                &headers,
                &format!(r#"{{"email": "{email}"}}"#),
            )
            .await
    };

    // Three codes an hour per client and address, however the address's case is written.
    for email in ["ada@example.com", "ADA@example.com", " ada@example.com"] {
        assert_eq!(ask(email, None).await.status, 202);
    }
    let limited = ask("ada@example.com", None).await;
    assert_eq!(limited.status, 429);
    let wait: u64 = limited.header("retry-after").unwrap().parse().unwrap();
    assert!((1..=3600).contains(&wait), "{wait}");

    // Ten an hour per client, the refused try included. With no trusted proxies a client cannot dodge that by
    // naming another address.
    for n in 0..6 {
        assert_eq!(
            ask(&format!("p{n}@example.com"), Some(&format!("1.2.3.{n}")))
                .await
                .status,
            202
        );
    }
    let limited = ask("q@example.com", Some("5.6.7.8")).await;
    assert_eq!(limited.status, 429, "{}", limited.body);

    // Behind a trusted proxy, X-Forwarded-For names the client: a new address gets its own budget.
    write_config(
        dir.path(),
        &format!(
            r#"{{"listen": "127.0.0.1:0", "policies": {TEAM}, "trusted_proxies": ["127.0.0.1"]}}"#
        ),
    );
    eventually("trusted_proxies to apply", async || {
        ask("r@example.com", Some("5.6.7.8")).await.status == 202
    })
    .await;
    assert_eq!(
        server.config().trusted_proxies,
        vec!["127.0.0.1".to_string()]
    );
    assert_eq!(
        ask("s@example.com", None).await.status,
        429,
        "the proxy's own address keeps its spent budget"
    );

    // Another client spending its own budget for ada leaves ada's own address one.
    // Three codes from this client and the three ada's own address asked for above.
    let spent = 6;
    for _ in 0..3 {
        assert_eq!(ask("ada@example.com", Some("5.6.7.8")).await.status, 202);
    }
    assert_eq!(ask("ada@example.com", Some("5.6.7.8")).await.status, 429);
    // Each request queues its code, and a later one replaces it: wait for these so the next is the live code.
    eventually("the other client's codes", async || {
        mails_to(&server, "ada@example.com").len() >= spent
    })
    .await;
    let before = mails_to(&server, "ada@example.com");
    assert_eq!(ask("ada@example.com", Some("9.9.9.9")).await.status, 202);
    let code = mailed_code(&server, "ada@example.com", &before).await;

    // Wrong guesses from one client neither burn the code nor spend the tries of the client that asked for it.
    let verify = async |code: &str, xff: &str| {
        client
            .post(
                "/api/v1/auth/verify",
                &[("X-Forwarded-For", xff)],
                &format!(r#"{{"email": "ada@example.com", "code": "{code}"}}"#),
            )
            .await
            .status
    };
    for _ in 0..10 {
        assert_eq!(verify("00000000", "5.6.7.8").await, 401);
    }
    assert_eq!(
        verify("00000000", "5.6.7.8").await,
        429,
        "ten checks per client and address"
    );
    assert_eq!(verify(&code, "5.6.7.8").await, 429);
    assert_eq!(verify(&code, "9.9.9.9").await, 200);
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn removing_a_policy_locks_out_its_sessions_and_tokens_at_once() {
    let dir = tempfile::tempdir().unwrap();
    let server = start(dir.path(), "").await;
    let client = Client {
        addr: server.local_addr(),
    };
    let cookie = sign_in(&server, &client, "ada@example.com").await;
    let token = make_token(&client, &cookie, "push").await;
    let bearer = format!("Bearer {}", token.secret);

    write_config(
        dir.path(),
        r#"{"listen": "127.0.0.1:0", "policies": [{"name": "other", "matches": ["*@other.org"]}]}"#,
    );
    eventually("the lock-out", async || {
        client
            .get("/api/v1/me", &[("Cookie", &cookie)])
            .await
            .status
            == 401
    })
    .await;
    assert_eq!(
        client
            .get("/api/v1/me", &[("Authorization", &bearer)])
            .await
            .status,
        401
    );

    write_config(
        dir.path(),
        &format!(r#"{{"listen": "127.0.0.1:0", "policies": {TEAM}}}"#),
    );
    eventually("the policy to come back", async || {
        client
            .get("/api/v1/me", &[("Cookie", &cookie)])
            .await
            .status
            == 200
    })
    .await;
    assert_eq!(
        client
            .get("/api/v1/me", &[("Authorization", &bearer)])
            .await
            .status,
        200
    );
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_push_token_puts_documents_by_source_and_lists_only_its_own() {
    use ktrlr_cloud_proto::{DocumentKind, DocumentList, DocumentPush, DocumentPushed};
    use ktrlr_cloud_server::auth::Scope;
    use ktrlr_cloud_server::documents::sha256_hex;

    let dir = tempfile::tempdir().unwrap();
    let server = start(dir.path(), "").await;
    let client = Client {
        addr: server.local_addr(),
    };
    let token = |email: &str, scope: Scope| {
        let account = server.store().create_account(email).unwrap();
        server
            .auth()
            .mint_token(&account.id, "hub", scope, "")
            .unwrap()
            .0
    };
    let (pusher, reader) = (
        token("ada@example.com", Scope::Push),
        token("bo@example.com", Scope::Read),
    );
    let body = |machine: &str, content: &str| {
        serde_json::to_string(&DocumentPush {
            machine: machine.into(),
            project: "shared".into(),
            path: "plan.md".into(),
            kind: DocumentKind::Markdown,
            title: None,
            content: content.into(),
            sha256: sha256_hex(content.as_bytes()),
            project_kind: None,
        })
        .unwrap()
    };
    let put = |bearer: String, body: String| {
        let client = &client;
        async move {
            let auth = format!("Bearer {bearer}");
            client
                .call(
                    "PUT",
                    "/api/v1/documents",
                    &[("Authorization", &auth)],
                    &body,
                )
                .await
        }
    };

    let anonymous = client
        .call("PUT", "/api/v1/documents", &[], &body("box", "# a"))
        .await;
    assert_eq!(anonymous.status, 401, "{}", anonymous.body);
    let read_only = put(reader.clone(), body("box", "# a")).await;
    assert_eq!(read_only.status, 403, "{}", read_only.body);

    let made = put(pusher.clone(), body("box", "# a")).await;
    assert_eq!(made.status, 201, "{}", made.body);
    let made: DocumentPushed = made.json();
    assert!(made.changed);
    let same = put(pusher.clone(), body("box", "# a")).await;
    assert_eq!(same.status, 200);
    assert!(!same.json::<DocumentPushed>().changed);
    let other_machine = put(pusher.clone(), body("laptop", "# a")).await;
    assert_eq!(
        other_machine.status, 201,
        "another machine is another source"
    );

    let mut tampered: DocumentPush = serde_json::from_str(&body("box", "# a")).unwrap();
    tampered.content = "# b".into();
    let tampered = put(pusher.clone(), serde_json::to_string(&tampered).unwrap()).await;
    assert_eq!(tampered.status, 400, "{}", tampered.body);

    let auth = format!("Bearer {pusher}");
    let listed = client
        .get("/api/v1/documents", &[("Authorization", &auth)])
        .await
        .json::<DocumentList>()
        .documents;
    assert_eq!(listed.len(), 2);
    assert!(
        listed
            .iter()
            .any(|d| d.document.id == made.document.id && d.document.machine == "box")
    );
    let auth = format!("Bearer {reader}");
    let theirs = client
        .get("/api/v1/documents", &[("Authorization", &auth)])
        .await
        .json::<DocumentList>()
        .documents;
    assert!(theirs.is_empty(), "an account lists only its own documents");

    let path = format!("/api/v1/documents/{}", made.document.id);
    let owner = format!("Bearer {pusher}");
    let opened = client.get(&path, &[("Authorization", &owner)]).await;
    assert_eq!(opened.status, 200, "{}", opened.body);
    let opened: ktrlr_cloud_proto::DocumentBody = opened.json();
    assert_eq!(opened.document.id, made.document.id);
    assert_eq!(opened.content, "# a");
    let not_theirs = client.get(&path, &[("Authorization", &auth)]).await;
    assert_eq!(
        not_theirs.status, 404,
        "another account's document answers like a missing one"
    );
    let missing = client
        .get("/api/v1/documents/d-missing", &[("Authorization", &owner)])
        .await;
    assert_eq!(missing.status, 404);
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn search_finds_the_callers_documents_by_title_path_and_text() {
    use ktrlr_cloud_proto::{DocumentKind, DocumentPush, SearchHit};
    use ktrlr_cloud_server::auth::Scope;
    use ktrlr_cloud_server::documents::sha256_hex;

    let dir = tempfile::tempdir().unwrap();
    let server = start(dir.path(), "").await;
    let client = Client {
        addr: server.local_addr(),
    };
    let ada = server.store().create_account("ada@example.com").unwrap();
    let bo = server.store().create_account("bo@example.com").unwrap();
    for (account, path, content) in [
        (
            &ada.id,
            "notes/launch.md",
            "# Launch plan\n\nShip on Friday.",
        ),
        (&ada.id, "rollout/steps.md", "# Steps\n\nOne, two."),
        (&bo.id, "notes/launch.md", "# Launch plan\n\nBo's copy."),
    ] {
        server
            .store()
            .push_document(
                account,
                &DocumentPush {
                    machine: "box".into(),
                    project: "shared".into(),
                    path: path.into(),
                    kind: DocumentKind::Markdown,
                    title: content.lines().next().map(|l| l[2..].to_owned()),
                    content: content.into(),
                    sha256: sha256_hex(content.as_bytes()),
                    project_kind: None,
                },
                &Default::default(),
            )
            .unwrap();
    }
    let (read, _) = server
        .auth()
        .mint_token(&ada.id, "reader", Scope::Read, "")
        .unwrap();
    let auth = format!("Bearer {read}");
    let find = |q: &'static str| {
        let (client, auth) = (&client, auth.clone());
        async move {
            let found = client
                .get(
                    &format!("/api/v1/search?q={q}"),
                    &[("Authorization", &auth)],
                )
                .await;
            assert_eq!(found.status, 200, "{}", found.body);
            assert_eq!(found.header("cache-control"), Some("no-store"));
            found
                .json::<Vec<SearchHit>>()
                .into_iter()
                .map(|h| {
                    (
                        h.document.path,
                        h.snippet.into_iter().map(|p| p.text).collect::<String>(),
                    )
                })
                .collect::<Vec<_>>()
        }
    };

    assert_eq!(
        find("launch").await.len(),
        1,
        "only the caller's own documents"
    );
    assert_eq!(find("rollout").await[0].0, "rollout/steps.md");
    let by_text = find("friday").await;
    assert_eq!(by_text[0].0, "notes/launch.md");
    assert!(by_text[0].1.contains("Ship on Friday"), "{by_text:?}");
    assert!(find("").await.is_empty());

    let anonymous = client.get("/api/v1/search?q=launch", &[]).await;
    assert_eq!(anonymous.status, 401);
    let long = format!("/api/v1/search?q={}", "a".repeat(201));
    let too_long = client.get(&long, &[("Authorization", &auth)]).await;
    assert_eq!(too_long.status, 400, "{}", too_long.body);
    let bad_limit = client
        .get("/api/v1/search?q=a&limit=x", &[("Authorization", &auth)])
        .await;
    assert_eq!(bad_limit.status, 400, "{}", bad_limit.body);
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_share_link_reads_anonymously_until_revoked_expired_or_its_owner_is_locked_out() {
    use ktrlr_cloud_proto::{
        DocumentKind, DocumentPush, DocumentPushed, Share, ShareList, SharedDocument,
    };
    use ktrlr_cloud_server::auth::Scope;
    use ktrlr_cloud_server::documents::sha256_hex;

    let dir = tempfile::tempdir().unwrap();
    let server = start(dir.path(), "").await;
    let client = Client {
        addr: server.local_addr(),
    };
    let token = |email: &str, scope: Scope| {
        let account = server.store().create_account(email).unwrap();
        let secret = server
            .auth()
            .mint_token(&account.id, "hub", scope, "")
            .unwrap()
            .0;
        format!("Bearer {secret}")
    };
    let ada = token("ada@example.com", Scope::Push);
    let ada_read = {
        let account = server
            .store()
            .account_by_email("ada@example.com")
            .unwrap()
            .unwrap();
        let secret = server
            .auth()
            .mint_token(&account.id, "viewer", Scope::Read, "")
            .unwrap()
            .0;
        format!("Bearer {secret}")
    };
    let bo = token("bo@example.com", Scope::Push);
    server
        .store()
        .set_display_name(
            &server
                .store()
                .account_by_email("ada@example.com")
                .unwrap()
                .unwrap()
                .id,
            Some("Ada L."),
        )
        .unwrap();

    let content = "# Plan\n\nShip it.";
    let push = serde_json::to_string(&DocumentPush {
        machine: "box".into(),
        project: "shared".into(),
        path: "notes/plan.md".into(),
        kind: DocumentKind::Markdown,
        title: Some("Plan".into()),
        content: content.into(),
        sha256: sha256_hex(content.as_bytes()),
        project_kind: None,
    })
    .unwrap();
    let pushed: DocumentPushed = client
        .call(
            "PUT",
            "/api/v1/documents",
            &[("Authorization", &ada)],
            &push,
        )
        .await
        .json();
    let share_path = format!("/api/v1/documents/{}/share", pushed.document.id);
    let share = |auth: String, body: &'static str| {
        let (client, path) = (&client, share_path.clone());
        async move {
            client
                .call("PUT", &path, &[("Authorization", &auth)], body)
                .await
        }
    };

    assert_eq!(share(ada_read.clone(), "{}").await.status, 403);
    assert_eq!(
        share(bo.clone(), "{}").await.status,
        404,
        "another account's document answers like a missing one"
    );
    assert_eq!(
        share(ada.clone(), r#"{"expires_in": "90d"}"#).await.status,
        400
    );
    let made = share(ada.clone(), "{}").await;
    assert_eq!(made.status, 201, "{}", made.body);
    let made: Share = made.json();
    assert_eq!(made.expires_at, None);
    let again = share(ada.clone(), r#"{"expires_in": "7d"}"#).await;
    assert_eq!(again.status, 200);
    let again: Share = again.json();
    assert_eq!(again.slug, made.slug, "sharing again keeps the link");
    assert!(again.expires_at.is_some());

    let listed = client
        .get("/api/v1/shares", &[("Authorization", &ada_read)])
        .await
        .json::<ShareList>()
        .shares;
    assert_eq!(listed, vec![again.clone()]);
    let theirs = client
        .get("/api/v1/shares", &[("Authorization", &bo)])
        .await
        .json::<ShareList>()
        .shares;
    assert!(theirs.is_empty());

    let public = format!("/api/v1/public/{}", made.slug);
    let read = client.get(&public, &[]).await;
    assert_eq!(read.status, 200, "{}", read.body);
    assert_eq!(read.header("cache-control"), Some("no-store"));
    assert_eq!(read.header("referrer-policy"), Some("no-referrer"));
    assert!(read.header("x-robots-tag").unwrap().contains("noindex"));
    assert!(!read.body.contains("example.com"), "{}", read.body);
    assert!(
        !read.body.contains("box"),
        "the machine stays private: {}",
        read.body
    );
    let doc: SharedDocument = read.json();
    assert_eq!(
        (
            doc.name.as_str(),
            doc.owner.as_deref(),
            doc.content.as_str()
        ),
        ("plan.md", Some("Ada L."), content)
    );
    let page = client.get(&format!("/s/{}", made.slug), &[]).await;
    assert!(page.header("x-robots-tag").unwrap().contains("noindex"));

    let guessed = client
        .get("/api/v1/public/AAAAAAAAAAAAAAAAAAAAAA", &[])
        .await;
    assert_eq!(guessed.status, 404);
    let same_404 = |r: Resp, why: &str| {
        assert_eq!(
            (r.status, r.body.as_str()),
            (404, guessed.body.as_str()),
            "{why}"
        );
    };

    // Expired.
    server
        .store()
        .with(|c| c.execute("UPDATE shares SET expires_at = 1", []))
        .unwrap();
    same_404(client.get(&public, &[]).await, "an expired link");
    let renewed: Share = share(ada.clone(), "{}").await.json();
    assert_ne!(renewed.slug, made.slug, "an expired link never wakes up");
    let public = format!("/api/v1/public/{}", renewed.slug);
    assert_eq!(client.get(&public, &[]).await.status, 200);

    // The owner's policy goes.
    write_config(
        dir.path(),
        r#"{"listen": "127.0.0.1:0", "policies": [{"name": "other", "matches": ["*@other.org"]}]}"#,
    );
    eventually("the policy to go", async || {
        client.get(&public, &[]).await.status == 404
    })
    .await;
    same_404(client.get(&public, &[]).await, "a locked-out owner");
    write_config(
        dir.path(),
        &format!(r#"{{"listen": "127.0.0.1:0", "policies": {TEAM}}}"#),
    );
    eventually("the policy to come back", async || {
        client.get(&public, &[]).await.status == 200
    })
    .await;

    // Revoked.
    let revoke = |auth: String| {
        let (client, path) = (&client, share_path.clone());
        async move {
            client
                .call("DELETE", &path, &[("Authorization", &auth)], "")
                .await
        }
    };
    assert_eq!(revoke(bo.clone()).await.status, 404);
    assert_eq!(revoke(ada_read.clone()).await.status, 403);
    assert_eq!(revoke(ada.clone()).await.status, 204);
    same_404(client.get(&public, &[]).await, "a revoked link");
    assert_eq!(
        revoke(ada.clone()).await.status,
        204,
        "revoking twice is fine"
    );
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn signed_in_readers_comment_through_a_link_and_the_owner_reads_them() {
    use ktrlr_cloud_proto::{
        Comment, DocumentKind, DocumentPush, DocumentPushed, Share, Thread, ThreadList,
    };
    use ktrlr_cloud_server::auth::Scope;
    use ktrlr_cloud_server::documents::sha256_hex;

    let dir = tempfile::tempdir().unwrap();
    let server = start(dir.path(), "").await;
    let client = Client {
        addr: server.local_addr(),
    };
    let token = |email: &str, name: &str, scope: Scope| {
        let account = match server.store().account_by_email(email).unwrap() {
            Some(account) => account,
            None => server.store().create_account(email).unwrap(),
        };
        let secret = server
            .auth()
            .mint_token(&account.id, name, scope, "")
            .unwrap()
            .0;
        format!("Bearer {secret}")
    };
    let ada = token("ada@example.com", "hub", Scope::Push);
    let bo = token("bo@example.com", "claude", Scope::Push);
    let bo_read = token("bo@example.com", "viewer", Scope::Read);

    let push = |content: &str| {
        serde_json::to_string(&DocumentPush {
            machine: "box".into(),
            project: "shared".into(),
            path: "plan.md".into(),
            kind: DocumentKind::Markdown,
            title: None,
            content: content.into(),
            sha256: sha256_hex(content.as_bytes()),
            project_kind: None,
        })
        .unwrap()
    };
    let v1 = "# Plan\n\nShip it on Friday.\n";
    let pushed: DocumentPushed = client
        .call(
            "PUT",
            "/api/v1/documents",
            &[("Authorization", &ada)],
            &push(v1),
        )
        .await
        .json();
    let id = pushed.document.id.clone();
    let share: Share = client
        .call(
            "PUT",
            &format!("/api/v1/documents/{id}/share"),
            &[("Authorization", &ada)],
            "{}",
        )
        .await
        .json();
    let link = format!("/api/v1/public/{}/threads", share.slug);
    let owner = format!("/api/v1/documents/{id}/threads");

    let anonymous: ThreadList = client.get(&link, &[]).await.json();
    assert!(anonymous.threads.is_empty());
    assert!(!anonymous.viewer.can_comment);
    assert_eq!(anonymous.document_sha256, sha256_hex(v1.as_bytes()));
    assert_eq!(client.get(&owner, &[]).await.status, 401);

    let create = |sha: String| {
        format!(
            r#"{{"document_sha256": "{sha}", "anchor": {{"start_line": 3, "end_line": 3, "quote": "Ship it on Friday"}}, "body": "Why Friday?"}}"#
        )
    };
    let fresh = create(sha256_hex(v1.as_bytes()));
    assert_eq!(client.post(&link, &[], &fresh).await.status, 401);
    assert_eq!(
        client
            .call("POST", &link, &[("Authorization", &bo_read)], &fresh)
            .await
            .status,
        403
    );
    let stale = client
        .call(
            "POST",
            &link,
            &[("Authorization", &bo)],
            &create("0".repeat(64)),
        )
        .await;
    assert_eq!(stale.status, 409, "{}", stale.body);
    let made = client
        .call("POST", &link, &[("Authorization", &bo)], &fresh)
        .await;
    assert_eq!(made.status, 201, "{}", made.body);
    let thread: Thread = made.json();
    assert_eq!(thread.author.agent.as_deref(), Some("claude"));

    let seen: ThreadList = client.get(&owner, &[("Authorization", &ada)]).await.json();
    assert!(seen.viewer.is_owner && seen.viewer.can_comment);
    assert_eq!(seen.threads, vec![thread.clone()]);
    let anonymous = client.get(&link, &[]).await;
    let payload = &anonymous.body;
    let anonymous: ThreadList = anonymous.json();
    assert_eq!(anonymous.threads[0].author.id, None);
    assert!(anonymous.threads[0].author.name.starts_with("Reader "));
    assert_eq!(anonymous.threads[0].author.agent.as_deref(), Some("agent"));
    for leak in [r#""bo""#, "bo@", "claude"] {
        assert!(
            !payload.contains(leak),
            "{leak} reaches a link reader: {payload}"
        );
    }

    let reply: Comment = client
        .call(
            "POST",
            &format!("{owner}/{}/comments", thread.id),
            &[("Authorization", &ada)],
            r#"{"body": "It is the release day."}"#,
        )
        .await
        .json();
    let badged: Comment = client
        .call(
            "POST",
            &format!("{link}/{}/comments", thread.id),
            &[("Authorization", &bo)],
            r#"{"body": "Moved it to Monday.", "agent": "fix-dates"}"#,
        )
        .await
        .json();
    assert_eq!(
        badged.author.unwrap().agent.as_deref(),
        Some("fix-dates"),
        "a token writes under the badge it names"
    );
    let unbadged = client
        .call(
            "POST",
            &format!("{link}/{}/comments", thread.id),
            &[("Authorization", &bo)],
            r#"{"body": "x", "agent": " "}"#,
        )
        .await;
    assert_eq!(unbadged.status, 400, "{}", unbadged.body);
    let resolve = client
        .call(
            "PATCH",
            &format!("{link}/{}", thread.id),
            &[("Authorization", &bo)],
            r#"{"resolved": true}"#,
        )
        .await;
    assert_eq!(resolve.status, 200, "the author resolves: {}", resolve.body);
    let edit = client
        .call(
            "PATCH",
            &format!("/api/v1/public/{}/comments/{}", share.slug, reply.id),
            &[("Authorization", &bo)],
            r#"{"body": "mine now"}"#,
        )
        .await;
    assert_eq!(edit.status, 403, "only the author edits");

    let v2 = "# Plan\n\nIntro.\n\nShip it on Friday.\n";
    client
        .call(
            "PUT",
            "/api/v1/documents",
            &[("Authorization", &ada)],
            &push(v2),
        )
        .await;
    let moved: ThreadList = client.get(&link, &[]).await.json();
    assert_eq!(moved.threads[0].anchor.as_ref().unwrap().start_line, 5);
    assert_eq!(moved.document_sha256, sha256_hex(v2.as_bytes()));

    let delete = client
        .call(
            "DELETE",
            &format!("/api/v1/documents/{id}/comments/{}", reply.id),
            &[("Authorization", &ada)],
            "",
        )
        .await;
    assert_eq!(delete.status, 204, "{}", delete.body);

    client
        .call(
            "DELETE",
            &format!("/api/v1/documents/{id}/share"),
            &[("Authorization", &ada)],
            "",
        )
        .await;
    let gone = client.get(&link, &[]).await;
    assert_eq!(gone.status, 404);
    assert!(gone.body.contains("no such document"));
}

/// An open event stream: the names of the events it has sent so far.
struct Events {
    stream: TcpStream,
    seen: String,
}

impl Events {
    fn open(addr: SocketAddr, path: &str, auth: Option<&str>) -> Events {
        let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(5)).unwrap();
        let auth = auth
            .map(|a| format!("Authorization: {a}\r\n"))
            .unwrap_or_default();
        let req = format!(
            "GET {path} HTTP/1.1\r\nHost: {addr}\r\nAccept: text/event-stream\r\n{auth}\r\n"
        );
        stream.write_all(req.as_bytes()).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_millis(100)))
            .unwrap();
        let mut events = Events {
            stream,
            seen: String::new(),
        };
        events.expect("hello");
        events
    }

    /// Waits for the next event called `name`, and forgets everything before it.
    fn expect(&mut self, name: &str) {
        let line = format!("event: {name}\n");
        let deadline = Instant::now() + PATIENCE;
        let mut buf = [0u8; 1024];
        while !self.seen.contains(&line) {
            assert!(
                Instant::now() < deadline,
                "no {name} event; saw {:?}",
                self.seen
            );
            match self.stream.read(&mut buf) {
                Ok(0) => panic!("the stream ended before {name}; saw {:?}", self.seen),
                Ok(n) => self
                    .seen
                    .push_str(&String::from_utf8_lossy(&buf[..n]).replace("\r\n", "\n")),
                Err(_) => {}
            }
        }
        let at = self.seen.find(&line).unwrap() + line.len();
        self.seen.drain(..at);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_owner_hears_a_link_comment_live_and_a_revoked_link_closes_its_streams() {
    use ktrlr_cloud_proto::{DocumentKind, DocumentPush, DocumentPushed, Share};
    use ktrlr_cloud_server::auth::Scope;
    use ktrlr_cloud_server::documents::sha256_hex;

    let dir = tempfile::tempdir().unwrap();
    let server = start(dir.path(), "").await;
    let addr = server.local_addr();
    let client = Client { addr };
    let token = |email: &str| {
        let account = server.store().create_account(email).unwrap();
        let secret = server
            .auth()
            .mint_token(&account.id, "hub", Scope::Push, "")
            .unwrap()
            .0;
        format!("Bearer {secret}")
    };
    let ada = token("ada@example.com");
    let bo = token("bo@example.com");
    let push = |content: &str| {
        serde_json::to_string(&DocumentPush {
            machine: "box".into(),
            project: "shared".into(),
            path: "plan.md".into(),
            kind: DocumentKind::Markdown,
            title: None,
            content: content.into(),
            sha256: sha256_hex(content.as_bytes()),
            project_kind: None,
        })
        .unwrap()
    };
    let v1 = "# Plan\n\nShip it.\n";
    let pushed: DocumentPushed = client
        .call(
            "PUT",
            "/api/v1/documents",
            &[("Authorization", &ada)],
            &push(v1),
        )
        .await
        .json();
    let id = pushed.document.id;
    let share: Share = client
        .call(
            "PUT",
            &format!("/api/v1/documents/{id}/share"),
            &[("Authorization", &ada)],
            "{}",
        )
        .await
        .json();

    let owner_path = format!("/api/v1/documents/{id}/events");
    let link_path = format!("/api/v1/public/{}/events", share.slug);
    let owner_auth = ada.clone();
    let (mut owner, mut anonymous) = tokio::task::spawn_blocking(move || {
        (
            Events::open(addr, &owner_path, Some(&owner_auth)),
            Events::open(addr, &link_path, None),
        )
    })
    .await
    .unwrap();
    assert_eq!(
        client
            .get(&format!("/api/v1/documents/{id}/events"), &[])
            .await
            .status,
        401
    );
    assert_eq!(
        client.get("/api/v1/public/nope/events", &[]).await.status,
        404
    );

    let body = format!(
        r#"{{"document_sha256": "{}", "body": "Looks good."}}"#,
        sha256_hex(v1.as_bytes())
    );
    let made = client
        .call(
            "POST",
            &format!("/api/v1/public/{}/threads", share.slug),
            &[("Authorization", &bo)],
            &body,
        )
        .await;
    assert_eq!(made.status, 201, "{}", made.body);
    let (mut owner, mut anonymous) = tokio::task::spawn_blocking(move || {
        owner.expect("threads");
        anonymous.expect("threads");
        (owner, anonymous)
    })
    .await
    .unwrap();

    client
        .call(
            "PUT",
            "/api/v1/documents",
            &[("Authorization", &ada)],
            &push("# Plan\n\nShip it soon.\n"),
        )
        .await;
    let (owner, mut anonymous) = tokio::task::spawn_blocking(move || {
        owner.expect("document");
        anonymous.expect("document");
        (owner, anonymous)
    })
    .await
    .unwrap();

    client
        .call(
            "DELETE",
            &format!("/api/v1/documents/{id}/share"),
            &[("Authorization", &ada)],
            "",
        )
        .await;
    tokio::task::spawn_blocking(move || anonymous.expect("closed"))
        .await
        .unwrap();
    drop(owner);
}

#[tokio::test(flavor = "multi_thread")]
async fn html_documents_run_only_in_frames_on_the_usercontent_origin() {
    use ktrlr_cloud_proto::{DocumentBody, DocumentKind, DocumentPush, Share, SharedDocument};
    use ktrlr_cloud_server::auth::Scope;
    use ktrlr_cloud_server::documents::sha256_hex;

    const APP: &str = "http://app.test";
    const CONTENT: &str = "content.test:8443";
    let dir = tempfile::tempdir().unwrap();
    // No usercontent origin yet: HTML documents get no frame.
    let server = start(dir.path(), r#", "public_url": "http://app.test""#).await;
    let client = Client {
        addr: server.local_addr(),
    };
    let account = server.store().create_account("ada@example.com").unwrap();
    let (secret, hub_token) = server
        .auth()
        .mint_token(&account.id, "hub", Scope::Push, "")
        .unwrap();
    let ada = format!("Bearer {secret}");
    let push = |path: &str, kind: DocumentKind, content: &str| {
        serde_json::to_string(&DocumentPush {
            machine: "box".into(),
            project: "shared".into(),
            path: path.into(),
            kind,
            title: None,
            content: content.into(),
            sha256: sha256_hex(content.as_bytes()),
            project_kind: None,
        })
        .unwrap()
    };
    let page = "<!doctype html><title>t</title><script>document.title = 'ran'</script>";
    let pushed: ktrlr_cloud_proto::DocumentPushed = client
        .call(
            "PUT",
            "/api/v1/documents",
            &[("Authorization", &ada)],
            &push("page.html", DocumentKind::Html, page),
        )
        .await
        .json();
    let doc_path = format!("/api/v1/documents/{}", pushed.document.id);
    let body: DocumentBody = client
        .get(&doc_path, &[("Authorization", &ada)])
        .await
        .json();
    assert_eq!(body.frame_url, None);

    // The usercontent origin applies live.
    write_config(
        dir.path(),
        &format!(
            r#"{{"listen": "127.0.0.1:0", "policies": {TEAM}, "public_url": "{APP}", "usercontent_url": "http://{CONTENT}"}}"#
        ),
    );
    let mut frame_url = String::new();
    eventually("usercontent_url to apply", async || {
        let body: DocumentBody = client
            .get(&doc_path, &[("Authorization", &ada)])
            .await
            .json();
        frame_url = body.frame_url.unwrap_or_default();
        !frame_url.is_empty()
    })
    .await;
    let raw = frame_url
        .strip_prefix(&format!("http://{CONTENT}"))
        .expect("the frame URL is on the usercontent origin")
        .to_owned();
    assert!(raw.starts_with("/raw/"), "{raw}");

    let from_frame = [("Host", CONTENT), ("Sec-Fetch-Dest", "iframe")];
    let served = client.get(&raw, &from_frame).await;
    assert_eq!(served.status, 200, "{}", served.body);
    // The page as pushed, with the comment bridge's tag at the start of its head.
    let tag_at = served
        .body
        .find("<script src=\"http://content.test:8443/bridge.js?v=")
        .unwrap();
    let tag_end = tag_at + served.body[tag_at..].find("</script>").unwrap() + "</script>".len();
    assert_eq!(
        format!("{}{}", &served.body[..tag_at], &served.body[tag_end..]),
        page
    );
    assert!(served.body[tag_at..tag_end].contains("data-app-origin=\"http://app.test\" defer"));
    let bridge_src = served.body[tag_at..tag_end]
        .split('"')
        .nth(1)
        .unwrap()
        .strip_prefix("http://content.test:8443")
        .unwrap()
        .to_owned();
    let bridge = client
        .get(
            &bridge_src,
            &[("Host", CONTENT), ("Sec-Fetch-Dest", "script")],
        )
        .await;
    assert_eq!(bridge.status, 200);
    assert_eq!(
        bridge.header("content-type"),
        Some("text/javascript; charset=utf-8")
    );
    assert!(bridge.body.contains("ktrlrCommentsTransport"));
    assert!(
        bridge
            .header("cache-control")
            .unwrap()
            .contains("immutable")
    );
    assert_ne!(
        client
            .get(&bridge_src, &[("Sec-Fetch-Dest", "script")])
            .await
            .body,
        bridge.body,
        "the app host does not serve the bridge"
    );
    assert_eq!(
        served.header("content-type"),
        Some("text/html; charset=utf-8")
    );
    let csp = served.header("content-security-policy").unwrap();
    for part in [
        "sandbox allow-scripts;",
        "default-src 'none'",
        "connect-src 'none'",
        "form-action 'none'",
        "frame-ancestors http://app.test",
        "script-src 'unsafe-inline' 'unsafe-eval' http://content.test:8443/bridge.js;",
    ] {
        assert!(csp.contains(part), "{part} missing from {csp}");
    }
    assert!(!csp.contains("allow-same-origin"));
    assert!(
        served
            .header("permissions-policy")
            .unwrap()
            .contains("camera=()")
    );
    assert_eq!(served.header("cache-control"), Some("no-store"));
    assert_eq!(served.header("x-content-type-options"), Some("nosniff"));
    assert_eq!(served.header("set-cookie"), None);

    // Only a frame loads it: not a tab, not a script, not a client that says nothing.
    for dest in [Some("document"), Some("script"), Some("empty"), None] {
        let mut headers = vec![("Host", CONTENT)];
        if let Some(dest) = dest {
            headers.push(("Sec-Fetch-Dest", dest));
        }
        let refused = client.get(&raw, &headers).await;
        assert_eq!(refused.status, 403, "{dest:?}");
        assert!(!refused.body.contains("document.title"));
    }
    // The usercontent host answers nothing else, cookie or token or not; the app host never serves the page.
    for path in ["/", "/api/v1/me", "/healthz", &doc_path] {
        let other = client
            .get(path, &[("Host", CONTENT), ("Authorization", &ada)])
            .await;
        assert_eq!(other.status, 404, "{path}");
    }
    let tampered = format!("{}x", raw.trim_end_matches('/'));
    assert_eq!(client.get(&tampered, &from_frame).await.status, 404);
    let on_app = client.get(&raw, &[("Sec-Fetch-Dest", "iframe")]).await;
    assert!(!on_app.body.contains("document.title = 'ran'"));
    assert!(
        on_app
            .header("content-security-policy")
            .unwrap()
            .contains(&format!("frame-src http://{CONTENT}")),
        "the app may frame the usercontent origin and nothing else"
    );

    // Markdown never gets a frame.
    let md: ktrlr_cloud_proto::DocumentPushed = client
        .call(
            "PUT",
            "/api/v1/documents",
            &[("Authorization", &ada)],
            &push("notes.md", DocumentKind::Markdown, "# hi"),
        )
        .await
        .json();
    let md: DocumentBody = client
        .get(
            &format!("/api/v1/documents/{}", md.document.id),
            &[("Authorization", &ada)],
        )
        .await
        .json();
    assert_eq!(md.frame_url, None);

    // A link's readers get their own frame, which stops when the link is revoked.
    let share: Share = client
        .call(
            "PUT",
            &format!("{doc_path}/share"),
            &[("Authorization", &ada)],
            "{}",
        )
        .await
        .json();
    let shared: SharedDocument = client
        .get(&format!("/api/v1/public/{}", share.slug), &[])
        .await
        .json();
    let link_raw = shared
        .frame_url
        .unwrap()
        .strip_prefix(&format!("http://{CONTENT}"))
        .unwrap()
        .to_owned();
    assert_eq!(client.get(&link_raw, &from_frame).await.status, 200);
    let revoked = client
        .call(
            "DELETE",
            &format!("{doc_path}/share"),
            &[("Authorization", &ada)],
            "",
        )
        .await;
    assert_eq!(revoked.status, 204);
    assert_eq!(client.get(&link_raw, &from_frame).await.status, 404);

    // A push makes a new version: the old frame URL stops, the new one serves the new page.
    let page2 = "<!doctype html><p>v2</p>";
    client
        .call(
            "PUT",
            "/api/v1/documents",
            &[("Authorization", &ada)],
            &push("page.html", DocumentKind::Html, page2),
        )
        .await;
    assert_eq!(client.get(&raw, &from_frame).await.status, 404);
    let body: DocumentBody = client
        .get(&doc_path, &[("Authorization", &ada)])
        .await
        .json();
    let raw2 = body
        .frame_url
        .unwrap()
        .strip_prefix(&format!("http://{CONTENT}"))
        .unwrap()
        .to_owned();
    assert!(
        client
            .get(&raw2, &from_frame)
            .await
            .body
            .ends_with("<p>v2</p>")
    );

    // An owner's frame works only while the session or token that asked for it does (audit M3); a link's frame
    // does not depend on either.
    let frame_path = |url: Option<String>| {
        url.unwrap()
            .strip_prefix(&format!("http://{CONTENT}"))
            .unwrap()
            .to_owned()
    };
    let cookie = sign_in(&server, &client, "ada@example.com").await;
    let body: DocumentBody = client.get(&doc_path, &[("Cookie", &cookie)]).await.json();
    let session_raw = frame_path(body.frame_url);
    assert_eq!(client.get(&session_raw, &from_frame).await.status, 200);
    let share: Share = client
        .call(
            "PUT",
            &format!("{doc_path}/share"),
            &[("Authorization", &ada)],
            "{}",
        )
        .await
        .json();
    let shared: SharedDocument = client
        .get(&format!("/api/v1/public/{}", share.slug), &[])
        .await
        .json();
    let link_raw = frame_path(shared.frame_url);

    let signed_out = client
        .post("/api/v1/auth/sign-out", &[("Cookie", &cookie)], "")
        .await;
    assert!(signed_out.status < 300, "{}", signed_out.body);
    assert_eq!(
        client.get(&session_raw, &from_frame).await.status,
        404,
        "signing out stops the session's frames at once"
    );
    assert_eq!(client.get(&raw2, &from_frame).await.status, 200);
    assert_eq!(client.get(&link_raw, &from_frame).await.status, 200);

    server
        .auth()
        .revoke_token(&account.id, &hub_token.id)
        .unwrap();
    assert_eq!(
        client.get(&raw2, &from_frame).await.status,
        404,
        "revoking the token stops its frames at once"
    );
    assert_eq!(client.get(&link_raw, &from_frame).await.status, 200);
}

#[tokio::test(flavor = "multi_thread")]
async fn html_threads_anchor_in_the_page_text_and_follow_a_push() {
    use ktrlr_cloud_proto::{
        Anchor, DocumentKind, DocumentPush, DocumentPushed, Thread, ThreadCreate, ThreadList,
    };
    use ktrlr_cloud_server::auth::Scope;
    use ktrlr_cloud_server::documents::sha256_hex;

    let dir = tempfile::tempdir().unwrap();
    let server = start(dir.path(), "").await;
    let client = Client {
        addr: server.local_addr(),
    };
    let account = server.store().create_account("ada@example.com").unwrap();
    let secret = server
        .auth()
        .mint_token(&account.id, "hub", Scope::Push, "")
        .unwrap()
        .0;
    let ada = format!("Bearer {secret}");
    let push = async |content: &str| -> DocumentPushed {
        let body = serde_json::to_string(&DocumentPush {
            machine: "box".into(),
            project: "shared".into(),
            path: "plan.html".into(),
            kind: DocumentKind::Html,
            title: None,
            content: content.into(),
            sha256: sha256_hex(content.as_bytes()),
            project_kind: None,
        })
        .unwrap();
        client
            .call(
                "PUT",
                "/api/v1/documents",
                &[("Authorization", &ada)],
                &body,
            )
            .await
            .json()
    };
    let v1 = "<!doctype html>\n<h1>Plan</h1>\n<p>Ship <b>it</b> on Friday.</p>\n<p>Ship it on Friday, again.</p>\n<script>document.body.append('Written by a script')</script>\n";
    let doc = push(v1).await.document;
    let threads = format!("/api/v1/documents/{}/threads", doc.id);
    let create = async |anchor: Anchor| {
        let body = serde_json::to_string(&ThreadCreate {
            document_sha256: sha256_hex(v1.as_bytes()),
            anchor: Some(anchor),
            body: "Which Friday?".into(),
            agent: None,
            person: false,
        })
        .unwrap();
        client
            .call("POST", &threads, &[("Authorization", &ada)], &body)
            .await
    };

    // The page sends the quote and its surroundings; the lines it sends are ignored, the server finds them.
    let made = create(Anchor {
        start_line: 99,
        end_line: 99,
        quote: "Ship it on Friday".into(),
        prefix: "Plan".into(),
        suffix: ".".into(),
        selector: "body > p:nth-of-type(1)".into(),
        tag: "p".into(),
    })
    .await;
    assert_eq!(made.status, 201, "{}", made.body);
    let made: Thread = made.json();
    let anchor = made.anchor.unwrap();
    assert_eq!((anchor.start_line, anchor.end_line), (3, 3));
    assert_eq!(anchor.prefix, "Plan");
    assert_eq!(anchor.selector, "body > p:nth-of-type(1)");
    assert_eq!(anchor.tag, "p");

    // The context picks the second occurrence.
    let second: Thread = create(Anchor {
        quote: "Ship it on Friday".into(),
        suffix: ", again.".into(),
        ..Anchor::default()
    })
    .await
    .json();
    assert_eq!(second.anchor.unwrap().start_line, 4);

    // Text only a script writes is not in the source: no lines to keep, so it is refused.
    let scripted = create(Anchor {
        quote: "Written by a script".into(),
        ..Anchor::default()
    })
    .await;
    assert_eq!(scripted.status, 400, "{}", scripted.body);
    assert!(scripted.body.contains("script"), "{}", scripted.body);

    // A push that moves the text moves the thread, context and all; one that drops it makes it outdated.
    push(&v1.replace(
        "<h1>Plan</h1>\n",
        "<h1>Plan</h1>\n<p>Intro.</p>\n<p>More.</p>\n",
    ))
    .await;
    let list: ThreadList = client
        .get(&threads, &[("Authorization", &ada)])
        .await
        .json();
    let moved = list.threads.iter().find(|t| t.id == made.id).unwrap();
    assert!(!moved.outdated);
    let anchor = moved.anchor.as_ref().unwrap();
    assert_eq!((anchor.start_line, anchor.prefix.as_str()), (5, "Plan"));

    push("<!doctype html>\n<h1>Plan</h1>\n<p>Ship it on Monday.</p>\n").await;
    let list: ThreadList = client
        .get(&threads, &[("Authorization", &ada)])
        .await
        .json();
    assert!(list.threads.iter().all(|t| t.outdated));
}

/// A push token for a new account, and the account's id.
fn push_token(server: &Server, email: &str) -> (String, String) {
    let account = server.store().create_account(email).unwrap();
    let (secret, _) = server
        .auth()
        .mint_token(
            &account.id,
            "hub",
            ktrlr_cloud_server::auth::Scope::Push,
            "",
        )
        .unwrap();
    (format!("Bearer {secret}"), account.id)
}

fn push_body(path: &str, content: &str) -> String {
    serde_json::to_string(&ktrlr_cloud_proto::DocumentPush {
        machine: "box".into(),
        project: "shared".into(),
        path: path.into(),
        kind: ktrlr_cloud_proto::DocumentKind::Markdown,
        title: None,
        content: content.into(),
        sha256: ktrlr_cloud_server::documents::sha256_hex(content.as_bytes()),
        project_kind: None,
    })
    .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_push_past_the_account_quota_answers_413_and_the_quota_reloads_live() {
    let dir = tempfile::tempdir().unwrap();
    let server = start(dir.path(), r#", "quota": {"documents": 2, "bytes": 64}"#).await;
    let client = Client {
        addr: server.local_addr(),
    };
    let (ada, _) = push_token(&server, "ada@example.com");
    let push = |path: &str, content: &str| {
        let (client, ada, body) = (&client, ada.clone(), push_body(path, content));
        async move {
            client
                .call(
                    "PUT",
                    "/api/v1/documents",
                    &[("Authorization", &ada)],
                    &body,
                )
                .await
        }
    };

    assert_eq!(push("a.md", "# a").await.status, 201);
    assert_eq!(push("b.md", "# b").await.status, 201);
    let third = push("c.md", "# c").await;
    assert_eq!(third.status, 413, "{}", third.body);
    assert!(third.body.contains("at most 2 documents"), "{}", third.body);
    // A replacement counts its new size in place of the old one.
    assert_eq!(push("a.md", &"a".repeat(40)).await.status, 200);
    let too_big = push("b.md", &"b".repeat(30)).await;
    assert_eq!(too_big.status, 413, "{}", too_big.body);
    assert!(too_big.body.contains("MiB"), "{}", too_big.body);
    assert_eq!(
        server
            .store()
            .documents(
                &server
                    .store()
                    .account_by_email("ada@example.com")
                    .unwrap()
                    .unwrap()
                    .id,
                &ktrlr_cloud_server::store::PageAt::first(10)
            )
            .unwrap()
            .items
            .len(),
        2,
        "a refused push stores nothing"
    );

    write_config(
        dir.path(),
        &format!(
            r#"{{"listen": "127.0.0.1:0", "policies": {TEAM}, "quota": {{"documents": 3, "bytes": 1000}}}}"#
        ),
    );
    eventually("the larger quota to apply", async || {
        push("c.md", "# c").await.status == 201
    })
    .await;
    assert_eq!(push("d.md", "# d").await.status, 413);

    // A bad quota keeps the last good one.
    write_config(
        dir.path(),
        &format!(r#"{{"listen": "127.0.0.1:0", "policies": {TEAM}, "quota": {{"documents": 0}}}}"#),
    );
    eventually("the bad quota to be refused", async || {
        std::fs::read_to_string(dir.path().join("cloud.error")).is_ok_and(|e| e.contains("quota"))
    })
    .await;
    assert_eq!(server.config().quota.documents, 3);
    assert_eq!(push("d.md", "# d").await.status, 413);
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_flood_of_link_reads_gets_429_for_that_client_only() {
    let dir = tempfile::tempdir().unwrap();
    let server = start(dir.path(), r#", "trusted_proxies": ["127.0.0.1"]"#).await;
    let client = Client {
        addr: server.local_addr(),
    };
    let (ada, account) = push_token(&server, "ada@example.com");
    let pushed: ktrlr_cloud_proto::DocumentPushed = client
        .call(
            "PUT",
            "/api/v1/documents",
            &[("Authorization", &ada)],
            &push_body("plan.md", "# plan"),
        )
        .await
        .json();
    let (share, _) = server
        .store()
        .share_document(&account, &pushed.document.id, None, 0)
        .unwrap()
        .unwrap();
    let read = format!("/api/v1/public/{}", share.slug);
    let threads = format!("/api/v1/public/{}/threads", share.slug);

    // 300 a minute for one client, across the link's document and thread routes. The bucket refills while the
    // flood runs, so the first refusal comes a little after 300; alternating routes shows they share the budget,
    // which alone would take about 600.
    let mut sent = 0;
    let flooded = loop {
        let path = if sent % 2 == 0 { &read } else { &threads };
        let r = client
            .get(path, &[("X-Forwarded-For", "203.0.113.5")])
            .await;
        sent += 1;
        if r.status != 200 {
            break r;
        }
        assert!(sent <= 340, "no 429 after {sent} reads");
    };
    assert_eq!(flooded.status, 429, "{}", flooded.body);
    assert!(
        sent > 300,
        "the first 300 reads go through: refused at {sent}"
    );
    assert!(flooded.header("retry-after").is_some());
    let other = client
        .get(&read, &[("X-Forwarded-For", "203.0.113.6")])
        .await;
    assert_eq!(other.status, 200, "another client keeps its own budget");
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn documents_shares_and_threads_list_in_pages() {
    use ktrlr_cloud_proto::{DocumentList, ShareList, ThreadList};

    let dir = tempfile::tempdir().unwrap();
    let server = start(dir.path(), "").await;
    let client = Client {
        addr: server.local_addr(),
    };
    let (ada, account) = push_token(&server, "ada@example.com");
    let mut ids = Vec::new();
    for path in ["a.md", "b.md", "c.md"] {
        let pushed: ktrlr_cloud_proto::DocumentPushed = client
            .call(
                "PUT",
                "/api/v1/documents",
                &[("Authorization", &ada)],
                &push_body(path, &format!("# {path}")),
            )
            .await
            .json();
        server
            .store()
            .share_document(&account, &pushed.document.id, None, 0)
            .unwrap();
        ids.push(pushed.document);
    }
    let get = |path: String| {
        let (client, ada) = (&client, ada.clone());
        async move { client.get(&path, &[("Authorization", &ada)]).await }
    };
    let after = |cursor: &str| cursor.replace(':', "%3A");

    let first: DocumentList = get("/api/v1/documents?limit=2".into()).await.json();
    assert_eq!(first.documents.len(), 2);
    let next = first.next.expect("a second page");
    let second: DocumentList = get(format!("/api/v1/documents?limit=2&after={}", after(&next)))
        .await
        .json();
    assert_eq!((second.documents.len(), second.next), (1, None));
    let mut seen: Vec<_> = first
        .documents
        .iter()
        .chain(&second.documents)
        .map(|d| d.document.id.clone())
        .collect();
    seen.sort();
    let mut want: Vec<_> = ids.iter().map(|d| d.id.clone()).collect();
    want.sort();
    assert_eq!(seen, want, "every document once");
    let whole: DocumentList = get("/api/v1/documents".into()).await.json();
    assert_eq!((whole.documents.len(), whole.next), (3, None));

    let first: ShareList = get("/api/v1/shares?limit=2".into()).await.json();
    assert_eq!(first.shares.len(), 2);
    let second: ShareList = get(format!(
        "/api/v1/shares?limit=2&after={}",
        after(&first.next.unwrap())
    ))
    .await
    .json();
    assert_eq!((second.shares.len(), second.next), (1, None));

    let doc = &ids[0];
    let thread_path = format!("/api/v1/documents/{}/threads", doc.id);
    for n in 0..3 {
        let made = client
            .call(
                "POST",
                &thread_path,
                &[("Authorization", &ada)],
                &format!(
                    r#"{{"document_sha256": "{}", "body": "note {n}"}}"#,
                    doc.sha256
                ),
            )
            .await;
        assert_eq!(made.status, 201, "{}", made.body);
    }
    let first: ThreadList = get(format!("{thread_path}?limit=2")).await.json();
    assert_eq!(first.threads.len(), 2);
    let second: ThreadList = get(format!(
        "{thread_path}?limit=2&after={}",
        after(&first.next.unwrap())
    ))
    .await
    .json();
    assert_eq!((second.threads.len(), second.next), (1, None));
    // Threads made in the same millisecond order by id, so check the set, not the order.
    let mut bodies: Vec<_> = first
        .threads
        .iter()
        .chain(&second.threads)
        .map(|t| t.comments[0].body.clone())
        .collect();
    bodies.sort();
    assert_eq!(bodies, ["note 0", "note 1", "note 2"], "every thread once");

    for bad in [
        "/api/v1/documents?after=nonsense",
        "/api/v1/shares?after=x.y",
    ] {
        assert_eq!(get(bad.into()).await.status, 400, "{bad}");
    }
    server.stop().await;
}

/// A push from `(machine, project)`, where [`push_body`] always pushes from `box / shared`.
fn push_from(machine: &str, project: &str, path: &str, content: &str) -> String {
    serde_json::to_string(&ktrlr_cloud_proto::DocumentPush {
        machine: machine.into(),
        project: project.into(),
        path: path.into(),
        kind: ktrlr_cloud_proto::DocumentKind::Markdown,
        title: None,
        content: content.into(),
        sha256: ktrlr_cloud_server::documents::sha256_hex(content.as_bytes()),
        project_kind: None,
    })
    .unwrap()
}

/// Enough percent-encoding for the names these tests use.
fn query_value(text: &str) -> String {
    text.replace('%', "%25")
        .replace('/', "%2F")
        .replace(' ', "%20")
        .replace(':', "%3A")
        .replace('+', "%2B")
}

#[tokio::test(flavor = "multi_thread")]
async fn projects_scoped_documents_and_scoped_search_stay_within_one_source() {
    use ktrlr_cloud_proto::{DocumentList, DocumentPushed, ProjectList, SearchHit};

    let dir = tempfile::tempdir().unwrap();
    let server = start(dir.path(), "").await;
    let client = Client {
        addr: server.local_addr(),
    };
    let (ada, account) = push_token(&server, "ada@example.com");
    let (bob, _) = push_token(&server, "bob@example.com");
    // A dot in the project name: the projects cursor must still split where it should.
    let harbour = "acme/harbour.v2";
    let push = |token: String, body: String| {
        let client = &client;
        async move {
            let made = client
                .call(
                    "PUT",
                    "/api/v1/documents",
                    &[("Authorization", &token)],
                    &body,
                )
                .await;
            assert!(made.status == 200 || made.status == 201, "{}", made.body);
            made.json::<DocumentPushed>().document
        }
    };
    let a = push(
        ada.clone(),
        push_from("box", harbour, "a.md", "# alpha tide"),
    )
    .await;
    let b = push(
        ada.clone(),
        push_from("box", harbour, "b.md", "# beta tide"),
    )
    .await;
    let c = push(
        ada.clone(),
        push_from("box", harbour, "plans/c.md", "# gamma tide"),
    )
    .await;
    let laptop = push(
        ada.clone(),
        push_from("laptop", harbour, "a.md", "# alpha tide laptop"),
    )
    .await;
    let notes = push(
        ada.clone(),
        push_from("box", "notes", "n.md", "# tide notes"),
    )
    .await;
    let bobs = push(
        bob.clone(),
        push_from("box", harbour, "a.md", "# tide for bob"),
    )
    .await;

    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    let store = server.store();
    store.share_document(&account, &a.id, None, 0).unwrap();
    // Expired: neither the count nor the listing may show it.
    store.share_document(&account, &b.id, Some(1), 0).unwrap();
    let day_later = now + 24 * 60 * 60 * 1000;
    store
        .share_document(&account, &laptop.id, Some(day_later), now)
        .unwrap();

    let get = |path: String, token: String| {
        let client = &client;
        async move { client.get(&path, &[("Authorization", &token)]).await }
    };

    let listed: ProjectList = get("/api/v1/projects".into(), ada.clone()).await.json();
    let summary: Vec<_> = listed
        .projects
        .iter()
        .map(|p| (p.machine.as_str(), p.project.as_str(), p.documents, p.links))
        .collect();
    assert_eq!(
        summary,
        [
            ("box", harbour, 3, 1),
            ("box", "notes", 1, 0),
            ("laptop", harbour, 1, 1),
        ],
        "one entry per (machine, project), the same project on two machines kept apart"
    );
    assert_eq!(listed.next, None);
    let newest = [&a, &b, &c].map(|d| d.updated_at.clone()).into_iter().max();
    assert_eq!(Some(listed.projects[0].updated_at.clone()), newest);

    let mut paged = Vec::new();
    let mut after = String::new();
    loop {
        let page: ProjectList = get(
            format!("/api/v1/projects?limit=1&after={}", query_value(&after)),
            ada.clone(),
        )
        .await
        .json();
        assert!(page.projects.len() <= 1);
        paged.extend(page.projects);
        match page.next {
            Some(next) => after = next,
            None => break,
        }
    }
    assert_eq!(
        paged, listed.projects,
        "pages walk every source once, in order"
    );

    let theirs: ProjectList = get("/api/v1/projects".into(), bob.clone()).await.json();
    assert_eq!(theirs.projects.len(), 1);
    assert_eq!(
        theirs.projects[0].documents, 1,
        "another account sees only its own"
    );

    let scope = format!("machine=box&project={}", query_value(harbour));
    let first = get(format!("/api/v1/documents?{scope}&limit=2"), ada.clone()).await;
    assert!(
        first.body.contains(r#""link":null"#),
        "a document without a live link says so: {}",
        first.body
    );
    let first: DocumentList = first.json();
    assert_eq!(first.documents.len(), 2);
    let second: DocumentList = get(
        format!(
            "/api/v1/documents?{scope}&limit=2&after={}",
            query_value(&first.next.expect("a second page"))
        ),
        ada.clone(),
    )
    .await
    .json();
    assert_eq!(second.next, None);
    let mut seen: Vec<_> = first
        .documents
        .iter()
        .chain(&second.documents)
        .map(|d| (d.document.id.clone(), d.link.clone()))
        .collect();
    seen.sort_by(|x, y| x.0.cmp(&y.0));
    let mut want = vec![
        (
            a.id.clone(),
            Some(ktrlr_cloud_proto::DocumentLink { expires_at: None }),
        ),
        (b.id.clone(), None),
        (c.id.clone(), None),
    ];
    want.sort_by(|x, y| x.0.cmp(&y.0));
    assert_eq!(
        seen, want,
        "only box's harbour documents, each with its live link"
    );

    let on_laptop: DocumentList = get(
        format!(
            "/api/v1/documents?machine=laptop&project={}",
            query_value(harbour)
        ),
        ada.clone(),
    )
    .await
    .json();
    assert_eq!(on_laptop.documents.len(), 1);
    assert_eq!(on_laptop.documents[0].document.id, laptop.id);
    assert!(
        on_laptop.documents[0]
            .link
            .as_ref()
            .and_then(|l| l.expires_at.as_ref())
            .is_some(),
        "a link that expires says when"
    );
    let by_project: DocumentList = get(
        format!("/api/v1/documents?project={}", query_value(harbour)),
        ada.clone(),
    )
    .await
    .json();
    assert_eq!(
        by_project.documents.len(),
        4,
        "project alone spans machines"
    );
    let everything: DocumentList = get("/api/v1/documents?machine=&project=".into(), ada.clone())
        .await
        .json();
    assert_eq!(everything.documents.len(), 5, "empty values do not narrow");
    assert!(
        everything
            .documents
            .iter()
            .any(|d| d.document.id == notes.id)
    );
    let bobs_list: DocumentList = get(format!("/api/v1/documents?{scope}"), bob.clone())
        .await
        .json();
    let bobs_ids: Vec<_> = bobs_list.documents.iter().map(|d| &d.document.id).collect();
    assert_eq!(
        bobs_ids,
        [&bobs.id],
        "another account's scope holds only its own"
    );

    let ids = |hits: Vec<SearchHit>| {
        let mut ids: Vec<_> = hits.into_iter().map(|h| h.document.id).collect();
        ids.sort();
        ids
    };
    let scoped = get(format!("/api/v1/search?q=tide&{scope}"), ada.clone()).await;
    let mut want = vec![a.id.clone(), b.id.clone(), c.id.clone()];
    want.sort();
    assert_eq!(ids(scoped.json()), want, "search keeps to the project");
    let all = get("/api/v1/search?q=tide".into(), ada.clone()).await;
    assert_eq!(
        all.json::<Vec<SearchHit>>().len(),
        5,
        "without a scope it searches everything"
    );
    let elsewhere = get("/api/v1/search?q=tide&machine=laptop".into(), ada.clone()).await;
    assert_eq!(ids(elsewhere.json()), std::slice::from_ref(&laptop.id));
    let bob_scoped = get(format!("/api/v1/search?q=tide&{scope}"), bob.clone()).await;
    assert_eq!(ids(bob_scoped.json()), std::slice::from_ref(&bobs.id));

    for bad in [
        "/api/v1/projects?after=nonsense",
        "/api/v1/projects?after=zz.626f78",
        "/api/v1/projects?after=626f78.7",
    ] {
        assert_eq!(get(bad.into(), ada.clone()).await.status, 400, "{bad}");
    }
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn signing_out_other_sessions_ends_them_and_keeps_this_one() {
    let dir = tempfile::tempdir().unwrap();
    let server = start(dir.path(), "").await;
    let client = Client {
        addr: server.local_addr(),
    };
    let here = sign_in(&server, &client, "ada@example.com").await;
    let laptop = sign_in(&server, &client, "ada@example.com").await;
    let (token, _) = push_token(&server, "bo@example.com");

    let refused = client
        .call(
            "POST",
            "/api/v1/auth/sign-out-others",
            &[("Authorization", &token)],
            "",
        )
        .await;
    assert_eq!(refused.status, 403, "a token has no sessions to end");
    let ended = client
        .post("/api/v1/auth/sign-out-others", &[("Cookie", &here)], "")
        .await;
    assert_eq!(ended.status, 200, "{}", ended.body);
    assert_eq!(ended.json::<serde_json::Value>()["ended"], 1);
    let status = |cookie: String| {
        let client = &client;
        async move {
            client
                .get("/api/v1/me", &[("Cookie", &cookie)])
                .await
                .status
        }
    };
    assert_eq!(status(here.clone()).await, 200);
    assert_eq!(status(laptop).await, 401);
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn deleting_a_document_takes_its_link_threads_search_row_and_frame_and_frees_quota() {
    use ktrlr_cloud_proto::{
        DocumentBody, DocumentKind, DocumentList, DocumentPush, DocumentPushed, SearchHit, Share,
        ShareList,
    };
    use ktrlr_cloud_server::auth::Scope;
    use ktrlr_cloud_server::documents::sha256_hex;

    const CONTENT: &str = "content.test:8443";
    let dir = tempfile::tempdir().unwrap();
    let server = start(
        dir.path(),
        &format!(
            r#", "public_url": "http://app.test", "usercontent_url": "http://{CONTENT}", "quota": {{"documents": 3, "bytes": 100000}}"#
        ),
    )
    .await;
    let addr = server.local_addr();
    let client = Client { addr };
    let (ada, ada_id) = push_token(&server, "ada@example.com");
    let (bo, _) = push_token(&server, "bo@example.com");
    let reader = format!(
        "Bearer {}",
        server
            .auth()
            .mint_token(&ada_id, "reader", Scope::Read, "")
            .unwrap()
            .0
    );
    let push = |path: &str, kind: DocumentKind, content: &str| {
        let body = serde_json::to_string(&DocumentPush {
            machine: "box".into(),
            project: "shared".into(),
            path: path.into(),
            kind,
            title: None,
            content: content.into(),
            sha256: sha256_hex(content.as_bytes()),
            project_kind: None,
        })
        .unwrap();
        let (client, ada) = (&client, ada.clone());
        async move {
            client
                .call(
                    "PUT",
                    "/api/v1/documents",
                    &[("Authorization", &ada)],
                    &body,
                )
                .await
        }
    };

    let plan = "# Tide plan\n\nWatch the pontoon.\n";
    let doomed: DocumentPushed = push("plan.md", DocumentKind::Markdown, plan).await.json();
    // Same bytes under another path: the blob is shared and must outlive the delete.
    let twin: DocumentPushed = push("copy.md", DocumentKind::Markdown, plan).await.json();
    let page: DocumentPushed = push(
        "page.html",
        DocumentKind::Html,
        "<!doctype html><title>t</title><p>pontoon</p>",
    )
    .await
    .json();
    assert_eq!(
        push("full.md", DocumentKind::Markdown, "# x").await.status,
        413
    );

    let id = doomed.document.id.clone();
    let doc_path = format!("/api/v1/documents/{id}");
    let share: Share = client
        .call(
            "PUT",
            &format!("{doc_path}/share"),
            &[("Authorization", &ada)],
            "{}",
        )
        .await
        .json();
    let thread = client
        .call(
            "POST",
            &format!("{doc_path}/threads"),
            &[("Authorization", &ada)],
            &format!(
                r#"{{"document_sha256": "{}", "body": "Check the cleats."}}"#,
                sha256_hex(plan.as_bytes())
            ),
        )
        .await;
    assert_eq!(thread.status, 201, "{}", thread.body);
    let frame_raw = {
        let body: DocumentBody = client
            .get(
                &format!("/api/v1/documents/{}", page.document.id),
                &[("Authorization", &ada)],
            )
            .await
            .json();
        body.frame_url
            .unwrap()
            .strip_prefix(&format!("http://{CONTENT}"))
            .unwrap()
            .to_owned()
    };
    let from_frame = [("Host", CONTENT), ("Sec-Fetch-Dest", "iframe")];
    assert_eq!(client.get(&frame_raw, &from_frame).await.status, 200);

    let owner_path = format!("{doc_path}/events");
    let link_path = format!("/api/v1/public/{}/events", share.slug);
    let owner_auth = ada.clone();
    let (mut owner, mut anonymous) = tokio::task::spawn_blocking(move || {
        (
            Events::open(addr, &owner_path, Some(&owner_auth)),
            Events::open(addr, &link_path, None),
        )
    })
    .await
    .unwrap();

    // Another account's id reads as a missing one, and a read token cannot delete.
    let stranger = client
        .call("DELETE", &doc_path, &[("Authorization", &bo)], "")
        .await;
    assert_eq!(stranger.status, 404, "{}", stranger.body);
    let read_only = client
        .call("DELETE", &doc_path, &[("Authorization", &reader)], "")
        .await;
    assert_eq!(read_only.status, 403, "{}", read_only.body);
    assert_eq!(client.call("DELETE", &doc_path, &[], "").await.status, 401);
    assert_eq!(
        client
            .get(&doc_path, &[("Authorization", &ada)])
            .await
            .status,
        200
    );
    // A hub asks by path whether the server still holds what it pushed.
    let by_path = "/api/v1/documents?machine=box&project=shared&path=plan.md";
    let held: DocumentList = client.get(by_path, &[("Authorization", &ada)]).await.json();
    assert_eq!(
        held.documents
            .iter()
            .map(|d| d.document.id.as_str())
            .collect::<Vec<_>>(),
        [id.as_str()],
        "the path narrows the listing to one document"
    );

    let deleted = client
        .call("DELETE", &doc_path, &[("Authorization", &ada)], "")
        .await;
    assert_eq!(deleted.status, 204, "{}", deleted.body);
    tokio::task::spawn_blocking(move || {
        owner.expect("closed");
        anonymous.expect("closed");
    })
    .await
    .unwrap();

    assert_eq!(
        client
            .get(&doc_path, &[("Authorization", &ada)])
            .await
            .status,
        404
    );
    assert_eq!(
        client
            .get(&format!("{doc_path}/threads"), &[("Authorization", &ada)])
            .await
            .status,
        404
    );
    assert_eq!(
        client
            .get(&format!("/api/v1/public/{}", share.slug), &[])
            .await
            .status,
        404,
        "the link stops working"
    );
    let shares: ShareList = client
        .get("/api/v1/shares", &[("Authorization", &ada)])
        .await
        .json();
    assert!(shares.shares.is_empty());
    let held: DocumentList = client.get(by_path, &[("Authorization", &ada)]).await.json();
    assert!(
        held.documents.is_empty(),
        "the path finds nothing once it is deleted"
    );
    let hits: Vec<SearchHit> = client
        .get("/api/v1/search?q=pontoon", &[("Authorization", &ada)])
        .await
        .json();
    let mut found: Vec<_> = hits.into_iter().map(|h| h.document.id).collect();
    found.sort();
    let mut want = vec![twin.document.id.clone(), page.document.id.clone()];
    want.sort();
    assert_eq!(found, want, "the search row goes with the document");
    let comments: i64 = server
        .store()
        .with(|c| {
            c.query_row(
                "SELECT (SELECT COUNT(*) FROM threads) + (SELECT COUNT(*) FROM comments)",
                [],
                |r| r.get(0),
            )
        })
        .unwrap();
    assert_eq!(comments, 0, "its threads and comments go");
    let twin_body: DocumentBody = client
        .get(
            &format!("/api/v1/documents/{}", twin.document.id),
            &[("Authorization", &ada)],
        )
        .await
        .json();
    assert_eq!(
        twin_body.content, plan,
        "a blob another document holds stays"
    );
    assert_eq!(
        client
            .call("DELETE", &doc_path, &[("Authorization", &ada)], "")
            .await
            .status,
        404,
        "a second delete finds nothing"
    );

    // The quota counts documents, so the room is back at once.
    assert_eq!(
        push("full.md", DocumentKind::Markdown, "# x").await.status,
        201
    );

    // An HTML document's frame stops serving once the document goes, even with a token minted before.
    let page_path = format!("/api/v1/documents/{}", page.document.id);
    assert_eq!(
        client
            .call("DELETE", &page_path, &[("Authorization", &ada)], "")
            .await
            .status,
        204
    );
    assert_eq!(client.get(&frame_raw, &from_frame).await.status, 404);
    let blobs: i64 = server
        .store()
        .with(|c| c.query_row("SELECT COUNT(*) FROM blobs", [], |r| r.get(0)))
        .unwrap();
    assert_eq!(blobs, 2, "only the blobs that documents still hold stay");
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_push_names_its_project_kind_and_projects_report_it() {
    use ktrlr_cloud_proto::{DocumentPush, ProjectKind, ProjectList};

    let dir = tempfile::tempdir().unwrap();
    let server = start(dir.path(), "").await;
    let client = Client {
        addr: server.local_addr(),
    };
    let (ada, _) = push_token(&server, "ada@example.com");
    let body = |machine: &str, project: &str, content: &str, kind: Option<ProjectKind>| {
        let mut push: DocumentPush =
            serde_json::from_str(&push_from(machine, project, "a.md", content)).unwrap();
        push.project_kind = kind;
        serde_json::to_string(&push).unwrap()
    };
    let put = |body: String| {
        let client = &client;
        let ada = ada.clone();
        async move {
            client
                .call(
                    "PUT",
                    "/api/v1/documents",
                    &[("Authorization", &ada)],
                    &body,
                )
                .await
        }
    };
    let pushes = [
        ("box", "acme/harbour", Some(ProjectKind::Repo)),
        ("laptop", "workspaces/home", Some(ProjectKind::Workspace)),
        ("box", "shared", Some(ProjectKind::Shared)),
        ("laptop", "personal", Some(ProjectKind::Personal)),
        ("old-box", "acme/harbour", None),
    ];
    for (machine, project, kind) in pushes {
        let made = put(body(machine, project, "# one", kind)).await;
        assert_eq!(made.status, 201, "{}", made.body);
    }
    let projects = || async {
        let list: ProjectList = client
            .get("/api/v1/projects", &[("Authorization", &ada)])
            .await
            .json();
        list.projects
            .into_iter()
            .map(|p| (p.machine, p.project, p.kind))
            .collect::<Vec<_>>()
    };
    let listed = projects().await;
    for (machine, project, kind) in pushes {
        assert!(
            listed.contains(&(machine.into(), project.into(), kind)),
            "{machine} {project}: {listed:?}"
        );
    }
    let raw: serde_json::Value = client
        .get("/api/v1/projects", &[("Authorization", &ada)])
        .await
        .json();
    let old = raw["projects"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["machine"] == "old-box")
        .unwrap();
    assert!(old.get("kind").is_none(), "no kind, no key: {old}");

    // The same content again with a kind: the kind fills in, and the version stays.
    let again = put(body(
        "old-box",
        "acme/harbour",
        "# one",
        Some(ProjectKind::Repo),
    ))
    .await;
    assert_eq!(again.status, 200, "{}", again.body);
    let pushed: ktrlr_cloud_proto::DocumentPushed = again.json();
    assert_eq!((pushed.changed, pushed.document.version), (false, 1));
    assert!(projects().await.contains(&(
        "old-box".into(),
        "acme/harbour".into(),
        Some(ProjectKind::Repo)
    )));

    // A push without a kind keeps the one the document has.
    put(body("box", "shared", "# two", None)).await;
    assert!(
        projects()
            .await
            .contains(&("box".into(), "shared".into(), Some(ProjectKind::Shared)))
    );

    let mut unknown: serde_json::Value =
        serde_json::from_str(&push_from("box", "x/y", "a.md", "# one")).unwrap();
    unknown["project_kind"] = "monorepo".into();
    let refused = put(unknown.to_string()).await;
    assert_eq!(refused.status, 400, "{}", refused.body);
    assert!(refused.body.contains("monorepo"), "{}", refused.body);
    server.stop().await;
}
