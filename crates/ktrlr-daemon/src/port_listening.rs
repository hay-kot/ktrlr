use ktrlr_ops::core::machines::LOCAL;
use ktrlr_ops::core::ports::{ListeningPort, PortListening, PortListeningOut};
use ktrlr_proto::RpcError;
use sessions::{Session, SessionError};

use crate::listening::{self, Socket};
use crate::{Router, agent_sessions};

pub(crate) fn handlers(router: &mut Router) {
    router.bind_free::<PortListening>(|inner, _, _| {
        let sessions = inner.state().sessions.list();
        reply(sessions, listening::discover)
    });
}

fn reply(sessions: Result<Vec<Session>, SessionError>, discover: impl FnOnce() -> Result<Vec<Socket>, RpcError>) -> Result<PortListeningOut, RpcError> {
    let sessions = sessions.unwrap_or_else(|error| {
        tracing::warn!(%error, "port.listening: session store unavailable; cannot annotate ports");
        Vec::new()
    });
    let sockets = discover()?;
    Ok(PortListeningOut { machine: LOCAL.to_owned(), ports: annotate_sessions(sockets, &sessions) })
}

fn annotate_sessions(sockets: Vec<Socket>, sessions: &[Session]) -> Vec<ListeningPort> {
    sockets
        .into_iter()
        .map(|s| {
            let session = s.cwd.as_deref().and_then(|cwd| agent_sessions::session_at(sessions, cwd));
            ListeningPort { port: s.port, address: s.address, pid: s.pid, program: s.program, session: session.as_ref().map(|s| s.id.clone()), session_name: session.map(|s| s.name) }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discovered_ports_survive_an_unreadable_session_store() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sessions.db");
        let store = sessions::SessionStore::open(&path).unwrap();
        rusqlite::Connection::open(path).unwrap().execute("DROP TABLE sessions", []).unwrap();
        let sessions = store.list();
        assert!(sessions.is_err());

        let reply = reply(sessions, || Ok(vec![Socket { port: 5173, address: "127.0.0.1".into(), pid: 7, program: "node".into(), cwd: Some(dir.path().to_path_buf()) }])).unwrap();
        assert_eq!(reply.machine, LOCAL);
        let [port] = reply.ports.as_slice() else { panic!("expected one port") };
        assert_eq!((port.port, port.address.as_str(), port.pid, port.program.as_str()), (5173, "127.0.0.1", 7, "node"));
        assert_eq!((port.session.as_ref(), port.session_name.as_ref()), (None, None));
    }

    #[test]
    fn a_session_store_failure_is_logged_even_when_port_discovery_fails() {
        #[derive(Clone, Default)]
        struct Log(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);
        impl std::io::Write for Log {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }

        let log = Log::default();
        let writer = log.clone();
        let subscriber = tracing_subscriber::fmt().with_ansi(false).with_max_level(tracing::Level::WARN).with_writer(move || writer.clone()).finish();
        let discovery_error = RpcError::new(ktrlr_proto::ErrorKind::Unavailable, "port discovery failed");
        let result = tracing::subscriber::with_default(subscriber, || reply(Err(SessionError::Db(rusqlite::Error::InvalidQuery)), || Err(discovery_error.clone())));
        assert_eq!(result.unwrap_err(), discovery_error);
        let log = log.0.lock().unwrap();
        let log = std::str::from_utf8(&log).unwrap();
        assert!(log.contains("WARN") && log.contains("session store unavailable"), "expected a session-store warning; log was {log:?}");
    }

    #[test]
    fn a_port_is_annotated_with_the_session_that_holds_its_folder() {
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
            source_item: None,
            token_hash: None,
        };
        let socket = |port, cwd| Socket { port, address: "127.0.0.1".into(), pid: 7, program: "node".into(), cwd: Some(cwd) };
        let ports = annotate_sessions(vec![socket(5173, checkout.join("web")), socket(8080, dir.path().to_path_buf())], &[session]);
        let short: Vec<_> = ports.iter().map(|p| (p.port, p.session.as_deref(), p.session_name.as_deref())).collect();
        assert_eq!(short, [(5173, Some("s-1"), Some("web app")), (8080, None, None)]);
    }
}
