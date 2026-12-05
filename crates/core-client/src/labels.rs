//! Labels any tool can put on a terminal to change what ktrlr does with it.

use serde_json::Value;

use crate::types::Labels;

/// `ktrlr.keep=0`: ktrlr shows the terminal but never turns on core's keep for
/// it. A kept terminal whose program a signal ends comes back as a login shell,
/// so a tool that watches its program's exit (a service runner) opts out here.
/// The pane then closes when the program ends, and its pin goes with it.
pub const KEEP: &str = "ktrlr.keep";

/// Whether a core terminal record (`terminal.get`, a list entry) opts out of keep.
pub fn opts_out_of_keep(record: &Value) -> bool {
    record.get("labels").and_then(|l| l.get(KEEP)).and_then(Value::as_str) == Some("0")
}

/// Whether these labels opt their terminal out of keep.
pub fn labels_opt_out_of_keep(labels: &Labels) -> bool {
    labels.get(KEEP).map(String::as_str) == Some("0")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_zero_opts_out() {
        assert!(opts_out_of_keep(&json!({"labels": {"ktrlr.keep": "0"}})));
        for labels in [json!({}), json!({"ktrlr.keep": "1"}), json!({"ktrlr.keep": ""}), json!({"keep": "0"})] {
            assert!(!opts_out_of_keep(&json!({ "labels": labels })), "{labels}");
        }
        assert!(labels_opt_out_of_keep(&Labels::from([(KEEP.into(), "0".into())])));
        assert!(!labels_opt_out_of_keep(&Labels::new()));
    }
}
