//! Whether a file of a shared diff looks like a key, so the host holds it back from guests until a person says yes. By name for new files and
//! both names of a rename, and by content for the text a guest would get.

const NAMED: &str = "its name is that of a key file";

const KEY_EXTENSIONS: &[&str] = &[".pem", ".key", ".p12", ".pfx", ".jks", ".keystore", ".kdbx"];

const KEY_NAMES: &[&str] = &["id_rsa", "id_dsa", "id_ecdsa", "id_ed25519", ".netrc", ".npmrc", ".pypirc", ".htpasswd", "credentials", "credentials.json"];

/// Templates that people commit next to the real `.env`. They hold placeholders, not keys.
const ENV_TEMPLATES: &[&str] = &[".env.example", ".env.sample", ".env.template"];

/// Why a file looks like a key by its names, or None. `old` is the earlier name of a rename.
pub(super) fn named_like_a_key(path: &str, old: Option<&str>) -> Option<&'static str> {
    [Some(path), old].into_iter().flatten().any(is_key_name).then_some(NAMED)
}

/// Why `text` holds a key, or None.
pub(super) fn holds_a_key(text: &str) -> Option<&'static str> {
    ::memories::secrets::known_secret(text)
}

fn is_key_name(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path).to_ascii_lowercase();
    if ENV_TEMPLATES.contains(&name.as_str()) {
        return false;
    }
    name == ".env"
        || name.starts_with(".env.")
        || name.starts_with("secrets.")
        || (name.starts_with("service-account") && name.ends_with(".json"))
        || KEY_EXTENSIONS.iter().any(|ext| name.ends_with(ext))
        || KEY_NAMES.contains(&name.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn named(path: &str) -> bool {
        named_like_a_key(path, None).is_some()
    }

    #[test]
    fn key_names_are_named_like_keys() {
        for path in [
            ".env",
            "config/.env.local",
            ".env.production",
            "deploy/PROD.PEM",
            "certs/tls.key",
            "certs/client.p12",
            "certs/client.PFX",
            "android/release.jks",
            "app/store.keystore",
            "vault/backup.kdbx",
            "home/id_rsa",
            "home/.ssh/ID_ED25519",
            "home/id_dsa",
            "home/id_ecdsa",
            "home/.netrc",
            ".npmrc",
            "python/.pypirc",
            "web/.htpasswd",
            "ci/credentials",
            "ci/Credentials.json",
            "config/secrets.yaml",
            "config/Secrets.json",
            "gcp/service-account-prod.json",
            "gcp/Service-Account.JSON",
        ] {
            assert!(named(path), "{path}");
        }
    }

    #[test]
    fn near_misses_are_not_named_like_keys() {
        for path in [".env.example", "config/.env.sample", ".env.template", "home/id_rsa.pub", "src/key.rs", "keyboard.rs", "environment.ts", "secretsauce.md", "secrets"] {
            assert!(!named(path), "{path}");
        }
    }

    #[test]
    fn a_rename_from_a_key_name_is_named_like_a_key() {
        assert_eq!(named_like_a_key("notes.txt", Some(".env")), Some(NAMED));
        assert_eq!(named_like_a_key("notes.txt", Some("notes.md")), None);
    }

    #[test]
    fn a_pem_block_is_a_key_and_ordinary_code_is_not() {
        assert_eq!(holds_a_key("-----BEGIN RSA PRIVATE KEY-----\nMIIE...\n-----END RSA PRIVATE KEY-----"), Some("a private key"));
        assert_eq!(holds_a_key("fn main() {\n    println!(\"hello\");\n}\n"), None);
    }
}
