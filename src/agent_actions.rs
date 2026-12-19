//! What a person can do with one agent of a session or chat, wherever it shows: its pane and tab menus, its sidebar row, its
//! code session's row, the Agents section and the palette all list these, in this order, so an action never exists on one of them only
//! (#9). Each action names its agent by session and name, so the call never falls back on "the session's agent".

use serde_json::{Value, json};

/// The view an agent runs in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentView {
    Terminal,
    Conversation,
}

/// What the actions of one agent depend on, gathered by the window from the daemon's records and the layout.
#[derive(Clone, Debug)]
pub struct AgentFacts<'a> {
    /// The session's id, as the app names it.
    pub session: &'a str,
    /// The agent's name in its session (`claude`, `pi-2`).
    pub agent: &'a str,
    /// The pane that shows the agent, when one does.
    pub pane: Option<&'a str>,
    pub view: AgentView,
    /// Its session runs: a stopped session starts again before its agents act.
    pub active: bool,
    /// The agent runs (not stopped, not closed).
    pub running: bool,
    /// The agent works on a turn, so it has something to interrupt.
    pub working: bool,
    /// The conversation feature is on.
    pub conversation_feature: bool,
    /// Why this agent cannot move to the conversation view (its program has none, the session is unknown), None when it can.
    pub no_conversation_view: Option<String>,
    /// Why the session's kind refuses `session.switch`, None when it allows it.
    pub switch_refusal: Option<String>,
    /// The agent's own notify flag: default, always or mute.
    pub notify: &'a str,
}

/// The heading a group of actions goes under in a menu that groups them.
pub const GROUP_CONVERSATION: &str = "conversation";
pub const GROUP_AGENT: &str = "agent";
pub const GROUP_NOTIFY: &str = "notify";

const START_FIRST: &str = "Start the session first";
const NOT_SHOWN: &str = "Open the agent in a tab first";
const NOT_RUNNING: &str = "The agent isn't running";

/// The actions of one agent, in menu order. An action that can never apply here (the feature is off, the program has no
/// conversation view, the kind refuses it) is left out; one that can't act right now stays, with `disabled` saying why.
pub fn agent_actions(f: &AgentFacts) -> Vec<Value> {
    let target = || {
        let mut args = json!({ "session": f.session, "agent": f.agent });
        if let Some(pane) = f.pane {
            args["pane"] = json!(pane);
        }
        args
    };
    let shown = || match (f.active, f.pane) {
        (false, _) => Some(START_FIRST),
        (true, None) => Some(NOT_SHOWN),
        (true, Some(_)) => None,
    };
    let mut out = Vec::new();
    if f.conversation_feature {
        let view = match f.view {
            AgentView::Terminal if f.no_conversation_view.is_none() => Some(("Conversation View", "message-square", "conversation")),
            AgentView::Conversation => Some(("Terminal View", "terminal", "terminal")),
            AgentView::Terminal => None,
        };
        if let Some((label, icon, to)) = view {
            let mut args = target();
            args["view"] = json!(to);
            out.push(action("view", label, icon, GROUP_CONVERSATION, "conversation.switch", args, shown()));
        }
        if f.view == AgentView::Conversation || f.no_conversation_view.is_none() {
            out.push(action("new", "New conversation", "plus", GROUP_CONVERSATION, "conversation.new", target(), shown()));
        }
    }
    out.push(action("history", "Resume past conversation...", "clock", GROUP_CONVERSATION, "agent.history", json!({ "session": f.session, "agent": f.agent }), None));
    // Only a conversation can be shared: a guest reads its rows, which a terminal has none of.
    if f.view == AgentView::Conversation {
        out.push(action("share", "Share...", "share", GROUP_CONVERSATION, "share.open", json!({ "session": f.session, "agent": f.agent }), (!f.running).then_some(NOT_RUNNING)));
    }
    if f.switch_refusal.is_none() {
        out.push(action("switch", "Switch agent...", "arrow-left-right", GROUP_AGENT, "session.switch", target(), (!f.active).then_some(START_FIRST)));
    }
    // A terminal agent is interrupted by an Esc typed into its terminal, which needs the terminal's view.
    let interrupt = if !f.running {
        Some(NOT_RUNNING)
    } else if f.view == AgentView::Terminal && f.pane.is_none() {
        Some(NOT_SHOWN)
    } else if !f.working {
        Some("The agent isn't working")
    } else {
        None
    };
    out.push(action("interrupt", "Interrupt", "square", GROUP_AGENT, "agent.interrupt", target(), interrupt));
    out.push(action("close", "Close agent", "x", GROUP_AGENT, "conversation.close", json!({ "session": f.session, "agent": f.agent }), (!f.running).then_some(NOT_RUNNING)));
    for (mode, label, icon) in [("default", "Notify by default", "bell"), ("always", "Always notify", "bell"), ("mute", "Mute", "ban")] {
        let mut item = action(&format!("notify-{mode}"), label, icon, GROUP_NOTIFY, "agent.notify", json!({ "session": f.session, "agent": f.agent, "mode": mode }), None);
        item["checked"] = json!(f.notify == mode);
        out.push(item);
    }
    out
}

fn action(id: &str, label: &str, icon: &str, group: &str, command: &str, args: Value, disabled: Option<&str>) -> Value {
    json!({ "id": id, "label": label, "icon": icon, "group": group, "command": command, "args": args, "checked": false, "disabled": disabled })
}

/// Whether a status word means the agent is on a turn.
pub fn is_working(status: Option<&str>) -> bool {
    status == Some("working")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts() -> AgentFacts<'static> {
        AgentFacts {
            session: "s-1",
            agent: "claude",
            pane: Some("p1"),
            view: AgentView::Terminal,
            active: true,
            running: true,
            working: false,
            conversation_feature: true,
            no_conversation_view: None,
            switch_refusal: None,
            notify: "default",
        }
    }

    fn ids(actions: &[Value]) -> Vec<&str> {
        actions.iter().map(|a| a["id"].as_str().unwrap()).collect()
    }

    fn find<'a>(actions: &'a [Value], id: &str) -> &'a Value {
        actions.iter().find(|a| a["id"] == id).unwrap_or_else(|| panic!("no {id} in {actions:?}"))
    }

    #[test]
    fn a_terminal_agent_has_every_action_in_menu_order_each_naming_its_agent() {
        let actions = agent_actions(&facts());
        assert_eq!(ids(&actions), ["view", "new", "history", "switch", "interrupt", "close", "notify-default", "notify-always", "notify-mute"]);
        for a in &actions {
            assert_eq!((&a["args"]["session"], &a["args"]["agent"]), (&json!("s-1"), &json!("claude")), "{a}");
        }
        assert_eq!(find(&actions, "view")["label"], "Conversation View");
        assert_eq!(find(&actions, "view")["args"], json!({ "session": "s-1", "agent": "claude", "pane": "p1", "view": "conversation" }));
        assert_eq!(find(&actions, "notify-default")["checked"], true);
        assert_eq!(find(&actions, "notify-mute")["checked"], false);
    }

    #[test]
    fn only_a_conversation_offers_share_and_a_stopped_agent_shows_it_faded() {
        assert!(!ids(&agent_actions(&facts())).contains(&"share"), "a terminal has no rows to share");
        let view = AgentFacts { view: AgentView::Conversation, no_conversation_view: Some("x".into()), ..facts() };
        let share = find(&agent_actions(&view), "share").clone();
        assert_eq!((share["label"].as_str(), share["command"].as_str()), (Some("Share..."), Some("share.open")));
        assert_eq!(share["args"], json!({ "session": "s-1", "agent": "claude" }));
        assert_eq!(share["disabled"], Value::Null);
        let stopped = agent_actions(&AgentFacts { running: false, ..view });
        assert_eq!(find(&stopped, "share")["disabled"], NOT_RUNNING);
    }

    #[test]
    fn a_conversation_view_agent_goes_back_to_its_terminal() {
        let actions = agent_actions(&AgentFacts { view: AgentView::Conversation, no_conversation_view: Some("x".into()), ..facts() });
        assert_eq!(find(&actions, "view")["label"], "Terminal View");
        assert_eq!(find(&actions, "view")["args"]["view"], "terminal");
        assert!(ids(&actions).contains(&"new"), "the way back and a new conversation always work from the view");
    }

    #[test]
    fn a_program_without_a_conversation_view_and_the_feature_off_list_no_view_actions() {
        let none = agent_actions(&AgentFacts { no_conversation_view: Some("aider has no conversation view.".into()), ..facts() });
        assert!(!ids(&none).contains(&"view") && !ids(&none).contains(&"new"), "{none:?}");
        let off = agent_actions(&AgentFacts { conversation_feature: false, ..facts() });
        assert!(!ids(&off).contains(&"view") && !ids(&off).contains(&"new"), "{off:?}");
        assert!(ids(&off).contains(&"switch") && ids(&off).contains(&"history"));
    }

    #[test]
    fn a_kind_that_refuses_switch_leaves_it_out() {
        let actions = agent_actions(&AgentFacts { switch_refusal: Some("a chat".into()), ..facts() });
        assert!(!ids(&actions).contains(&"switch"));
    }

    #[test]
    fn what_cannot_act_now_stays_faded_with_its_reason() {
        let stopped = agent_actions(&AgentFacts { active: false, running: false, ..facts() });
        assert_eq!(find(&stopped, "switch")["disabled"], START_FIRST);
        assert_eq!(find(&stopped, "view")["disabled"], START_FIRST);
        assert_eq!(find(&stopped, "close")["disabled"], NOT_RUNNING);
        assert_eq!(find(&stopped, "history")["disabled"], Value::Null, "resuming starts the session");
        let unshown = agent_actions(&AgentFacts { pane: None, ..facts() });
        assert_eq!(find(&unshown, "view")["disabled"], NOT_SHOWN);
        assert_eq!(find(&unshown, "switch")["disabled"], Value::Null);
        assert!(find(&unshown, "switch")["args"].get("pane").is_none());
    }

    #[test]
    fn interrupt_acts_only_on_a_working_agent() {
        assert_eq!(find(&agent_actions(&facts()), "interrupt")["disabled"], "The agent isn't working");
        assert_eq!(find(&agent_actions(&AgentFacts { working: true, ..facts() }), "interrupt")["disabled"], Value::Null);
        assert_eq!(find(&agent_actions(&AgentFacts { working: true, pane: None, ..facts() }), "interrupt")["disabled"], NOT_SHOWN, "Esc needs the terminal's view");
        let view = AgentFacts { working: true, pane: None, view: AgentView::Conversation, ..facts() };
        assert_eq!(find(&agent_actions(&view), "interrupt")["disabled"], Value::Null, "the daemon interrupts a conversation without a pane");
    }

    #[test]
    fn two_agents_of_one_session_get_their_own_names() {
        let claude = agent_actions(&facts());
        let pi = agent_actions(&AgentFacts { agent: "pi", pane: Some("p2"), ..facts() });
        assert_eq!(find(&claude, "switch")["args"]["agent"], "claude");
        assert_eq!(find(&pi, "switch")["args"], json!({ "session": "s-1", "agent": "pi", "pane": "p2" }));
    }
}
