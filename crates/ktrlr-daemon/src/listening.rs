//! `port.listening`: the TCP ports this machine's user listens on, for the
//! page bar's machine menu to offer a forward. Only the user's own processes:
//! on Linux another user's `/proc/<pid>/fd` is closed to us, and on macOS
//! lsof is asked for this uid. Only ports `ssh -L` can reach: a loopback
//! address or every address.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use ktrlr_ops::core::machines::LOCAL;
use ktrlr_ops::core::ports::{ListeningPort, PortListening, PortListeningOut};
use ktrlr_proto::{ErrorKind, RpcError};
use sessions::Session;

use crate::errors::store_error;
use crate::{Router, agent_sessions};

/// Ports below this are the system's (sshd, cups, mail), never a dev server.
const FIRST_USER_PORT: u16 = 1024;

/// One listening socket, before it is tied to a session.
#[derive(Debug, Clone, PartialEq)]
struct Socket {
    port: u16,
    address: String,
    pid: u32,
    program: String,
    cwd: Option<PathBuf>,
}

pub(crate) fn handlers(router: &mut Router) {
    router.bind_free::<PortListening>(|inner, _, _| {
        let sessions = inner.state().sessions.list().map_err(store_error)?;
        Ok(PortListeningOut { machine: LOCAL.to_owned(), ports: ports(sockets()?, &sessions) })
    });
}

fn ports(sockets: Vec<Socket>, sessions: &[Session]) -> Vec<ListeningPort> {
    let own = std::process::id();
    // A server listening on both IPv4 and IPv6 is one port to forward.
    let mut by_port: BTreeMap<u16, ListeningPort> = BTreeMap::new();
    for s in sockets.into_iter().filter(|s| s.port >= FIRST_USER_PORT && s.pid != own && reachable(&s.address)) {
        let session = s.cwd.as_deref().and_then(|cwd| agent_sessions::session_at(sessions, cwd));
        by_port.entry(s.port).or_insert(ListeningPort {
            port: s.port,
            address: s.address,
            pid: s.pid,
            program: s.program,
            session: session.as_ref().map(|s| s.id.clone()),
            session_name: session.map(|s| s.name),
        });
    }
    by_port.into_values().collect()
}

/// Whether `ssh -L` to the machine's localhost reaches a socket on this address.
fn reachable(address: &str) -> bool {
    match address.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V4(ip)) => ip.is_loopback() || ip.is_unspecified(),
        Ok(std::net::IpAddr::V6(ip)) => ip.is_loopback() || ip.is_unspecified() || ip.to_ipv4_mapped().is_some_and(|v4| v4.is_loopback() || v4.is_unspecified()),
        Err(_) => address == "*",
    }
}

#[cfg(target_os = "linux")]
fn sockets() -> Result<Vec<Socket>, RpcError> {
    let uid = unsafe { libc::geteuid() };
    let mut listening: BTreeMap<u64, (String, u16)> = BTreeMap::new();
    for table in ["/proc/net/tcp", "/proc/net/tcp6"] {
        if let Ok(text) = std::fs::read_to_string(table) {
            listening.extend(parse_proc_net(&text, uid).into_iter().map(|(inode, address, port)| (inode, (address, port))));
        }
    }
    let mut found = Vec::new();
    let Ok(procs) = std::fs::read_dir("/proc") else { return Ok(found) };
    for proc_dir in procs.flatten() {
        let Some(pid) = proc_dir.file_name().to_str().and_then(|n| n.parse::<u32>().ok()) else { continue };
        let Ok(fds) = std::fs::read_dir(proc_dir.path().join("fd")) else { continue };
        let mut program = None;
        for fd in fds.flatten() {
            let Some(inode) = std::fs::read_link(fd.path()).ok().and_then(|l| socket_inode(&l.to_string_lossy())) else { continue };
            let Some((address, port)) = listening.get(&inode) else { continue };
            let program = program.get_or_insert_with(|| std::fs::read_to_string(proc_dir.path().join("comm")).unwrap_or_default().trim().to_owned());
            found.push(Socket { port: *port, address: address.clone(), pid, program: program.clone(), cwd: std::fs::read_link(proc_dir.path().join("cwd")).ok() });
        }
    }
    Ok(found)
}

#[cfg(target_os = "macos")]
fn sockets() -> Result<Vec<Socket>, RpcError> {
    let uid = unsafe { libc::geteuid() }.to_string();
    let listed = lsof(&["-nP", "-a", "-u", &uid, "-iTCP", "-sTCP:LISTEN", "-F", "pcn"])?;
    let mut found = parse_lsof(&listed);
    if found.is_empty() {
        return Ok(found);
    }
    let pids: Vec<String> = found.iter().map(|s| s.pid.to_string()).collect::<std::collections::BTreeSet<_>>().into_iter().collect();
    let cwds = parse_lsof_cwd(&lsof(&["-nP", "-a", "-p", &pids.join(","), "-d", "cwd", "-F", "pn"])?);
    for s in &mut found {
        s.cwd = cwds.get(&s.pid).cloned();
    }
    Ok(found)
}

/// lsof exits 1 when it matched nothing, which is an empty list here.
#[cfg(target_os = "macos")]
fn lsof(args: &[&str]) -> Result<String, RpcError> {
    let out = spawn::output(std::process::Command::new("/usr/sbin/lsof").args(args)).map_err(|e| RpcError::new(ErrorKind::Unavailable, format!("cannot run lsof: {e}")))?;
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn sockets() -> Result<Vec<Socket>, RpcError> {
    Err(RpcError::new(ErrorKind::Unsupported, "port.listening reads listening ports on Linux and macOS only"))
}

/// `(inode, address, port)` of each listening row of `/proc/net/tcp` or `tcp6` that `uid` owns.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn parse_proc_net(text: &str, uid: u32) -> Vec<(u64, String, u16)> {
    const LISTEN: &str = "0A";
    text.lines()
        .skip(1)
        .filter_map(|line| {
            let cols: Vec<&str> = line.split_whitespace().collect();
            if cols.len() < 10 || cols[3] != LISTEN || cols[7].parse::<u32>().ok()? != uid {
                return None;
            }
            let (address, port) = cols[1].split_once(':')?;
            Some((cols[9].parse().ok()?, proc_address(address)?, u16::from_str_radix(port, 16).ok()?))
        })
        .collect()
}

/// The kernel writes each 32-bit word of the address in host order, which is little-endian on every Linux we run on.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn proc_address(hex: &str) -> Option<String> {
    let words: Vec<[u8; 4]> = (0..hex.len() / 8).map(|i| u32::from_str_radix(&hex[i * 8..i * 8 + 8], 16).map(u32::to_le_bytes)).collect::<Result<_, _>>().ok()?;
    match words.as_slice() {
        [w] => Some(std::net::Ipv4Addr::from(*w).to_string()),
        [a, b, c, d] => {
            let bytes: Vec<u8> = [a, b, c, d].iter().flat_map(|w| w.iter().copied()).collect();
            Some(std::net::Ipv6Addr::from(<[u8; 16]>::try_from(bytes).ok()?).to_string())
        }
        _ => None,
    }
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn socket_inode(link: &str) -> Option<u64> {
    link.strip_prefix("socket:[")?.strip_suffix(']')?.parse().ok()
}

/// lsof's `-F pcn` fields: `p<pid>`, `c<program>`, then `f<fd>` and `n<address>:<port>` per socket.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn parse_lsof(text: &str) -> Vec<Socket> {
    let (mut pid, mut program) = (0, String::new());
    let mut found = Vec::new();
    for line in text.lines() {
        let (tag, value) = line.split_at(line.len().min(1));
        match tag {
            "p" => pid = value.parse().unwrap_or(0),
            "c" => program = value.to_owned(),
            "n" => {
                let Some((address, port)) = value.rsplit_once(':') else { continue };
                let Ok(port) = port.parse() else { continue };
                let address = address.trim_start_matches('[').trim_end_matches(']').to_owned();
                found.push(Socket { port, address, pid, program: program.clone(), cwd: None });
            }
            _ => {}
        }
    }
    found
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn parse_lsof_cwd(text: &str) -> BTreeMap<u32, PathBuf> {
    let mut pid = 0;
    let mut cwds = BTreeMap::new();
    for line in text.lines() {
        if let Some(p) = line.strip_prefix('p') {
            pid = p.parse().unwrap_or(0);
        } else if let Some(path) = line.strip_prefix('n') {
            cwds.insert(pid, Path::new(path).to_path_buf());
        }
    }
    cwds
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proc_net_rows_give_the_users_listening_ports() {
        let tcp = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode
   0: 0100007F:1538 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 111 1 0 100 0 0 10 0
   1: 00000000:0016 00000000:0000 0A 00000000:00000000 00:00000000 00000000     0        0 222 1 0 100 0 0 10 0
   2: 0100007F:1538 0100007F:C350 01 00000000:00000000 00:00000000 00000000  1000        0 333 1 0 100 0 0 10 0";
        assert_eq!(parse_proc_net(tcp, 1000), [(111, "127.0.0.1".to_owned(), 5432)], "root's sshd and a connection are not listening ports of uid 1000");
        let tcp6 = "  sl  local_address                         remote_address                        st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode
   0: 00000000000000000000000001000000:0BB8 00000000000000000000000000000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 444 1 0 100 0 0 10 0
   1: 00000000000000000000000000000000:1F90 00000000000000000000000000000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 555 1 0 100 0 0 10 0";
        assert_eq!(parse_proc_net(tcp6, 1000), [(444, "::1".to_owned(), 3000), (555, "::".to_owned(), 8080)]);
        assert_eq!(socket_inode("socket:[444]"), Some(444));
        assert_eq!(socket_inode("/dev/null"), None);
    }

    #[test]
    fn lsof_fields_give_sockets_and_working_folders() {
        let listed = "p501\ncnode\nf21\nn127.0.0.1:5173\nf22\nn[::1]:5173\np502\ncpython3\nf3\nn*:8000\n";
        let sockets = parse_lsof(listed);
        let short: Vec<(u32, &str, &str, u16)> = sockets.iter().map(|s| (s.pid, s.program.as_str(), s.address.as_str(), s.port)).collect();
        assert_eq!(short, [(501, "node", "127.0.0.1", 5173), (501, "node", "::1", 5173), (502, "python3", "*", 8000)]);
        let cwds = parse_lsof_cwd("p501\nfcwd\nn/home/me/app\np502\nfcwd\nn/tmp\n");
        assert_eq!(cwds.get(&501), Some(&PathBuf::from("/home/me/app")));
    }

    #[test]
    fn only_reachable_user_ports_count_once_each_with_the_session_that_holds_their_folder() {
        let dir = tempfile::tempdir().unwrap();
        let checkout = dir.path().join("app");
        std::fs::create_dir_all(checkout.join("web")).unwrap();
        let session = Session {
            id: "s-1".into(),
            machine: LOCAL.into(),
            name: "web app".into(),
            slug: "web-app".into(),
            remote: String::new(),
            repo: String::new(),
            path: checkout.to_string_lossy().into_owned(),
            owned: false,
            state: sessions::State::Active,
            launch: Default::default(),
            props: Default::default(),
            tags: Vec::new(),
            created_at: ktrlr_kernel::Timestamp(0),
            updated_at: ktrlr_kernel::Timestamp(0),
            kind: Default::default(),
            workspace: None,
            agent_session_id: None,
            source_item: None,
            token_hash: None,
        };
        let socket = |port: u16, address: &str, pid: u32, cwd: Option<PathBuf>| Socket { port, address: address.into(), pid, program: "node".into(), cwd };
        let found = ports(
            vec![
                socket(5173, "127.0.0.1", 7, Some(checkout.join("web"))),
                socket(5173, "::1", 7, Some(checkout.join("web"))),
                socket(8080, "0.0.0.0", 8, Some(dir.path().to_path_buf())),
                socket(9000, "10.0.0.5", 9, None),
                socket(631, "127.0.0.1", 10, None),
                socket(7777, "127.0.0.1", std::process::id(), None),
            ],
            &[session],
        );
        let short: Vec<(u16, Option<&str>, Option<&str>)> = found.iter().map(|p| (p.port, p.session.as_deref(), p.session_name.as_deref())).collect();
        assert_eq!(short, [(5173, Some("s-1"), Some("web app")), (8080, None, None)], "one address only, system ports and the daemon's own stay out");
    }
}
