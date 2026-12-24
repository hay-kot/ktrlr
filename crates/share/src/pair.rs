//! Pairing through the mailbox: SPAKE2 over the code, then each side's endpoint address, sealed.

use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::endpoint::PeerAddr;
use crate::mailbox::{MailboxChannel, MailboxError, Mood, Phase, Side};
use crate::pake::{self, Password, SessionKeys};
use crate::wire::clean_name;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paired {
    pub peer: PeerAddr,
    /// The guest's name, as the guest typed it, cleaned by `wire::clean_name`. Only the host gets one.
    pub peer_name: Option<String>,
    /// The same two words on both sides. They show the pairing finished and prove nothing about who the guest is: anyone with the code gets them.
    pub check_words: [String; 2],
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PairError {
    #[error("that code didn't work")]
    WrongCode,
    #[error(transparent)]
    Mailbox(#[from] MailboxError),
    #[error("the other side sent a message out of order")]
    Protocol,
    #[error("the name is empty, too long, or holds characters a name can't")]
    Name,
    #[error("timed out waiting for the other side")]
    Timeout,
}

#[derive(Serialize, Deserialize)]
struct AddrMsg {
    endpoint: PeerAddr,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    name: Option<String>,
}

/// The host side, on the channel `Mailbox::allocate` gave. The nameplate is freed whatever happens; a wrong code frees
/// it as a failed pairing, so the code is dead.
pub async fn host<'a, C: MailboxChannel>(channel: C, password: impl Into<Password<'a>>, me: &PeerAddr, deadline: Duration) -> Result<Paired, PairError> {
    run(channel, password.into(), Side::Host, AddrMsg { endpoint: me.clone(), name: None }, deadline).await
}

/// The guest side. `name` must pass `wire::clean_name`; the code server is not opened for a name the host would refuse.
pub async fn guest<'a, C: MailboxChannel>(channel: C, password: impl Into<Password<'a>>, me: &PeerAddr, name: &str, deadline: Duration) -> Result<Paired, PairError> {
    let Some(name) = clean_name(name) else {
        let _ = channel.close(Mood::Lonely).await;
        return Err(PairError::Name);
    };
    run(channel, password.into(), Side::Guest, AddrMsg { endpoint: me.clone(), name: Some(name) }, deadline).await
}

async fn run<C: MailboxChannel>(mut channel: C, password: Password<'_>, side: Side, mine: AddrMsg, deadline: Duration) -> Result<Paired, PairError> {
    let result = match tokio::time::timeout(deadline, exchange(&mut channel, &password, side, &mine)).await {
        Ok(result) => result,
        Err(_) => Err(PairError::Timeout),
    };
    let mood = match &result {
        Ok(_) => Mood::Happy,
        Err(PairError::WrongCode | PairError::Protocol) => Mood::Scary,
        Err(_) => Mood::Lonely,
    };
    // The pairing's own outcome matters more than a failed close: the server forgets the nameplate on expiry anyway.
    let _ = channel.close(mood).await;
    result
}

async fn exchange<C: MailboxChannel>(channel: &mut C, password: &Password<'_>, side: Side, mine: &AddrMsg) -> Result<Paired, PairError> {
    let (pake, message) = pake::start(password);
    channel.send(Phase::Pake, message).await?;
    let theirs = recv(channel, side, Phase::Pake).await?;
    let mut keys: SessionKeys = pake.finish(side, &theirs).map_err(|_| PairError::Protocol)?;

    let mine = serde_json::to_vec(mine).expect("an address message serializes");
    channel.send(Phase::Addr, keys.seal(Phase::Addr, &mine)).await?;
    let sealed = recv(channel, side, Phase::Addr).await?;
    let opened = keys.open(Phase::Addr, &sealed).map_err(|_| PairError::WrongCode)?;
    let theirs: AddrMsg = serde_json::from_slice(&opened).map_err(|_| PairError::Protocol)?;

    let peer_name = match (side, theirs.name) {
        (Side::Host, Some(name)) => Some(clean_name(&name).ok_or(PairError::Protocol)?),
        (Side::Guest, None) => None,
        _ => return Err(PairError::Protocol),
    };
    Ok(Paired { peer: theirs.endpoint, peer_name, check_words: keys.check_words.clone() })
}

/// The other side's next message. Our own message coming back, or a phase out of order, is a broken or hostile mailbox.
async fn recv<C: MailboxChannel>(channel: &mut C, me: Side, phase: Phase) -> Result<Vec<u8>, PairError> {
    let envelope = channel.recv().await?;
    if envelope.side == me || envelope.phase != phase {
        return Err(PairError::Protocol);
    }
    Ok(envelope.body)
}
