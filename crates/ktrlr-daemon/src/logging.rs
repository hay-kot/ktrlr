use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::{EnvFilter, Registry, reload};

use crate::Config;

/// Swaps the global log filter without reinstalling the subscriber.
pub struct LogHandle {
    filter: reload::Handle<EnvFilter, Registry>,
}

impl LogHandle {
    /// Applies `config.log`. A filter that no longer parses is skipped:
    /// `config::load` already rejects those, so this only guards direct callers.
    pub fn apply(&self, config: &Config) {
        match EnvFilter::try_new(&config.log) {
            Ok(filter) => {
                if let Err(e) = self.filter.reload(filter) {
                    tracing::warn!(error = %e, "log filter not applied");
                }
            }
            Err(e) => tracing::warn!(error = %e, "log filter not applied"),
        }
    }
}

/// Installs the global subscriber: a stderr fmt layer behind a reloadable
/// filter. Only `ktrl daemon run` calls this; `Daemon::open` must not, because
/// tests open many daemons in one process and a global subscriber installs once.
pub fn init_logging(config: &Config) -> LogHandle {
    let filter = EnvFilter::try_new(&config.log).unwrap_or_else(|_| EnvFilter::new("info"));
    let (filter, handle) = reload::Layer::new(filter);
    // The client that starts the daemon points stderr at daemon.log: colour codes would land in the file.
    let ansi = std::io::IsTerminal::is_terminal(&std::io::stderr());
    let _ = tracing_subscriber::registry().with(filter).with(tracing_subscriber::fmt::layer().with_writer(std::io::stderr).with_ansi(ansi)).try_init();
    LogHandle { filter: handle }
}
