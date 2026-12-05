//! The daemon's client side: connect (starting or replacing the daemon as
//! needed), call methods, and hand the raw stream to the stdio relay.

#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

#[cfg(unix)]
pub use unix::*;
#[cfg(windows)]
pub use windows::*;
