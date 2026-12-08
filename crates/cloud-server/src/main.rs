use std::io::Write;
use std::path::PathBuf;

use clap::{Parser, Subcommand};
use ktrlr_cloud_server::{Server, config, store::Store};
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::{EnvFilter, reload};

/// Ktrlr Cloud: share ktrlr Drive documents on the web.
#[derive(Parser)]
#[command(name = "ktrlr-cloud", version)]
struct Cli {
    /// The folder that holds cloud.json, cloud.db and the uploaded documents.
    #[arg(long, global = true, env = "KTRLR_CLOUD_DATA", default_value = "data")]
    data: PathBuf,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Run the server. cloud.json in the data folder sets it up and reloads while it runs.
    Serve,
    /// The people who can sign in.
    #[command(subcommand)]
    Accounts(Accounts),
}

#[derive(Subcommand)]
enum Accounts {
    /// Every account, oldest first.
    List {
        /// One JSON array instead of a table.
        #[arg(long)]
        json: bool,
    },
}

fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    match cli.command {
        Command::Serve => serve(cli.data),
        Command::Accounts(Accounts::List { json }) => list_accounts(&cli.data, json),
    }
}

fn serve(data: PathBuf) -> anyhow::Result<()> {
    let initial = config::load(&data)
        .map(|c| c.log)
        .unwrap_or_else(|_| "info".into());
    let (filter, handle) =
        reload::Layer::new(EnvFilter::try_new(&initial).unwrap_or_else(|_| EnvFilter::new("info")));
    tracing_subscriber::registry()
        .with(filter)
        .with(tracing_subscriber::fmt::layer().with_writer(std::io::stderr))
        .init();
    let on_log = Box::new(move |log: &str| match EnvFilter::try_new(log) {
        Ok(filter) => {
            if let Err(e) = handle.reload(filter) {
                tracing::warn!(error = %e, "log filter not applied");
            }
        }
        Err(e) => tracing::warn!(error = %e, "log filter not applied"),
    });
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?
        .block_on(async move {
            let server = Server::start(&data, Some(on_log)).await?;
            shutdown_signal().await;
            tracing::info!("stopping");
            server.stop().await;
            Ok(())
        })
}

async fn shutdown_signal() {
    #[cfg(unix)]
    {
        // Docker stops a container with SIGTERM, not Ctrl-C.
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("SIGTERM handler");
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = term.recv() => {}
        }
    }
    #[cfg(not(unix))]
    let _ = tokio::signal::ctrl_c().await;
}

fn list_accounts(data: &std::path::Path, json: bool) -> anyhow::Result<()> {
    let accounts = Store::open_existing(data)?.accounts()?;
    let mut out = std::io::stdout().lock();
    if json {
        serde_json::to_writer_pretty(&mut out, &accounts)?;
        writeln!(out)?;
        return Ok(());
    }
    if accounts.is_empty() {
        writeln!(out, "No accounts yet.")?;
        return Ok(());
    }
    let width = accounts
        .iter()
        .map(|a| a.email.len())
        .max()
        .unwrap_or(0)
        .max("EMAIL".len());
    writeln!(
        out,
        "{:<14} {:<width$} {:<25} STATUS",
        "ID", "EMAIL", "CREATED"
    )?;
    for a in accounts {
        let status = if a.disabled_at.is_some() {
            "disabled"
        } else {
            "active"
        };
        writeln!(
            out,
            "{:<14} {:<width$} {:<25} {status}",
            a.id, a.email, a.created_at
        )?;
    }
    Ok(())
}
