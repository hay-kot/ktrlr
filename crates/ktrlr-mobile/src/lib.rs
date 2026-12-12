//! The shared Rust core of the ktrlr iOS app: a client of the ktrl daemon's JSON-RPC protocol, exposed to Swift through UniFFI.

pub mod rpc;
pub mod transport;

uniffi::setup_scaffolding!();

/// The core's crate version and the protocol generation it speaks, for the Settings screen.
#[uniffi::export]
pub fn version() -> String {
    format!("{} (proto {})", env!("CARGO_PKG_VERSION"), ktrlr_proto::GENERATION)
}

#[cfg(test)]
mod tests {
    #[test]
    fn version_names_the_protocol_generation() {
        assert!(super::version().contains("proto"));
    }
}
