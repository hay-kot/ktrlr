//! `defaults/AGENTS.md` is how agents learn what ktrl can do, so it names every
//! op in the catalog. Reviews kept finding ops that shipped without a line
//! there: the conversation ops of 5f217e70 reached main with none, and the gate
//! released them as backend only. The guide names an op as its command
//! (`ktrl conversation send`) or as its op name (`conversation.send`).

use serde_json::Value;

/// Ops the guide did not name when this check came in. Each leaves the list
/// with the guide line that names it.
const NOT_YET_IN_THE_GUIDE: &[&str] = &[
    "drive.comments_sent",
    "machine.rename",
    "pin.list",
    "review.seen",
    "terminal.hc",
    "terminal.keys",
    "terminal.read",
];

/// The ways the guide can name `op`: the command, with the group's and the verb's underscores as
/// dashes or as words, or the op name itself.
fn names(op: &str) -> Vec<String> {
    let (group, verb) = op.split_once('.').expect("an op name is group.verb");
    let verb = verb.replace('_', "-");
    vec![format!("ktrl {} {verb}", group.replace('_', "-")), format!("ktrl {} {verb}", group.replace('_', " ")), op.to_owned()]
}

/// The catalog ops that `guide` never names.
fn unnamed<'a>(ops: &[&'a str], guide: &str) -> Vec<&'a str> {
    let guide = guide.split_whitespace().collect::<Vec<_>>().join(" ");
    ops.iter().copied().filter(|op| !names(op).iter().any(|name| guide.contains(name.as_str()))).collect()
}

#[test]
fn the_guide_names_every_ktrl_op() {
    let catalog: Value = serde_json::from_str(include_str!("../../../api/ktrl-ops.json")).unwrap();
    let ops: Vec<&str> = catalog["ops"].as_array().unwrap().iter().map(|op| op["name"].as_str().unwrap()).collect();
    let missing = unnamed(&ops, include_str!("../../../defaults/AGENTS.md"));
    let mut problems: Vec<String> = missing
        .iter()
        .filter(|op| !NOT_YET_IN_THE_GUIDE.contains(op))
        .map(|op| format!("{op}: name it in defaults/AGENTS.md, under \"The ktrl daemon\", as `{}` with its arguments", names(op)[0]))
        .collect();
    for op in NOT_YET_IN_THE_GUIDE {
        if !missing.contains(op) {
            problems.push(format!("{op} is in the guide now: remove it from NOT_YET_IN_THE_GUIDE"));
        }
    }
    assert!(problems.is_empty(), "\n{}", problems.join("\n"));
}

#[test]
fn an_op_counts_as_named_by_its_command_or_its_op_name_across_line_breaks() {
    let ops = ["conversation.send", "inbox_item.list", "repo_folder.set", "task.next"];
    let guide = "Use `ktrl conversation\n  send <session>`, `ktrl inbox item list` and repo_folder.set.";
    assert_eq!(unnamed(&ops, guide), ["task.next"]);
    assert_eq!(unnamed(&["repo_folder.set"], "`ktrl repo-folder set <path>`"), Vec::<&str>::new());
    assert_eq!(unnamed(&["conversation.send"], "conversation send"), ["conversation.send"], "a bare phrase is not the command");
}
