//! The HTTP surface: health and version probes, the `/api` namespace, and the web app for every other path.

use std::sync::{Arc, OnceLock};

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{any, get};
use axum::{Json, Router};
use ktrlr_cloud_proto::{ApiError, Health, Version};
use memory_serve::CacheControl;
use tokio::sync::watch;
use tower_http::trace::TraceLayer;

use crate::config::Config;
use crate::store::{self, Store};

#[derive(Clone)]
pub struct AppState {
    pub store: Store,
    pub config: watch::Receiver<Arc<Config>>,
}

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/healthz", get(healthz))
        .route("/version", get(version))
        // Unknown API paths answer as an API, not with the web app's page.
        .route("/api", any(api_not_found))
        .route("/api/{*rest}", any(api_not_found))
        .with_state(state)
        .merge(web_app())
        .layer(TraceLayer::new_for_http())
}

/// memory-serve leaks its assets into `'static` when it builds a router, so it is built once per process.
fn web_app() -> Router {
    static WEB: OnceLock<Router> = OnceLock::new();
    WEB.get_or_init(|| {
        memory_serve::load!()
            .index_file(Some("/index.html"))
            // The app routes on the client: a deep link gets the page, and the page shows what it names.
            .fallback(Some("/index.html"))
            .fallback_status(StatusCode::OK)
            // The page names the hashed bundle of the release that served it, so it must never outlive a deploy.
            .html_cache_control(CacheControl::NoCache)
            .into_router()
    })
    .clone()
}

async fn healthz(State(state): State<AppState>) -> Response {
    let store = state.store.clone();
    let checked = tokio::task::spawn_blocking(move || store.check()).await;
    match checked {
        Ok(Ok(())) => Json(Health {
            ok: true,
            error: None,
        })
        .into_response(),
        Ok(Err(e)) => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(Health {
                ok: false,
                error: Some(format!("database: {e:#}")),
            }),
        )
            .into_response(),
        Err(e) => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(Health {
                ok: false,
                error: Some(e.to_string()),
            }),
        )
            .into_response(),
    }
}

async fn version() -> Json<Version> {
    Json(Version {
        name: "ktrlr-cloud".into(),
        version: env!("CARGO_PKG_VERSION").into(),
        schema: store::schema_version(),
    })
}

async fn api_not_found() -> Response {
    (
        StatusCode::NOT_FOUND,
        Json(ApiError {
            error: "no such API route".into(),
        }),
    )
        .into_response()
}
