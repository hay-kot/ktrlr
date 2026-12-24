//! Invite links: a secret for several guests, where a code serves one. The link carries a secret and the first 16 bytes of the host's
//! endpoint id. The secret gives the room on the code server and the pairing password. The fingerprint lets the guest
//! check that the endpoint it paired with is the host's.

use std::fmt;

use hkdf::Hkdf;
use sha2::Sha256;

use crate::code::LINK_PREFIX;
use crate::mailbox::Nameplate;
use crate::{Code, CodeError, EndpointId};

/// Follows `LINK_PREFIX`. The rest is lowercase base32, which `Code::parse`'s lower-casing leaves alone.
const INVITE_TAG: &str = "invite-";

const BASE32: &[u8; 32] = b"abcdefghijklmnopqrstuvwxyz234567";

#[derive(Clone, PartialEq, Eq)]
pub struct Invite {
    pub secret: [u8; 16],
    pub fingerprint: [u8; 16],
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum InviteError {
    #[error("that invite link is not complete or has a wrong character")]
    Shape,
}

// The secret stays out of logs.
impl fmt::Debug for Invite {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Invite").field("secret", &"<hidden>").field("fingerprint", &hex(&self.fingerprint)).finish()
    }
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn fingerprint_of(host: &EndpointId) -> [u8; 16] {
    host.as_bytes()[..16].try_into().expect("an endpoint id has 32 bytes")
}

impl Invite {
    /// A fresh secret for the host's endpoint.
    pub fn generate(host: EndpointId) -> Invite {
        let mut secret = [0u8; 16];
        getrandom::fill(&mut secret).expect("the OS random source works");
        Invite { secret, fingerprint: fingerprint_of(&host) }
    }

    /// The room on the code server, 32 hex digits. The server learns it and not the secret behind it.
    pub fn room(&self) -> String {
        let mut room = [0u8; 16];
        Hkdf::<Sha256>::new(None, &self.secret).expand(b"ktrlr-share/v1 room", &mut room).expect("16 bytes is a valid HKDF-SHA256 length");
        hex(&room)
    }

    pub fn link(&self) -> String {
        let mut bytes = [0u8; 32];
        bytes[..16].copy_from_slice(&self.secret);
        bytes[16..].copy_from_slice(&self.fingerprint);
        format!("{LINK_PREFIX}{INVITE_TAG}{}", base32_encode(&bytes))
    }

    /// Whether `peer` is the endpoint this invite was made for.
    pub fn matches(&self, peer: &EndpointId) -> bool {
        self.fingerprint == fingerprint_of(peer)
    }

    /// Reads a link or its text after the prefix, in any case.
    pub fn parse(text: &str) -> Result<Invite, InviteError> {
        let text = text.trim().to_lowercase();
        let text = text.strip_prefix(LINK_PREFIX).unwrap_or(&text);
        let payload: String = text.strip_prefix(INVITE_TAG).ok_or(InviteError::Shape)?.chars().filter(|c| !c.is_whitespace()).collect();
        let bytes = base32_decode(&payload).ok_or(InviteError::Shape)?;
        let bytes: [u8; 32] = bytes.try_into().map_err(|_| InviteError::Shape)?;
        Ok(Invite { secret: bytes[..16].try_into().expect("16 of 32"), fingerprint: bytes[16..].try_into().expect("16 of 32") })
    }
}

/// What a guest types or pastes: a one-time code or an invite link.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ticket {
    Code(Code),
    Invite(Invite),
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TicketError {
    #[error(transparent)]
    Code(#[from] CodeError),
    #[error(transparent)]
    Invite(#[from] InviteError),
}

impl Ticket {
    pub fn parse(text: &str) -> Result<Ticket, TicketError> {
        let lowered = text.trim().to_lowercase();
        let rest = lowered.strip_prefix(LINK_PREFIX).unwrap_or(&lowered);
        if rest.starts_with(INVITE_TAG) {
            return Ok(Ticket::Invite(Invite::parse(text)?));
        }
        Ok(Ticket::Code(Code::parse(text)?))
    }
}

/// The nameplate a guest got for the invite, with the invite's secret: what the pairing password is made of.
pub(crate) fn password_bytes(secret: &[u8; 16], nameplate: Nameplate) -> Vec<u8> {
    let mut bytes = b"invite".to_vec();
    bytes.extend_from_slice(&nameplate.0.to_be_bytes());
    bytes.extend_from_slice(secret);
    bytes
}

fn base32_encode(bytes: &[u8]) -> String {
    let mut out = String::new();
    let (mut buffer, mut bits) = (0u32, 0);
    for &byte in bytes {
        buffer = (buffer << 8) | u32::from(byte);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(BASE32[((buffer >> bits) & 31) as usize] as char);
        }
        buffer &= (1 << bits) - 1;
    }
    if bits > 0 {
        out.push(BASE32[((buffer << (5 - bits)) & 31) as usize] as char);
    }
    out
}

/// Only the canonical text: no padding, and zero bits after the last whole byte, so one secret has one link.
fn base32_decode(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let (mut buffer, mut bits) = (0u32, 0);
    for c in text.bytes() {
        let value = BASE32.iter().position(|&b| b == c)? as u32;
        buffer = (buffer << 5) | value;
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            out.push((buffer >> bits) as u8);
            buffer &= (1 << bits) - 1;
        }
    }
    (buffer == 0).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn endpoint(seed: u8) -> EndpointId {
        iroh::SecretKey::from_bytes(&[seed; 32]).public()
    }

    #[test]
    fn invite_debug_hides_the_link_text() {
        let invite = Invite::generate(endpoint(1));
        let link = invite.link();
        let payload = link.strip_prefix("ktrlr://join#invite-").unwrap();
        assert!(!format!("{invite:?}").contains(&payload[..20]), "{invite:?}");
    }

    #[test]
    fn a_link_has_the_prefix_and_52_lowercase_base32_characters() {
        let link = Invite::generate(endpoint(1)).link();
        let payload = link.strip_prefix("ktrlr://join#invite-").unwrap();
        assert_eq!(payload.len(), 52);
        assert!(payload.bytes().all(|b| BASE32.contains(&b)));
    }

    #[test]
    fn an_invite_link_survives_lower_casing() {
        let invite = Invite::generate(endpoint(1));
        let link = invite.link();
        assert_eq!(Invite::parse(&link), Ok(invite.clone()));
        assert_eq!(Invite::parse(&link.to_uppercase()), Ok(invite.clone()));
        assert_eq!(Ticket::parse(&link.to_uppercase()), Ok(Ticket::Invite(invite.clone())));
        assert_eq!(Ticket::parse(link.trim_start_matches(LINK_PREFIX)), Ok(Ticket::Invite(invite.clone())));
        let (head, tail) = link.split_at(link.len() - 20);
        assert_eq!(Ticket::parse(&format!(" {head} {tail}\n")), Ok(Ticket::Invite(invite)));
    }

    #[test]
    fn a_ticket_is_a_code_or_an_invite() {
        let code = Code::parse("7-amber-kelp-lemon").unwrap();
        assert_eq!(Ticket::parse(&code.link().to_uppercase()), Ok(Ticket::Code(code)));
        assert_eq!(Ticket::parse("7-amber-kelp"), Err(TicketError::Code(CodeError::Shape)));
        assert_eq!(Ticket::parse("ktrlr://join#invite-abc"), Err(TicketError::Invite(InviteError::Shape)));
    }

    #[test]
    fn a_link_that_changed_does_not_parse() {
        let link = Invite::generate(endpoint(1)).link();
        assert!(Invite::parse(&format!("{link}a")).is_err());
        assert!(Invite::parse(&link[..link.len() - 1]).is_err());
        assert!(Invite::parse(&link.replace(&link[link.len() - 1..], "1")).is_err());
        assert!(Invite::parse("ktrlr://join#7-amber-kelp-lemon").is_err());
    }

    #[test]
    fn the_room_follows_the_secret_and_is_32_hex_digits() {
        let one = Invite::generate(endpoint(1));
        let room = one.room();
        assert_eq!(room.len(), 32);
        assert!(room.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()));
        assert_eq!(Invite::parse(&one.link()).unwrap().room(), room);
        assert_ne!(Invite::generate(endpoint(1)).room(), room, "each invite has a secret of its own");
        assert!(!room.contains(&hex(&one.secret)), "the server never sees the secret");
    }

    #[test]
    fn a_wrong_fingerprint_stops_the_guest() {
        let host = endpoint(1);
        let invite = Invite::generate(host);
        assert!(invite.matches(&host));
        assert!(!invite.matches(&endpoint(2)), "another endpoint is not the host");
        let mut cut = invite.clone();
        cut.fingerprint[15] ^= 1;
        assert!(!cut.matches(&host));
    }

    #[test]
    fn the_secret_stays_out_of_debug_output() {
        let invite = Invite::generate(endpoint(1));
        assert!(!format!("{invite:?}").contains(&hex(&invite.secret)));
    }
}
