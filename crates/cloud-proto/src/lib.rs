//! The JSON the Ktrlr Cloud server (`ktrlr-cloud`) sends and takes. The server and every client
//! (the ktrl daemon's `cloud.*` ops, the web app's types) build on these, so a field changes in one place.

use serde::{Deserialize, Serialize};

/// `GET /healthz`: 200 when the server answers and its database opens, 503 otherwise.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Health {
    pub ok: bool,
    /// Why the server is unhealthy. Absent when `ok`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// `GET /version`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Version {
    /// Always `ktrlr-cloud`.
    pub name: String,
    /// The release the binary was built from: the ktrlr workspace version.
    pub version: String,
    /// The database schema version the server migrated to.
    pub schema: u32,
}

/// A person who signs in to the web app.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Account {
    pub id: String,
    pub email: String,
    /// The name people see on comments. Absent until the person sets one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    /// RFC 3339, UTC.
    pub created_at: String,
    /// RFC 3339, UTC. A disabled account cannot sign in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disabled_at: Option<String>,
    /// RFC 3339, UTC. Absent until the first sign-in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_sign_in_at: Option<String>,
}

/// The body of every error response from `/api`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiError {
    pub error: String,
}

/// An API token as its owner sees it. The secret shows only once, when the token is made.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiToken {
    pub id: String,
    pub name: String,
    /// `read` or `push`.
    pub scope: String,
    /// RFC 3339, UTC. Absent for a token that never expires.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
    /// RFC 3339, UTC, to the hour.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_used_at: Option<String>,
    pub created_at: String,
}
