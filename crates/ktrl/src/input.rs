//! `ktrl session create --input`, `ktrl task create --input`, `ktrl ask create --input` and `ktrl review put --input`: an op's JSON input from a file or stdin.
//! `ktrl inbox item post --image`: the picture of a card from a file.

use base64::Engine as _;
use clap::parser::ValueSource;
use clap::{Arg, ArgMatches, Command, FromArgMatches as _};
use ktrlr_ops::Validate;
use ktrlr_ops::agent::asks::AskCreateIn;
use ktrlr_ops::agent::reviews::ReviewPutIn;
use ktrlr_ops::agent::sessions::{SessionCreateIn, validate_entries};
use ktrlr_ops::core::inbox::{CardKind, InboxItemPostIn, MAX_POST_IMAGE};
use ktrlr_ops::core::tasks::TaskCreateIn;
use ktrlr_proto::{ErrorKind, RpcError};
use serde_json::{Value, json};

/// The flags that describe one session. With `--input` the JSON describes them, so giving both is a mistake.
const SESSION_FLAGS: [&str; 10] = ["name", "machine", "remote", "path", "clone", "agent", "no_agent", "prompt", "terminals", "props"];
/// The flags that describe the top item of a task tree.
const TASK_FLAGS: [&str; 9] = ["title", "kind", "desc", "parent_id", "machine", "repo", "tags", "assign", "props"];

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

/// Adds `--input` to `task create`, which then needs no title argument.
pub fn add_task_input_flag(create: Command) -> Command {
    create
        .arg(
            Arg::new("input")
                .long("input")
                .value_name("FILE")
                .help("Read the task as JSON from FILE, or from stdin with `-`: task.create's input, with children (each a title, an optional ref, blockers naming refs, and children of its own) to create a tree in one call"),
        )
        .mut_arg("title", |title| title.required(false).required_unless_present("input"))
}

/// The flags that describe the one question of an ask. With `--input` the JSON holds the questions.
const ASK_FLAGS: [&str; 6] = ["question", "header", "options", "multi", "other", "recommend"];
/// What the command line still says of an ask from `--input`: everything that is not one of its questions.
const ASK_CALL_FLAGS: [&str; 9] = ["machine", "session", "agent", "wait", "terminal", "expires", "body", "links", "outlives_session"];

/// Adds `--input` to `ask create`.
pub fn add_ask_input_flag(create: Command) -> Command {
    create.arg(Arg::new("input").long("input").value_name("FILE").help(
        "Read the ask as JSON from FILE, or from stdin with `-`: ask.create's input ({\"questions\": [...]}) or an array of questions, each with a question, 2 to 8 options (label, description) and an optional header, multi and other",
    ))
}

/// The `ask.create` input for `--input`, checked as the daemon would check it so a mistake fails before a daemon starts.
/// Who asks and the wait still come from the command line.
pub fn ask_create(create: &ArgMatches, source: &str) -> Result<Value, RpcError> {
    if let Some(flag) = ASK_FLAGS.iter().find(|id| create.value_source(id) == Some(ValueSource::CommandLine)) {
        return Err(invalid(format!("--input gives the questions: drop the {flag} argument, or put it in the JSON")));
    }
    let flags = AskCreateIn::from_arg_matches(create).map_err(|e| invalid(e.to_string()))?;
    let flags = serde_json::to_value(flags).map_err(|e| invalid(e.to_string()))?;
    check_ask(&read_source(source)?, &flags)
}

fn check_ask(text: &str, flags: &Value) -> Result<Value, RpcError> {
    let mut input = match serde_json::from_str::<Value>(text).map_err(|e| invalid(format!("the input is not JSON: {e}")))? {
        list @ Value::Array(_) => json!({ "questions": list }),
        object @ Value::Object(_) => object,
        _ => return Err(invalid("the input is an object (ask.create's input, with questions) or an array of questions")),
    };
    for key in ASK_CALL_FLAGS {
        if let Some(given) = flags.get(key).filter(|v| !v.is_null()) {
            input[key] = given.clone();
        }
    }
    let typed: AskCreateIn = serde_json::from_value(input.clone()).map_err(|e| invalid(e.to_string()))?;
    typed.validate()?;
    Ok(input)
}

/// The flags that describe the review. The comments come only from the JSON.
const REVIEW_FLAGS: [&str; 5] = ["session", "author", "agent", "summary", "description"];

/// Adds `--input` to `review put`.
pub fn add_review_input_flag(put: Command) -> Command {
    put.arg(
        Arg::new("input")
            .long("input")
            .value_name("FILE")
            .help("Read the review as JSON from FILE, or from stdin with `-`: review.put's input, with the comments (path, start_line, end_line, start_side, kind, severity, text)"),
    )
}

/// The `review.put` input for `--input`, checked as the daemon would check it so a mistake fails before a daemon starts.
pub fn review_put(put: &ArgMatches, source: &str) -> Result<Value, RpcError> {
    if let Some(flag) = REVIEW_FLAGS.iter().find(|id| put.value_source(id) == Some(ValueSource::CommandLine)) {
        return Err(invalid(format!("--input gives the review: drop the {flag} flag, or put it in the JSON")));
    }
    let input: Value = serde_json::from_str(&read_source(source)?).map_err(|e| invalid(format!("the input is not JSON: {e}")))?;
    if !input.is_object() {
        return Err(invalid("the input is one object: review.put's input, with comments"));
    }
    let typed: ReviewPutIn = serde_json::from_value(input.clone()).map_err(|e| invalid(e.to_string()))?;
    typed.validate()?;
    Ok(input)
}

/// Adds `--image` to `inbox item post`. The file is read here, on the machine of the caller, so the post can go to any machine.
pub fn add_image_flag(post: Command) -> Command {
    post.arg(
        Arg::new("image")
            .long("image")
            .value_name("FILE")
            .conflicts_with("kind")
            .help("Post an image card: a PNG, JPEG, GIF or WebP file of at most 2 MiB. --data '{\"alt\": \"...\"}' describes it for someone who cannot see it"),
    )
}

/// The `inbox_item.post` input with the picture at `path`. Validated once the picture is in it: the flags alone are no whole card.
pub fn image_post(post: &ArgMatches, path: &str) -> Result<Value, RpcError> {
    let mut input = InboxItemPostIn::from_arg_matches(post).map_err(|e| invalid(e.to_string()))?;
    let size = std::fs::metadata(path).map_err(|e| invalid(format!("cannot read {path}: {e}")))?.len();
    if size > MAX_POST_IMAGE as u64 {
        return Err(invalid(format!("{path} is {} KiB; an image is at most {} MiB", size.div_ceil(1024), MAX_POST_IMAGE >> 20)));
    }
    let bytes = std::fs::read(path).map_err(|e| invalid(format!("cannot read {path}: {e}")))?;
    input.kind = CardKind::Image;
    input.data.get_or_insert_default().insert("base64".to_owned(), json!(base64::engine::general_purpose::STANDARD.encode(bytes)));
    input.validate()?;
    serde_json::to_value(&input).map_err(|e| invalid(e.to_string()))
}

fn read_source(source: &str) -> Result<String, RpcError> {
    if source == "-" {
        std::io::read_to_string(std::io::stdin()).map_err(|e| invalid(format!("cannot read stdin: {e}")))
    } else {
        std::fs::read_to_string(source).map_err(|e| invalid(format!("cannot read {source}: {e}")))
    }
}

/// The `session.create` input for `--input`, checked as the daemon would check it so a mistake fails before a daemon starts.
pub fn session_create(create: &ArgMatches, source: &str) -> Result<Value, RpcError> {
    if let Some(flag) = SESSION_FLAGS.iter().find(|id| create.value_source(id) == Some(ValueSource::CommandLine)) {
        return Err(invalid(format!("--input gives the sessions: drop the {flag} flag, or put it in the JSON")));
    }
    let mut input = parse(&read_source(source)?)?;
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

/// The `task.create` input for `--input`, checked as the daemon would check it so a mistake fails before a daemon starts.
pub fn task_create(create: &ArgMatches, source: &str) -> Result<Value, RpcError> {
    if let Some(flag) = TASK_FLAGS.iter().find(|id| create.value_source(id) == Some(ValueSource::CommandLine)) {
        return Err(invalid(format!("--input gives the task: drop the {flag} flag, or put it in the JSON")));
    }
    check_task(serde_json::from_str(&read_source(source)?).map_err(|e| invalid(format!("the input is not JSON: {e}")))?)
}

fn check_task(input: Value) -> Result<Value, RpcError> {
    if !input.is_object() {
        return Err(invalid("the input is one object: task.create's input, with children for a tree"));
    }
    let typed: TaskCreateIn = serde_json::from_value(input.clone()).map_err(|e| invalid(e.to_string()))?;
    typed.validate()?;
    Ok(input)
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
    fn an_ask_reads_its_questions_from_an_object_or_an_array_and_keeps_who_asks() {
        let questions = json!([
            {"question": "Which store?", "header": "Storage", "options": [{"label": "Join table", "description": "easy to filter"}, {"label": "JSON column"}]},
            {"question": "Add a migration?", "options": [{"label": "Yes"}, {"label": "No"}]}]);
        let flags = json!({"session": "s-1a2b", "wait": 0.0, "machine": null});
        let from_array = check_ask(&questions.to_string(), &flags).unwrap();
        assert_eq!(from_array, json!({"questions": questions, "session": "s-1a2b", "wait": 0.0}));
        assert_eq!(check_ask(&json!({ "questions": questions }).to_string(), &json!({})).unwrap(), json!({ "questions": questions }));
        let one = json!({"question": "Go?", "options": [{"label": "Yes"}, {"label": "No"}]});
        assert_eq!(check_ask(&one.to_string(), &json!({})).unwrap(), one, "the input of one question stays valid");
        assert!(check_ask(r#"[{"question": "Go?", "options": [{"label": "Yes"}]}]"#, &json!({})).unwrap_err().message.contains("question 1: give 2 to"));
        assert_eq!(check_ask("7", &json!({})).unwrap_err().kind(), ErrorKind::Invalid);
        let options = json!([{"label": "Yes"}, {"label": "No"}]);
        for unknown in [json!({"question": "Go?", "options": options, "wat": 0}), json!([{"question": "Go?", "options": options, "wat": 0}])] {
            assert!(check_ask(&unknown.to_string(), &json!({})).unwrap_err().message.contains("wat"), "{unknown}");
        }
    }

    #[test]
    fn a_review_is_checked_before_any_daemon_is_asked() {
        let put = |text: &str| {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("review.json");
            std::fs::write(&path, text).unwrap();
            let matches = add_review_input_flag(Command::new("put").args(REVIEW_FLAGS.map(|id| Arg::new(id).long(id)))).get_matches_from(["put", "--input", path.to_str().unwrap()]);
            review_put(&matches, path.to_str().unwrap())
        };
        let good = r#"{"summary": "Verdict: fine.", "comments": [{"path": "a.rs", "start_line": 3, "text": "why"}]}"#;
        assert_eq!(put(good).unwrap(), serde_json::from_str::<Value>(good).unwrap());
        assert!(put(r#"{"comments": [{"path": "a.rs", "start_line": 0, "text": "why"}]}"#).unwrap_err().message.contains("lines start at 1"));
        assert!(put(r#"{"comments": [{"path": "a.rs", "startLine": 3, "text": "why"}]}"#).unwrap_err().message.contains("startLine"));
        assert_eq!(put("[1]").unwrap_err().kind(), ErrorKind::Invalid);
    }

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
    fn a_task_tree_is_checked_before_any_daemon_is_asked() {
        let tree = json!({"title": "ship", "type": "epic", "children": [{"title": "a", "ref": "a"}, {"title": "b", "blockers": ["a"], "children": [{"title": "c"}]}]});
        assert_eq!(check_task(tree.clone()).unwrap(), tree);
        let unknown = check_task(json!({"title": "ship", "type": "epic", "children": [{"title": "b", "blockers": ["nope"]}]})).unwrap_err();
        assert!(unknown.message.contains("nope"), "{}", unknown.message);
        assert_eq!(check_task(json!({"title": "ship", "type": "epic", "children": [{"title": "a", "ref": "x"}, {"title": "b", "ref": "x"}]})).unwrap_err().kind(), ErrorKind::Invalid);
        assert_eq!(check_task(json!([{"title": "a"}])).unwrap_err().kind(), ErrorKind::Invalid);
    }

    #[test]
    fn top_level_session_fields_next_to_a_list_are_refused() {
        let error = check(json!({"name": "x", "sessions": [{"name":"a","remote":"r"}]})).unwrap_err();
        assert!(error.message.contains("name"), "{}", error.message);
    }
}
