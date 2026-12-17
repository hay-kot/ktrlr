//! The poke build's link: plain TCP to the localhost bridge (`examples/poke_bridge.rs`), one port for `ktrl daemon stdio` and
//! one for `hc connect`. It has no auth. It gives the same [`Hub`] the app uses everywhere; the ssh transport replaces only
//! the two factories.

use crate::hub::{Hub, HubListener, HubOptions};
use crate::transport::{CoreStream, CoreStreams, TcpTransport, TransportLinks};
use std::io;
use std::net::{Shutdown, TcpStream};
use std::path::PathBuf;
use std::sync::Arc;

struct TcpCore {
    addr: String,
}

impl CoreStreams for TcpCore {
    fn open(&self) -> io::Result<CoreStream> {
        let stream = TcpStream::connect(&self.addr)?;
        let writer = stream.try_clone()?;
        let closer = stream.try_clone()?;
        Ok(CoreStream {
            reader: Box::new(stream),
            writer: Box::new(writer),
            shutdown: Box::new(move || {
                let _ = closer.shutdown(Shutdown::Both);
            }),
            explain: None,
        })
    }
}

#[uniffi::export]
impl Hub {
    /// A hub over the poke bridge: `daemon_addr` and `core_addr` are host:port. `cache_path` is where the last snapshot persists.
    /// Debug builds of the app only; the ssh hub replaces it.
    #[uniffi::constructor]
    pub fn over_tcp(daemon_addr: String, core_addr: String, cache_path: Option<String>, listener: Arc<dyn HubListener>) -> Arc<Hub> {
        let links = Arc::new(TransportLinks(move || TcpTransport::new(daemon_addr.clone())));
        let options = HubOptions { kex: "poke tcp".into(), read_names: true, ..HubOptions::default() };
        Hub::new_with(links, Some(Arc::new(TcpCore { addr: core_addr })), listener, cache_path.map(PathBuf::from), options)
    }
}
