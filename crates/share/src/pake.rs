//! SPAKE2 over the code, and the keys it gives: one sealing key per direction and the two check words.

use std::fmt;

use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};
use hkdf::Hkdf;
use sha2::Sha256;
use spake2::{Ed25519Group, Identity, Password as SpakePassword, Spake2};

use crate::code::Code;
use crate::invite;
use crate::mailbox::{Nameplate, Phase, Side};
use crate::words;

/// Changing it, or how keys are derived, makes this build unable to pair with older ones.
const IDENTITY: &[u8] = b"ktrlr-share/v1";

pub(crate) struct Pake(Spake2<Ed25519Group>);

/// What the two sides share before they pair. Both kinds name the nameplate, so a pairing cannot be replayed on another
/// one: a code is the whole code, and an invite is its secret with the nameplate this guest got. Each guest on an invite
/// has a nameplate of its own, so each pairing has keys of its own.
#[derive(Clone, Copy)]
pub enum Password<'a> {
    Code(&'a Code),
    Invite { secret: [u8; 16], nameplate: Nameplate },
}

// A pairing password is a secret: a log line that prints one gives the link away.
impl fmt::Debug for Password<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Password::Code(_) => f.debug_tuple("Code").field(&"<hidden>").finish(),
            Password::Invite { nameplate, .. } => f.debug_struct("Invite").field("secret", &"<hidden>").field("nameplate", nameplate).finish(),
        }
    }
}

impl<'a> From<&'a Code> for Password<'a> {
    fn from(code: &'a Code) -> Self {
        Password::Code(code)
    }
}

impl Password<'_> {
    fn bytes(&self) -> Vec<u8> {
        match self {
            Password::Code(code) => code.to_string().into_bytes(),
            Password::Invite { secret, nameplate } => invite::password_bytes(secret, *nameplate),
        }
    }
}

pub(crate) fn start(password: &Password<'_>) -> (Pake, Vec<u8>) {
    let (state, message) = Spake2::<Ed25519Group>::start_symmetric(&SpakePassword::new(password.bytes()), &Identity::new(IDENTITY));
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
        let (host, host_msg) = start(&Password::Code(host_code));
        let (guest, guest_msg) = start(&Password::Code(guest_code));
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

    fn invite_keys(secret: [u8; 16], host_plate: u32, guest_plate: u32) -> (SessionKeys, SessionKeys) {
        let (host, host_msg) = start(&Password::Invite { secret, nameplate: Nameplate(host_plate) });
        let (guest, guest_msg) = start(&Password::Invite { secret, nameplate: Nameplate(guest_plate) });
        (host.finish(Side::Host, &guest_msg).unwrap(), guest.finish(Side::Guest, &host_msg).unwrap())
    }

    #[test]
    fn each_guest_on_one_invite_gets_its_own_keys() {
        let secret = [9; 16];
        let (mut host_one, mut guest_one) = invite_keys(secret, 1, 1);
        let (mut host_two, mut guest_two) = invite_keys(secret, 2, 2);
        assert_eq!(guest_one.open(Phase::Addr, &host_one.seal(Phase::Addr, b"one")), Ok(b"one".to_vec()));
        assert_eq!(guest_two.open(Phase::Addr, &host_two.seal(Phase::Addr, b"two")), Ok(b"two".to_vec()));

        let (mut host_one, _) = invite_keys(secret, 1, 1);
        let (mut host_two, mut guest_two) = invite_keys(secret, 2, 2);
        assert_ne!(host_one.seal(Phase::Addr, b"same"), host_two.seal(Phase::Addr, b"same"), "two guests never share a key");
        let from_one = host_one.seal(Phase::Addr, b"replayed");
        let _ = host_two.seal(Phase::Addr, b"skip a counter");
        assert_eq!(guest_two.open(Phase::Addr, &from_one), Err(WontOpen));
    }

    #[test]
    fn an_invite_pairing_needs_the_secret_and_the_nameplate_on_both_sides() {
        let (mut host, mut guest) = invite_keys([9; 16], 1, 2);
        assert_eq!(guest.open(Phase::Addr, &host.seal(Phase::Addr, b"x")), Err(WontOpen), "another nameplate");
        let (host, host_msg) = start(&Password::Invite { secret: [9; 16], nameplate: Nameplate(1) });
        let (guest, guest_msg) = start(&Password::Invite { secret: [8; 16], nameplate: Nameplate(1) });
        let (mut host, mut guest) = (host.finish(Side::Host, &guest_msg).unwrap(), guest.finish(Side::Guest, &host_msg).unwrap());
        assert_eq!(guest.open(Phase::Addr, &host.seal(Phase::Addr, b"x")), Err(WontOpen), "another secret");
    }

    #[test]
    fn a_code_and_an_invite_never_make_the_same_password() {
        let code = Code::parse("7-amber-kelp-lemon").unwrap();
        let (mut host, mut guest) = {
            let (host, host_msg) = start(&Password::Code(&code));
            let (guest, guest_msg) = start(&Password::Invite { secret: [7; 16], nameplate: Nameplate(7) });
            (host.finish(Side::Host, &guest_msg).unwrap(), guest.finish(Side::Guest, &host_msg).unwrap())
        };
        assert_eq!(guest.open(Phase::Addr, &host.seal(Phase::Addr, b"x")), Err(WontOpen));
    }

    #[test]
    fn a_code_password_is_its_text_as_before() {
        let code = Code::parse("7-amber-kelp-lemon").unwrap();
        assert_eq!(Password::Code(&code).bytes(), b"7-amber-kelp-lemon".to_vec());
    }

    #[test]
    fn an_invite_password_is_the_tag_the_nameplate_and_the_secret() {
        let bytes = Password::Invite { secret: [0xab; 16], nameplate: Nameplate(0x0102) }.bytes();
        assert_eq!(&bytes[..6], b"invite");
        assert_eq!(&bytes[6..10], &[0, 0, 1, 2]);
        assert_eq!(&bytes[10..], &[0xab; 16]);
    }

    #[test]
    fn a_side_cannot_open_its_own_sealed_message() {
        let code = Code::generate(Nameplate(1));
        let (mut host, _guest) = keys(&code, &code);
        let sealed = host.seal(Phase::Addr, b"reflected");
        assert_eq!(host.open(Phase::Addr, &sealed), Err(WontOpen));
    }
}
