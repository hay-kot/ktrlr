//! Up and Down for a Code tab: start every stopped session and chat its filter lists, or stop every
//! running one. Plain terminals are not restored (Hayden, t-cchqy7p5), so they are not in a plan.

use super::Session;
use super::filter::Filter;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Up,
    Down,
}

impl Direction {
    /// The daemon op that moves one session this way.
    pub fn command(self) -> &'static str {
        match self {
            Direction::Up => "session.start",
            Direction::Down => "session.stop",
        }
    }

    pub fn verb(self) -> &'static str {
        match self {
            Direction::Up => "Start",
            Direction::Down => "Stop",
        }
    }
}

/// One session or chat of a plan, by its app id.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub id: String,
    pub name: String,
}

/// What Up or Down does: the items it moves and the ones it leaves, with why.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Plan {
    pub act: Vec<Item>,
    pub skip: Vec<(Item, &'static str)>,
}

pub fn plan(direction: Direction, filter: &Filter, sessions: &[Session]) -> Plan {
    let mut plan = Plan::default();
    for s in sessions.iter().filter(|s| filter.matches(s)) {
        let item = Item { id: s.id.clone(), name: if s.name.is_empty() { s.id.clone() } else { s.name.clone() } };
        let busy = s.note.as_ref().is_some_and(|n| n.busy);
        let why = if s.offline.is_some() {
            Some("its machine is offline")
        } else if busy {
            Some("busy")
        } else {
            match (direction, s.stopped) {
                (Direction::Up, false) => Some("running"),
                (Direction::Down, true) => Some("stopped"),
                _ => None,
            }
        };
        match why {
            Some(why) => plan.skip.push((item, why)),
            None => plan.act.push(item),
        }
    }
    plan
}

/// The confirm's title and detail: what it moves, then what it leaves and why.
pub fn question(direction: Direction, plan: &Plan) -> (String, String) {
    let n = plan.act.len();
    let title = format!("{} {n} {}?", direction.verb(), if n == 1 { "session" } else { "sessions" });
    let names: Vec<&str> = plan.act.iter().map(|i| i.name.as_str()).collect();
    let mut detail = names.join(", ");
    if !plan.skip.is_empty() {
        let skipped: Vec<String> = plan.skip.iter().map(|(i, why)| format!("{} ({why})", i.name)).collect();
        detail.push_str(&format!("\nLeaves: {}", skipped.join(", ")));
    }
    (title, detail)
}

#[cfg(test)]
mod tests {
    use super::super::{Note, Offline};
    use super::*;

    fn session(id: &str, stopped: bool, tags: &[&str]) -> Session {
        Session { id: id.into(), name: id.into(), stopped, tags: tags.iter().map(|t| (*t).to_owned()).collect(), ..Session::default() }
    }

    #[test]
    fn up_starts_the_stopped_items_the_filter_lists_and_says_why_it_leaves_the_rest() {
        let mut busy = session("busy", true, &["hack"]);
        busy.note = Some(Note { busy: true, ..Note::default() });
        let mut away = session("away", true, &["hack"]);
        away.offline = Some(Offline::default());
        let mut chat = session("ask", true, &["hack"]);
        chat.chat = true;
        let all = [session("api", true, &["hack"]), session("web", false, &["hack"]), session("other", true, &[]), busy, away, chat];
        let filter = Filter::parse("tag:hack");
        let up = plan(Direction::Up, &filter, &all);
        assert_eq!(up.act.iter().map(|i| i.id.as_str()).collect::<Vec<_>>(), ["api", "ask"], "chats start too; untagged stays out");
        assert_eq!(up.skip.iter().map(|(i, why)| (i.id.as_str(), *why)).collect::<Vec<_>>(), [("web", "running"), ("busy", "busy"), ("away", "its machine is offline")]);
        let down = plan(Direction::Down, &filter, &all);
        assert_eq!(down.act.iter().map(|i| i.id.as_str()).collect::<Vec<_>>(), ["web"]);
        assert_eq!(question(Direction::Down, &down).0, "Stop 1 session?");
        let (title, detail) = question(Direction::Up, &up);
        assert_eq!(title, "Start 2 sessions?");
        assert!(detail.starts_with("api, ask\nLeaves: web (running)"), "{detail}");
    }
}
