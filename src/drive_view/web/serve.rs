//! The `ktrlr-drive:` scheme a web view loads its document and the files beside it from. Nothing
//! here touches the platform: the macOS surface hands each request's URL to `document_path`, runs
//! `respond` on the background executor and writes the reply back.
//!
//! Every byte comes from `drive.file`, so a document on another machine loads like a local one.
//! The surface binds a project when it is made, so a page reaches only the files of its own project.

use std::collections::HashSet;

use super::super::data::{Backend, FileError};

pub const SCHEME: &str = "ktrlr-drive";

/// The only host answered: the open project's files. V16 can add a second one for assets built
/// into the app; every other host is refused until then.
const DOCUMENT_HOST: &str = "doc";

/// Hive's `DocumentCSP` with `ktrlr-drive:` added to the sources a document's own files use.
/// `connect-src` stays https only, so a script cannot `fetch` other files of the project.
pub const CSP: &str = "default-src 'none'; script-src 'unsafe-inline' https: ktrlr-drive:; style-src 'unsafe-inline' https: ktrlr-drive:; img-src data: https: ktrlr-drive:; font-src data: https: ktrlr-drive:; media-src data: https: ktrlr-drive:; connect-src https:; frame-src 'none'; form-action 'none'; base-uri 'none'";

/// The URL a document loads from, each segment of its project path percent-encoded.
pub fn document_url(path: &str) -> String {
    let segments: Vec<String> = path.split('/').map(encode_segment).collect();
    format!("{SCHEME}://{DOCUMENT_HOST}/{}", segments.join("/"))
}

/// The project path a `ktrlr-drive:` URL names, or None for any other URL and any other host.
/// A query and a fragment are not part of the path.
pub fn document_path(url: &str) -> Option<String> {
    let (scheme, rest) = url.split_once("://")?;
    if !scheme.eq_ignore_ascii_case(SCHEME) {
        return None;
    }
    let rest = rest.split(['?', '#']).next().unwrap_or_default();
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    request_path(host, &decode(path)?).ok()
}

/// The project path for a request's `host` and decoded `path`, or the status that refuses it.
pub fn request_path(host: &str, path: &str) -> Result<String, u16> {
    if !host.eq_ignore_ascii_case(DOCUMENT_HOST) {
        return Err(404);
    }
    let path = path.strip_prefix('/').unwrap_or(path);
    // The URL parser folds `..` before a request gets here, and `drive.file` refuses it too.
    if path.is_empty() || path.split('/').any(|segment| segment == "..") {
        return Err(400);
    }
    Ok(path.to_owned())
}

#[derive(Debug, PartialEq)]
pub struct Response {
    pub status: u16,
    pub headers: Vec<(&'static str, String)>,
    pub body: Vec<u8>,
}

/// The answer for `path` of `project`. A refused request is an answer, not a failure of the
/// task, so a page shows a broken image instead of an error page.
pub fn respond(backend: &dyn Backend, project: &str, path: &str) -> Response {
    match backend.file(project, path) {
        Ok(file) => response(200, &file.mime, file.bytes),
        Err(FileError::NotFound(_)) => refusal(404),
        Err(FileError::Invalid(_)) => refusal(403),
        Err(FileError::Unavailable(_)) => refusal(502),
    }
}

/// An empty answer with `status`, for a request that never reached the daemon.
pub fn refusal(status: u16) -> Response {
    response(status, "text/plain; charset=utf-8", Vec::new())
}

fn response(status: u16, mime: &str, body: Vec<u8>) -> Response {
    let headers = vec![
        ("Content-Type", mime.to_owned()),
        ("Content-Length", body.len().to_string()),
        ("Content-Security-Policy", CSP.to_owned()),
        ("Cache-Control", "no-store".to_owned()),
        ("X-Content-Type-Options", "nosniff".to_owned()),
        ("Referrer-Policy", "no-referrer".to_owned()),
    ];
    Response {
        status,
        headers,
        body,
    }
}

/// The scheme tasks a web view has open. WebKit raises an Objective-C exception, an abort across
/// FFI, when a task it stopped is answered, so an answer checks `finish` first.
#[derive(Default)]
pub struct Tasks {
    open: HashSet<u64>,
    next: u64,
}

impl Tasks {
    pub fn start(&mut self) -> u64 {
        self.next += 1;
        self.open.insert(self.next);
        self.next
    }

    pub fn stop(&mut self, id: u64) {
        self.open.remove(&id);
    }

    /// True once per id, and only for a task that was not stopped.
    pub fn finish(&mut self, id: u64) -> bool {
        self.open.remove(&id)
    }
}

const UNRESERVED: &[u8] = b"-._~";

fn encode_segment(segment: &str) -> String {
    let mut out = String::with_capacity(segment.len());
    for byte in segment.bytes() {
        if byte.is_ascii_alphanumeric() || UNRESERVED.contains(&byte) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn decode(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = text.get(i + 1..i + 3)?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drive_view::data::{
        Document, Entry, FileBytes, Moved, Projects, ReadError, WriteError,
    };

    struct Files(Result<FileBytes, FileError>);

    impl Backend for Files {
        fn projects(&self) -> Result<Projects, String> {
            Ok(Projects::default())
        }
        fn list(&self, _: &str) -> Result<Vec<Entry>, String> {
            Ok(Vec::new())
        }
        fn read(&self, _: &str, _: &str) -> Result<Document, ReadError> {
            Err(ReadError::Other("not used".into()))
        }
        fn file(&self, _: &str, _: &str) -> Result<FileBytes, FileError> {
            self.0.clone()
        }
        fn mkdir(&self, _: &str, _: &str) -> Result<Vec<String>, WriteError> {
            unreachable!("the page server never writes")
        }
        fn move_to(&self, _: &str, _: &str, _: &str, _: bool) -> Result<Moved, WriteError> {
            unreachable!("the page server never writes")
        }
        fn delete(&self, _: &str, _: &str) -> Result<(), WriteError> {
            unreachable!("the page server never writes")
        }
    }

    fn header<'a>(response: &'a Response, name: &str) -> Option<&'a str> {
        response
            .headers
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, v)| v.as_str())
    }

    #[test]
    fn only_the_document_host_is_answered() {
        assert_eq!(
            request_path("doc", "/plans/x.html"),
            Ok("plans/x.html".into())
        );
        assert_eq!(request_path("bundle", "/mermaid.js"), Err(404));
        assert_eq!(request_path("doc", "/"), Err(400));
        assert_eq!(request_path("doc", ""), Err(400));
        assert_eq!(request_path("doc", "/a/../b"), Err(400));
        assert_eq!(
            request_path("doc", "/my notes/a b.png"),
            Ok("my notes/a b.png".into()),
            "a decoded space stays"
        );
    }

    #[test]
    fn a_document_url_encodes_each_segment_and_reads_back() {
        let path = "plans/my notes/a#b?c%d é.html";
        let url = document_url(path);
        assert_eq!(
            url,
            "ktrlr-drive://doc/plans/my%20notes/a%23b%3Fc%25d%20%C3%A9.html"
        );
        assert_eq!(document_path(&url).as_deref(), Some(path));
    }

    #[test]
    fn a_url_names_a_path_without_its_query_or_fragment() {
        assert_eq!(
            document_path("ktrlr-drive://doc/x.html#top").as_deref(),
            Some("x.html")
        );
        assert_eq!(
            document_path("ktrlr-drive://doc/x.html?v=2#top").as_deref(),
            Some("x.html")
        );
        assert_eq!(
            document_path("KTRLR-DRIVE://doc/x.html").as_deref(),
            Some("x.html")
        );
        assert_eq!(document_path("ktrlr-drive://other/x.html"), None);
        assert_eq!(document_path("ktrlr-drive://doc/"), None);
        assert_eq!(document_path("https://doc/x.html"), None);
        assert_eq!(
            document_path("ktrlr-drive://doc/%ZZ"),
            None,
            "a broken escape names nothing"
        );
        assert_eq!(
            document_path("ktrlr-drive://doc/%FF.html"),
            None,
            "bytes that are not UTF-8 name nothing"
        );
    }

    #[test]
    fn a_reply_maps_to_a_status_and_every_response_carries_the_sandbox_headers() {
        let ok = Files(Ok(FileBytes {
            bytes: vec![1, 2, 3],
            mime: "image/png".into(),
            modified: String::new(),
        }));
        let answer = respond(&ok, "local/drive/p", "a.png");
        assert_eq!(
            (
                answer.status,
                answer.body.as_slice(),
                header(&answer, "Content-Type")
            ),
            (200, &[1u8, 2, 3][..], Some("image/png"))
        );
        assert_eq!(header(&answer, "Content-Length"), Some("3"));

        let cases = [
            (FileError::NotFound("x".into()), 404),
            (FileError::Invalid("x".into()), 403),
            (FileError::Unavailable("x".into()), 502),
        ];
        for (error, status) in cases {
            let answer = respond(&Files(Err(error)), "local/drive/p", "a.png");
            assert_eq!((answer.status, answer.body.is_empty()), (status, true));
        }

        for answer in [
            answer,
            refusal(404),
            respond(&Files(Err(FileError::NotFound("x".into()))), "p", "a"),
        ] {
            assert_eq!(header(&answer, "Content-Security-Policy"), Some(CSP));
            assert_eq!(header(&answer, "Cache-Control"), Some("no-store"));
            assert_eq!(header(&answer, "X-Content-Type-Options"), Some("nosniff"));
            assert_eq!(header(&answer, "Referrer-Policy"), Some("no-referrer"));
        }
    }

    #[test]
    fn the_policy_keeps_a_page_to_https_and_its_own_files() {
        assert!(!CSP.contains("'self'") && !CSP.contains("file:") && !CSP.contains("http:"));
        assert!(
            CSP.contains("connect-src https:;"),
            "a script cannot fetch the project's other files"
        );
        assert!(
            CSP.contains("frame-src 'none'")
                && CSP.contains("form-action 'none'")
                && CSP.contains("base-uri 'none'")
        );
        assert!(CSP.starts_with("default-src 'none';"));
    }

    #[test]
    fn a_stopped_task_is_never_answered_and_a_task_is_answered_once() {
        let mut tasks = Tasks::default();
        let (a, b) = (tasks.start(), tasks.start());
        assert_ne!(a, b);
        tasks.stop(a);
        assert!(!tasks.finish(a), "WebKit stopped it");
        assert!(tasks.finish(b));
        assert!(!tasks.finish(b), "once");
    }
}
