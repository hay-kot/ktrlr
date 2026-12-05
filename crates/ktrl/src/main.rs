//! `ktrl`: the command line for the ktrl daemon. Every op in the catalog is a
//! subcommand; `daemon` runs and inspects the daemon itself.

use std::process::ExitCode;

use clap::{Command, error::ErrorKind as ClapKind};
use ktrlr_daemon::client;
use ktrlr_ops::{Catalog, cli};
use ktrlr_proto::{ErrorKind, Paths, RpcError};
use serde_json::{Value, json};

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
        .about("Tasks for coding agents, kept by one local daemon")
        .version(env!("CARGO_PKG_VERSION"))
        .subcommand_required(true)
        .arg_required_else_help(true)
        .subcommand(daemon);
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
            Some("status") => client::connect_existing(&paths)?
                .call("daemon.status", json!({}))
                .map(Some),
            Some("stop") => client::stop(&paths).map(|stopped| Some(json!({"stopped": stopped}))),
            _ => unreachable!("clap requires a daemon subcommand"),
        };
    }
    let catalog = Catalog::all();
    let (op, input) =
        cli::matched(&catalog, matches).expect("clap only matches declared subcommands")?;
    let caller = std::env::var("KTRLR_SESSION")
        .ok()
        .filter(|s| !s.is_empty());
    client::connect(&paths, caller)?
        .call(op.spec.name, input)
        .map(Some)
}

/// `daemon run` fails with an `RpcError` for expected refusals (lock held, socket
/// too long); anything else is an internal failure.
fn internal(e: anyhow::Error) -> RpcError {
    match e.downcast::<RpcError>() {
        Ok(e) => e,
        Err(e) => RpcError::new(ErrorKind::Internal, format!("{e:#}")),
    }
}
