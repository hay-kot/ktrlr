use std::{io::Read as _, time::Duration};

use rquickjs::{
    Ctx, Exception, FromJs, Function, IntoJs, Object, Promise, Result, TypedArray, Value,
    function::{Func, Opt},
};

use super::super::{host, scheduler};

const MAX_BODY_BYTES: u64 = 8 * 1024 * 1024;
const MAX_REDIRECTS: usize = 10;
const TIMEOUT: Duration = Duration::from_secs(30);

pub(super) fn install(ctx: &Ctx<'_>) -> Result<()> {
    ctx.globals().set("fetch", Func::from(fetch))
}

fn fetch<'js>(ctx: Ctx<'js>, url: String, options: Opt<FetchOptions>) -> Result<Promise<'js>> {
    let initial = reqwest::Url::parse(&url).map_err(|error| Exception::throw_type(&ctx, &format!("invalid fetch URL: {error}")))?;
    let options = options.0.unwrap_or_default();
    let capabilities = host::capabilities();
    authorize_request(&capabilities, &options.method, &initial).map_err(|error| Exception::throw_type(&ctx, &error))?;

    #[cfg(test)]
    let injected_client = crate::scope::current_runtime().and_then(|runtime| runtime.test_http_client());
    #[cfg(not(test))]
    let injected_client = None;

    scheduler::blocking(&ctx, "fetch(url, options)", move || request(capabilities, initial, options, injected_client))
}

/// The intentionally small, data-only request surface. It keeps HTTP traffic
/// capability-gated while allowing OAuth form exchanges and authenticated reads.
struct FetchOptions {
    method: reqwest::Method,
    headers: reqwest::header::HeaderMap,
    body: Vec<u8>,
}

impl Default for FetchOptions {
    fn default() -> Self {
        Self { method: reqwest::Method::GET, headers: reqwest::header::HeaderMap::new(), body: Vec::new() }
    }
}

impl<'js> FromJs<'js> for FetchOptions {
    fn from_js(ctx: &Ctx<'js>, value: Value<'js>) -> Result<Self> {
        if value.is_null() || value.is_undefined() {
            return Ok(Self::default());
        }
        let Some(object) = value.into_object() else {
            return Err(Exception::throw_type(ctx, "fetch(url, options) expects an object with method, headers and/or body"));
        };
        for key in object.keys::<String>() {
            let key = key?;
            if !matches!(key.as_str(), "method" | "headers" | "body") {
                return Err(Exception::throw_type(ctx, &format!("unknown option `{key}` for fetch(url, options); expected method, headers or body")));
            }
        }

        let method = match object.get::<_, Option<String>>("method")? {
            None => reqwest::Method::GET,
            Some(method) => parse_method(ctx, &method)?,
        };
        let headers = parse_headers(ctx, object.get("headers")?)?;
        let body = parse_body(ctx, object.get("body")?)?;
        Ok(Self { method, headers, body })
    }
}

/// Any method the capability policy is willing to grant.
///
/// This is a token check rather than a list. What may be sent, to which host,
/// on which path, is `Capabilities::may_request`'s decision and it already
/// takes the method -- a second list here would be a second policy to keep in
/// step with the first, and the way that goes wrong is a grant that cannot be
/// exercised. So a method that is a method is parsed, and refusing it stays
/// where refusing belongs.
///
/// What is refused here is a string that is not an HTTP method at all: an
/// empty field, a space, a quote. `Method::from_bytes` is exactly that judge.
/// Known methods are upper-cased on the way through, as `fetch` does.
fn parse_method(ctx: &Ctx<'_>, method: &str) -> Result<reqwest::Method> {
    reqwest::Method::from_bytes(method.to_ascii_uppercase().as_bytes()).map_err(|_| Exception::throw_type(ctx, &format!("fetch(url, options).method `{method}` is not an HTTP method")))
}

fn parse_headers<'js>(ctx: &Ctx<'js>, value: Value<'js>) -> Result<reqwest::header::HeaderMap> {
    if value.is_null() || value.is_undefined() {
        return Ok(reqwest::header::HeaderMap::new());
    }
    let Some(object) = value.into_object() else {
        return Err(Exception::throw_type(ctx, "fetch(url, options).headers expects a plain object of string values"));
    };

    let mut headers = reqwest::header::HeaderMap::new();
    for entry in object.props::<String, Value>() {
        let (name, value) = entry?;
        if prohibited_header(&name) {
            return Err(Exception::throw_type(ctx, &format!("fetch(url, options).headers may not set `{name}`")));
        }
        let name = reqwest::header::HeaderName::from_bytes(name.as_bytes()).map_err(|_| Exception::throw_type(ctx, "fetch(url, options).headers has an invalid header name"))?;
        let value = String::from_js(ctx, value).map_err(|_| Exception::throw_type(ctx, "fetch(url, options).headers expects string header values"))?;
        let value = reqwest::header::HeaderValue::from_str(&value).map_err(|_| Exception::throw_type(ctx, "fetch(url, options).headers has an invalid header value"))?;
        headers.append(name, value);
    }
    Ok(headers)
}

fn prohibited_header(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "host" | "content-length" | "connection" | "expect" | "proxy-authenticate" | "proxy-authorization" | "te" | "trailer" | "transfer-encoding" | "upgrade"
    )
}

fn parse_body<'js>(ctx: &Ctx<'js>, value: Value<'js>) -> Result<Vec<u8>> {
    if value.is_null() || value.is_undefined() {
        return Ok(Vec::new());
    }
    if value.is_string() {
        return limited_body(ctx, String::from_js(ctx, value)?.into_bytes());
    }
    let bytes = TypedArray::<u8>::from_js(ctx, value).map_err(|_| Exception::throw_type(ctx, "fetch(url, options).body expects a string or Uint8Array"))?;
    let bytes = bytes.as_bytes().ok_or_else(|| Exception::throw_type(ctx, "fetch(url, options).body received a detached Uint8Array"))?;
    limited_body(ctx, bytes.to_vec())
}

fn limited_body<'js>(ctx: &Ctx<'js>, body: Vec<u8>) -> Result<Vec<u8>> {
    if body.len() as u64 > MAX_BODY_BYTES {
        return Err(Exception::throw_range(ctx, &format!("fetch request body exceeded the {MAX_BODY_BYTES} byte limit")));
    }
    Ok(body)
}

fn authorize_request(capabilities: &crate::Capabilities, method: &reqwest::Method, url: &reqwest::Url) -> std::result::Result<(), String> {
    let host_name = url.host_str().unwrap_or_default().to_ascii_lowercase();
    if capabilities.may_request(url.scheme(), &host_name, url.port(), method.as_str(), url.path()) {
        Ok(())
    } else {
        Err(format!("HTTP request {} {} is not granted; add it to capabilities.network.hosts or capabilities.network.http", method, url))
    }
}

fn request(capabilities: crate::Capabilities, mut url: reqwest::Url, options: FetchOptions, injected_client: Option<reqwest::blocking::Client>) -> std::result::Result<FetchResponse, String> {
    let client = match injected_client {
        Some(client) => client,
        None => client_builder().build().map_err(|error| format!("creating HTTP client failed: {error}"))?,
    };

    let mut method = options.method;
    let mut headers = options.headers;
    let mut body = options.body;
    for _ in 0..=MAX_REDIRECTS {
        let response = client.request(method.clone(), url.clone()).headers(headers.clone()).body(body.clone()).send().map_err(|error| format!("fetching {url} failed: {error}"))?;
        if follows_location(response.status()) {
            let location = response
                .headers()
                .get(reqwest::header::LOCATION)
                .ok_or_else(|| format!("redirect from {url} has no Location header"))?
                .to_str()
                .map_err(|error| format!("redirect from {url} has an invalid Location: {error}"))?;
            let next = url.join(location).map_err(|error| format!("redirect from {url} is invalid: {error}"))?;
            rewrite_redirect_request(response.status(), &mut method, &mut headers, &mut body);
            authorize_redirect(&capabilities, &method, &url, &next, &headers)?;
            url = next;
            continue;
        }

        let status = response.status().as_u16();
        let final_url = response.url().to_string();
        let mut bytes = Vec::new();
        response.take(MAX_BODY_BYTES + 1).read_to_end(&mut bytes).map_err(|error| format!("reading response from {final_url} failed: {error}"))?;
        if bytes.len() as u64 > MAX_BODY_BYTES {
            return Err(format!("response body from {final_url} exceeded the {MAX_BODY_BYTES} byte limit"));
        }
        return Ok(FetchResponse { status, url: final_url, body: String::from_utf8_lossy(&bytes).into_owned() });
    }
    Err(format!("fetch exceeded the {MAX_REDIRECTS} redirect limit"))
}

fn follows_location(status: reqwest::StatusCode) -> bool {
    matches!(
        status,
        reqwest::StatusCode::MOVED_PERMANENTLY | reqwest::StatusCode::FOUND | reqwest::StatusCode::SEE_OTHER | reqwest::StatusCode::TEMPORARY_REDIRECT | reqwest::StatusCode::PERMANENT_REDIRECT
    )
}

fn rewrite_redirect_request(status: reqwest::StatusCode, method: &mut reqwest::Method, headers: &mut reqwest::header::HeaderMap, body: &mut Vec<u8>) {
    let becomes_get = ((status == reqwest::StatusCode::MOVED_PERMANENTLY || status == reqwest::StatusCode::FOUND) && *method == reqwest::Method::POST)
        || (status == reqwest::StatusCode::SEE_OTHER && *method != reqwest::Method::HEAD);
    if becomes_get {
        *method = reqwest::Method::GET;
        body.clear();
        headers.remove(reqwest::header::CONTENT_LENGTH);
        headers.remove(reqwest::header::CONTENT_TYPE);
    }
}

fn client_builder() -> reqwest::blocking::ClientBuilder {
    super::tls::install_provider();
    reqwest::blocking::Client::builder().timeout(TIMEOUT).redirect(reqwest::redirect::Policy::none())
}

#[cfg(test)]
pub(super) fn direct_test_client() -> std::result::Result<reqwest::blocking::Client, reqwest::Error> {
    client_builder().no_proxy().build()
}

fn authorize_redirect(
    capabilities: &crate::Capabilities,
    method: &reqwest::Method,
    current: &reqwest::Url,
    next: &reqwest::Url,
    headers: &reqwest::header::HeaderMap,
) -> std::result::Result<(), String> {
    authorize_request(capabilities, method, next).map_err(|error| format!("redirect target refused: {error}"))?;
    if current.scheme() == "https" && next.scheme() != "https" {
        return Err(format!("redirect from {current} to {next} refused because it is an HTTPS downgrade"));
    }
    if *method != reqwest::Method::GET && !same_origin(current, next) {
        return Err(format!("cross-origin redirect from {current} to {next} refused because it would replay a {method} request"));
    }
    if headers.contains_key(reqwest::header::AUTHORIZATION) && !same_origin(current, next) {
        return Err(format!("cross-origin redirect from {current} to {next} refused because the request carries Authorization"));
    }
    if !headers.is_empty() && !same_origin(current, next) {
        return Err(format!("cross-origin redirect from {current} to {next} refused because caller-supplied request headers would be replayed"));
    }
    Ok(())
}

/// An origin includes the scheme and effective port as well as the host. A
/// bearer credential may follow a same-origin redirect, never a cross-origin
/// one, even when both hosts are individually capability-granted.
fn same_origin(left: &reqwest::Url, right: &reqwest::Url) -> bool {
    left.scheme() == right.scheme()
        && left.host_str().is_some_and(|host| right.host_str().is_some_and(|other| host.eq_ignore_ascii_case(other)))
        && left.port_or_known_default() == right.port_or_known_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_location_redirect_statuses_are_followed() {
        for status in
            [reqwest::StatusCode::MOVED_PERMANENTLY, reqwest::StatusCode::FOUND, reqwest::StatusCode::SEE_OTHER, reqwest::StatusCode::TEMPORARY_REDIRECT, reqwest::StatusCode::PERMANENT_REDIRECT]
        {
            assert!(follows_location(status), "status {status}");
        }
        for status in [reqwest::StatusCode::MULTIPLE_CHOICES, reqwest::StatusCode::NOT_MODIFIED, reqwest::StatusCode::USE_PROXY] {
            assert!(!follows_location(status), "status {status}");
        }
    }

    #[test]
    fn redirect_statuses_apply_fetch_method_and_body_rewrites() {
        for (status, initial, expected) in [
            (reqwest::StatusCode::MOVED_PERMANENTLY, reqwest::Method::POST, reqwest::Method::GET),
            (reqwest::StatusCode::FOUND, reqwest::Method::POST, reqwest::Method::GET),
            (reqwest::StatusCode::SEE_OTHER, reqwest::Method::PUT, reqwest::Method::GET),
            (reqwest::StatusCode::TEMPORARY_REDIRECT, reqwest::Method::POST, reqwest::Method::POST),
            (reqwest::StatusCode::PERMANENT_REDIRECT, reqwest::Method::POST, reqwest::Method::POST),
        ] {
            let mut method = initial;
            let mut headers = reqwest::header::HeaderMap::new();
            headers.insert(reqwest::header::CONTENT_TYPE, reqwest::header::HeaderValue::from_static("application/json"));
            let mut body = b"side effect".to_vec();

            rewrite_redirect_request(status, &mut method, &mut headers, &mut body);

            assert_eq!(method, expected, "status {status}");
            if method == reqwest::Method::GET {
                assert!(body.is_empty());
                assert!(!headers.contains_key(reqwest::header::CONTENT_TYPE));
            } else {
                assert!(!body.is_empty());
                assert!(headers.contains_key(reqwest::header::CONTENT_TYPE));
            }
        }
    }

    #[test]
    fn a_redirect_is_refused_when_it_would_carry_the_request_somewhere_unsafe() {
        let hosts = |hosts: &[&str]| crate::Capabilities::new().network_hosts(hosts.iter().map(|host| (*host).to_owned()));
        let http_rule = crate::Capabilities::new().http_requests([crate::HttpRequestGrant::new("api.example.test", ["GET"], ["/allowed"], std::iter::empty::<&str>())]);
        let get = reqwest::Method::GET;
        let post = reqwest::Method::POST;
        let cases: [(&str, crate::Capabilities, &reqwest::Method, &str, &str, Option<(&'static str, &'static str)>, &[&str]); 5] = [
            (
                "authorization never crosses origins",
                hosts(&["api.example.test", "login.example.test"]),
                &get,
                "https://api.example.test/v1/quote",
                "https://login.example.test/continue",
                Some(("authorization", "Bearer secret")),
                &["cross-origin redirect"],
            ),
            ("HTTPS never downgrades to plain HTTP", hosts(&["api.example.test"]), &get, "https://api.example.test/start", "http://api.example.test/continue", None, &["HTTPS downgrade"]),
            (
                "a POST body stays on its origin",
                hosts(&["api.example.test", "login.example.test"]),
                &post,
                "https://api.example.test/token",
                "https://login.example.test/token",
                None,
                &["POST", "cross-origin"],
            ),
            (
                "caller-supplied headers stay on their origin",
                hosts(&["api.example.test", "cdn.example.test"]),
                &get,
                "https://api.example.test/data",
                "https://cdn.example.test/data",
                Some(("x-api-key", "secret")),
                &["request headers"],
            ),
            ("the redirect path needs its own HTTP rule", http_rule, &get, "https://api.example.test/allowed", "https://api.example.test/admin", None, &["HTTP request"]),
        ];
        for (case, capabilities, method, current, next, header, expected) in cases {
            let current = reqwest::Url::parse(current).expect("URL");
            let next = reqwest::Url::parse(next).expect("URL");
            let mut headers = reqwest::header::HeaderMap::new();
            if let Some((name, value)) = header {
                headers.insert(reqwest::header::HeaderName::from_static(name), reqwest::header::HeaderValue::from_static(value));
            }

            let error = authorize_redirect(&capabilities, method, &current, &next, &headers).expect_err(case);
            for text in expected {
                assert!(error.contains(text), "{case}: {error}");
            }
        }
    }

    #[test]
    fn an_http_rule_allows_only_its_method_scheme_effective_port_and_path() {
        let exact_path = crate::Capabilities::new().http_requests([crate::HttpRequestGrant::new("api.example.test", ["GET"], ["/v1/read/profile"], std::iter::empty::<&str>())]);
        let path_prefix = crate::Capabilities::new().http_requests([crate::HttpRequestGrant::new("api.example.test", ["GET"], std::iter::empty::<&str>(), ["/v1/account"])]);
        let get = reqwest::Method::GET;
        let post = reqwest::Method::POST;
        for (capabilities, method, url, allowed) in [
            (&exact_path, &get, "https://api.example.test/v1/read/profile", true),
            (&exact_path, &post, "https://api.example.test/v1/read/profile", false),
            (&exact_path, &post, "https://api.example.test/v1/write/item", false),
            (&path_prefix, &get, "https://api.example.test/v1/account/profile", true),
            (&path_prefix, &get, "http://api.example.test/v1/account/profile", false),
            (&path_prefix, &get, "https://api.example.test:8443/v1/account/profile", false),
            (&path_prefix, &get, "https://api.example.test/v1/accounts-delete", false),
        ] {
            let url = reqwest::Url::parse(url).expect("URL");
            assert_eq!(authorize_request(capabilities, method, &url).is_ok(), allowed, "{method} {url}");
        }
    }

    #[test]
    fn origin_comparison_includes_scheme_host_and_effective_port() {
        let origin = reqwest::Url::parse("https://api.example.test:443/v1/quote").expect("URL");
        for (candidate, expected) in
            [("https://api.example.test/next", true), ("http://api.example.test/next", false), ("https://other.example.test/next", false), ("https://api.example.test:8443/next", false)]
        {
            assert_eq!(same_origin(&origin, &reqwest::Url::parse(candidate).expect("URL")), expected, "{candidate}");
        }
    }
}

struct FetchResponse {
    status: u16,
    url: String,
    body: String,
}

impl<'js> IntoJs<'js> for FetchResponse {
    fn into_js(self, ctx: &Ctx<'js>) -> Result<Value<'js>> {
        let response = Object::new(ctx.clone())?;
        response.set("status", self.status)?;
        response.set("ok", (200..300).contains(&self.status))?;
        response.set("url", self.url)?;
        let text = self.body;
        let text_method = text.clone();
        response.set(
            "text",
            Func::from(move |ctx: Ctx<'js>| -> Result<Promise<'js>> {
                let (promise, resolve, _) = Promise::new(&ctx)?;
                resolve.call::<_, ()>((text_method.clone(),))?;
                Ok(promise)
            }),
        )?;
        response.set(
            "json",
            Func::from(move |ctx: Ctx<'js>| -> Result<Promise<'js>> {
                let (promise, resolve, reject) = Promise::new(&ctx)?;
                let json: Object = ctx.globals().get("JSON")?;
                let parse: Function = json.get("parse")?;
                match parse.call::<_, Value>((text.clone(),)) {
                    Ok(value) => resolve.call::<_, ()>((value,))?,
                    Err(rquickjs::Error::Exception) => {
                        reject.call::<_, ()>((ctx.catch(),))?;
                    }
                    Err(error) => return Err(error),
                }
                Ok(promise)
            }),
        )?;
        Ok(response.into_value())
    }
}
