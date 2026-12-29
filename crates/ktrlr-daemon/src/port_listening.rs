use ktrlr_ops::core::machines::LOCAL;
use ktrlr_ops::core::ports::{ListeningPort, PortListening, PortListeningOut};
use sessions::Session;

use crate::errors::store_error;
use crate::listening::{self, Socket};
use crate::{Router, agent_sessions};

pub(crate) fn handlers(router: &mut Router) {
    router.bind_free::<PortListening>(|inner, _, _| {
        let sessions = inner.state().sessions.list().map_err(store_error)?;
        Ok(PortListeningOut { machine: LOCAL.to_owned(), ports: annotate_sessions(listening::discover()?, &sessions) })
    });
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
