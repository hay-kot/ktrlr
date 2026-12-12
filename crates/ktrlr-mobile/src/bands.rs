//! Sessions as the Sessions tab shows them: bands by place (repository, chat workspace), the filters of the chip row and their
//! counts. Pure, so the grouping is table-tested without a hub. The desktop sidebar's rules (`src/sessions/tree.rs`) hold:
//! repositories A-Z in natural order, then workspaces, then folders outside git, running sessions before stopped ones.
//! A machine is a label on a row, not a level. The one exception is a machine that is offline: its rows are the hub's last
//! copy, so they sit together in a section of their own at the end.

use crate::model::Session;
use std::cmp::Ordering;
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum BandKind {
    Repo,
    Workspace,
    /// Code sessions in a folder outside git.
    Folders,
    /// Sessions of a machine that is offline.
    OfflineMachine,
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct Band {
    /// Stable across refreshes, for list identity: `repo:acme/api`, `workspace:homelab`, `folders`, `offline:nuc`.
    pub id: String,
    pub kind: BandKind,
    pub label: String,
    /// The machine of an offline section; None for the other bands.
    pub machine: Option<String>,
    pub sessions: Vec<Session>,
}

/// Every set field must match. An empty `statuses` matches any status.
#[derive(Clone, Debug, Default, PartialEq, uniffi::Record)]
pub struct SessionFilter {
    /// Status words that match, as the app's status table spells them (`blocked` and `error` for Needs you).
    pub statuses: Vec<String>,
    /// A lane: a tag, compared case-insensitively.
    pub tag: Option<String>,
    pub machine: Option<String>,
    pub repo: Option<String>,
    /// A session kind as the daemon spells it: `code` or `chat`.
    pub kind: Option<String>,
}

impl SessionFilter {
    fn matches(&self, session: &Session) -> bool {
        (self.statuses.is_empty() || session.status.as_ref().is_some_and(|status| self.statuses.contains(status)))
            && self.tag.as_ref().is_none_or(|tag| session.tags.iter().any(|t| t.eq_ignore_ascii_case(tag)))
            && self.machine.as_ref().is_none_or(|machine| &session.machine == machine)
            && self.repo.as_ref().is_none_or(|repo| &session.repo == repo)
            && self.kind.as_ref().is_none_or(|kind| &session.kind == kind)
    }
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct ChipCount {
    pub name: String,
    pub count: u32,
}

/// The numbers on the filter chips, over every session.
#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct SessionChips {
    pub all: u32,
    pub needs_you: u32,
    /// Sessions of kind `code`.
    pub code: u32,
    /// Sessions of kind `chat`, which the tab calls chats and workspaces.
    pub chats: u32,
    /// Tags, most used first.
    pub lanes: Vec<ChipCount>,
    /// Machines, named only when sessions span more than one.
    pub machines: Vec<ChipCount>,
}

/// Case-insensitive natural order: runs of digits compare as numbers, so `hive-2` comes before `hive-10`.
fn natural(a: &str, b: &str) -> Ordering {
    let (mut x, mut y) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (x.peek().copied(), y.peek().copied()) {
            (None, None) => return a.cmp(b),
            (None, _) => return Ordering::Less,
            (_, None) => return Ordering::Greater,
            (Some(c), Some(d)) if c.is_ascii_digit() && d.is_ascii_digit() => {
                let take = |it: &mut std::iter::Peekable<std::str::Chars>| {
                    let mut n = String::new();
                    while let Some(c) = it.peek().copied().filter(char::is_ascii_digit) {
                        n.push(c);
                        it.next();
                    }
                    n
                };
                let (m, n) = (take(&mut x), take(&mut y));
                let (m, n) = (m.trim_start_matches('0'), n.trim_start_matches('0'));
                let order = m.len().cmp(&n.len()).then_with(|| m.cmp(n));
                if order != Ordering::Equal {
                    return order;
                }
            }
            (Some(c), Some(d)) => {
                let order = c.to_lowercase().cmp(d.to_lowercase());
                if order != Ordering::Equal {
                    return order;
                }
                x.next();
                y.next();
            }
        }
    }
}

/// A chat's workspace as a heading: the folder name, whether the daemon gave a name or an absolute path.
fn workspace_label(workspace: &str) -> String {
    workspace.trim_end_matches('/').rsplit('/').next().filter(|name| !name.is_empty()).unwrap_or(workspace).to_owned()
}

fn running_first(a: &Session, b: &Session) -> Ordering {
    (a.state == "stopped").cmp(&(b.state == "stopped")).then_with(|| natural(&a.name, &b.name)).then_with(|| a.id.cmp(&b.id))
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum Place {
    Repo(String),
    Workspace(String),
    Folders,
}

fn place(session: &Session) -> Place {
    match (session.repo.as_str(), session.workspace.as_deref()) {
        ("", Some(workspace)) if session.kind == "chat" => Place::Workspace(workspace_label(workspace)),
        ("", _) => Place::Folders,
        (repo, _) => Place::Repo(repo.to_owned()),
    }
}

fn order_places(a: &Place, b: &Place) -> Ordering {
    let rank = |place: &Place| match place {
        Place::Repo(_) => 0,
        Place::Workspace(_) => 1,
        Place::Folders => 2,
    };
    rank(a).cmp(&rank(b)).then_with(|| match (a, b) {
        (Place::Repo(x), Place::Repo(y)) | (Place::Workspace(x), Place::Workspace(y)) => natural(x, y),
        _ => Ordering::Equal,
    })
}

/// Bands of the sessions that pass `filter`, empty bands left out.
#[uniffi::export]
pub fn group_sessions(sessions: Vec<Session>, filter: SessionFilter) -> Vec<Band> {
    let (offline, online): (Vec<Session>, Vec<Session>) = sessions.into_iter().filter(|s| filter.matches(s)).partition(|s| s.stale);

    let mut places: Vec<(Place, Vec<Session>)> = Vec::new();
    for session in online {
        let place = place(&session);
        match places.iter_mut().find(|(p, _)| *p == place) {
            Some((_, members)) => members.push(session),
            None => places.push((place, vec![session])),
        }
    }
    places.sort_by(|(a, _), (b, _)| order_places(a, b));

    let mut bands: Vec<Band> = places
        .into_iter()
        .map(|(place, mut members)| {
            members.sort_by(running_first);
            let (id, kind, label) = match place {
                Place::Repo(repo) => (format!("repo:{repo}"), BandKind::Repo, repo),
                Place::Workspace(name) => (format!("workspace:{name}"), BandKind::Workspace, name),
                Place::Folders => ("folders".to_owned(), BandKind::Folders, "Other folders".to_owned()),
            };
            Band { id, kind, label, machine: None, sessions: members }
        })
        .collect();

    let mut machines: BTreeMap<String, Vec<Session>> = BTreeMap::new();
    for session in offline {
        machines.entry(session.machine.clone()).or_default().push(session);
    }
    for (machine, mut members) in machines {
        members.sort_by(running_first);
        bands.push(Band { id: format!("offline:{machine}"), kind: BandKind::OfflineMachine, label: machine.clone(), machine: Some(machine), sessions: members });
    }
    bands
}

fn counted(names: impl Iterator<Item = String>) -> Vec<ChipCount> {
    let mut counts: BTreeMap<String, (String, u32)> = BTreeMap::new();
    for name in names {
        counts.entry(name.to_lowercase()).or_insert_with(|| (name, 0)).1 += 1;
    }
    let mut chips: Vec<ChipCount> = counts.into_values().map(|(name, count)| ChipCount { name, count }).collect();
    chips.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| natural(&a.name, &b.name)));
    chips
}

/// The filter chips' counts. `needs_you` names the status words that need the person, from the app's status table.
#[uniffi::export]
pub fn session_chips(sessions: Vec<Session>, needs_you: Vec<String>) -> SessionChips {
    let machines = counted(sessions.iter().map(|s| s.machine.clone()));
    SessionChips {
        all: sessions.len() as u32,
        needs_you: sessions.iter().filter(|s| s.status.as_ref().is_some_and(|status| needs_you.contains(status))).count() as u32,
        code: sessions.iter().filter(|s| s.kind == "code").count() as u32,
        chats: sessions.iter().filter(|s| s.kind == "chat").count() as u32,
        lanes: counted(sessions.iter().flat_map(|s| s.tags.iter().cloned())),
        machines: if machines.len() > 1 { machines } else { Vec::new() },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn code(id: &str, name: &str, repo: &str) -> Session {
        Session { id: id.into(), name: name.into(), machine: id.split('/').next().unwrap().into(), kind: "code".into(), state: "active".into(), repo: repo.into(), ..Default::default() }
    }

    fn chat(id: &str, name: &str, workspace: &str) -> Session {
        Session { kind: "chat".into(), workspace: Some(workspace.into()), ..code(id, name, "") }
    }

    fn outline(bands: &[Band]) -> Vec<String> {
        bands.iter().map(|b| format!("{}: {}", b.label, b.sessions.iter().map(|s| s.name.as_str()).collect::<Vec<_>>().join(","))).collect()
    }

    fn all() -> SessionFilter {
        SessionFilter::default()
    }

    #[test]
    fn repos_come_first_a_to_z_then_workspaces_then_folders() {
        let sessions = vec![
            code("local/s1", "scratch", ""),
            chat("local/s2", "manager", "orchestration"),
            code("local/s3", "alias", "acme/pantry"),
            code("local/s4", "tags", "acme/Recipes"),
            chat("local/s5", "pm", "/home/demo/agents/homelab"),
        ];
        assert_eq!(outline(&group_sessions(sessions, all())), ["acme/pantry: alias", "acme/Recipes: tags", "homelab: pm", "orchestration: manager", "Other folders: scratch"]);
    }

    #[test]
    fn repo_names_sort_in_natural_order() {
        let sessions = vec![code("local/a", "x", "acme/hive-10"), code("local/b", "y", "acme/hive-2")];
        assert_eq!(outline(&group_sessions(sessions, all())), ["acme/hive-2: y", "acme/hive-10: x"]);
    }

    #[test]
    fn a_session_on_another_machine_joins_its_repo_band() {
        let sessions = vec![code("box/s1", "remote", "acme/api"), code("local/s2", "here", "acme/api")];
        let bands = group_sessions(sessions, all());
        assert_eq!(bands.len(), 1);
        assert_eq!(outline(&bands), ["acme/api: here,remote"]);
    }

    #[test]
    fn stopped_sessions_sit_after_running_ones_and_names_sort_naturally() {
        let mut stopped = code("local/s1", "a-first", "acme/api");
        stopped.state = "stopped".into();
        let sessions = vec![stopped, code("local/s2", "job-10", "acme/api"), code("local/s3", "job-2", "acme/api")];
        assert_eq!(outline(&group_sessions(sessions, all())), ["acme/api: job-2,job-10,a-first"]);
    }

    #[test]
    fn an_offline_machines_rows_form_their_own_section_per_machine_at_the_end() {
        let mut nuc = code("nuc/s1", "cached", "acme/api");
        nuc.stale = true;
        let mut attic = code("attic/s2", "old", "acme/api");
        attic.stale = true;
        let sessions = vec![nuc, code("local/s3", "live", "acme/api"), attic];
        let bands = group_sessions(sessions, all());
        assert_eq!(outline(&bands), ["acme/api: live", "attic: old", "nuc: cached"]);
        assert_eq!((bands[1].kind, bands[1].machine.as_deref(), bands[1].id.as_str()), (BandKind::OfflineMachine, Some("attic"), "offline:attic"));
    }

    #[test]
    fn filters_combine_and_empty_bands_drop_out() {
        let mut blocked = code("local/s1", "needs", "acme/api");
        blocked.status = Some("blocked".into());
        blocked.tags = vec!["Recipes".into()];
        let mut errored = code("box/s2", "errored", "acme/web");
        errored.status = Some("error".into());
        let mut working = code("local/s3", "busy", "acme/api");
        working.status = Some("working".into());
        working.tags = vec!["recipes".into(), "other".into()];
        let sessions = vec![blocked, errored, working];

        let needs = SessionFilter { statuses: vec!["blocked".into(), "error".into()], ..all() };
        assert_eq!(outline(&group_sessions(sessions.clone(), needs.clone())), ["acme/api: needs", "acme/web: errored"]);
        let lane = SessionFilter { tag: Some("RECIPES".into()), ..all() };
        assert_eq!(outline(&group_sessions(sessions.clone(), lane.clone())), ["acme/api: busy,needs"]);
        assert_eq!(outline(&group_sessions(sessions.clone(), SessionFilter { statuses: needs.statuses, ..lane })), ["acme/api: needs"]);
        assert_eq!(outline(&group_sessions(sessions.clone(), SessionFilter { machine: Some("box".into()), ..all() })), ["acme/web: errored"]);
        assert_eq!(outline(&group_sessions(sessions.clone(), SessionFilter { repo: Some("acme/api".into()), ..all() })), ["acme/api: busy,needs"]);
        assert!(group_sessions(sessions, SessionFilter { tag: Some("nothing".into()), ..all() }).is_empty());
    }

    #[test]
    fn the_kind_filter_keeps_code_sessions_or_chats() {
        let sessions = vec![code("local/s1", "coder", "acme/api"), chat("local/s2", "talker", "homelab")];
        assert_eq!(outline(&group_sessions(sessions.clone(), SessionFilter { kind: Some("code".into()), ..all() })), ["acme/api: coder"]);
        assert_eq!(outline(&group_sessions(sessions.clone(), SessionFilter { kind: Some("chat".into()), ..all() })), ["homelab: talker"]);
        assert!(group_sessions(sessions.clone(), SessionFilter { kind: Some("other".into()), ..all() }).is_empty());
        let chips = session_chips(sessions, vec![]);
        assert_eq!((chips.code, chips.chats), (1, 1));
    }

    #[test]
    fn chips_count_lanes_by_use_and_name_machines_only_when_there_are_several() {
        let mut a = code("local/s1", "a", "acme/api");
        a.tags = vec!["lane-b".into(), "Lane-a".into()];
        a.status = Some("blocked".into());
        let mut b = code("local/s2", "b", "acme/api");
        b.tags = vec!["lane-a".into()];
        let one_machine = session_chips(vec![a.clone(), b.clone()], vec!["blocked".into(), "error".into()]);
        assert_eq!((one_machine.all, one_machine.needs_you), (2, 1));
        assert_eq!(one_machine.lanes, [ChipCount { name: "Lane-a".into(), count: 2 }, ChipCount { name: "lane-b".into(), count: 1 }]);
        assert!(one_machine.machines.is_empty());

        let two_machines = session_chips(vec![a, b, code("box/s3", "c", "acme/api")], vec![]);
        assert_eq!(two_machines.machines, [ChipCount { name: "local".into(), count: 2 }, ChipCount { name: "box".into(), count: 1 }]);
    }
}
