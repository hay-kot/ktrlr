//! `ktrl mcp-header`: one header of a remote MCP server, from the server's `headers_helper`.
//!
//! Claude and codex run a helper themselves and read all its headers. Pi takes one command per header, so its file runs this.
//! The output holds a secret, so no error here quotes it, not even through a parser's message.

use std::io;
use std::time::Duration;

use ktrlr_proto::{ErrorKind, RpcError};
use serde_json::Value;

use crate::machines::capture_command_group;
use crate::platform::shell_command;

/// Pi gives up after 10 seconds and then ends only its own child, so this ends the helper before that.
const LIMIT: Duration = Duration::from_secs(9);
const MAX_OUTPUT: usize = 64 * 1024;

/// Runs `helper` in the shell and answers the value of `header`. Any other header in the output is an error: pi would
/// connect without it, and the server's own refusal would not say why.
pub fn mcp_header(header: &str, helper: &str) -> Result<String, RpcError> {
    header_within(header, helper, LIMIT)
}

fn header_within(header: &str, helper: &str, limit: Duration) -> Result<String, RpcError> {
    let failed = |what: String| RpcError::new(ErrorKind::Unavailable, format!("the headers_helper command {what}")).hint("run the command on its own to see why");
    let answer = capture_command_group(shell_command(helper), None, limit, MAX_OUTPUT + 1).map_err(|e| match e.kind() {
        io::ErrorKind::TimedOut => failed(format!("did not finish in {} seconds", limit.as_secs_f32())),
        _ => failed(format!("did not run: {e}")),
    })?;
    if answer.code != 0 {
        return Err(failed(match answer.signal {
            Some(signal) => format!("was ended by signal {signal}"),
            None => format!("exited with code {}", answer.code),
        }));
    }
    if answer.stdout.len() > MAX_OUTPUT {
        return Err(failed(format!("printed more than {MAX_OUTPUT} bytes")));
    }
    only_header(header, &answer.stdout).map_err(|what| {
        RpcError::new(ErrorKind::Invalid, format!("the headers_helper command {what}")).hint(format!("it must print one JSON object that holds only {header}, such as {{\"{header}\":\"<value>\"}}"))
    })
}

fn only_header(header: &str, output: &[u8]) -> Result<String, String> {
    let Ok(Value::Object(headers)) = serde_json::from_slice(output) else {
        return Err("did not print a JSON object".into());
    };
    let (wanted, others): (Vec<_>, Vec<_>) = headers.into_iter().partition(|(name, _)| name.eq_ignore_ascii_case(header));
    if !others.is_empty() {
        return Err(format!("printed a header other than {header}, which pi cannot take from a helper"));
    }
    let mut wanted = wanted.into_iter().map(|(_, value)| value);
    match (wanted.next(), wanted.next()) {
        (None, _) => Err(format!("printed no {header} header")),
        (Some(_), Some(_)) => Err(format!("printed {header} twice")),
        (Some(Value::String(value)), None) if !value.trim().is_empty() && !value.chars().any(char::is_control) => Ok(value),
        (Some(_), None) => Err(format!("printed a value for {header} that is not one line of text")),
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    const SECRET: &str = "s3cr3t-t0ken";

    #[test]
    fn the_value_of_the_header_comes_back_whatever_its_letter_case() {
        for name in ["Authorization", "authorization"] {
            let helper = format!("t=$(printf {SECRET}) && printf '{{\"{name}\":\"Bearer %s\"}}\\n' \"$t\"");
            assert_eq!(mcp_header("Authorization", &helper).unwrap(), format!("Bearer {SECRET}"));
        }
    }

    #[test]
    fn a_bad_answer_fails_and_no_error_quotes_it() {
        let bearer = format!(r#""Authorization":"Bearer {SECRET}""#);
        for (output, then, needle) in [
            (format!("{{{bearer}}}"), "exit 3", "exited with code 3"),
            (format!("{{{bearer}}}"), "echo ${NO_SUCH?s3cr3t-t0ken}", "exited with code"),
            (format!("{{{bearer}}}"), "kill -9 $$", "ended by signal 9"),
            (SECRET.to_owned(), "", "did not print a JSON object"),
            (format!("{{{bearer}"), "", "did not print a JSON object"),
            (format!(r#""{SECRET}""#), "", "did not print a JSON object"),
            (format!(r#"["{SECRET}"]"#), "", "did not print a JSON object"),
            (String::new(), "", "did not print a JSON object"),
            ("{}".to_owned(), "", "no Authorization header"),
            (format!(r#"{{{bearer},"X-{SECRET}":"{SECRET}"}}"#), "", "a header other than Authorization"),
            (format!(r#"{{{bearer},"authorization":"{SECRET}"}}"#), "", "Authorization twice"),
            (format!(r#"{{"Authorization":["{SECRET}"]}}"#), "", "not one line of text"),
            (format!(r#"{{"Authorization":"{SECRET}\nX-Other: 1"}}"#), "", "not one line of text"),
            (r#"{"Authorization":" "}"#.to_owned(), "", "not one line of text"),
            (format!(r#"{{"Authorization":"{}"}}"#, SECRET.repeat(MAX_OUTPUT / 8)), "", "more than"),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let file = dir.path().join("out");
            std::fs::write(&file, &output).unwrap();
            let error = mcp_header("Authorization", &format!("cat '{}'\n{then}", file.display())).unwrap_err();
            assert!(error.message.contains(needle), "{then}: {}", error.message);
            assert!(!format!("{error:?}").contains(SECRET), "{error:?}");
        }
    }

    #[test]
    fn a_helper_that_hangs_is_ended() {
        let error = header_within("Authorization", "printf s3cr3t-t0ken; sleep 600", Duration::from_millis(100)).unwrap_err();
        assert!(error.message.contains("did not finish in 0.1 seconds"), "{}", error.message);
        assert!(!format!("{error:?}").contains(SECRET), "{error:?}");
        assert!(LIMIT < Duration::from_secs(10), "pi would give up first and leave the helper running");
    }

    #[test]
    fn a_helper_that_hangs_ends_with_what_it_started() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("pid");
        let helper = format!("sleep 600 & echo $! > '{0}.tmp'; mv '{0}.tmp' '{0}'; wait", file.display());
        let run = std::thread::spawn(move || header_within("Authorization", &helper, Duration::from_secs(10)));
        test_support::wait_for("the sleep's pid", || file.exists());
        let pid: u32 = std::fs::read_to_string(&file).unwrap().trim().parse().unwrap();
        assert!(run.join().unwrap().unwrap_err().message.contains("did not finish"));
        test_support::wait_for("the sleep's end", || !crate::platform::alive(pid));
    }
}
