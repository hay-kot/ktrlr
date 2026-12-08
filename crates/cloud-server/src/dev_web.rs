//! Debug builds serve the web app from `web/cloud/dist` on disk, read on each request. `bun run build` gives the
//! bundle new hashed file names, and a list made at compile time (memory-serve's) would not know them, so a dev
//! server would answer the new page with the old file list until cargo built it again. Release builds embed.

use std::path::{Component, Path, PathBuf};

use axum::Router;
use axum::http::{HeaderValue, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};

/// The checkout's built web app, when there is one. Without it the embedded placeholder page explains what to run.
pub fn dist() -> Option<PathBuf> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../web/cloud/dist");
    dir.join("index.html").is_file().then_some(dir)
}

pub fn router(dir: PathBuf) -> Router {
    Router::new().fallback(move |uri: Uri| {
        let dir = dir.clone();
        async move { serve(&dir, uri.path()).await }
    })
}

async fn serve(dir: &Path, path: &str) -> Response {
    // A deep link, or a file that is not there, gets the page: the app routes on the client.
    let file = match within(dir, path) {
        Some(file) if tokio::fs::metadata(&file).await.is_ok_and(|m| m.is_file()) => file,
        _ => dir.join("index.html"),
    };
    match tokio::fs::read(&file).await {
        Ok(bytes) => (
            [
                (
                    header::CONTENT_TYPE,
                    HeaderValue::from_static(content_type(&file)),
                ),
                (header::CACHE_CONTROL, HeaderValue::from_static("no-cache")),
            ],
            bytes,
        )
            .into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("cannot read {}: {e}", file.display()),
        )
            .into_response(),
    }
}

/// `path` under `dir`, or None when it would leave it.
fn within(dir: &Path, path: &str) -> Option<PathBuf> {
    let relative = Path::new(path.trim_start_matches('/'));
    relative
        .components()
        .all(|c| matches!(c, Component::Normal(_)))
        .then(|| dir.join(relative))
}

fn content_type(file: &Path) -> &'static str {
    match file.extension().and_then(|e| e.to_str()) {
        Some("html") => "text/html; charset=utf-8",
        Some("js") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("ico") => "image/x-icon",
        Some("json") => "application/json",
        Some("ttf") => "font/ttf",
        Some("woff2") => "font/woff2",
        Some("map") => "application/json",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn get(dir: &Path, path: &str) -> (String, String) {
        let response = serve(dir, path).await;
        let kind = response.headers()[header::CONTENT_TYPE]
            .to_str()
            .unwrap()
            .to_owned();
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        (kind, String::from_utf8_lossy(&body).into_owned())
    }

    #[tokio::test]
    async fn a_new_bundle_is_served_without_a_rebuild() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("dist");
        std::fs::create_dir_all(dir.join("assets")).unwrap();
        std::fs::write(dir.join("index.html"), "<p>page</p>").unwrap();
        std::fs::write(root.path().join("secret.txt"), "secret").unwrap();

        // A file written after the server started, as `bun run build` does.
        std::fs::write(dir.join("assets/index-new.js"), "let x = 1;").unwrap();
        assert_eq!(
            get(&dir, "/assets/index-new.js").await,
            ("text/javascript; charset=utf-8".into(), "let x = 1;".into())
        );
        for deep in ["/", "/account", "/sign-in/code", "/assets/gone.js"] {
            assert_eq!(get(&dir, deep).await.1, "<p>page</p>", "{deep}");
        }
        for escape in ["/../secret.txt", "/assets/../../secret.txt", "//etc/passwd"] {
            assert_eq!(get(&dir, escape).await.1, "<p>page</p>", "{escape}");
        }
    }
}
