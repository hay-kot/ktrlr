//! The code server's WebSocket messages: JSON text frames, one connection per side. Bodies are base64 so a frame stays text.

use serde::{Deserialize, Serialize};

use crate::{MailboxError, Mood, Nameplate, Phase, Side};

/// Messages a nameplate keeps before the server kills it: the two pairing rounds need four.
pub const MAX_MESSAGES: usize = 8;
/// The most bytes one message body may carry, before base64.
pub const MAX_BODY: usize = 4096;
/// The most bytes one WebSocket frame may carry: a body in base64 plus its JSON. The server cuts off anything larger
/// before it reads it, and a client sets the same limit on what it reads.
pub const MAX_FRAME: usize = 16 * 1024;
/// The most frames that carry no message (pings, pongs) one connection may send in its life. The WebSocket library queues an
/// answer to every ping with no limit of its own, so an end that pings and never reads would grow the other end's memory. Neither
/// end of ours pings; a proxy's keepalive every 5 seconds for a nameplate's ten minutes fits.
pub const MAX_CONTROL_FRAMES: usize = 128;
/// The longest a room may last, in seconds.
pub const MAX_ROOM_TTL_S: u32 = 4 * 60 * 60;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientMsg {
    Allocate,
    Open {
        nameplate: Nameplate,
    },
    Add {
        phase: Phase,
        body: String,
    },
    Close {
        mood: Mood,
    },
    /// Holds `room` for a host, for `ttl_s` seconds (at most `MAX_ROOM_TTL_S`). `token` is the one an earlier
    /// `listening` gave: a room that exists answers only to its token.
    Listen {
        room: String,
        token: Option<String>,
        ttl_s: u32,
    },
    Knock {
        room: String,
    },
    Meet {
        visit: u32,
        nameplate: Nameplate,
    },
    Refuse {
        visit: u32,
        why: RefuseWhy,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerMsg {
    Allocated {
        nameplate: Nameplate,
    },
    Opened,
    Message {
        side: Side,
        phase: Phase,
        body: String,
    },
    Error {
        error: ErrorKind,
    },
    Listening {
        token: String,
    },
    /// To the listener.
    Knocked {
        visit: u32,
    },
    /// To the knocker, which the server then disconnects.
    Met {
        nameplate: Nameplate,
    },
    /// To the knocker, which the server then disconnects.
    Refused {
        why: RefuseWhy,
    },
}

/// Why a host turned a knock away. `Busy` is also the server's answer to a second knock on a room.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RefuseWhy {
    Expired,
    UsedUp,
    Off,
    Busy,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorKind {
    Unknown,
    Expired,
    Closed,
    /// Too many requests from one address, or a nameplate past its message limits.
    RateLimited,
    /// To a knocker: no host holds that room, or the host left before it answered.
    NoListener,
}

impl From<ErrorKind> for MailboxError {
    fn from(kind: ErrorKind) -> Self {
        match kind {
            ErrorKind::Unknown => MailboxError::Unknown,
            ErrorKind::Expired => MailboxError::Expired,
            ErrorKind::Closed => MailboxError::Closed,
            ErrorKind::RateLimited => MailboxError::RateLimited,
            ErrorKind::NoListener => MailboxError::NoListener,
        }
    }
}
