use std::io::{IsTerminal, Write};
use std::path::PathBuf;

use std::sync::Arc;

use anyhow::{Context, bail};
use clap::{Parser, Subcommand};
use ktrlr_cloud_proto::TokenCreated;
use ktrlr_cloud_server::auth::{Auth, Scope, system_clock};
use ktrlr_cloud_server::{Server, config, health, store::Store};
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
    /// Ask the running server's /healthz on the address cloud.json listens on; exit 1 unless it answers 200.
    Healthcheck,
}

#[derive(Subcommand)]
enum Accounts {
    /// Every account, oldest first.
    List {
        /// One JSON array instead of a table.
        #[arg(long)]
        json: bool,
    },
    /// Add an account, or show the one this email already has. Signing in still needs a policy that admits it.
    Add {
        email: String,
        /// The account as JSON instead of its id.
        #[arg(long)]
        json: bool,
    },
    /// Refuse every request from an account at once and end its sessions. Its data stays.
    Disable { email: String },
    /// Let a disabled account sign in again.
    Enable { email: String },
    /// Delete an account with its sessions, tokens, documents, links and their comments. Its comments on other
    /// people's documents stay, shown as "someone". There is no undo.
    Delete {
        email: String,
        /// Confirms the delete.
        #[arg(long)]
        yes: bool,
    },
    /// The account's API tokens.
    #[command(subcommand)]
    Token(Token),
}

#[derive(Subcommand)]
enum Token {
    /// Make a token for an account without signing in, for when mail does not work. Prints the secret once.
    Create {
        /// The account's email.
        #[arg(long)]
        email: String,
        /// What the token is for; agents' comments show it.
        #[arg(long)]
        name: String,
        /// read, or push to also push documents and comments.
        #[arg(long, default_value = "read")]
        scope: String,
        /// 1d, 7d, 30d, 90d, 365d or never.
        #[arg(long, default_value = "90d")]
        expires: String,
        /// The token and its secret as JSON instead of the secret alone.
        #[arg(long)]
        json: bool,
    },
}

fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    match cli.command {
        Command::Serve => serve(cli.data),
        Command::Healthcheck => healthcheck(&cli.data),
        Command::Accounts(Accounts::List { json }) => list_accounts(&cli.data, json),
        Command::Accounts(Accounts::Add { email, json }) => add_account(&cli.data, &email, json),
        Command::Accounts(Accounts::Disable { email }) => set_disabled(&cli.data, &email, true),
        Command::Accounts(Accounts::Enable { email }) => set_disabled(&cli.data, &email, false),
        Command::Accounts(Accounts::Delete { email, yes }) => {
            delete_account(&cli.data, &email, yes)
        }
        Command::Accounts(Accounts::Token(Token::Create {
            email,
            name,
            scope,
            expires,
            json,
        })) => create_token(&cli.data, &email, &name, &scope, &expires, json),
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
        .with(
            tracing_subscriber::fmt::layer()
                .with_writer(std::io::stderr)
                // Colour codes would litter `docker logs` and journald.
                .with_ansi(std::io::stderr().is_terminal()),
        )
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

fn healthcheck(data: &std::path::Path) -> anyhow::Result<()> {
    let config = config::load(data).map_err(anyhow::Error::msg)?;
    let body = health::check(health::probe_addr(&config.listen)?)?;
    println!("{body}");
    Ok(())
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

/// Warns when no policy admits `email`: the account exists, but nothing it holds works until one does.
fn warn_unless_admitted(data: &std::path::Path, email: &str) -> anyhow::Result<()> {
    let config = config::load(data).map_err(anyhow::Error::msg)?;
    if config::policy_for(&config.policies, email).is_none() {
        eprintln!(
            "warning: no policy in {} admits {email}: it cannot sign in or use a token until one does",
            config::FILE
        );
    }
    Ok(())
}

fn add_account(data: &std::path::Path, email: &str, json: bool) -> anyhow::Result<()> {
    let account = Store::open_existing(data)?.create_account(email)?;
    warn_unless_admitted(data, email)?;
    let mut out = std::io::stdout().lock();
    if json {
        serde_json::to_writer_pretty(&mut out, &account)?;
        writeln!(out)?;
    } else {
        writeln!(out, "{}", account.id)?;
    }
    Ok(())
}

fn set_disabled(data: &std::path::Path, email: &str, disabled: bool) -> anyhow::Result<()> {
    let Some(account) = Store::open_existing(data)?.set_disabled(email, disabled)? else {
        bail!("no account has {email}");
    };
    let state = if disabled { "disabled" } else { "enabled" };
    writeln!(std::io::stdout().lock(), "{} {state}", account.email)?;
    Ok(())
}

fn delete_account(data: &std::path::Path, email: &str, yes: bool) -> anyhow::Result<()> {
    if !yes {
        bail!(
            "deleting {email} removes its documents and cannot be undone: run it again with --yes"
        );
    }
    let Some(deleted) = Store::open_existing(data)?.delete_account(email)? else {
        bail!("no account has {email}");
    };
    writeln!(
        std::io::stdout().lock(),
        "{} deleted with {} documents",
        deleted.email,
        deleted.documents
    )?;
    Ok(())
}

fn create_token(
    data: &std::path::Path,
    email: &str,
    name: &str,
    scope: &str,
    expires: &str,
    json: bool,
) -> anyhow::Result<()> {
    let Some(scope) = Scope::parse(scope) else {
        bail!("--scope is read or push");
    };
    let store = Store::open_existing(data)?;
    let Some(account) = store.account_by_email(email)? else {
        bail!("no account has {email}: add it with `ktrlr-cloud accounts add {email}`");
    };
    warn_unless_admitted(data, email)?;
    let config = config::load(data).map_err(anyhow::Error::msg)?;
    let (_, config) = tokio::sync::watch::channel(Arc::new(config));
    let auth = Auth::new(
        store,
        config,
        system_clock(),
        ktrlr_cloud_server::auth::load_code_key(data)?,
    );
    let expires = if expires == "never" { "" } else { expires };
    let (secret, token) = auth
        .mint_token(&account.id, name, scope, expires)
        .map_err(|e| anyhow::anyhow!("{e}"))
        .context("cannot make the token")?;
    let mut out = std::io::stdout().lock();
    if json {
        serde_json::to_writer_pretty(&mut out, &TokenCreated { secret, token })?;
        writeln!(out)?;
    } else {
        writeln!(out, "{secret}")?;
    }
    Ok(())
}
