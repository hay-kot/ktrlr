//! The surface this daemon serves (`ktrlr_proto::surface`), and the test hooks that make a debug build answer as an
//! older daemon would (t-duqvynoj). A release build ignores the hooks.

use std::sync::OnceLock;

use ktrlr_proto::surface::{Missing, Surface};
use ktrlr_proto::{ErrorKind, RpcError};
use serde_json::Value;

pub(crate) struct Own {
    pub surface: Surface,
    pub hash: String,
    /// The full surface while `KTRLR_TEST_SURFACE_DROP` takes part of it away; None otherwise.
    full: Option<Surface>,
}

pub(crate) fn own() -> &'static Own {
    static OWN: OnceLock<Own> = OnceLock::new();
    OWN.get_or_init(|| {
        let full = ktrlr_ops::Catalog::all().surface();
        match test_hook("KTRLR_TEST_SURFACE_DROP") {
            Some(spec) => {
                let surface = full.clone().without(&spec);
                Own { hash: surface.hash(), surface, full: Some(full) }
            }
            None => Own { hash: full.hash(), surface: full, full: None },
        }
    })
}

/// The generations this daemon speaks, newest first: `ktrlr_proto::SUPPORTED_GENERATIONS`, or in a debug build
/// `KTRLR_TEST_GENERATION` as a comma-separated list (`2,1`: a daemon after a bump that still bridges 1; `2`: one
/// without the bridge).
pub(crate) fn generations() -> &'static [u32] {
    static GENERATIONS: OnceLock<Vec<u32>> = OnceLock::new();
    GENERATIONS.get_or_init(|| {
        test_hook("KTRLR_TEST_GENERATION")
            .map(|spec| spec.split(',').filter_map(|g| g.trim().parse().ok()).collect::<Vec<u32>>())
            .filter(|g| !g.is_empty())
            .unwrap_or_else(|| ktrlr_proto::SUPPORTED_GENERATIONS.to_vec())
    })
}

/// The generations as a hint says them: "1", "2 and 1".
pub(crate) fn generations_said() -> String {
    let all: Vec<String> = generations().iter().map(u32::to_string).collect();
    match all.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
        _ => all.join(""),
    }
}

/// The version this daemon reports in `hello` to `client`: `KTRLR_TEST_VERSION` to a hub's link in a debug build. Every
/// other client gets the real one, because `ktrl` and the app replace a daemon older than themselves.
pub(crate) fn version_for(client: Option<&str>) -> String {
    client.filter(|c| c.starts_with(ktrlr_proto::HUB_CLIENT)).and_then(|_| test_hook("KTRLR_TEST_VERSION")).unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_owned())
}

fn test_hook(name: &str) -> Option<String> {
    cfg!(debug_assertions).then(|| std::env::var(name).ok()).flatten().filter(|v| !v.trim().is_empty())
}

/// Under `KTRLR_TEST_SURFACE_DROP`, what an older daemon does with a call its build lacks: it refuses an op it does not
/// know, and its parser drops an input field it does not know without a word. Ops outside the catalog pass.
pub(crate) fn as_older(method: &str, params: &mut Value) -> Result<(), RpcError> {
    let own = own();
    let Some(full) = &own.full else { return Ok(()) };
    if !full.has_op(method) {
        return Ok(());
    }
    loop {
        match own.surface.missing(method, params) {
            None => return Ok(()),
            Some(Missing::Op) => return Err(RpcError::new(ErrorKind::UnknownMethod, format!("unknown method {method}"))),
            Some(Missing::Field(path)) => remove(params, &path),
        }
    }
}

fn remove(value: &mut Value, path: &str) {
    match path.split_once('.') {
        Some((head, rest)) => {
            if let Some(child) = value.get_mut(head) {
                remove(child, rest);
            }
        }
        None => {
            if let Some(object) = value.as_object_mut() {
                object.remove(path);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remove_takes_a_nested_field_out() {
        let mut params = serde_json::json!({"size": {"cols": 1, "rows": 2}, "resume": "c"});
        remove(&mut params, "size.cols");
        remove(&mut params, "resume");
        assert_eq!(params, serde_json::json!({"size": {"rows": 2}}));
    }
}
