//! `defaults/AGENTS.md` is how agents learn what ktrl can do, so it names every
//! op in the catalog. Reviews kept finding ops that shipped without a line
//! there: the conversation ops of 5f217e70 reached main with none, and the gate
//! released them as backend only. The guide names an op as its command
//! (`ktrl conversation send`) or as its op name (`conversation.send`).

use serde_json::Value;

/// The ways the guide can name `op`: the command, with the group's underscores as dashes or as
/// words and the verb's as dashes or kept (`ktrl drive comments_sent`), or the op name itself.
fn names(op: &str) -> Vec<String> {
    let (group, verb) = op.split_once('.').expect("an op name is group.verb");
    let mut names = vec![op.to_owned()];
    for group in [group.replace('_', "-"), group.replace('_', " ")] {
        for verb in [verb.replace('_', "-"), verb.to_owned()] {
            names.push(format!("ktrl {group} {verb}"));
        }
    }
    names
}

/// `guide` on one line, with each list of verbs (`ktrl terminal list|read|send`) also written
/// out as one command per verb.
fn spelled_out(guide: &str) -> String {
    let words: Vec<&str> = guide.split_whitespace().collect();
    let mut text = words.join(" ");
    for pair in words.windows(3).filter(|w| w[0].ends_with("ktrl") && w[2].contains('|')) {
        let group = pair[1];
        for verb in pair[2].split('|') {
            let verb = verb.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '_' && c != '-');
            text.push_str(&format!(" ktrl {group} {verb}"));
        }
    }
    text
}

/// The catalog ops that `guide` never names.
fn unnamed<'a>(ops: &[&'a str], guide: &str) -> Vec<&'a str> {
    let guide = spelled_out(guide);
    ops.iter().copied().filter(|op| !names(op).iter().any(|name| guide.contains(name.as_str()))).collect()
}

#[test]
fn the_guide_names_every_ktrl_op() {
    let catalog: Value = serde_json::from_str(include_str!("../../../api/ktrl-ops.json")).unwrap();
    let ops: Vec<&str> = catalog["ops"].as_array().unwrap().iter().map(|op| op["name"].as_str().unwrap()).collect();
    let missing = unnamed(&ops, include_str!("../../../defaults/AGENTS.md"));
    let problems: Vec<String> = missing.iter().map(|op| format!("{op}: name it in defaults/AGENTS.md, under \"The ktrl daemon\", as `{}` with its arguments", names(op)[1])).collect();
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

#[test]
fn a_list_of_verbs_names_each_of_its_ops() {
    let ops = ["terminal.read", "terminal.keys", "terminal.hc", "machine.rename", "drive.comments_sent"];
    let guide = "`ktrl terminal list|read|keys` and `ktrl machine update|remove|rename <machine>`; `ktrl drive comments_sent <id>`.";
    assert_eq!(unnamed(&ops, guide), ["terminal.hc"]);
}
