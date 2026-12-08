//! The MCP server catalogue: the entries ktrlr ships, merged with the user's
//! own library.

use std::collections::BTreeMap;
use std::path::Path;

use crate::library::{McpLibrary, McpServer};

/// How a client reaches an MCP server. It is the discriminator `.mcp.json`
/// carries.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Transport {
    #[default]
    Stdio,
    Http,
    Sse,
}

impl Transport {
    pub fn as_str(self) -> &'static str {
        match self {
            Transport::Stdio => "stdio",
            Transport::Http => "http",
            Transport::Sse => "sse",
        }
    }

    pub(crate) fn parse(name: &str) -> Option<Self> {
        match name {
            "stdio" => Some(Transport::Stdio),
            "http" => Some(Transport::Http),
            "sse" => Some(Transport::Sse),
            _ => None,
        }
    }
}

impl std::fmt::Display for Transport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stability {
    Experimental,
    Beta,
    Stable,
}

/// One MCP server's resolved launch declaration: exactly what a user sees
/// before anything is enabled, and exactly what the generator writes into
/// the agent config files.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Server {
    pub transport: Transport,
    pub command: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub url: String,
    pub headers: BTreeMap<String, String>,
    /// Codex only: variables of the agent's own env it passes on to a stdio server, which otherwise gets a fixed few.
    pub env_vars: Vec<String>,
    /// Codex only: headers whose whole value comes from a variable of the agent's env, by header name.
    pub env_http_headers: BTreeMap<String, String>,
    /// Codex only: the variable that holds a bearer token for the `Authorization` header.
    pub bearer_token_env_var: String,
}

impl Server {
    pub fn stdio(command: &str, args: &[&str]) -> Self {
        Server {
            command: command.to_owned(),
            args: args.iter().map(|arg| (*arg).to_owned()).collect(),
            ..Server::default()
        }
    }
}

/// One shipped server type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Descriptor {
    pub id: &'static str,
    pub title: &'static str,
    pub description: &'static str,
    pub stability: Stability,
    pub server: Server,
}

/// The shipped set, keyed by id. A shipped entry is an endorsement and a
/// release to revise, so the set grows reluctantly: first-party or
/// well-known servers with a keyless, pinnable invocation only; `mcps.yaml`
/// is the escape hatch for everything else.
///
/// `ktrl` is the absolute path of this machine's `ktrl` binary. With one, the
/// set also holds the `ktrl` server (`ktrl mcp`), which gives an agent the
/// daemon's tools. Without it the entry is absent, because an MCP config
/// that names a missing binary would break the agent's start.
pub fn shipped(ktrl: Option<&Path>) -> BTreeMap<String, Descriptor> {
    let ktrl_entry = ktrl.map(|path| Descriptor {
        id: "ktrl",
        title: "ktrl",
        description: "The ktrlr daemon's tools: tasks, sessions and chats on this machine.",
        stability: Stability::Experimental,
        server: Server::stdio(&path.to_string_lossy(), &["mcp"]),
    });
    let entries = [
        Descriptor {
            id: "chrome-devtools",
            title: "Chrome DevTools",
            description: "Browser debugging: read network requests, console output, and performance traces from a Chrome the agent controls.",
            stability: Stability::Stable,
            // -y for the same reason as playwright's below. @latest is the
            // documented invocation (ChromeDevTools/chrome-devtools-mcp); the
            // catalogue does not vendor a pinned version.
            server: Server::stdio("npx", &["-y", "chrome-devtools-mcp@latest"]),
        },
        Descriptor {
            id: "playwright",
            title: "Playwright",
            description: "Browser automation: navigate, click, fill forms, and read page content through a real, controllable browser.",
            stability: Stability::Stable,
            // -y suppresses npx's interactive install confirmation, which
            // would otherwise stall a non-interactive agent launch the first
            // time this package version is fetched. @latest is the documented
            // invocation (microsoft/playwright-mcp); the catalogue does not
            // vendor a pinned version.
            server: Server::stdio("npx", &["-y", "@playwright/mcp@latest"]),
        },
    ];
    entries
        .into_iter()
        .chain(ktrl_entry)
        .map(|descriptor| (descriptor.id.to_owned(), descriptor))
        .collect()
}

/// One row of the merged catalogue: a shipped entry, a user library entry,
/// or a user entry that replaces a shipped one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogueEntry {
    pub id: String,
    pub title: String,
    pub description: String,
    pub shipped: bool,
    pub stability: Option<Stability>,
    /// The shipped id this user entry replaces.
    pub shadows: Option<String>,
    pub server: Server,
}

/// Merges the shipped entries with the user library into one list sorted by
/// id. A user entry shadowing a shipped id wins and says so.
pub fn catalogue(library: &McpLibrary, ktrl: Option<&Path>) -> Vec<CatalogueEntry> {
    let shipped = shipped(ktrl);
    let mut entries: BTreeMap<String, CatalogueEntry> = BTreeMap::new();
    for (id, descriptor) in &shipped {
        entries.insert(
            id.clone(),
            CatalogueEntry {
                id: id.clone(),
                title: descriptor.title.to_owned(),
                description: descriptor.description.to_owned(),
                shipped: true,
                stability: Some(descriptor.stability),
                shadows: None,
                server: descriptor.server.clone(),
            },
        );
    }
    for (id, server) in &library.servers {
        let mut entry = CatalogueEntry {
            id: id.clone(),
            title: server.title.clone(),
            description: String::new(),
            shipped: false,
            stability: None,
            shadows: None,
            server: server_from_library(server),
        };
        if let Some(descriptor) = shipped.get(id) {
            entry.shadows = Some(id.clone());
            entry.stability = Some(descriptor.stability);
            entry.description = descriptor.description.to_owned();
            if entry.title.is_empty() {
                entry.title = descriptor.title.to_owned();
            }
        }
        entries.insert(id.clone(), entry);
    }
    entries.into_values().collect()
}

pub(crate) fn server_from_library(server: &McpServer) -> Server {
    Server {
        // A library that failed validation has no business here; an unknown
        // type falls back to stdio the way an empty one does.
        transport: Transport::parse(&server.r#type).unwrap_or(Transport::Stdio),
        command: server.command.clone(),
        args: server.args.clone(),
        env: server.env.clone(),
        url: server.url.clone(),
        headers: server.headers.clone(),
        ..Server::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry<'a>(entries: &'a [CatalogueEntry], id: &str) -> &'a CatalogueEntry {
        entries
            .iter()
            .find(|entry| entry.id == id)
            .unwrap_or_else(|| panic!("no catalogue entry {id:?}"))
    }

    fn library(servers: &[(&str, McpServer)]) -> McpLibrary {
        McpLibrary {
            version: 1,
            servers: servers
                .iter()
                .map(|(id, server)| ((*id).to_owned(), server.clone()))
                .collect(),
        }
    }

    #[test]
    fn user_entry_shadows_shipped() {
        let lib = library(&[(
            "playwright",
            McpServer {
                command: "/opt/homebrew/bin/custom-playwright".into(),
                ..McpServer::default()
            },
        )]);
        let entries = catalogue(&lib, None);
        let playwright = entry(&entries, "playwright");

        assert!(
            !playwright.shipped,
            "the user entry, not the shipped one, must win"
        );
        assert_eq!(playwright.shadows.as_deref(), Some("playwright"));
        assert_eq!(
            playwright.server.command,
            "/opt/homebrew/bin/custom-playwright"
        );
        assert_eq!(
            entries.iter().filter(|e| e.id == "playwright").count(),
            1,
            "the shipped entry must not also appear"
        );
    }

    #[test]
    fn unshadowed_shipped_entry_still_appears() {
        let entries = catalogue(&McpLibrary::default(), None);
        let playwright = entry(&entries, "playwright");
        assert!(playwright.shipped);
        assert!(playwright.shadows.is_none());
    }

    #[test]
    fn ships_only_chrome_devtools_and_playwright() {
        let ids: Vec<String> = shipped(None).into_keys().collect();
        assert_eq!(ids, ["chrome-devtools", "playwright"]);
    }

    #[test]
    fn entries_are_sorted_by_id() {
        let lib = library(&[(
            "aaa",
            McpServer {
                command: "true".into(),
                ..McpServer::default()
            },
        )]);
        let ids: Vec<String> = catalogue(&lib, None).into_iter().map(|e| e.id).collect();
        assert_eq!(ids, ["aaa", "chrome-devtools", "playwright"]);
    }

    #[test]
    fn a_shadowing_entry_without_a_title_takes_the_shipped_one() {
        let lib = library(&[(
            "playwright",
            McpServer {
                command: "x".into(),
                ..McpServer::default()
            },
        )]);
        assert_eq!(entry(&catalogue(&lib, None), "playwright").title, "Playwright");
    }

    #[test]
    fn every_shipped_server_is_launchable() {
        for descriptor in shipped(None).values() {
            assert_eq!(descriptor.server.transport, Transport::Stdio);
            assert!(!descriptor.server.command.is_empty(), "{}", descriptor.id);
        }
    }

    #[test]
    fn the_ktrl_server_ships_only_with_a_path() {
        assert!(!shipped(None).contains_key("ktrl"));
        let with = shipped(Some(Path::new("/opt/ktrlr/bin/ktrl")));
        let ktrl = &with["ktrl"];
        assert_eq!(ktrl.server, Server::stdio("/opt/ktrlr/bin/ktrl", &["mcp"]));
        let entries = catalogue(&McpLibrary::default(), Some(Path::new("/opt/ktrlr/bin/ktrl")));
        assert!(entry(&entries, "ktrl").shipped);
    }

    #[test]
    fn remote_user_server_keeps_its_transport() {
        let lib = library(&[(
            "remote",
            McpServer {
                r#type: "http".into(),
                url: "http://example.com/mcp".into(),
                ..McpServer::default()
            },
        )]);
        let entries = catalogue(&lib, None);
        assert_eq!(entry(&entries, "remote").server.transport, Transport::Http);
    }
}
