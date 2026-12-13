//! What the screens know about the hub: sessions, machines and loose terminals, decoded from the daemon's op outputs
//! (`session.list`, `machine.list`, `terminal.list`) and from session events. Only the fields the screens use are kept.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashSet;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct SessionTerminal {
    /// What the terminal ops take: `t7`, or `box/t7` on another machine.
    pub address: String,
    pub name: String,
    pub role: String,
    /// blocked, working, done or idle; None until the program reports.
    pub status: Option<String>,
    pub machine: String,
    /// What the program said when it blocked: `question` or `permission`.
    #[serde(default)]
    pub report_kind: Option<String>,
    /// Its words, such as `answer: Which first? (a · b)` or `approve Bash: touch x`.
    #[serde(default)]
    pub report_msg: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct PullRequest {
    pub number: u64,
    /// open, merged or closed.
    pub state: String,
    pub draft: bool,
    /// passing, failing or pending; None without checks.
    pub checks: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct Session {
    /// Starts with the machine's name (`local/s-1a2b`, `box/s-1a2b`).
    pub id: String,
    pub name: String,
    pub machine: String,
    /// code or chat.
    pub kind: String,
    /// active, stopped, creating or failed.
    pub state: String,
    /// The most urgent status over its terminals: blocked, done, working or idle.
    pub status: Option<String>,
    /// owner/repo, empty without one.
    pub repo: String,
    /// A chat's workspace: a folder name under the root, or an absolute path.
    pub workspace: Option<String>,
    pub branch: Option<String>,
    pub tags: Vec<String>,
    pub terminals: Vec<SessionTerminal>,
    pub pr: Option<PullRequest>,
    /// The ops this session's kind does not support, such as a chat's `session.recycle`; the screens do not offer them.
    #[serde(default)]
    pub refuses: Vec<String>,
    pub updated_ms: i64,
    /// The row comes from the hub's last copy of an offline machine.
    pub stale: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct Machine {
    /// `local` is the hub itself.
    pub name: String,
    /// The link's state word: connected, connecting, offline, incompatible, host_key, ...
    pub link: String,
    pub error: Option<String>,
    pub last_seen_ms: Option<i64>,
    pub version: Option<String>,
    pub target: Option<String>,
    /// Its session rows are the hub's last copy.
    pub stale: bool,
    pub as_of_ms: Option<i64>,
}

/// A live terminal that no session owns.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct LooseTerminal {
    pub address: String,
    /// The command: the program and, after an interpreter, its script.
    pub name: String,
    pub machine: String,
    pub status: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct Snapshot {
    /// When the hub's state was last read, in Unix milliseconds. 0 before any read and no cache.
    pub as_of_ms: i64,
    pub sessions: Vec<Session>,
    pub machines: Vec<Machine>,
    pub loose_terminals: Vec<LooseTerminal>,
    /// Everything that needs the person, newest first. A cache written before the field existed reads it as empty.
    #[serde(default)]
    pub needs_you: Vec<crate::needs_you::NeedsYouItem>,
}

#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum HubError {
    /// `kind` is the daemon's `RpcError.kind`, or `unavailable` when the hub cannot be reached.
    #[error("{message}")]
    Failed { kind: String, message: String },
}

impl HubError {
    pub fn unavailable(message: impl Into<String>) -> HubError {
        HubError::Failed { kind: "unavailable".into(), message: message.into() }
    }
}

impl From<ktrlr_proto::RpcError> for HubError {
    fn from(error: ktrlr_proto::RpcError) -> HubError {
        HubError::Failed { kind: error.kind().as_str().to_owned(), message: error.message }
    }
}

#[derive(Deserialize)]
struct WireTerminal {
    address: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    role: String,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    machine: String,
    #[serde(default)]
    report: Option<WireReport>,
}

#[derive(Deserialize)]
struct WireReport {
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    msg: Option<String>,
}

#[derive(Deserialize)]
struct WirePr {
    number: u64,
    state: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    checks: Option<String>,
}

#[derive(Deserialize)]
struct WireSession {
    id: String,
    name: String,
    #[serde(default)]
    machine: String,
    #[serde(default)]
    kind: String,
    #[serde(default)]
    state: String,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    repo: String,
    #[serde(default)]
    workspace: Option<String>,
    #[serde(default)]
    branch: Option<String>,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    terminals: Vec<WireTerminal>,
    #[serde(default)]
    pr: Option<WirePr>,
    #[serde(default)]
    refuses: Vec<String>,
    #[serde(default)]
    updated_at: Option<String>,
}

#[derive(Deserialize)]
struct WireMachine {
    name: String,
    #[serde(default)]
    link: String,
    #[serde(default)]
    error: Option<String>,
    #[serde(default)]
    last_seen: Option<String>,
    #[serde(default)]
    version: Option<String>,
    #[serde(default)]
    target: Option<String>,
}

/// How one machine took part in a merged `session.list`.
#[derive(Deserialize)]
struct WireMachineStatus {
    name: String,
    #[serde(default)]
    state: String,
    #[serde(default)]
    stale: bool,
    #[serde(default)]
    as_of: Option<String>,
    #[serde(default)]
    error: Option<String>,
}

/// A session that no longer holds its name is not listed.
pub fn is_listed(state: &str) -> bool {
    !matches!(state, "recycled" | "corrupted")
}

pub fn decode_session(value: &Value, stale: bool) -> Result<Session, String> {
    let wire: WireSession = serde_json::from_value(value.clone()).map_err(|e| e.to_string())?;
    let machine = if wire.machine.is_empty() { machine_of(&wire.id) } else { wire.machine };
    Ok(Session {
        terminals: wire
            .terminals
            .into_iter()
            .map(|t| SessionTerminal {
                machine: if t.machine.is_empty() { machine.clone() } else { t.machine },
                address: t.address,
                name: t.name,
                role: t.role,
                status: t.status,
                report_kind: t.report.as_ref().and_then(|r| r.kind.clone()),
                report_msg: t.report.and_then(|r| r.msg),
            })
            .collect(),
        pr: wire.pr.map(|p| PullRequest { number: p.number, state: p.state, draft: p.draft, checks: p.checks }),
        updated_ms: wire.updated_at.as_deref().and_then(parse_rfc3339_ms).unwrap_or(0),
        id: wire.id,
        name: wire.name,
        machine,
        kind: wire.kind,
        state: wire.state,
        status: wire.status,
        repo: wire.repo,
        workspace: wire.workspace,
        branch: wire.branch,
        tags: wire.tags,
        refuses: wire.refuses,
        stale,
    })
}

/// `box/s-1a2b` is on `box`; a bare id is on this hub.
fn machine_of(id: &str) -> String {
    id.split_once('/').map_or("local", |(machine, _)| machine).to_owned()
}

/// The sessions of a `session.list` reply, and the machines that answered, marking rows of a machine whose rows are the hub's cache.
pub fn decode_sessions(reply: &Value) -> Result<(Vec<Session>, Vec<MachineStatus>), String> {
    let statuses: Vec<WireMachineStatus> = serde_json::from_value(reply["machines"].clone()).unwrap_or_default();
    let statuses: Vec<MachineStatus> =
        statuses.into_iter().map(|s| MachineStatus { name: s.name, state: s.state, stale: s.stale, as_of_ms: s.as_of.as_deref().and_then(parse_rfc3339_ms), error: s.error }).collect();
    let stale: HashSet<&str> = statuses.iter().filter(|s| s.stale).map(|s| s.name.as_str()).collect();
    let rows = reply["sessions"].as_array().map(Vec::as_slice).unwrap_or_default();
    let mut sessions = Vec::with_capacity(rows.len());
    for row in rows {
        let session = decode_session(row, false)?;
        let stale = stale.contains(session.machine.as_str());
        sessions.push(Session { stale, ..session });
    }
    Ok((sessions, statuses))
}

pub struct MachineStatus {
    pub name: String,
    pub state: String,
    pub stale: bool,
    pub as_of_ms: Option<i64>,
    pub error: Option<String>,
}

pub fn decode_machine(value: &Value) -> Result<Machine, String> {
    let wire: WireMachine = serde_json::from_value(value.clone()).map_err(|e| e.to_string())?;
    Ok(Machine {
        name: wire.name,
        link: wire.link,
        error: wire.error,
        last_seen_ms: wire.last_seen.as_deref().and_then(parse_rfc3339_ms),
        version: wire.version,
        target: wire.target,
        stale: false,
        as_of_ms: None,
    })
}

/// `machine.list` rows, with the machines only `session.list` named added, and each one's cache state from `session.list`.
pub fn merge_machines(listed: &Value, statuses: &[MachineStatus]) -> Result<Vec<Machine>, String> {
    let rows = listed["machines"].as_array().map(Vec::as_slice).unwrap_or_default();
    let mut machines = rows.iter().map(decode_machine).collect::<Result<Vec<_>, _>>()?;
    for status in statuses {
        match machines.iter_mut().find(|m| m.name == status.name) {
            Some(machine) => {
                machine.stale = status.stale;
                machine.as_of_ms = status.as_of_ms;
            }
            None => machines.push(Machine { name: status.name.clone(), link: status.state.clone(), error: status.error.clone(), stale: status.stale, as_of_ms: status.as_of_ms, ..Machine::default() }),
        }
    }
    Ok(machines)
}

/// The daemon lists no names for loose terminals, so a row shows the command: the program and, after an interpreter, its script.
fn command_name(terminal: &Value) -> String {
    let base = |arg: &Value| arg.as_str().map(|a| a.rsplit('/').next().unwrap_or(a).to_owned());
    match (base(&terminal["argv"][0]), base(&terminal["argv"][1])) {
        (Some(program), Some(script)) if !script.starts_with('-') => format!("{program} {script}"),
        (Some(program), _) => program,
        _ => terminal["address"].as_str().unwrap_or_default().to_owned(),
    }
}

/// Live terminals of `terminal.list` that no listed session owns.
pub fn loose_terminals(sessions: &[Session], listed: &Value) -> Vec<LooseTerminal> {
    let owned: HashSet<&str> = sessions.iter().flat_map(|s| s.terminals.iter()).map(|t| t.address.as_str()).collect();
    listed["terminals"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|t| t["address"].as_str().is_some_and(|address| !owned.contains(address)))
        .map(|t| {
            let address = t["address"].as_str().unwrap_or_default().to_owned();
            LooseTerminal {
                machine: t["machine"].as_str().map_or_else(|| machine_of(&address), str::to_owned),
                name: command_name(t),
                status: Some(t["report"]["state"].as_str().or(t["state"].as_str()).unwrap_or("idle").to_owned()),
                address,
            }
        })
        .collect()
}

/// Unix milliseconds of an RFC 3339 timestamp (`2026-12-11T09:41:00Z`, with optional fraction and offset).
pub fn parse_rfc3339_ms(text: &str) -> Option<i64> {
    let (date, rest) = text.split_once(['T', ' '])?;
    let mut parts = date.splitn(3, '-');
    let (year, month, day): (i64, i64, i64) = (parts.next()?.parse().ok()?, parts.next()?.parse().ok()?, parts.next()?.parse().ok()?);
    let split = rest.find(['Z', 'z', '+', '-']).unwrap_or(rest.len());
    let (clock, zone) = rest.split_at(split);
    let (clock, fraction) = clock.split_once('.').unwrap_or((clock, ""));
    let mut parts = clock.splitn(3, ':');
    let (hour, minute, second): (i64, i64, i64) = (parts.next()?.parse().ok()?, parts.next()?.parse().ok()?, parts.next().unwrap_or("0").parse().ok()?);
    let millis: i64 = format!("{fraction:0<3}")[..3].parse().ok()?;
    let offset = match zone.chars().next() {
        None | Some('Z' | 'z') => 0,
        Some(sign) => {
            let (h, m) = zone[1..].split_once(':').unwrap_or((&zone[1..], "0"));
            let seconds = h.parse::<i64>().ok()? * 3600 + m.parse::<i64>().ok()? * 60;
            if sign == '-' { -seconds } else { seconds }
        }
    };
    // Days since 1970-01-01 of a proleptic Gregorian date (Howard Hinnant's days_from_civil).
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let day_of_year = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    let days = era * 146_097 + day_of_era - 719_468;
    Some(((days * 86_400 + hour * 3600 + minute * 60 + second - offset) * 1000) + millis)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn timestamps_parse_with_fractions_and_offsets() {
        assert_eq!(parse_rfc3339_ms("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_rfc3339_ms("2026-12-11T09:41:00Z"), Some(1_796_982_060_000));
        assert_eq!(parse_rfc3339_ms("2026-12-11T09:41:00.250Z"), Some(1_796_982_060_250));
        assert_eq!(parse_rfc3339_ms("2026-12-11T11:41:00+02:00"), Some(1_796_982_060_000));
        assert_eq!(parse_rfc3339_ms("2024-02-29T00:00:00.5-01:30"), Some(1_709_170_200_500));
        assert_eq!(parse_rfc3339_ms("nonsense"), None);
    }

    #[test]
    fn a_session_row_keeps_what_the_screens_use_and_names_its_machine() {
        let row = json!({"id": "box/s-1", "name": "api", "machine": "box", "kind": "code", "state": "active", "status": "blocked", "repo": "acme/api",
            "branch": "feat/x", "tags": ["lane-a"], "updated_at": "2026-12-11T09:41:00Z", "path": "/ignored", "git": null,
            "pr": {"number": 88, "url": "u", "state": "open", "draft": true, "checks": "passing", "reviews": 0},
            "terminals": [{"address": "box/t7", "name": "claude", "role": "agent", "status": "blocked", "machine": "box", "extra": 1}]});
        let session = decode_session(&row, false).unwrap();
        assert_eq!((session.id.as_str(), session.machine.as_str(), session.status.as_deref(), session.updated_ms), ("box/s-1", "box", Some("blocked"), 1_796_982_060_000));
        assert_eq!(session.pr, Some(PullRequest { number: 88, state: "open".into(), draft: true, checks: Some("passing".into()) }));
        assert_eq!((session.terminals[0].address.as_str(), session.terminals[0].machine.as_str()), ("box/t7", "box"));
    }

    #[test]
    fn a_row_without_a_machine_takes_it_from_its_id() {
        let session = decode_session(&json!({"id": "box/s-2", "name": "n"}), false).unwrap();
        assert_eq!(session.machine, "box");
        assert_eq!(decode_session(&json!({"id": "s-3", "name": "n"}), false).unwrap().machine, "local");
    }

    #[test]
    fn rows_of_a_machine_answered_from_cache_are_stale_and_the_machine_carries_its_age() {
        let reply = json!({"sessions": [{"id": "local/s-1", "name": "a", "machine": "local"}, {"id": "nuc/s-2", "name": "b", "machine": "nuc"}],
            "machines": [{"name": "local", "state": "connected"}, {"name": "nuc", "state": "offline", "stale": true, "as_of": "2026-12-11T09:12:00Z"}]});
        let (sessions, statuses) = decode_sessions(&reply).unwrap();
        assert_eq!((sessions[0].stale, sessions[1].stale), (false, true));
        let listed = json!({"machines": [{"name": "local", "link": "connected"}, {"name": "nuc", "link": "offline", "error": "timed out", "last_seen": "2026-12-11T09:12:00Z"}]});
        let machines = merge_machines(&listed, &statuses).unwrap();
        assert_eq!((machines[1].link.as_str(), machines[1].stale, machines[1].as_of_ms, machines[1].error.as_deref()), ("offline", true, Some(1_796_980_320_000), Some("timed out")));
    }

    #[test]
    fn a_machine_only_session_list_named_is_still_listed() {
        let statuses = [MachineStatus { name: "ghost".into(), state: "offline".into(), stale: true, as_of_ms: None, error: Some("gone".into()) }];
        let machines = merge_machines(&json!({"machines": []}), &statuses).unwrap();
        assert_eq!((machines[0].name.as_str(), machines[0].link.as_str()), ("ghost", "offline"));
    }

    #[test]
    fn loose_terminals_leave_out_the_ones_a_session_owns() {
        let owner = Session { terminals: vec![SessionTerminal { address: "t1".into(), ..Default::default() }], ..Default::default() };
        let listed = json!({"terminals": [{"address": "t1", "argv": ["claude"]}, {"address": "box/t9", "argv": ["/bin/bash", "/tmp/build.sh"], "state": "live", "machine": "box"}]});
        let loose = loose_terminals(&[owner], &listed);
        assert_eq!(loose.len(), 1);
        assert_eq!((loose[0].address.as_str(), loose[0].name.as_str(), loose[0].machine.as_str(), loose[0].status.as_deref()), ("box/t9", "bash build.sh", "box", Some("live")));
    }
}
