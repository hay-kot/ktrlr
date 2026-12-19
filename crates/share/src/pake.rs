//! SPAKE2 over the code, and the keys it gives: one sealing key per direction and the two check words.

use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};
use hkdf::Hkdf;
use sha2::Sha256;
use spake2::{Ed25519Group, Identity, Password, Spake2};

use crate::code::Code;
use crate::mailbox::{Phase, Side};
use crate::words;

/// Changing it, or how keys are derived, makes this build unable to pair with older ones.
const IDENTITY: &[u8] = b"ktrlr-share/v1";

pub(crate) struct Pake(Spake2<Ed25519Group>);

/// The SPAKE2 password is the whole code, nameplate included, so a code cannot pair on another nameplate.
pub(crate) fn start(code: &Code) -> (Pake, Vec<u8>) {
    let (state, message) = Spake2::<Ed25519Group>::start_symmetric(&Password::new(code.to_string().as_bytes()), &Identity::new(IDENTITY));
    (Pake(state), message)
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct BadPakeMessage;

impl Pake {
    pub(crate) fn finish(self, side: Side, peer_message: &[u8]) -> Result<SessionKeys, BadPakeMessage> {
        let key = self.0.finish(peer_message).map_err(|_| BadPakeMessage)?;
        Ok(SessionKeys::derive(&key, side))
    }
}

pub(crate) struct SessionKeys {
    seal: Sealer,
    open: Sealer,
    pub(crate) check_words: [String; 2],
}

/// A sealed message that does not open: the two sides used different codes, or someone changed it on the way.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct WontOpen;

impl SessionKeys {
    fn derive(key: &[u8], side: Side) -> SessionKeys {
        let hkdf = Hkdf::<Sha256>::new(None, key);
        let expand = |info: &[u8]| {
            let mut out = [0u8; 32];
            hkdf.expand(info, &mut out).expect("32 bytes is a valid HKDF-SHA256 length");
            out
        };
        let host = Sealer::new(expand(b"ktrlr-share/v1 seal host"));
        let guest = Sealer::new(expand(b"ktrlr-share/v1 seal guest"));
        let check = expand(b"ktrlr-share/v1 check");
        let check_words = [words::word(check[0]).to_owned(), words::word(check[1]).to_owned()];
        let (seal, open) = match side {
            Side::Host => (host, guest),
            Side::Guest => (guest, host),
        };
        SessionKeys { seal, open, check_words }
    }

    pub(crate) fn seal(&mut self, phase: Phase, plaintext: &[u8]) -> Vec<u8> {
        self.seal.next(phase, |cipher, nonce, aad| cipher.encrypt(nonce, Payload { msg: plaintext, aad }).expect("sealing a small message works"))
    }

    pub(crate) fn open(&mut self, phase: Phase, sealed: &[u8]) -> Result<Vec<u8>, WontOpen> {
        self.open.next(phase, |cipher, nonce, aad| cipher.decrypt(nonce, Payload { msg: sealed, aad })).map_err(|_| WontOpen)
    }
}

/// One direction's key. Each direction has its own key, so a counter nonce never repeats under one key.
struct Sealer {
    cipher: ChaCha20Poly1305,
    counter: u64,
}

impl Sealer {
    fn new(key: [u8; 32]) -> Sealer {
        Sealer { cipher: ChaCha20Poly1305::new(Key::from_slice(&key)), counter: 0 }
    }

    fn next<T>(&mut self, phase: Phase, f: impl FnOnce(&ChaCha20Poly1305, &Nonce, &[u8]) -> T) -> T {
        let mut nonce = [0u8; 12];
        nonce[4..].copy_from_slice(&self.counter.to_be_bytes());
        self.counter += 1;
        f(&self.cipher, Nonce::from_slice(&nonce), phase.as_str().as_bytes())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mailbox::Nameplate;

    fn keys(host_code: &Code, guest_code: &Code) -> (SessionKeys, SessionKeys) {
        let (host, host_msg) = start(host_code);
        let (guest, guest_msg) = start(guest_code);
        (host.finish(Side::Host, &guest_msg).unwrap(), guest.finish(Side::Guest, &host_msg).unwrap())
    }

    #[test]
    fn the_same_code_gives_both_sides_keys_that_open_each_others_messages() {
        let code = Code::generate(Nameplate(3));
        let (mut host, mut guest) = keys(&code, &code);
        assert_eq!(host.check_words, guest.check_words);
        let sealed = host.seal(Phase::Addr, b"hello");
        assert_eq!(guest.open(Phase::Addr, &sealed), Ok(b"hello".to_vec()));
        let back = guest.seal(Phase::Addr, b"hi");
        assert_eq!(host.open(Phase::Addr, &back), Ok(b"hi".to_vec()));
    }

    #[test]
    fn a_different_code_or_phase_or_nameplate_does_not_open() {
        let code = Code::parse("7-amber-kelp-lemon").unwrap();
        let (mut host, mut guest) = keys(&code, &Code::parse("7-amber-kelp-orbit").unwrap());
        assert_eq!(guest.open(Phase::Addr, &host.seal(Phase::Addr, b"x")), Err(WontOpen));

        let (mut host, mut guest) = keys(&code, &code);
        assert_eq!(guest.open(Phase::Pake, &host.seal(Phase::Addr, b"x")), Err(WontOpen));

        let (mut host, mut guest) = keys(&code, &Code::parse("8-amber-kelp-lemon").unwrap());
        assert_eq!(guest.open(Phase::Addr, &host.seal(Phase::Addr, b"x")), Err(WontOpen));
    }

    #[test]
    fn a_side_cannot_open_its_own_sealed_message() {
        let code = Code::generate(Nameplate(1));
        let (mut host, _guest) = keys(&code, &code);
        let sealed = host.seal(Phase::Addr, b"reflected");
        assert_eq!(host.open(Phase::Addr, &sealed), Err(WontOpen));
    }
}
