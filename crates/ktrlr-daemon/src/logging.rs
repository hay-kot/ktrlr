use std::path::PathBuf;

use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::{EnvFilter, Registry, reload};

use crate::Config;
use ktrlr_proto::log::{Limited, OneLine};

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
/// filter, which keeps `log_file` near its size limit. Only `ktrl daemon run` calls this; `Daemon::open` must not, because
/// tests open many daemons in one process and a global subscriber installs once.
pub fn init_logging(config: &Config, log_file: PathBuf) -> LogHandle {
    let filter = EnvFilter::try_new(&config.log).unwrap_or_else(|_| EnvFilter::new("info"));
    let (filter, handle) = reload::Layer::new(filter);
    // The client that starts the daemon points stderr at daemon.log: colour codes would land in the file.
    let ansi = std::io::IsTerminal::is_terminal(&std::io::stderr());
    // A daemon run in a terminal writes its lines there, and then this file does not grow.
    let log: &'static Limited = Box::leak(Box::new(Limited::new(log_file)));
    let _ = tracing_subscriber::registry().with(filter).with(tracing_subscriber::fmt::layer().with_writer(move || OneLine(log.writer(std::io::stderr()))).with_ansi(ansi)).try_init();
    log_panics();
    LogHandle { filter: handle }
}

/// Logs a panic through tracing, with its thread and place, before the default hook prints it: the default hook's
/// line has no timestamp, and a panic on a thread the daemon does not watch is otherwise easy to miss in the log.
fn log_panics() {
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let thread = std::thread::current();
        let at = info.location().map(ToString::to_string).unwrap_or_default();
        tracing::error!(thread = thread.name().unwrap_or("unnamed"), at, "panic: {}", ktrlr_proto::panic_message(info.payload()));
        default(info);
    }));
}
