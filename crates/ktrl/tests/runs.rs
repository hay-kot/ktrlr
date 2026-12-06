// `run exec` runs sh; Windows process control for runs is t-f46si8hg.
#![cfg(unix)]

mod common;

use common::Scratch;
use serde_json::{Value, json};

#[test]
fn follow_prints_every_line_until_the_run_ends() {
    let s = Scratch::new();
    let run = s.json(&["run", "exec", "--title", "slow", "sh", "-c", "echo first; sleep 0.6; echo second >&2; exit 2"]);
    let id = run["run"]["id"].as_str().unwrap();

    let output = s.run(&["run", "logs", id, "--follow"]);
    assert_eq!(output.status.code(), Some(0), "{}", String::from_utf8_lossy(&output.stderr));
    let lines: Vec<Value> = String::from_utf8(output.stdout).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    let texts: Vec<(&str, &str)> = lines.iter().map(|l| (l["stream"].as_str().unwrap(), l["text"].as_str().unwrap())).collect();
    assert_eq!(&texts[..3], [("stdout", "first"), ("stderr", "second"), ("system", "exited with code 2")]);

    let shown = s.json(&["run", "show", id]);
    assert_eq!(shown["run"]["status"], json!("failed"));
    let once = s.json(&["run", "logs", id]);
    assert_eq!(once["finished"], json!(true));
    assert_eq!(once["lines"].as_array().unwrap().len(), lines.len());
}
