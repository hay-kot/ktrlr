use std::collections::BTreeMap;

use clap::{ArgMatches, Command};
use ktrlr_proto::RpcError;
use serde_json::Value;

use crate::{Catalog, OpInfo};

/// `task.comment` is `["task", "comment"]`. Underscores in the resource split it
/// into levels: `task_context.get` is `["task", "context", "get"]`.
pub fn cli_path(name: &'static str) -> Vec<&'static str> {
    let (resource, verb) = name
        .split_once('.')
        .expect("an op name is <resource>.<verb>");
    resource.split('_').chain(std::iter::once(verb)).collect()
}

#[derive(Default)]
struct Node<'a> {
    children: BTreeMap<&'static str, Node<'a>>,
    op: Option<&'a OpInfo>,
}

impl Node<'_> {
    fn into_command(self, name: &'static str) -> Command {
        match self.op {
            Some(op) => {
                let mut command = Command::new(name).about(op.spec.summary);
                if !op.spec.guidance.is_empty() {
                    command =
                        command.long_about(format!("{}.\n\n{}", op.spec.summary, op.spec.guidance));
                }
                (op.cli_args)(command)
            }
            None => {
                let mut command = Command::new(name)
                    .subcommand_required(true)
                    .arg_required_else_help(true);
                for (child_name, child) in self.children {
                    command = command.subcommand(child.into_command(child_name));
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
            return root.mut_subcommand(name, |group| {
                node.children
                    .into_iter()
                    .fold(group, |group, (child, node)| group.subcommand(node.into_command(child)))
            });
        }
        root.subcommand(node.into_command(name))
    })
}

/// Finds the op the parsed command line selected and builds its JSON input.
/// `None` means no op subcommand matched.
pub fn matched<'a>(
    catalog: &'a Catalog,
    matches: &ArgMatches,
) -> Option<Result<(&'a OpInfo, Value), RpcError>> {
    let mut path = Vec::new();
    let mut leaf = matches;
    while let Some((name, sub)) = leaf.subcommand() {
        path.push(name);
        leaf = sub;
    }
    let op = catalog.iter().find(|op| cli_path(op.spec.name) == path)?;
    Some((op.cli_input)(leaf).map(|input| (op, input)))
}
