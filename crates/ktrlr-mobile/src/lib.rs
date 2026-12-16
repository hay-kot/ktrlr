//! The shared Rust core of the ktrlr iOS app: a client of the ktrl daemon's JSON-RPC protocol, exposed to Swift through UniFFI.

pub mod bands;
pub mod chat;
pub mod commands;
pub mod conversation;
pub mod hub;
pub mod lifecycle;
pub mod markdown;
pub mod model;
pub mod needs_you;
pub mod new_session;
pub mod new_terminal;
pub mod pairing;
pub mod past_conversations;
pub mod poke;
pub mod route;
pub mod rpc;
pub mod signer;
pub mod ssh;
pub mod terminal;
pub mod terminal_question;
pub mod transport;

uniffi::setup_scaffolding!();

/// The core's crate version and the protocol generation it speaks, for the Settings screen.
#[uniffi::export]
pub fn version() -> String {
    format!("{} (proto {})", env!("CARGO_PKG_VERSION"), ktrlr_proto::GENERATION)
}

fn probe_theme() -> ktrlr_vt::Theme {
    use ktrlr_vt::Rgb;
    ktrlr_vt::Theme { fg: Rgb(0xff, 0xff, 0xff), bg: Rgb(0, 0, 0), cursor: Rgb(0xff, 0xff, 0xff), selection_bg: Rgb(0x40, 0x40, 0x40), palette16: [Rgb(0x80, 0x80, 0x80); 16], minimum_contrast: 1.0 }
}

/// Link probe: feeds bytes to a libghostty-vt terminal and returns its viewport rows as text. Slice 5's
/// `Terminal` object replaces it.
#[uniffi::export]
pub fn vt_probe(bytes: Vec<u8>, cols: u16, rows: u16) -> Vec<String> {
    let mut vt = ktrlr_vt::Vt::new(cols, rows, probe_theme());
    vt.write(&bytes);
    (0..rows).map(|row| vt.viewport_row(row).unwrap_or_default().iter().map(|cell| cell.text.as_str()).collect::<String>().trim_end().to_owned()).collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn vt_probe_reads_styled_text_back_as_plain_rows() {
        let rows = super::vt_probe(b"hello\x1b[31m red\x1b[0m".to_vec(), 20, 3);
        assert_eq!(rows, ["hello red", "", ""]);
    }

    #[test]
    fn version_names_the_protocol_generation() {
        assert!(super::version().contains("proto"));
    }
}
