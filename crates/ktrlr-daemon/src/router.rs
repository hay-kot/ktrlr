use std::collections::BTreeMap;
use std::sync::Arc;

use ktrlr_ops::{Op, Validate};
use ktrlr_proto::{ErrorKind, RpcError};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::{Inner, State};

/// Who a connection acts for, from `hello`'s `caller`. Agents send the token a daemon gave
/// their terminal, `<machine_id>/<session id>`; any other string is a free name, kept as given.
/// `verified` is true only when `hello` also carried a `KTRLR_TOKEN` of that session: its own or one of its agents'.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Caller {
    pub id: String,
    pub verified: bool,
    /// The agent of the session that runs the caller, from `KTRLR_AGENT`. An agent's own token names the agent itself;
    /// the session's token accepts the name `hello` gave, since every agent started before per-agent tokens has that token.
    /// Without a proof it is a hint, which only decides what a call that names no agent means.
    pub agent: Option<String>,
    /// The machine a token names when it is not this daemon's: such a caller cannot act here.
    pub foreign_machine: Option<String>,
}

impl Caller {
    /// A free-string caller, as an outside client or an agent started before callers named their machine sends.
    pub fn free(id: impl Into<String>) -> Self {
        Caller { id: id.into(), verified: false, agent: None, foreign_machine: None }
    }

    /// Reads `caller` as this daemon (`own_machine_id`) sees it: its own token becomes the bare session id.
    pub fn from_hello(own_machine_id: &str, caller: String) -> Self {
        match caller.split_once('/').filter(|(machine, _)| is_machine_id(machine)) {
            Some((machine, session)) if machine == own_machine_id => Caller::free(session),
            Some((machine, _)) => Caller { foreign_machine: Some(machine.to_owned()), ..Caller::free(caller.clone()) },
            None => Caller::free(caller),
        }
    }

    /// The session id an assign records, refused when the caller is another machine's session.
    pub fn assignee(&self) -> Result<&str, RpcError> {
        match &self.foreign_machine {
            Some(machine) => Err(RpcError::new(ErrorKind::Invalid, format!("KTRLR_SESSION {} is a session of machine {machine}, not this one", self.id))
                .hint("assign from a terminal of this machine's session, or name the session: --assign-session <session>")),
            None => Ok(&self.id),
        }
    }
}

/// The shape of a daemon's own id (`m-` and 16 characters of `[0-9a-z]`), which no session id has.
fn is_machine_id(text: &str) -> bool {
    text.strip_prefix("m-").is_some_and(|rest| rest.len() == 16 && rest.bytes().all(|b| b.is_ascii_digit() || b.is_ascii_lowercase()))
}

/// What a handler sees: the connection's identity and the daemon state,
/// which the caller holds locked for the whole call.
pub struct Ctx<'a> {
    pub caller: Option<&'a Caller>,
    pub state: &'a mut State,
}

type Handler = Box<dyn Fn(&mut Ctx, Value) -> Result<Value, RpcError> + Send + Sync>;
type FreeHandler = Box<dyn Fn(&Arc<Inner>, Option<&Caller>, Value) -> Result<Value, RpcError> + Send + Sync>;

#[derive(Default)]
pub struct Router {
    handlers: BTreeMap<&'static str, Handler>,
    /// Handlers that take the state lock themselves, around slow work (git,
    /// core calls) that must not hold up every other connection.
    free: BTreeMap<&'static str, FreeHandler>,
}

fn decode<O: Op>(params: Value) -> Result<O::In, RpcError> {
    let input: O::In = serde_json::from_value(params).map_err(|e| RpcError::new(ErrorKind::InvalidParams, e.to_string()))?;
    input.validate()?;
    Ok(input)
}

fn encode<O: Op>(out: impl Serialize) -> Result<Value, RpcError> {
    serde_json::to_value(out).map_err(|e| {
        tracing::error!(op = O::SPEC.name, error = %e, "cannot serialize op output");
        RpcError::new(ErrorKind::Internal, "internal error")
    })
}

impl Router {
    /// Binds `f` to the op's name. The params become `O::In` (a bad shape is
    /// `invalid_params`) and pass `Validate` again, so the RPC path and MCP
    /// get the checks the CLI ran.
    pub fn bind<O: Op>(&mut self, f: impl Fn(&mut Ctx, O::In) -> Result<O::Out, RpcError> + Send + Sync + 'static) {
        let handler = move |ctx: &mut Ctx, params: Value| encode::<O>(f(ctx, decode::<O>(params)?)?);
        self.handlers.insert(O::SPEC.name, Box::new(handler));
    }

    /// Binds `f` to the op's name without the state lock: `f` takes it when it needs it.
    pub(crate) fn bind_free<O: Op>(&mut self, f: impl Fn(&Arc<Inner>, Option<&Caller>, O::In) -> Result<O::Out, RpcError> + Send + Sync + 'static)
    where
        O::In: DeserializeOwned,
    {
        let handler = move |inner: &Arc<Inner>, caller: Option<&Caller>, params: Value| encode::<O>(f(inner, caller, decode::<O>(params)?)?);
        self.free.insert(O::SPEC.name, Box::new(handler));
    }

    pub(crate) fn is_free(&self, method: &str) -> bool {
        self.free.contains_key(method)
    }

    pub(crate) fn call_free(&self, inner: &Arc<Inner>, caller: Option<&Caller>, method: &str, params: Value) -> Result<Value, RpcError> {
        match self.free.get(method) {
            Some(handler) => handler(inner, caller, params),
            None => Err(RpcError::new(ErrorKind::UnknownMethod, format!("unknown method {method}"))),
        }
    }

    pub fn call(&self, ctx: &mut Ctx, method: &str, params: Value) -> Result<Value, RpcError> {
        match self.handlers.get(method) {
            Some(handler) => handler(ctx, params),
            None => Err(RpcError::new(ErrorKind::UnknownMethod, format!("unknown method {method}"))),
        }
    }

    pub fn methods(&self) -> impl Iterator<Item = &'static str> + '_ {
        let mut methods: Vec<&'static str> = self.handlers.keys().chain(self.free.keys()).copied().collect();
        methods.sort_unstable();
        methods.into_iter()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::task_handlers;
    use ktrlr_ops::Catalog;
    use ktrlr_tasks::TaskStore;
    use serde_json::json;

    struct Fixture {
        router: Router,
        state: State,
    }

    impl Fixture {
        fn new() -> Self {
            let mut router = Router::default();
            task_handlers(&mut router);
            Fixture { router, state: State::new(TaskStore::open_in_memory().unwrap(), sessions::SessionStore::open_in_memory().unwrap(), runs::RunStore::open_in_memory().unwrap()) }
        }

        fn call_as(&mut self, caller: Option<&Caller>, method: &str, params: Value) -> Result<Value, RpcError> {
            let mut ctx = Ctx { caller, state: &mut self.state };
            self.router.call(&mut ctx, method, params)
        }

        fn call(&mut self, method: &str, params: Value) -> Result<Value, RpcError> {
            self.call_as(None, method, params)
        }

        fn epic(&mut self) -> String {
            let epic = self.call("task.create", json!({"title": "epic", "type": "epic"})).unwrap();
            epic["id"].as_str().unwrap().to_string()
        }

        fn child(&mut self, epic: &str, title: &str) -> String {
            let item = self.call("task.create", json!({"title": title, "parent_id": epic})).unwrap();
            item["id"].as_str().unwrap().to_string()
        }
    }

    #[test]
    fn router_methods_are_the_catalog_op_names() {
        let mut router = Router::default();
        crate::all_handlers(&mut router);
        let handled: Vec<&str> = router.methods().collect();
        let mut named: Vec<&str> = Catalog::all().iter().map(|op| op.spec.name).collect();
        named.sort_unstable();
        assert_eq!(handled, named);
    }

    #[test]
    fn an_unknown_method_and_bad_params_have_their_own_kinds() {
        let mut f = Fixture::new();
        assert_eq!(f.call("task.nope", json!({})).unwrap_err().kind(), ErrorKind::UnknownMethod);
        assert_eq!(f.call("task.show", json!({})).unwrap_err().kind(), ErrorKind::InvalidParams);
        assert_eq!(f.call("task.show", json!({"id": 4})).unwrap_err().kind(), ErrorKind::InvalidParams);
        assert_eq!(f.call("task.create", json!({"title": "t", "type": "story"})).unwrap_err().kind(), ErrorKind::InvalidParams);
    }

    #[test]
    fn validation_runs_on_the_rpc_path() {
        let mut f = Fixture::new();
        assert_eq!(f.call("task.create", json!({"title": "  ", "type": "epic"})).unwrap_err().kind(), ErrorKind::Invalid);
        assert_eq!(f.call("task.create", json!({"title": "orphan"})).unwrap_err().kind(), ErrorKind::Invalid);
        let epic = f.epic();
        assert_eq!(f.call("task.update", json!({"id": epic})).unwrap_err().kind(), ErrorKind::Invalid);
    }

    #[test]
    fn assign_needs_a_caller() {
        let mut f = Fixture::new();
        let epic = f.epic();
        let error = f.call("task.update", json!({"id": epic, "assign": true})).unwrap_err();
        assert_eq!((error.kind(), error.message.as_str()), (ErrorKind::Invalid, "assign needs KTRLR_SESSION"));
        assert_eq!(f.call("task.next", json!({"assign": true})).unwrap_err().message, "assign needs KTRLR_SESSION");
        assert_eq!(f.call("task.create", json!({"title": "e", "type": "epic", "assign": true})).unwrap_err().kind(), ErrorKind::Invalid);
        let item = f.call_as(Some(&Caller::free("s1")), "task.update", json!({"id": epic, "assign": true})).unwrap();
        assert_eq!(item["session_id"], "s1");
    }

    #[test]
    fn a_caller_token_of_this_machine_is_its_session_and_any_other_string_is_free() {
        let own = "m-abcdefghij012345";
        assert_eq!(Caller::from_hello(own, format!("{own}/s-1")), Caller::free("s-1"));
        assert_eq!(Caller::from_hello(own, "acme-board".into()), Caller::free("acme-board"));
        assert_eq!(Caller::from_hello(own, "team/alice".into()), Caller::free("team/alice"), "a slash alone is no machine");
        let foreign = Caller::from_hello(own, "m-zzzzzzzzzzzzzzzz/s-1".into());
        assert_eq!(foreign.foreign_machine.as_deref(), Some("m-zzzzzzzzzzzzzzzz"));
        assert_eq!(foreign.assignee().unwrap_err().kind(), ErrorKind::Invalid);
    }

    #[test]
    fn assign_refuses_a_caller_of_another_machine() {
        let mut f = Fixture::new();
        let epic = f.epic();
        let foreign = Caller::from_hello("m-abcdefghij012345", "m-zzzzzzzzzzzzzzzz/s1".into());
        let error = f.call_as(Some(&foreign), "task.update", json!({"id": epic, "assign": true})).unwrap_err();
        assert!(error.message.contains("machine m-zzzzzzzzzzzzzzzz"), "{}", error.message);
        assert_eq!(f.call_as(Some(&foreign), "task.next", json!({"assign": true})).unwrap_err().kind(), ErrorKind::Invalid);
    }

    #[test]
    fn defaults_apply_in_the_handlers() {
        let mut f = Fixture::new();
        let epic = f.epic();
        let child = f.child(&epic, "child");
        f.call("task.update", json!({"id": child, "status": "done"})).unwrap();
        let open = f.call("task.list", json!({})).unwrap();
        let ids: Vec<&str> = open["tasks"].as_array().unwrap().iter().map(|t| t["id"].as_str().unwrap()).collect();
        assert_eq!(ids, [epic.as_str()]);
        let all = f.call("task.list", json!({"status": "all"})).unwrap();
        assert_eq!(all["tasks"].as_array().unwrap().len(), 2);
        let created = f.call("task.show", json!({"id": child})).unwrap();
        assert_eq!(created["task"]["type"], "task");
    }

    #[test]
    fn store_errors_map_to_kinds() {
        let mut f = Fixture::new();
        assert_eq!(f.call("task.show", json!({"id": "t-missing"})).unwrap_err().kind(), ErrorKind::NotFound);
        assert_eq!(f.call("task.next", json!({})).unwrap_err().kind(), ErrorKind::NotFound);
        let epic = f.epic();
        let a = f.child(&epic, "a");
        let b = f.child(&epic, "b");
        f.call("task.update", json!({"id": a, "add_blocker": b})).unwrap();
        assert_eq!(f.call("task.update", json!({"id": b, "add_blocker": a})).unwrap_err().kind(), ErrorKind::Conflict);
    }

    #[test]
    fn next_with_assign_claims_once_and_resumes_without_events() {
        let mut f = Fixture::new();
        let epic = f.epic();
        let child = f.child(&epic, "child");

        let peek = f.call_as(Some(&Caller::free("s1")), "task.next", json!({"epic_id": epic})).unwrap();
        assert_eq!((peek["id"].as_str(), peek["status"].as_str()), (Some(child.as_str()), Some("open")));

        let seq = f.state.hub.seq();
        let claimed = f.call_as(Some(&Caller::free("s1")), "task.next", json!({"epic_id": epic, "assign": true})).unwrap();
        assert_eq!((claimed["status"].as_str(), claimed["session_id"].as_str()), (Some("in_progress"), Some("s1")));
        assert!(f.state.hub.seq() > seq);

        let seq = f.state.hub.seq();
        let resumed = f.call_as(Some(&Caller::free("s1")), "task.next", json!({"epic_id": epic, "assign": true})).unwrap();
        assert_eq!(resumed, claimed);
        assert_eq!(f.state.hub.seq(), seq);
    }

    #[test]
    fn every_change_is_published_with_its_type() {
        let mut f = Fixture::new();
        let sub = f.state.hub.subscribe(Vec::new(), 64);
        let epic = f.epic();
        let child = f.child(&epic, "child");
        f.call("task.comment", json!({"id": child, "message": "hi"})).unwrap();
        f.call("task.update", json!({"id": child, "status": "done"})).unwrap();
        let mut types = Vec::new();
        while let Ok(line) = sub.rx.try_recv() {
            types.push(line["params"]["type"].as_str().unwrap().to_string());
        }
        assert_eq!(types.iter().filter(|t| *t == "task.created").count(), 2);
        assert_eq!(types.iter().filter(|t| *t == "task.comment.created").count(), 1);
        assert!(types.iter().filter(|t| *t == "task.updated").count() >= 1);
    }

    #[test]
    fn a_declared_namespace_is_set_listed_and_deleted_and_each_change_is_published() {
        let mut f = Fixture::new();
        let sub = f.state.hub.subscribe(Vec::new(), 64);
        let set = f.call("task_group.set", json!({"namespace": "Stage", "values": [{"value": "todo", "label": "To do"}, {"value": "Doing"}]})).unwrap();
        assert_eq!(set, json!({"machine": "local", "namespace": "stage", "values": [{"value": "todo", "label": "To do"}, {"value": "doing", "label": "Doing"}]}));
        let listed = f.call("task_group.list", json!({})).unwrap();
        assert_eq!(listed["groups"], json!([{"namespace": "stage", "values": set["values"], "machines": ["local"]}]));
        f.call("task_group.set", json!({"namespace": "stage", "values": [{"value": "only"}]})).unwrap();
        assert_eq!(f.call("task_group.list", json!({})).unwrap()["groups"][0]["values"], json!([{"value": "only"}]), "a set replaces the record");
        assert_eq!(f.call("task_group.delete", json!({"namespace": "STAGE"})).unwrap(), json!({"machine": "local", "namespace": "stage"}));
        assert_eq!(f.call("task_group.list", json!({})).unwrap()["groups"], json!([]));
        assert_eq!(f.call("task_group.delete", json!({"namespace": "stage"})).unwrap_err().kind(), ErrorKind::NotFound);
        assert_eq!(f.call("task_group.set", json!({"namespace": "a/b", "values": [{"value": "x"}]})).unwrap_err().kind(), ErrorKind::Invalid);
        let mut events = Vec::new();
        while let Ok(line) = sub.rx.try_recv() {
            events.push((line["params"]["type"].as_str().unwrap().to_string(), line["params"]["data"].clone()));
        }
        let changed = ("task_group.changed".to_string(), json!({"machine": "local", "namespace": "stage"}));
        assert_eq!(events, [changed.clone(), changed.clone(), changed], "two sets and a delete publish; the refused calls do not");
    }

    #[test]
    fn task_delete_removes_a_leaf_and_refuses_a_parent() {
        let mut f = Fixture::new();
        let epic = f.epic();
        let child = f.child(&epic, "child");
        let other = f.child(&epic, "other");
        f.call("task.comment", json!({"id": child, "message": "hi"})).unwrap();
        f.call("task.update", json!({"id": other, "add_blocker": child})).unwrap();

        let error = f.call("task.delete", json!({"id": epic})).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Invalid);
        assert!(error.message.contains("delete or move"), "{}", error.message);

        let sub = f.state.hub.subscribe(Vec::new(), 64);
        assert_eq!(f.call("task.delete", json!({"id": child})).unwrap(), json!({"id": child}));
        let mut events = Vec::new();
        while let Ok(line) = sub.rx.try_recv() {
            events.push((line["params"]["type"].as_str().unwrap().to_string(), line["params"]["data"].clone()));
        }
        assert_eq!(events[0], ("task.deleted".to_string(), json!({"id": child})));
        assert!(events.iter().any(|(kind, data)| kind == "task.updated" && data["id"] == json!(other)));

        assert_eq!(f.call("task.show", json!({"id": child})).unwrap_err().kind(), ErrorKind::NotFound);
        assert_eq!(f.call("task.delete", json!({"id": child})).unwrap_err().kind(), ErrorKind::NotFound);
        assert_eq!(f.call("task.show", json!({"id": other})).unwrap()["task"]["blocked"], json!(false));
    }

    #[test]
    fn props_round_trip_through_create_update_and_comment() {
        let mut f = Fixture::new();
        let epic = f.call("task.create", json!({"title": "e", "type": "epic", "props": {"a.x": 1, "a.y": 2}})).unwrap();
        assert_eq!(epic["props"], json!({"a.x": 1, "a.y": 2}));
        let updated = f.call("task.update", json!({"id": epic["id"], "props": {"a.x": null, "a.z": "v"}})).unwrap();
        assert_eq!(updated["props"], json!({"a.y": 2, "a.z": "v"}));
        let comment = f.call("task.comment", json!({"id": epic["id"], "message": "m", "props": {"k": true}})).unwrap();
        assert_eq!(comment["props"], json!({"k": true}));
    }
}
