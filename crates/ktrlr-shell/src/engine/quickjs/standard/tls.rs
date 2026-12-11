//! The TLS provider behind mods' `fetch` and `WebSocket`.

/// Installs rustls's aws-lc-rs provider as the process default, once. reqwest (built without a provider of its own) and
/// tungstenite both take the process default, and reqwest panics when there is none. The provider offers the hybrid
/// X25519MLKEM768 group first and the classical groups after it, so a server without ML-KEM still connects.
pub(super) fn install_provider() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        // An error means a provider is already installed, which then stays the one in use.
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    });
}

#[cfg(test)]
mod tests {
    use rustls::NamedGroup;

    #[test]
    fn mod_network_calls_offer_post_quantum_key_exchange_first_with_a_classical_fallback() {
        super::install_provider();
        let config = rustls::ClientConfig::builder().with_root_certificates(rustls::RootCertStore::empty()).with_no_client_auth();
        let groups: Vec<NamedGroup> = config.crypto_provider().kx_groups.iter().map(|group| group.name()).collect();
        assert_eq!(groups.first(), Some(&NamedGroup::X25519MLKEM768), "{groups:?}");
        assert!(groups.contains(&NamedGroup::X25519), "{groups:?}");
    }
}
