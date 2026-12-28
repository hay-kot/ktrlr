//! A code server on 127.0.0.1 for scripts/share-fixture: two scratch apps on this machine pair through it, and nothing leaves the
//! machine. Prints its `ws://` address on the first line, then serves until it is killed.
//!
//!     local_code_server [port]

use std::net::{Ipv4Addr, SocketAddr};

use share_mailbox::{MailboxConfig, MailboxServer, RateKey, RateLimit, websocket_builder};

#[tokio::main]
async fn main() -> std::io::Result<()> {
    let port = std::env::args().nth(1).map_or(Ok(0), |port| port.parse::<u16>()).map_err(std::io::Error::other)?;
    let listener = tokio::net::TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, port))).await?;
    println!("ws://{}", listener.local_addr()?);
    // Every guest of the fixture comes from 127.0.0.1: the defaults would turn the later ones away.
    let server = MailboxServer::new(MailboxConfig { max_plates_per_key: 256, rate: RateLimit { burst: 10_000, ..RateLimit::default() }, ..MailboxConfig::default() });
    loop {
        let (stream, peer) = listener.accept().await?;
        let Ok(admission) = server.admit(RateKey::new(peer.ip())) else { continue };
        let server = server.clone();
        tokio::spawn(async move {
            if let Ok(Ok((_request, ws))) = tokio::time::timeout_at(admission.handshake_deadline(), websocket_builder().accept(stream)).await {
                server.run_connection(ws, admission).await;
            }
        });
    }
}
