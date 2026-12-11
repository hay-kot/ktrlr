//! Git remotes, after Hive's `platform/git`: which spellings name one repository.

const DEFAULT_PORTS: [(&str, &str); 4] = [("ssh", "22"), ("git", "9418"), ("http", "80"), ("https", "443")];

/// host/path of a remote, lowercased where hosts ignore case, so `git@github.com:A/b.git`
/// and `https://github.com/a/b` match. A remote that does not parse is itself.
pub fn identity(remote: &str) -> String {
    let remote = remote.trim();
    let Some((host, path)) = host_path(remote) else { return remote.to_owned() };
    let path = repository_path(&path);
    if path.is_empty() {
        return remote.to_owned();
    }
    let host = host.to_lowercase();
    let path = if host == "github.com" { path.to_lowercase() } else { path };
    format!("{host}/{path}")
}

pub fn equivalent(left: &str, right: &str) -> bool {
    let left = identity(left);
    !left.is_empty() && left == identity(right)
}

/// The lowercased host name of a remote, without a user or a port. None when the remote has no host (a local path).
pub fn host(remote: &str) -> Option<String> {
    let (host, _) = host_path(remote.trim())?;
    let name = if host.starts_with('[') {
        host.split_once(']').map_or(host.as_str(), |(h, _)| h.trim_start_matches('['))
    } else {
        host.rsplit_once('@').map_or(host.as_str(), |(_, h)| h).split(':').next().unwrap_or_default()
    };
    Some(name.to_lowercase()).filter(|name| !name.is_empty())
}

/// owner/repo, or "" when the remote has no two path parts.
pub fn owner_repo(remote: &str) -> String {
    let Some((_, path)) = host_path(remote.trim()) else { return String::new() };
    let path = repository_path(&path);
    let mut parts = path.rsplit('/');
    match (parts.next(), parts.next()) {
        (Some(repo), Some(owner)) if !repo.is_empty() && !owner.is_empty() => format!("{owner}/{repo}"),
        _ => String::new(),
    }
}

/// The repository's own name: the last path part without `.git`.
pub fn repo_name(remote: &str) -> String {
    let trimmed = remote.trim().trim_end_matches('/');
    let trimmed = trimmed.strip_suffix(".git").unwrap_or(trimmed);
    // A backslash too: the name becomes a folder under repos/, and on Windows a backslash would make it a path.
    trimmed.rsplit(['/', ':', '\\']).next().unwrap_or(trimmed).to_owned()
}

fn repository_path(path: &str) -> String {
    let path = path.trim_matches('/');
    let path = if path.len() >= 4 && path[path.len() - 4..].eq_ignore_ascii_case(".git") { path[..path.len() - 4].trim_end_matches('/') } else { path };
    path.to_owned()
}

fn host_path(remote: &str) -> Option<(String, String)> {
    if let Some((scheme, rest)) = remote.split_once("://") {
        let default_port = DEFAULT_PORTS.iter().find(|(s, _)| *s == scheme)?.1;
        let (authority, path) = rest.split_once('/').map(|(a, p)| (a, format!("/{p}"))).unwrap_or((rest, String::new()));
        let host_port = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
        let (host, port) = match host_port.rsplit_once(':') {
            Some((h, p)) if !h.ends_with(']') || host_port.starts_with('[') => (h, Some(p)),
            _ => (host_port, None),
        };
        if host.is_empty() {
            return None;
        }
        let host = match port {
            Some(port) if port != default_port && !port.is_empty() => host_port.to_owned(),
            _ => host.to_owned(),
        };
        return Some((host, path));
    }
    // Git reads [user@]host:path as SCP-style SSH only when no slash comes before the first colon.
    let (host, path) = remote.split_once(':')?;
    if host.is_empty() || host.contains('/') {
        return None;
    }
    let (user, host) = host.rsplit_once('@').map_or(("", host), |(u, h)| (u, h));
    // A relative path is relative to the user's home, so alice@host:repo and bob@host:repo differ.
    // Forges serve every repository as git@, so that user is dropped to match the HTTPS spelling.
    if !user.is_empty() && user != "git" && !path.starts_with('/') {
        return Some((format!("{user}@{host}"), path.to_owned()));
    }
    Some((host.to_owned(), path.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spellings_of_one_repository_match() {
        assert!(equivalent("git@github.com:Hay-Kot/KTRLR.git", "https://github.com/hay-kot/ktrlr"));
        assert!(equivalent("ssh://git@github.com:22/hay-kot/ktrlr.git", "git@github.com:hay-kot/ktrlr"));
        assert!(!equivalent("git@gitlab.com:A/b", "git@gitlab.com:a/b"), "only github ignores path case");
        assert!(!equivalent("alice@box:repo", "bob@box:repo"));
        assert!(!equivalent("https://host:8443/a/b", "https://host/a/b"));
    }

    #[test]
    fn the_host_drops_user_port_and_case() {
        assert_eq!(host("git@GitHub.com:o/r.git").as_deref(), Some("github.com"));
        assert_eq!(host("https://github.example.com:8443/o/r").as_deref(), Some("github.example.com"));
        assert_eq!(host("ssh://git@box.local:2222/o/r.git").as_deref(), Some("box.local"));
        assert_eq!(host("alice@box:repo").as_deref(), Some("box"));
        assert_eq!(host("/srv/git/app.git"), None);
    }

    #[test]
    fn owner_and_name_come_from_the_path() {
        assert_eq!(owner_repo("git@github.com:hay-kot/ktrlr.git"), "hay-kot/ktrlr");
        assert_eq!(owner_repo("https://github.com/hay-kot/ktrlr/"), "hay-kot/ktrlr");
        assert_eq!(owner_repo("/srv/git/app.git"), "");
        assert_eq!(repo_name("git@github.com:hay-kot/ktrlr.git"), "ktrlr");
        assert_eq!(repo_name("/srv/git/app.git"), "app");
        assert_eq!(repo_name(r"https://host/o/a\..\..\x"), "x");
        assert_eq!(repo_name(r"C:\code\app"), "app");
    }
}
