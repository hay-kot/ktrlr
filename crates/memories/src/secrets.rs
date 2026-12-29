//! A check that refuses text which looks like it holds a secret. Memories travel between machines and into agents'
//! context, so a leaked key in one is a leak everywhere it is read. The check errs toward refusing: a false alarm
//! costs a rewording, a miss costs a rotation.

/// Prefixes of tokens that forges, clouds and chat services issue, with the shortest length after the prefix.
const TOKEN_PREFIXES: &[(&str, usize, &str)] = &[
    ("ghp_", 30, "a GitHub token"),
    ("gho_", 30, "a GitHub token"),
    ("ghu_", 30, "a GitHub token"),
    ("ghs_", 30, "a GitHub token"),
    ("ghr_", 30, "a GitHub token"),
    ("github_pat_", 30, "a GitHub token"),
    ("glpat-", 20, "a GitLab token"),
    ("xoxb-", 20, "a Slack token"),
    ("xoxp-", 20, "a Slack token"),
    ("xoxa-", 20, "a Slack token"),
    ("sk-ant-", 20, "an Anthropic key"),
    ("sk-", 32, "an API key"),
    ("AKIA", 16, "an AWS access key"),
    ("ASIA", 16, "an AWS access key"),
    ("AIza", 35, "a Google API key"),
    ("npm_", 36, "an npm token"),
    ("glsa_", 32, "a Grafana service account token"),
];

/// Names that, before `=` or `:`, mean the value is a credential.
const SECRET_NAMES: &[&str] = &["password", "passwd", "secret", "token", "api_key", "apikey", "access_key", "private_key", "client_secret"];

/// Values that stand in for a secret in examples.
const PLACEHOLDERS: &[&str] = &["xxx", "***", "<", "${", "$(", "redacted", "changeme", "example", "placeholder", "your_", "your-"];

/// The kind of key `text` holds by the strong rules alone: a private key block, a token of a known issuer, a JSON web token. None otherwise.
pub fn known_secret(text: &str) -> Option<&'static str> {
    if text.contains("-----BEGIN") && text.contains("PRIVATE KEY") {
        return Some("a private key");
    }
    for word in words(text) {
        for (prefix, min, what) in TOKEN_PREFIXES {
            if let Some(rest) = word.strip_prefix(prefix)
                && rest.len() >= *min
                && rest.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
            {
                return Some(what);
            }
        }
        if is_jwt(word) {
            return Some("a JSON web token");
        }
    }
    None
}

/// The kind of secret `text` seems to hold, or None.
pub fn suspect(text: &str) -> Option<&'static str> {
    if let Some(kind) = known_secret(text) {
        return Some(kind);
    }
    for word in words(text) {
        if looks_random(word) {
            return Some("a long random string");
        }
    }
    assignment(text)
}

/// The runs of characters a token is made of.
fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '+' | '/' | '=' | '.'))).filter(|w| !w.is_empty())
}

fn is_jwt(word: &str) -> bool {
    let parts: Vec<&str> = word.split('.').collect();
    parts.len() == 3 && parts[0].starts_with("eyJ") && parts.iter().all(|p| p.len() >= 10)
}

/// A long run that mixes upper case, lower case and digits with high entropy. A git sha (hex) or a UUID stays below the bar.
fn looks_random(word: &str) -> bool {
    let word = word.trim_matches(|c: char| matches!(c, '.' | '/' | '='));
    if word.len() < 32 || word.contains('/') && word.split('/').count() > 2 {
        return false;
    }
    let (upper, lower, digit) = (word.chars().any(|c| c.is_ascii_uppercase()), word.chars().any(|c| c.is_ascii_lowercase()), word.chars().any(|c| c.is_ascii_digit()));
    upper && lower && digit && entropy(word) > 4.3
}

fn entropy(word: &str) -> f64 {
    let mut counts = [0usize; 256];
    for byte in word.bytes() {
        counts[usize::from(byte)] += 1;
    }
    let len = word.len() as f64;
    counts.iter().filter(|c| **c > 0).map(|c| *c as f64 / len).map(|p| -p * p.log2()).sum()
}

/// `password = hunter22`, `token: abc...`: a credential name, then `=` or `:`, then a value that is no placeholder.
fn assignment(text: &str) -> Option<&'static str> {
    let lower = text.to_lowercase();
    for name in SECRET_NAMES {
        let mut from = 0;
        while let Some(at) = lower[from..].find(name).map(|at| at + from) {
            from = at + name.len();
            let rest = lower[from..].trim_start_matches(|c: char| c.is_ascii_alphanumeric() || c == '_').trim_start_matches(['"', '\'']).trim_start();
            let Some(value) = rest.strip_prefix('=').or_else(|| rest.strip_prefix(':')) else { continue };
            let value = value.trim_start().trim_start_matches(['"', '\'']);
            let value: String = value.chars().take_while(|c| !c.is_whitespace() && !matches!(c, '"' | '\'' | ',' | ';')).collect();
            if value.len() >= 8 && !PLACEHOLDERS.iter().any(|p| value.contains(p)) && value.chars().any(|c| c.is_ascii_alphanumeric()) {
                return Some("a credential assignment");
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::{known_secret, suspect};

    #[test]
    fn known_secret_finds_only_the_strong_rules() {
        assert_eq!(known_secret("-----BEGIN RSA PRIVATE KEY-----\nMIIE\n-----END RSA PRIVATE KEY-----"), Some("a private key"));
        assert_eq!(known_secret("use ghp_aBcDeFgHiJkLmNoPqRsTuVwXyZ0123456789 for CI"), Some("a GitHub token"));
        assert_eq!(known_secret("auth eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.dozjgNryP4J3jVmNHl0w5N_XgL0n3I9PlFUP0THsR8U"), Some("a JSON web token"));
        assert_eq!(known_secret("blob Zk3pQ9xLm2Vb7Rt5Ws8Yh1Jc4Nd6Fg0Ka"), None);
        assert_eq!(known_secret("password = hunter2hunter2"), None);
        assert!(suspect("password=hunter2hunter2").is_some());
    }

    #[test]
    fn tokens_keys_and_assignments_are_suspects() {
        let cases = [
            ("use ghp_aBcDeFgHiJkLmNoPqRsTuVwXyZ0123456789 for CI", "a GitHub token"),
            ("key AKIAIOSFODNN7EXAMPLE1 in the env", "an AWS access key"),
            ("-----BEGIN OPENSSH PRIVATE KEY-----\nabc", "a private key"),
            ("auth eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.dozjgNryP4J3jVmNHl0w5N_XgL0n3I9PlFUP0THsR8U", "a JSON web token"),
            ("password = hunter2hunter2", "a credential assignment"),
            ("set API_KEY: 9f8e7d6c5b4a", "a credential assignment"),
            ("blob Zk3pQ9xLm2Vb7Rt5Ws8Yh1Jc4Nd6Fg0Ka", "a long random string"),
        ];
        for (text, what) in cases {
            assert_eq!(suspect(text), Some(what), "{text}");
        }
    }

    #[test]
    fn ordinary_lessons_are_not() {
        let cases = [
            "PATH differs over ssh, so name the absolute path of ktrl beside hc.",
            "Broke at 8754c4fa04b3c1d2e5f6a7b8c9d0e1f2a3b4c5d6, see hay-kot/ktrlr#181.",
            "session 0f8fad5b-d9cb-469f-a165-70867728950e lost its token",
            "Set the token = <your token> in daemon.json, never commit it.",
            "password: changeme in the example config is fine",
            "crates/ktrlr-daemon/src/machines/relay.rs and crates/ktrlr-daemon/src/machines/link.rs",
            "the token refresh path skips the cache",
        ];
        for text in cases {
            assert_eq!(suspect(text), None, "{text}");
        }
    }
}
