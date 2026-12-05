//! `ktrl session create --input`: the JSON for one session or a list, from a file or stdin.

use clap::parser::ValueSource;
use clap::{Arg, ArgMatches, Command};
use ktrlr_ops::Validate;
use ktrlr_ops::agent::sessions::{SessionCreateIn, validate_entries};
use ktrlr_proto::{ErrorKind, RpcError};
use serde_json::{Value, json};

/// The flags that describe one session. With `--input` the JSON describes them, so giving both is a mistake.
const SESSION_FLAGS: [&str; 10] = ["name", "machine", "remote", "path", "clone", "agent", "no_agent", "prompt", "terminals", "props"];

fn invalid(message: impl Into<String>) -> RpcError {
    RpcError::new(ErrorKind::Invalid, message)
}

/// Adds `--input` to `session create`.
pub fn add_input_flag(create: Command) -> Command {
    create.arg(
        Arg::new("input")
            .long("input")
            .value_name("FILE")
            .help("Read the sessions as JSON from FILE, or from stdin with `-`: an object (one session, or {\"sessions\": [...]}) or an array of sessions"),
    )
}

/// The `session.create` input for `--input`, checked as the daemon would check it so a mistake fails before a daemon starts.
pub fn session_create(create: &ArgMatches, source: &str) -> Result<Value, RpcError> {
    if let Some(flag) = SESSION_FLAGS.iter().find(|id| create.value_source(id) == Some(ValueSource::CommandLine)) {
        return Err(invalid(format!("--input gives the sessions: drop the {flag} flag, or put it in the JSON")));
    }
    let text = if source == "-" {
        std::io::read_to_string(std::io::stdin()).map_err(|e| invalid(format!("cannot read stdin: {e}")))?
    } else {
        std::fs::read_to_string(source).map_err(|e| invalid(format!("cannot read {source}: {e}")))?
    };
    let mut input = parse(&text)?;
    if create.get_flag("wait") {
        input["wait"] = json!(true);
    }
    check(input)
}

/// An array is a list of sessions, so it becomes `{sessions: [...]}`. An object is the input as it is.
fn parse(text: &str) -> Result<Value, RpcError> {
    match serde_json::from_str::<Value>(text).map_err(|e| invalid(format!("the input is not JSON: {e}")))? {
        list @ Value::Array(_) => Ok(json!({ "sessions": list })),
        object @ Value::Object(_) => Ok(object),
        _ => Err(invalid("the input is an object (one session, or {\"sessions\": [...]}) or an array of sessions")),
    }
}

fn check(input: Value) -> Result<Value, RpcError> {
    let typed: SessionCreateIn = serde_json::from_value(input.clone()).map_err(|e| invalid(e.to_string()))?;
    typed.validate()?;
    if let Some(list) = &typed.sessions {
        validate_entries(list)?;
    }
    Ok(input)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bare_array_becomes_a_sessions_list() {
        let input = parse(r#"[{"name":"a","remote":"r"},{"name":"b","path":"/x"}]"#).unwrap();
        assert_eq!(input, json!({"sessions": [{"name":"a","remote":"r"},{"name":"b","path":"/x"}]}));
        assert!(check(input).is_ok());
    }

    #[test]
    fn an_object_is_one_session_or_a_list_as_it_is() {
        let one = parse(r#"{"name":"a","remote":"r"}"#).unwrap();
        assert_eq!(one, json!({"name":"a","remote":"r"}));
        assert!(check(one).is_ok());
        let list = parse(r#"{"sessions":[{"name":"a","remote":"r"}],"wait":true}"#).unwrap();
        assert!(check(list).is_ok());
    }

    #[test]
    fn a_scalar_or_text_that_is_not_json_is_refused() {
        assert_eq!(parse("3").unwrap_err().kind(), ErrorKind::Invalid);
        assert_eq!(parse("name: a").unwrap_err().kind(), ErrorKind::Invalid);
    }

    #[test]
    fn bad_entries_are_named_by_index_before_any_daemon_is_asked() {
        let input = parse(r#"[{"name":"a","remote":"r"},{"name":"b"},{"name":"c","remote":"r","path":"/x"}]"#).unwrap();
        let error = check(input).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Invalid);
        let detail = error.data.detail.unwrap();
        assert_eq!(detail.as_array().unwrap().iter().map(|d| d["index"].as_u64().unwrap()).collect::<Vec<_>>(), [1, 2]);
    }

    #[test]
    fn top_level_session_fields_next_to_a_list_are_refused() {
        let error = check(json!({"name": "x", "sessions": [{"name":"a","remote":"r"}]})).unwrap_err();
        assert!(error.message.contains("name"), "{}", error.message);
    }
}
