use std::collections::BTreeMap;

use clap::{ArgMatches, Command};
use ktrlr_proto::RpcError;
use serde_json::Value;

use crate::{Catalog, OpInfo};

/// `task.comment` is `["task", "comment"]`. Underscores in the resource split it
/// into levels: `task_context.get` is `["task", "context", "get"]`.
pub fn cli_path(name: &'static str) -> Vec<&'static str> {
    let (resource, verb) = name.split_once('.').expect("an op name is <resource>.<verb>");
    resource.split('_').chain(std::iter::once(verb)).collect()
}

#[derive(Default)]
struct Node<'a> {
    children: BTreeMap<&'static str, Node<'a>>,
    op: Option<&'a OpInfo>,
}

/// One line per command group, keyed by the group's path joined with spaces. Groups are built from op names, so this is where their `--help` text lives.
pub(crate) const GROUP_ABOUT: &[(&str, &str)] = &[
    ("action", "Run the actions of actions.yml"),
    ("agent", "Detect, configure and wire agent programs"),
    ("ask", "Ask the person questions and read the answers"),
    ("branch", "List, switch, push and sync a session's branches"),
    ("pr", "Draft and open the pull request of a session's branch"),
    ("cloud", "Share Drive documents through Ktrlr Cloud"),
    ("conversation", "Read and drive a session's agent conversation"),
    ("debug", "Profile and measure the daemon, app and core"),
    ("diff", "Read the diff of a session's changes"),
    ("drive", "Read, write and comment on Drive documents"),
    ("file", "Read files and folders on a machine"),
    ("glossary", "Look up the terms a project's glossary defines"),
    ("inbox", "Manage inboxes and the items they hold"),
    ("inbox folder", "Group inboxes into folders"),
    ("inbox item", "Read, post and archive inbox items"),
    ("input", "Report what the person is doing"),
    ("kv", "Read and write key/value records"),
    ("machine", "Add, link and update machines"),
    ("memory", "Recall, record and review memories"),
    ("notification", "Raise, list and read notifications"),
    ("piece", "Rename workflows and agent workspaces"),
    ("pin", "Pin terminals and sessions"),
    ("plugin", "Install and manage plugins"),
    ("plugin binding", "Point plugin keys at inboxes and Drive"),
    ("plugin collection", "Load plugin collections on a machine"),
    ("plugin input", "Set the inputs a plugin asks for"),
    ("plugin job", "Switch plugin workflows and schedules on or off"),
    ("plugin source", "Trust or distrust plugin sources"),
    ("port", "Forward ports from other machines"),
    ("push", "Send push notifications to a phone"),
    ("repo", "Read, list and commit git repositories"),
    ("repo checkout", "Show and set how new sessions check out a repository"),
    ("repo folder", "Find and set the folders of repositories"),
    ("review", "Review a session's branch diff"),
    ("rules", "Show which setup rules apply to a repository"),
    ("run", "Start, follow and cancel background runs"),
    ("schedule", "List, pause and run workspace schedules"),
    ("session", "Create, read and manage coding sessions"),
    ("setup", "Check that a machine is ready to work"),
    ("tag", "List and change tags"),
    ("task", "Create, update and track tasks and epics"),
    ("task group", "Declare tag namespaces for tasks"),
    ("terminal", "Read and type into terminals"),
    ("share", "Show and change a machine's session sharing settings"),
    ("user", "Show and set the user of a machine's daemon"),
    ("workflow", "Create, run and edit workflows"),
    ("workspace", "Create and manage agent workspaces"),
];

fn group_about(path: &str) -> Option<&'static str> {
    GROUP_ABOUT.iter().find(|(key, _)| *key == path).map(|(_, about)| *about)
}

impl Node<'_> {
    fn into_command(self, path: &[&'static str]) -> Command {
        let name = path.last().copied().expect("a command path has a name");
        match self.op {
            Some(op) => {
                // After cli_args: clap gives a command the doc comment of a struct its input flattens as its about.
                let mut command = (op.cli_args)(Command::new(name)).about(op.spec.summary);
                if !op.spec.guidance.is_empty() {
                    command = command.long_about(format!("{}.\n\n{}", op.spec.summary, op.spec.guidance));
                }
                command
            }
            None => {
                let mut command = Command::new(name).subcommand_required(true).arg_required_else_help(true);
                if let Some(about) = group_about(&path.join(" ")) {
                    command = command.about(about);
                }
                for (child_name, child) in self.children {
                    command = command.subcommand(child.into_command(&[path, &[child_name]].concat()));
                }
                command
            }
        }
    }
}

/// Adds `<resource> <verb>` subcommands for every op: `task.comment` becomes `task comment`.
pub fn command(catalog: &Catalog, root: Command) -> Command {
    let mut top = Node::default();
    for op in catalog.iter() {
        let mut node = &mut top;
        for part in cli_path(op.spec.name) {
            node = node.children.entry(part).or_default();
        }
        node.op = Some(op);
    }
    top.children.into_iter().fold(root, |root, (name, node)| {
        // A group the binary already declares by hand (`ktrl daemon run`) takes the ops of that resource as more subcommands.
        if root.find_subcommand(name).is_some() {
            return root.mut_subcommand(name, |group| node.children.into_iter().fold(group, |group, (child, node)| group.subcommand(node.into_command(&[name, child]))));
        }
        root.subcommand(node.into_command(&[name]))
    })
}

/// Finds the op the parsed command line selected and builds its JSON input.
/// `None` means no op subcommand matched.
pub fn matched<'a>(catalog: &'a Catalog, matches: &ArgMatches) -> Option<Result<(&'a OpInfo, Value), RpcError>> {
    let mut path = Vec::new();
    let mut leaf = matches;
    while let Some((name, sub)) = leaf.subcommand() {
        path.push(name);
        leaf = sub;
    }
    let op = catalog.iter().find(|op| cli_path(op.spec.name) == path)?;
    Some((op.cli_input)(leaf).map(|input| (op, input)))
}
