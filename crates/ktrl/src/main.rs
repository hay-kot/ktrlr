//! `ktrl`: the command line for the ktrl daemon. Every op in the catalog is a
//! subcommand; `daemon` runs and inspects the daemon itself.

use std::process::ExitCode;

use clap::{Arg, Command, error::ErrorKind as ClapKind};
use ktrlr_ops::{Catalog, cli};
use ktrlr_proto::{ErrorKind, Paths, RpcError};
use serde_json::{Value, json};

mod mcp;
mod stdio;

fn root() -> Command {
    let daemon = Command::new("daemon")
        .about("Run and inspect the ktrl daemon")
        .subcommand_required(true)
        .arg_required_else_help(true)
        .subcommand(Command::new("run").about("Run the daemon in the foreground"))
        .subcommand(
            Command::new("stdio")
                .about("Relay stdin and stdout to the daemon, starting it when absent"),
        )
        .subcommand(Command::new("status").about("Show the running daemon"))
        .subcommand(Command::new("stop").about("Stop the running daemon"));
    let root = Command::new("ktrl")
        .about("The command line and MCP server of the ktrl daemon, a backend any client can use")
        .version(env!("CARGO_PKG_VERSION"))
        .subcommand_required(true)
        .arg_required_else_help(true)
        .subcommand(daemon)
        .subcommand(
            Command::new("ops")
                .about("Print the op catalog as JSON: every op, its layer and its schemas"),
        )
        .subcommand(
            Command::new("events")
                .about("Follow the daemon's events: the subscribe reply, then one JSON line per event")
                .arg(
                    Arg::new("topic")
                        .long("topic")
                        .action(clap::ArgAction::Append)
                        .value_parser(["tasks", "sessions", "config"])
                        .help("Only this topic; repeat for more (default: every topic)"),
                ),
        )
        .subcommand(
            Command::new("mcp")
                .about("Serve the ops as an MCP server on stdio")
                .arg(
                    Arg::new("tools")
                        .long("tools")
                        .value_delimiter(',')
                        .value_name("TOOLSETS")
                        .help("Serve only these toolsets or layers (default: every op)"),
                ),
        );
    cli::command(&Catalog::all(), root)
}

fn main() -> ExitCode {
    let matches = match root().try_get_matches() {
        Ok(matches) => matches,
        Err(e) => {
            let _ = e.print();
            return ExitCode::from(match e.kind() {
                ClapKind::DisplayHelp | ClapKind::DisplayVersion => 0,
                _ => 2,
            });
        }
    };
    match run(&matches) {
        Ok(Some(value)) => {
            println!("{value}");
            ExitCode::SUCCESS
        }
        Ok(None) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!(
                "{}",
                json!({"kind": e.kind().as_str(), "message": e.message, "hint": e.data.hint})
            );
            ExitCode::from(e.kind().exit_code())
        }
    }
}

fn run(matches: &clap::ArgMatches) -> Result<Option<Value>, RpcError> {
    let paths = Paths::from_env();
    if let Some(("daemon", daemon)) = matches.subcommand() {
        return match daemon.subcommand_name() {
            Some("run") => ktrlr_daemon::run(paths).map(|()| None).map_err(internal),
            Some("stdio") => stdio::relay(&paths).map(|()| None),
            Some("status") => ktrlr_client::connect_existing(&paths, &client_name())?
                .call("daemon.status", json!({}))
                .map(Some),
            Some("stop") => ktrlr_client::stop(&paths, &client_name())
                .map(|stopped| Some(json!({"stopped": stopped}))),
            _ => unreachable!("clap requires a daemon subcommand"),
        };
    }
    let catalog = Catalog::all();
    if matches.subcommand_name() == Some("ops") {
        return Ok(Some(catalog.document()));
    }
    let caller = std::env::var("KTRLR_SESSION")
        .ok()
        .filter(|s| !s.is_empty());
    if let Some(("events", events)) = matches.subcommand() {
        let topics = events.get_many::<String>("topic").into_iter().flatten().map(|t| serde_json::from_value(json!(t)).expect("clap checked the topic")).collect();
        return follow(connect(&paths, caller)?, topics).map(|()| None);
    }
    if let Some(("mcp", mcp)) = matches.subcommand() {
        let names: Vec<String> = mcp
            .get_many::<String>("tools")
            .map(|names| names.cloned().collect())
            .unwrap_or_default();
        let served = if names.is_empty() {
            catalog
        } else {
            catalog.select(&names)?
        };
        let stdin = std::io::stdin().lock();
        let stdout = std::io::stdout().lock();
        return mcp::serve(served, paths, caller, stdin, stdout)
            .map(|()| None)
            .map_err(internal);
    }
    let (op, input) =
        cli::matched(&catalog, matches).expect("clap only matches declared subcommands")?;
    connect(&paths, caller)?.call(op.spec.name, input).map(Some)
}

/// Prints the subscribe reply, then each event, `missed` and heartbeat as the
/// notification line the daemon sent, until the daemon goes away.
fn follow(client: ktrlr_client::Client, topics: Vec<ktrlr_proto::Topic>) -> Result<(), RpcError> {
    use std::io::Write;
    let (reply, mut events) = client.subscribe(topics)?;
    let mut out = std::io::stdout().lock();
    let reply = serde_json::to_value(reply).map_err(|e| RpcError::new(ErrorKind::Internal, e.to_string()))?;
    let mut print = |line: Value| writeln!(out, "{line}").and_then(|()| out.flush()).map_err(|e| RpcError::new(ErrorKind::Unavailable, e.to_string()));
    print(reply)?;
    loop {
        let line = match events.next()? {
            ktrlr_client::Notice::Event(event) => json!({"method": "event", "params": event}),
            ktrlr_client::Notice::Missed(missed) => json!({"method": "missed", "params": missed}),
            ktrlr_client::Notice::Heartbeat => continue,
        };
        print(line)?;
    }
}

fn client_name() -> String {
    format!("ktrl {}", ktrlr_client::VERSION)
}

/// This executable starts the daemon, so the CLI and the daemon it starts are
/// one build.
fn launcher() -> Result<ktrlr_client::Launcher, RpcError> {
    std::env::current_exe()
        .map(ktrlr_client::Launcher::new)
        .map_err(|e| {
            RpcError::new(
                ErrorKind::Unavailable,
                format!("cannot find the ktrl executable: {e}"),
            )
        })
}

pub(crate) fn connect(
    paths: &Paths,
    caller: Option<String>,
) -> Result<ktrlr_client::Client, RpcError> {
    let launcher = launcher()?;
    ktrlr_client::connect(paths, Some(&launcher), &client_name(), caller).map(|(client, _)| client)
}

/// `daemon run` fails with an `RpcError` for expected refusals (lock held, socket
/// too long); anything else is an internal failure.
fn internal(e: anyhow::Error) -> RpcError {
    match e.downcast::<RpcError>() {
        Ok(e) => e,
        Err(e) => RpcError::new(ErrorKind::Internal, format!("{e:#}")),
    }
}
