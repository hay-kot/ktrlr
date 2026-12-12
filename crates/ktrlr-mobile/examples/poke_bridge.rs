//! Localhost bridge for the poke build: the iOS simulator shares this Mac's loopback, so it reaches the hub through two TCP ports
//! that each start a child per connection and pump bytes both ways.
//!
//!   daemon port (7781): `ktrl daemon stdio` (KTRLR_POKE_KTRL, default `ktrl` on PATH)
//!   core port   (7782): `hc connect` (KTRLR_POKE_HC, default ~/.local/share/ktrlr/bin/hc; KTRLR_POKE_HC_SESSION, default ktrlr)
//!
//! Override the ports with --daemon-port and --core-port, or KTRLR_POKE_DAEMON_PORT and KTRLR_POKE_CORE_PORT. It listens on 127.0.0.1
//! only: the link has no authentication.

use std::process::Stdio;
use tokio::io::AsyncWriteExt;
use tokio::net::{TcpListener, TcpStream};
use tokio::process::Command;

fn port(flag: &str, env: &str, default: u16) -> u16 {
    let mut args = std::env::args();
    while let Some(arg) = args.next() {
        if arg == flag {
            return args.next().and_then(|value| value.parse().ok()).unwrap_or_else(|| panic!("{flag} takes a port number"));
        }
    }
    std::env::var(env).ok().map(|value| value.parse().unwrap_or_else(|_| panic!("{env} is not a port number"))).unwrap_or(default)
}

async fn pump(mut socket: TcpStream, mut command: Command, label: &'static str) {
    let peer = socket.peer_addr().map(|a| a.to_string()).unwrap_or_default();
    command.stdin(Stdio::piped()).stdout(Stdio::piped()).kill_on_drop(true);
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            println!("{label} {peer}: cannot start {:?}: {error}", command.as_std().get_program());
            return;
        }
    };
    println!("{label} {peer}: connected");
    let (mut from_socket, mut to_socket) = socket.split();
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = child.stdout.take().unwrap();
    tokio::select! {
        _ = tokio::io::copy(&mut from_socket, &mut stdin) => {}
        _ = tokio::io::copy(&mut stdout, &mut to_socket) => {}
    }
    let _ = stdin.shutdown().await;
    let _ = child.kill().await;
    println!("{label} {peer}: closed");
}

async fn serve(listener: TcpListener, label: &'static str, command: impl Fn() -> Command + Copy + Send + 'static) {
    loop {
        match listener.accept().await {
            Ok((socket, _)) => {
                tokio::spawn(pump(socket, command(), label));
            }
            Err(error) => println!("{label}: accept failed: {error}"),
        }
    }
}

#[tokio::main]
async fn main() {
    let daemon_port = port("--daemon-port", "KTRLR_POKE_DAEMON_PORT", 7781);
    let core_port = port("--core-port", "KTRLR_POKE_CORE_PORT", 7782);
    let daemon = TcpListener::bind(("127.0.0.1", daemon_port)).await.unwrap_or_else(|e| panic!("cannot listen on 127.0.0.1:{daemon_port}: {e}"));
    let core = TcpListener::bind(("127.0.0.1", core_port)).await.unwrap_or_else(|e| panic!("cannot listen on 127.0.0.1:{core_port}: {e}"));
    println!("poke bridge: daemon 127.0.0.1:{daemon_port}, core 127.0.0.1:{core_port} (ctrl-c stops it)");

    let daemon_server = tokio::spawn(serve(daemon, "daemon", || {
        let mut command = Command::new(std::env::var("KTRLR_POKE_KTRL").unwrap_or_else(|_| "ktrl".into()));
        command.args(["daemon", "stdio"]);
        command
    }));
    let core_server = tokio::spawn(serve(core, "core", || {
        let hc = std::env::var("KTRLR_POKE_HC").unwrap_or_else(|_| format!("{}/.local/share/ktrlr/bin/hc", std::env::var("HOME").expect("HOME is not set")));
        let mut command = Command::new(hc);
        command.arg("connect").env("HC_SESSION", std::env::var("KTRLR_POKE_HC_SESSION").unwrap_or_else(|_| "ktrlr".into()));
        command
    }));
    tokio::signal::ctrl_c().await.expect("cannot listen for ctrl-c");
    daemon_server.abort();
    core_server.abort();
    println!("poke bridge: stopped");
}
