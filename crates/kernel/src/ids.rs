//! Random ids for every store.

const ID_LENGTH: usize = 8;
const ID_ALPHABET: &[u8; 36] = b"abcdefghijklmnopqrstuvwxyz0123456789";

/// A new id: `prefix` and eight base-36 characters.
pub fn random_id(prefix: &str) -> String {
    format!("{prefix}{}", random_chars(ID_LENGTH))
}

/// Random lowercase letters and digits, for ids and folder names.
pub fn random_chars(len: usize) -> String {
    // 252 is the largest multiple of 36 that fits in a byte; higher bytes are rejected so no character is likelier.
    let mut out = String::with_capacity(len);
    while out.len() < len {
        let mut bytes = [0u8; 16];
        getrandom::fill(&mut bytes).expect("the OS random source is available");
        for byte in bytes.into_iter().filter(|b| *b < 252).take(len - out.len()) {
            out.push(ID_ALPHABET[usize::from(byte) % ID_ALPHABET.len()] as char);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{ID_ALPHABET, random_chars, random_id};

    #[test]
    fn ids_have_a_prefix_and_eight_characters() {
        let id = random_id("rv-");
        assert!(id.starts_with("rv-") && id.len() == 11 && id[3..].bytes().all(|b| ID_ALPHABET.contains(&b)), "{id}");
        assert_ne!(random_id("rv-"), random_id("rv-"));
        assert_eq!(random_chars(20).len(), 20);
    }
}
