//! Installed plugins: `plugin.install`, `update`, `pin` and `remove`, the sources this machine trusts, and what a source offers.
//!
//! An install fetches one plugin folder of a source's collection (`plugins::fetch`) into `plugins.installed/<collection>/<id>`
//! (`<id>.<digest>` after an update that found the old copy in use), a copy nobody writes: its workspaces run in
//! `plugin-state/<id>/workspaces/<name>`. Trust is per machine and per source (its normalized URL or canonical folder), so a source is
//! trusted once for all its plugins. An install from a source this machine does not trust fetches the folder only to say what it adds,
//! keeps nothing, and waits as a pending row until the person trusts the source here. An update from a source the machine no longer
//! trusts does the same on `review`, and trusts it again only with the digest that review answered.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use ::plugins::fetch::{self, Location, Spec, Target, Want};
use ::plugins::index::{BUILT_IN, valid_name, valid_version};
use ::plugins::{Parsed, Registry};
use ktrlr_kernel::Timestamp;
use ktrlr_ops::agent::plugin_installs::{
    AddedWorkflow, AddedWorkspace, CatalogIn, CatalogOut, CatalogRow, DismissIn, FailedInstall, InstallIn, InstallOut, PinIn, PluginAdds, PluginCatalog, PluginInstall, PluginPin, PluginRemove,
    PluginSourceDismiss, PluginSourceList, PluginSourceTrust, PluginSourceUntrust, PluginUpdate, PluginVersions, RemoveIn, RemoveOut, SourceListIn, SourceListOut, SourceRef, SourceRow, TrustIn,
    TrustOut, TrustRequest, TrustedBy, UpdateIn, UpdateOut, VersionsIn, VersionsOut, WaitingInstall,
};
use ktrlr_ops::agent::plugins::PluginRow;
use ktrlr_ops::core::machines::LOCAL;
use ktrlr_proto::{ErrorKind, RpcError};
use serde_json::{Value, json};

use crate::plugin_db::{Install, Pending, Truster};
use crate::plugins::{check_this_machine, home, installed_dir, reload, row_of, with_db, with_registry};
use crate::{Caller, Inner, Router, lock};

pub fn handlers(router: &mut Router) {
    router.bind_free::<PluginInstall>(|inner, caller, input| install(inner, caller, &input));
    router.bind_free::<PluginUpdate>(|inner, caller, input| update(inner, caller, &input));
    router.bind_free::<PluginPin>(|inner, _, input| pin(inner, &input));
    router.bind_free::<PluginRemove>(|inner, _, input| remove(inner, &input));
    router.bind_free::<PluginCatalog>(|inner, _, input| catalog(inner, &input));
    router.bind_free::<PluginVersions>(|inner, _, input| versions(inner, &input));
    router.bind_free::<PluginSourceList>(|inner, _, input| source_list(inner, &input));
    router.bind_free::<PluginSourceTrust>(|inner, caller, input| trust(inner, caller, &input));
    router.bind_free::<PluginSourceDismiss>(|inner, _, input| dismiss(inner, &input));
    router.bind_free::<PluginSourceUntrust>(|inner, _, input| untrust(inner, &input));
}

pub(crate) fn invalid(message: impl Into<String>) -> RpcError {
    RpcError::new(ErrorKind::Invalid, format!("{}; nothing changed", message.into()))
}

fn unavailable(message: impl Into<String>) -> RpcError {
    RpcError::new(ErrorKind::Unavailable, format!("{}; nothing changed", message.into()))
}

fn db_error(e: rusqlite::Error) -> RpcError {
    RpcError::new(ErrorKind::Internal, format!("cannot read or write plugins.db: {e}"))
}

fn now() -> i64 {
    Timestamp::now().0
}

fn unique() -> String {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    format!("{}-{nanos}", std::process::id())
}

/// Where fetches make their scratch repositories, on this machine.
fn scratch(inner: &Inner) -> Result<PathBuf, RpcError> {
    let dir = inner.options.paths.data_home.join("plugin-fetch");
    std::fs::create_dir_all(&dir).map_err(|e| unavailable(format!("cannot make {}: {e}", dir.display())))?;
    Ok(dir)
}

fn want_text(want: &Want) -> String {
    match want {
        Want::Default => "default".to_owned(),
        Want::Version(version) => format!("version:{version}"),
        Want::Ref(r) => format!("ref:{r}"),
    }
}

fn want_of(text: &str) -> Want {
    if let Some(version) = text.strip_prefix("version:") {
        Want::Version(version.to_owned())
    } else if let Some(r) = text.strip_prefix("ref:") {
        Want::Ref(r.to_owned())
    } else {
        Want::Default
    }
}

/// What a person reads for an install's state: its version, else its commit.
fn label(install: &Install) -> Option<String> {
    install.version.clone().or_else(|| install.commit.as_deref().map(|commit| commit.chars().take(10).collect()))
}

/// `message` with the source as the person gave it replaced by its key: a git URL can carry credentials.
pub(crate) fn redact_source(message: &str, source: &str, key: &str) -> String {
    if source.is_empty() { message.to_owned() } else { message.replace(source, key) }
}

/// One plugin's install, update or removal, for its log lines. A fetch error quotes the source as the person gave it, and a git URL
/// can carry credentials, so a line names the source by its key and puts the key in the error's place of the source.
struct Trail<'a> {
    plugin: &'a str,
    source: &'a str,
    key: &'a str,
}

impl Trail<'_> {
    fn redact(&self, message: &str) -> String {
        redact_source(message, self.source, self.key)
    }

    fn failed(&self, step: &str, error: &str) {
        tracing::warn!(plugin = self.plugin, source = self.key, step, "plugin {step} failed: {}", self.redact(error));
    }

    fn check<T>(&self, step: &str, result: Result<T, RpcError>) -> Result<T, RpcError> {
        if let Err(e) = &result {
            self.failed(step, &e.message);
        }
        result
    }
}

// ---- Sources ------------------------------------------------------------------------------------------------------------------

/// A source as the person named it, resolved on this machine.
struct Resolved {
    location: Location,
    source: String,
    key: String,
}

/// A source this machine knows: one it trusts, installed from, or has an install waiting on.
struct Known {
    key: String,
    source: String,
    name: String,
}

fn known_sources(inner: &Inner) -> Result<Vec<Known>, RpcError> {
    with_db(inner, |db| {
        let mut known: Vec<Known> = db.trusted()?.into_iter().map(|t| Known { key: t.source_key, source: t.source, name: t.name }).collect();
        known.extend(db.installs()?.into_iter().map(|i| Known { key: i.source_key, source: i.source, name: i.collection }));
        known.extend(db.pending()?.into_iter().map(|p| Known { key: p.source_key, source: p.source, name: String::new() }));
        Ok(known)
    })
    .map_err(db_error)
}

/// A URL, `github.com/<owner>/<repo>` or folder as given; else the key or the collection name of a source this machine knows.
fn resolve(inner: &Inner, text: &str) -> Result<Resolved, RpcError> {
    let text = text.trim();
    let home = home();
    let located = fetch::locate(text, &home).or_else(|reason| {
        let known = known_sources(inner).map_err(|e| e.message)?;
        let found = known.iter().find(|k| k.key == text).or_else(|| known.iter().find(|k| !k.name.is_empty() && k.name == text)).ok_or(reason)?;
        fetch::locate(&found.source, &home)
    });
    let location = located.map_err(|reason| {
        RpcError::new(ErrorKind::Invalid, format!("{text:?} is not a source this machine knows ({reason})"))
            .hint("give a git URL, github.com/<owner>/<repo> or a folder; ktrl plugin source list shows the sources it knows")
    })?;
    if let Location::Folder(dir) = &location
        && !dir.is_dir()
    {
        return Err(invalid(format!("{} is not a folder on this machine", dir.display())));
    }
    Ok(Resolved { key: fetch::source_key(&location), source: location.describe(), location })
}

fn source_rows(inner: &Inner) -> Result<Vec<SourceRow>, RpcError> {
    let (trusted, installs, pending, tombstones) = with_db(inner, |db| Ok::<_, rusqlite::Error>((db.trusted()?, db.installs()?, db.pending()?, db.tombstones()?))).map_err(db_error)?;
    let mut rows: Vec<SourceRow> = Vec::new();
    fn row_for(rows: &mut Vec<SourceRow>, key: &str, source: &str) -> usize {
        if let Some(at) = rows.iter().position(|row| row.key == key) {
            return at;
        }
        rows.push(SourceRow {
            machine: LOCAL.to_owned(),
            source: source.to_owned(),
            key: key.to_owned(),
            name: None,
            trusted: false,
            pending: Vec::new(),
            waiting: Vec::new(),
            installed: Vec::new(),
            removed: Vec::new(),
            trusted_by: None,
        });
        rows.len() - 1
    }
    for t in &trusted {
        let at = row_for(&mut rows, &t.source_key, &t.source);
        rows[at].trusted = true;
        if !t.trusted_by_kind.is_empty() {
            rows[at].trusted_by = Some(TrustedBy { kind: t.trusted_by_kind.clone(), by: t.trusted_by.clone() });
        }
        if !t.name.is_empty() {
            rows[at].name = Some(t.name.clone());
        }
    }
    for i in &installs {
        let at = row_for(&mut rows, &i.source_key, &i.source);
        rows[at].installed.push(i.id.clone());
        rows[at].name.get_or_insert_with(|| i.collection.clone());
    }
    for p in &pending {
        let at = row_for(&mut rows, &p.source_key, &p.source);
        rows[at].pending.push(p.id.clone());
        if !p.collection.is_empty() {
            rows[at].name.get_or_insert_with(|| p.collection.clone());
        }
        let adds = crate::plugin_trust::summarized(serde_json::from_str(&p.adds).unwrap_or_default());
        rows[at].waiting.push(WaitingInstall { plugin: p.id.clone(), spec: p.spec.clone(), adds, commit: p.commit.clone(), digest: p.digest.clone() });
    }
    for (key, id) in tombstones {
        if let Some(row) = rows.iter_mut().find(|row| row.key == key) {
            row.removed.push(id);
        }
    }
    rows.sort_by(|a, b| a.key.cmp(&b.key));
    Ok(rows)
}

/// The key and source of what `text` names, for an op that only changes records. A source this machine knows is found without looking
/// at the disk: its folder can be gone, and the key of a gone folder can come out different.
fn recorded(inner: &Inner, text: &str) -> Result<(String, String), RpcError> {
    let text = text.trim();
    let located = fetch::locate(text, &home()).map(|location| location.describe());
    let known = known_sources(inner)?;
    let found = known
        .iter()
        .find(|k| k.key == text)
        .or_else(|| known.iter().find(|k| k.source == text || located.as_ref() == Ok(&k.source)))
        .or_else(|| known.iter().find(|k| located.is_err() && !k.name.is_empty() && k.name == text));
    match found {
        Some(k) => Ok((k.key.clone(), k.source.clone())),
        None => resolve(inner, text).map(|resolved| (resolved.key, resolved.source)),
    }
}

fn source_row(inner: &Inner, key: &str, source: &str) -> Result<SourceRow, RpcError> {
    let found = source_rows(inner)?.into_iter().find(|row| row.key == key);
    Ok(found.unwrap_or_else(|| SourceRow {
        machine: LOCAL.to_owned(),
        source: source.to_owned(),
        key: key.to_owned(),
        name: None,
        trusted: false,
        pending: Vec::new(),
        waiting: Vec::new(),
        installed: Vec::new(),
        removed: Vec::new(),
        trusted_by: None,
    }))
}

fn source_list(inner: &Arc<Inner>, input: &SourceListIn) -> Result<SourceListOut, RpcError> {
    if let Some(machine) = input.machine.as_deref() {
        check_this_machine(machine)?;
    }
    Ok(SourceListOut { sources: source_rows(inner)?, machines: Vec::new() })
}

/// Who the machine records for a trust: the person at a terminal or the app by name, an agent session (or a session another machine
/// relayed) by its label, the way `memory.approve` records an approver.
fn truster(inner: &Inner, caller: Option<&Caller>) -> (&'static str, String) {
    let author = crate::memories::caller_author(&inner.state(), caller);
    let relayed = caller.is_some_and(|caller| caller.foreign_machine.is_some());
    if author.kind == ::memories::AuthorKind::Human && !relayed {
        ("person", if author.user.is_empty() { crate::memories::label(&author) } else { author.user })
    } else {
        ("agent", crate::memories::label(&author))
    }
}

/// Why a plugin was not staged.
enum Unstaged {
    /// The source answered, and what it has now cannot be installed.
    Refused(RpcError),
    Failed(RpcError),
}

impl From<RpcError> for Unstaged {
    fn from(error: RpcError) -> Self {
        Unstaged::Failed(error)
    }
}

impl From<Unstaged> for RpcError {
    fn from(why: Unstaged) -> Self {
        match why {
            Unstaged::Refused(error) | Unstaged::Failed(error) => error,
        }
    }
}

/// Fetches what a waiting install showed, from the source it named: the caller may name the same repository by another URL.
fn stage_waiting(inner: &Inner, pending: &Pending) -> Result<Staged, Unstaged> {
    usable_id(inner, &pending.id)?;
    let spec = fetch::parse_spec(&pending.spec).map_err(invalid)?;
    let location = fetch::locate(&pending.source, &home()).map_err(invalid)?;
    let resolved = Resolved { key: fetch::source_key(&location), source: pending.source.clone(), location };
    if resolved.key != pending.source_key {
        return Err(Unstaged::Failed(invalid(format!("{} is not {}", resolved.key, pending.source_key))));
    }
    stage(inner, spec, &pending.id, resolved, pending.commit.as_deref())
}

fn waiting_on(inner: &Inner, key: &str) -> Result<Vec<Pending>, RpcError> {
    Ok(with_db(inner, |db| db.pending()).map_err(db_error)?.into_iter().filter(|p| p.source_key == key).collect())
}

fn trust(inner: &Arc<Inner>, caller: Option<&Caller>, input: &TrustIn) -> Result<TrustOut, RpcError> {
    check_this_machine(&input.machine)?;
    let resolved = resolve(inner, &input.source)?;
    let _one = lock(&inner.installing);
    let waiting = waiting_on(inner, &resolved.key)?;
    let changed = |what: String| {
        RpcError::new(ErrorKind::Conflict, format!("{what}; nothing was trusted or installed"))
            .hint(format!("read what waits on {0} now, then trust it again, or drop the requests with ktrl plugin source dismiss {0}", resolved.key))
    };
    if !input.digests.is_empty() {
        let mut read: Vec<&str> = input.digests.iter().map(String::as_str).collect();
        let mut waits: Vec<&str> = waiting.iter().map(|p| p.digest.as_str()).collect();
        read.sort_unstable();
        waits.sort_unstable();
        if read != waits {
            return Err(changed("the waiting installs changed since they were read".to_owned()));
        }
    }
    let (mut ready, mut failed, mut refused, mut moved) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for pending in &waiting {
        match stage_waiting(inner, pending) {
            Ok(staged) if staged.fetched.digest == pending.digest => ready.push(staged),
            Ok(staged) => {
                let now = pending_of(&staged, pending.spec.clone(), &adds_of(&staged.folder.0));
                with_db(inner, |db| db.put_pending(&now)).map_err(db_error)?;
                moved.push(format!("{} changed in the source since the request was read", pending.id));
            }
            Err(Unstaged::Refused(e)) => refused.push(FailedInstall { plugin: pending.id.clone(), error: e.message.trim_end_matches("; nothing changed").to_owned() }),
            Err(Unstaged::Failed(e)) => failed.push(FailedInstall { plugin: pending.id.clone(), error: e.message }),
        }
    }
    if !moved.is_empty() || (ready.is_empty() && !refused.is_empty()) {
        moved.extend(refused.iter().map(|f| format!("{} cannot be installed: {}", f.plugin, f.error)));
        return Err(changed(moved.join("; ")));
    }
    failed.append(&mut refused);
    let name = source_row(inner, &resolved.key, &resolved.source)?.name.unwrap_or_default();
    let (kind, by) = truster(inner, caller);
    with_db(inner, |db| db.trust(&resolved.key, &resolved.source, &name, Truster { kind, by: &by })).map_err(db_error)?;
    let mut installed = Vec::new();
    for staged in ready {
        let plugin = staged.id.clone();
        match place(inner, staged) {
            Ok(row) => installed.push(row),
            Err(e) => failed.push(FailedInstall { plugin, error: e.message }),
        }
    }
    if name.is_empty()
        && let Some(collection) = with_db(inner, |db| db.installs()).map_err(db_error)?.into_iter().find(|i| i.source_key == resolved.key).map(|i| i.collection)
    {
        with_db(inner, |db| db.trust(&resolved.key, &resolved.source, &collection, Truster { kind, by: &by })).map_err(db_error)?;
    }
    crate::plugins::trust_changed(inner);
    Ok(TrustOut { source: source_row(inner, &resolved.key, &resolved.source)?, installed, failed })
}

fn dismiss(inner: &Arc<Inner>, input: &DismissIn) -> Result<SourceRow, RpcError> {
    check_this_machine(&input.machine)?;
    let (key, source) = recorded(inner, &input.source)?;
    // A trust that runs has read the requests already and would install what this drops.
    let _one = lock(&inner.installing);
    let dropped = |pending: &Pending| input.plugins.is_empty() || input.plugins.contains(&pending.id);
    for pending in waiting_on(inner, &key)?.into_iter().filter(dropped) {
        with_db(inner, |db| db.drop_pending(&pending.id)).map_err(db_error)?;
    }
    source_row(inner, &key, &source)
}

fn untrust(inner: &Arc<Inner>, input: &SourceRef) -> Result<SourceRow, RpcError> {
    check_this_machine(&input.machine)?;
    let (key, source) = recorded(inner, &input.source)?;
    with_db(inner, |db| {
        db.untrust(&key)?;
        for pending in db.pending()?.into_iter().filter(|p| p.source_key == key) {
            db.drop_pending(&pending.id)?;
        }
        Ok(())
    })
    .map_err(db_error)?;
    crate::plugins::trust_changed(inner);
    source_row(inner, &key, &source)
}

/// A ref the person gave on its own, as a `Want`.
fn ref_want(git_ref: Option<&str>) -> Result<Option<Want>, RpcError> {
    match git_ref.map(str::trim).filter(|r| !r.is_empty()) {
        None => Ok(None),
        Some(r) if r.starts_with('-') => Err(invalid(format!("ref {r:?} starts with '-'"))),
        Some(r) => Ok(Some(Want::Ref(r.to_owned()))),
    }
}

fn catalog(inner: &Arc<Inner>, input: &CatalogIn) -> Result<CatalogOut, RpcError> {
    check_this_machine(&input.machine)?;
    let resolved = resolve(inner, &input.source)?;
    let want = ref_want(input.git_ref.as_deref())?.unwrap_or(Want::Default);
    let (installs, trusted) = with_db(inner, |db| Ok::<_, rusqlite::Error>((db.installs()?, db.is_trusted(&resolved.key)?))).map_err(db_error)?;
    let installed_as = |name: &str| installs.iter().find(|i| i.source_key == resolved.key && i.plugin == name).map(|i| i.id.clone());
    let spec_of = |name: &str| format!("{name}@{}{}", resolved.source, spec_suffix(&want));
    let offer = fetch::with_offer(&resolved.location, &want, &scratch(inner)?, &home(), |read, root| {
        let plugins = read
            .index
            .entries
            .iter()
            .map(|parsed| match parsed {
                Parsed::Good(entry) => {
                    let folder = match &entry.location {
                        ::plugins::Location::Folder(folder) => Some(root.join(folder)),
                        ::plugins::Location::Path(_) => None,
                    };
                    let link = folder.as_deref().and_then(|folder| fetch::link_out(folder).ok().flatten());
                    let problem = match (&folder, &link) {
                        (None, _) => Some("an outside path: only a folder of the collection can be installed".to_owned()),
                        (_, Some(link)) => Some(format!("it has a link that leaves the plugin's folder: {link}")),
                        (Some(folder), None) => too_new(folder).err().map(|e| e.message.trim_end_matches("; nothing changed").to_owned()),
                    };
                    let readable = folder.as_deref().filter(|_| link.is_none());
                    CatalogRow {
                        name: entry.name.clone(),
                        spec: spec_of(&entry.name),
                        adds: readable.map(adds_of).map(crate::plugin_trust::summarized),
                        digest: readable.and_then(|folder| fetch::tree_digest(folder).ok()),
                        title: entry.title.clone(),
                        description: entry.description.clone(),
                        version: entry.version.clone(),
                        installed: installed_as(&entry.name),
                        problem,
                    }
                }
                Parsed::Bad(bad) => CatalogRow {
                    name: bad.label.clone(),
                    spec: spec_of(&bad.label),
                    adds: None,
                    digest: None,
                    title: bad.title.clone(),
                    description: bad.description.clone().unwrap_or_default(),
                    version: None,
                    installed: None,
                    problem: Some(bad.problem.message.clone()),
                },
            })
            .collect();
        Ok((read.index.name.clone(), read.kind, read.commit.clone(), plugins))
    });
    let (name, kind, commit, plugins) = offer.map_err(|e| RpcError::new(ErrorKind::Unavailable, redact_source(&e, &resolved.source, &resolved.key)))?;
    let git_ref = match &want {
        Want::Ref(r) => Some(r.clone()),
        _ => None,
    };
    Ok(CatalogOut { machine: LOCAL.to_owned(), source: resolved.source, name, kind: kind.as_str().to_owned(), git_ref, commit, trusted, plugins })
}

fn versions(inner: &Arc<Inner>, input: &VersionsIn) -> Result<VersionsOut, RpcError> {
    check_this_machine(&input.machine)?;
    let text = input.plugin.trim();
    let (plugin, resolved, installed) = if text.contains('@') {
        let spec = fetch::parse_spec(text).map_err(invalid)?;
        let resolved = resolve(inner, &spec.source)?;
        let installed = with_db(inner, |db| db.installs()).map_err(db_error)?.into_iter().find(|i| i.source_key == resolved.key && i.plugin == spec.plugin).and_then(|i| i.version);
        (spec.plugin, resolved, installed)
    } else {
        let install = installed(inner, text)?;
        let location = fetch::locate(&install.source, &home()).map_err(invalid)?;
        (install.plugin.clone(), Resolved { key: install.source_key.clone(), source: install.source.clone(), location }, install.version)
    };
    let versions = fetch::versions(&resolved.location, &plugin).map_err(|e| RpcError::new(ErrorKind::Unavailable, e))?;
    Ok(VersionsOut { machine: LOCAL.to_owned(), plugin, source: resolved.source, versions, installed })
}

// ---- Install ------------------------------------------------------------------------------------------------------------------

/// The record of installed plugin `id`, or why there is none.
fn installed(inner: &Inner, id: &str) -> Result<Install, RpcError> {
    if let Some(found) = with_db(inner, |db| db.install(id)).map_err(db_error)? {
        return Ok(found);
    }
    let elsewhere = with_registry(inner, |registry| registry.plugin(id).map(|plugin| plugin.collection.clone()));
    Err(match elsewhere {
        Some(collection) => RpcError::new(ErrorKind::Invalid, format!("plugin {id} is not installed: it comes from collection {collection}, which changes by its own folder; nothing changed")),
        None => RpcError::new(ErrorKind::NotFound, format!("no installed plugin {id:?} on this machine")).hint("ktrl plugin list shows the plugins"),
    })
}

/// Checks that `id` can be a new installed plugin's id here.
fn usable_id(inner: &Inner, id: &str) -> Result<(), RpcError> {
    if !valid_name(id) {
        return Err(invalid(format!("{id:?} is not a plugin id: use lowercase letters, digits and single '-'")));
    }
    let taken = with_registry(inner, |registry: &Registry| {
        if id == BUILT_IN {
            return Some(Err(invalid(format!("{id:?} is reserved")).hint("pass --as with another id")));
        }
        registry.plugin(id).map(|holder| match holder.origin {
            ::plugins::Origin::Installed => Err(RpcError::new(ErrorKind::Conflict, format!("plugin {id} is already installed; nothing changed")).hint(format!("ktrl plugin update {id}"))),
            _ => Err(RpcError::new(ErrorKind::Conflict, format!("plugin id {id:?} is taken by collection {}; nothing changed", holder.collection)).hint("pass --as with another id")),
        })
    });
    taken.unwrap_or(Ok(()))
}

/// The plugin a pasted repo URL installs: the repo itself when it is one plugin, else the one plugin its collection can install.
fn repo_spec(inner: &Inner, resolved: &Resolved, want: Want) -> Result<Spec, RpcError> {
    let read = fetch::read_index(&resolved.location, "", &want, &scratch(inner)?, &home()).map_err(|e| unavailable(redact_source(&e, &resolved.source, &resolved.key)))?;
    let names: Vec<&str> = read
        .index
        .entries
        .iter()
        .filter_map(|parsed| match parsed {
            Parsed::Good(entry) if matches!(entry.location, ::plugins::Location::Folder(_)) => Some(entry.name.as_str()),
            _ => None,
        })
        .collect();
    match names.as_slice() {
        [one] => Ok(Spec { plugin: (*one).to_owned(), source: resolved.source.clone(), want }),
        [] => Err(invalid(format!("collection {} in {} lists no plugin that can be installed", read.index.name, resolved.key)).hint(format!("ktrl plugin catalog {} says why", resolved.key))),
        many => Err(invalid(format!("{} is collection {} with {} plugins ({}): name the one to install", resolved.key, read.index.name, many.len(), many.join(", "))).hint(format!(
            "ktrl plugin install {}@{}{}",
            many[0],
            resolved.source,
            spec_suffix(&want)
        ))),
    }
}

fn install(inner: &Arc<Inner>, caller: Option<&Caller>, input: &InstallIn) -> Result<InstallOut, RpcError> {
    check_this_machine(&input.machine)?;
    let asked_ref = ref_want(input.git_ref.as_deref())?;
    let (spec, resolved) = match fetch::parse_target(input.spec.trim()).map_err(invalid)? {
        Target::Spec(mut spec) => {
            if let Some(want) = asked_ref {
                if spec.want != Want::Default {
                    return Err(invalid("give the version or ref once: on the spec or as ref"));
                }
                spec.want = want;
            }
            let resolved = resolve(inner, &spec.source)?;
            (spec, resolved)
        }
        Target::Repo { source, want } => {
            let want = match (want, asked_ref) {
                (want, None) => want,
                (Want::Default, Some(asked)) => asked,
                _ => return Err(invalid("give the ref once: after '#' or as ref")),
            };
            let resolved = resolve(inner, &source)?;
            (repo_spec(inner, &resolved, want)?, resolved)
        }
    };
    let id = input.as_id.as_deref().map(str::trim).filter(|id| !id.is_empty()).unwrap_or(&spec.plugin).to_owned();
    let _one = lock(&inner.installing);
    usable_id(inner, &id)?;
    let trusted = with_db(inner, |db| db.is_trusted(&resolved.key)).map_err(db_error)?;
    let (source, key) = (resolved.source.clone(), resolved.key.clone());
    let spec_text = format!("{}@{source}{}", spec.plugin, spec_suffix(&spec.want));
    let staged = stage(inner, spec, &id, resolved, None)?;
    if input.digest.as_ref().is_some_and(|read| *read != staged.fetched.digest) {
        return Err(RpcError::new(ErrorKind::Conflict, format!("{id} changed in the source since it was read; nothing changed")).hint("read the source again, then install it"));
    }
    if !trusted && !input.trust {
        let adds = adds_of(&staged.folder.0);
        let pending = pending_of(&staged, spec_text, &adds);
        with_db(inner, |db| db.put_pending(&pending)).map_err(db_error)?;
        tracing::info!(plugin = %id, source = %key, "plugin install waits for the person to trust its source");
        let request = TrustRequest { source, source_key: key, collection: pending.collection, adds: crate::plugin_trust::summarized(adds), commit: pending.commit, digest: pending.digest };
        return Ok(InstallOut { machine: LOCAL.to_owned(), plugin: id, row: None, needs_trust: Some(request) });
    }
    let collection = staged.fetched.collection.clone();
    let row = place(inner, staged)?;
    if !trusted {
        let (kind, by) = truster(inner, caller);
        with_db(inner, |db| db.trust(&key, &source, &collection, Truster { kind, by: &by })).map_err(db_error)?;
        tracing::info!(plugin = %id, source = %key, kind, by = %by, "plugin install trusted its source");
        crate::plugins::trust_changed(inner);
    }
    Ok(InstallOut { machine: LOCAL.to_owned(), plugin: id, row: Some(row), needs_trust: None })
}

/// The request that waits for trust in the source of a fetched copy, with what the copy adds.
fn pending_of(staged: &Staged, spec: String, adds: &PluginAdds) -> Pending {
    Pending {
        id: staged.id.clone(),
        spec,
        source: staged.resolved.source.clone(),
        source_key: staged.resolved.key.clone(),
        collection: staged.fetched.collection.clone(),
        adds: serde_json::to_string(adds).unwrap_or_default(),
        commit: staged.fetched.commit.clone(),
        digest: staged.fetched.digest.clone(),
        requested_at: now(),
    }
}

fn spec_suffix(want: &Want) -> String {
    match want {
        Want::Default => String::new(),
        Want::Version(version) => format!(":{version}"),
        Want::Ref(r) => format!("#{r}"),
    }
}

/// A fetched copy that is not installed yet, deleted unless `place` moves it.
struct StagingFolder(PathBuf);

impl Drop for StagingFolder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct Staged {
    id: String,
    spec: Spec,
    resolved: Resolved,
    folder: StagingFolder,
    fetched: fetch::Fetched,
}

/// Fetches the plugin beside the installed ones, at `commit` when the source still has it, and installs nothing. The caller holds
/// `Inner::installing` and checked the id.
fn stage(inner: &Inner, spec: Spec, id: &str, resolved: Resolved, commit: Option<&str>) -> Result<Staged, Unstaged> {
    let root = installed_dir(inner);
    std::fs::create_dir_all(&root).map_err(|e| unavailable(format!("cannot make {}: {e}", root.display())))?;
    let trail = Trail { plugin: id, source: &resolved.source, key: &resolved.key };
    let folder = StagingFolder(root.join(format!(".staging-{id}-{}", unique())));
    let fetched = fetch::fetch_at(&resolved.location, &spec.plugin, &spec.want, commit, &folder.0, &scratch(inner)?, &home()).map_err(|why| match why {
        fetch::Unfetched::Refused(message) => Unstaged::Refused(unavailable(message)),
        fetch::Unfetched::Failed(message) => Unstaged::Failed(unavailable(message)),
    });
    if let Err(Unstaged::Refused(e) | Unstaged::Failed(e)) = &fetched {
        trail.failed("fetch", &e.message);
    }
    let fetched = fetched?;
    too_new(&folder.0).map_err(Unstaged::Refused)?;
    Ok(Staged { id: id.to_owned(), spec, resolved, folder, fetched })
}

/// Moves a fetched copy into its folder, records it, and switches it and its jobs on. The caller holds `Inner::installing` and checked the
/// trust.
fn place(inner: &Arc<Inner>, staged: Staged) -> Result<PluginRow, RpcError> {
    let Staged { id, spec, resolved, folder: staging, fetched } = staged;
    let (id, root) = (id.as_str(), installed_dir(inner));
    let trail = Trail { plugin: id, source: &resolved.source, key: &resolved.key };
    let folder = root.join(&fetched.collection).join(id);
    if folder.join(RETIRED).exists() {
        let _ = std::fs::remove_dir_all(&folder);
    }
    let placed = if folder.exists() {
        Err(invalid(format!("{} exists already", folder.display())).hint("remove the folder, or install with --as"))
    } else {
        folder
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|()| std::fs::rename(&staging.0, &folder))
            .map_err(|e| unavailable(format!("cannot put the copy at {}: {e}", folder.display())))
    };
    trail.check("install", placed)?;
    let entry = install_entry(&spec.plugin, &fetched);
    let at = now();
    let install = Install {
        id: id.to_owned(),
        source: resolved.source.clone(),
        source_key: resolved.key.clone(),
        collection: fetched.collection,
        plugin: spec.plugin.clone(),
        folder: fetched.folder,
        want: want_text(&spec.want),
        version: fetched.version,
        git_ref: fetched.git_ref,
        commit: fetched.commit,
        pinned: spec.want != Want::Default,
        digest: fetched.digest,
        path: folder.to_string_lossy().into_owned(),
        description: fetched.description,
        entry: entry.to_string(),
        installed_at: at,
        updated_at: at,
    };
    if let Err(e) = with_db(inner, |db| db.put_install(&install)) {
        let _ = std::fs::remove_dir_all(&folder);
        return trail.check("install", Err(db_error(e)));
    }
    tracing::info!(plugin = id, source = %resolved.key, version = label(&install).as_deref(), "plugin installed");
    let switched = crate::plugins::write_switch(inner, id, true);
    settle(inner);
    crate::jobs::switch_on_jobs_of(inner, id);
    let switched = trail.check("switch-on", switched);
    switched.map_err(|e| e.hint(format!("the plugin is installed but not switched on: ktrl plugin enable {id}")))?;
    row_of(inner, id)
}

/// Refuses a fetched copy whose `requires.ktrlr` leaves out this daemon, before it replaces anything.
/// The source's index entry as the copy keeps it. The scan reads the copy's `title` from it.
fn install_entry(plugin: &str, fetched: &fetch::Fetched) -> Value {
    let mut entry = json!({ "name": plugin, "folder": fetched.folder, "description": fetched.description, "version": fetched.version });
    if let Some(title) = &fetched.title {
        entry["title"] = json!(title);
    }
    entry
}

fn too_new(folder: &Path) -> Result<(), RpcError> {
    match ::plugins::requires::folder_refusal(folder, env!("CARGO_PKG_VERSION")) {
        Some(why) => Err(invalid(why)),
        None => Ok(()),
    }
}

/// Reads the plugins, the workflows and the workspaces again now, so the next step sees the copy as it is.
fn settle(inner: &Arc<Inner>) {
    reload(inner);
    crate::inbox::reread(inner);
    crate::agent_workspaces::reload(inner);
}

/// What the plugin in `folder` adds to a machine, for the trust prompt.
fn adds_of(folder: &Path) -> PluginAdds {
    let mut adds = PluginAdds::default();
    let manifest = ::plugins::manifest::read(folder).ok().flatten().map(|manifest| manifest.document).unwrap_or(Value::Null);
    for name in dir_names(&folder.join(::workspaces::store::PLUGIN_WORKSPACES)) {
        let file = folder.join(::workspaces::store::PLUGIN_WORKSPACES).join(&name).join(::workspaces::store::MANIFEST_FILE);
        let Some(doc) = read_yaml(&file) else { continue };
        let schedules = doc.get("schedules").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
        adds.schedules.extend(schedules.iter().filter_map(|s| s.get("id").and_then(Value::as_str)).map(|s| format!("{name}#{s}")));
        if let Some(servers) = doc.get("mcp_servers").and_then(Value::as_object) {
            adds.mcps.extend(servers.keys().map(|server| format!("{name}/{server}")));
        }
        // A manifest that does not load still counts as a workspace the plugin brings; its row says what is wrong with it.
        let loaded = ::workspaces::manifest::load_workspace(&file).ok();
        let (permission, args) = loaded.map(|w| (w.permission, w.agent.extras.into_iter().map(|(agent, extras)| (agent, extras.args)).collect())).unwrap_or_default();
        adds.workspaces.push(AddedWorkspace { name, permission, args });
    }
    if let Ok(entries) = std::fs::read_dir(folder.join(crate::plugins::PLUGIN_WORKFLOWS)) {
        let mut files: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).filter(|path| path.extension().is_some_and(|ext| ext == "yaml")).collect();
        files.sort();
        for file in files {
            let name = file.file_stem().map(|stem| stem.to_string_lossy().into_owned()).unwrap_or_default();
            let mut nodes: Vec<String> = read_yaml(&file)
                .and_then(|doc| doc.get("nodes").and_then(Value::as_array).cloned())
                .unwrap_or_default()
                .iter()
                .filter_map(|node| node.get("type").and_then(Value::as_str).map(str::to_owned))
                .collect();
            nodes.sort();
            nodes.dedup();
            adds.workflows.push(AddedWorkflow { name, nodes });
        }
    }
    if let Some(servers) = manifest.get("mcps").and_then(Value::as_object) {
        adds.mcps.extend(servers.keys().cloned());
    }
    adds.mods = dir_names(&folder.join("mods"));
    adds.skills = dir_names(&folder.join("skills"));
    adds.requires = ::plugins::requires::read(&manifest).0.plugins.into_iter().map(|needed| needed.spec.unwrap_or(needed.name)).collect();
    adds.bin = manifest.get("bin").and_then(Value::as_array).map(|bin| bin.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default();
    adds
}

/// The folders in `dir`, links to folders too: the mod loader follows them.
fn dir_names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir).map(|entries| entries.flatten().filter(|e| e.path().is_dir()).filter_map(|e| e.file_name().into_string().ok()).collect()).unwrap_or_default();
    names.sort();
    names
}

fn read_yaml(file: &Path) -> Option<Value> {
    let text = std::fs::read_to_string(file).ok()?;
    serde_yaml::from_str::<Value>(&text).ok()
}

// ---- Update, pin, remove -----------------------------------------------------------------------------------------------------

/// The chats of an installed plugin that are live on this machine: in one of its workspaces, or started by one of its workflows.
fn live_chats(inner: &Inner, id: &str) -> Vec<sessions::Session> {
    let prefix = format!("{id}:");
    let mine = |text: Option<&str>| text.is_some_and(|text| text.starts_with(&prefix));
    let all = inner.state().sessions.list().unwrap_or_default();
    all.into_iter()
        .filter(|s| matches!(s.state, sessions::State::Active | sessions::State::Creating))
        .filter(|s| mine(s.workspace.as_deref()) || mine(s.props.get(crate::workflow_starts::NODE_PROP).and_then(Value::as_str)))
        .collect()
}

/// The row with its installed plugin's live chats. Kept out of the reload's row, whose changes send `plugin.changed`: a chat that starts
/// or ends is not a plugin change.
pub(crate) fn with_live_chats(inner: &Inner, mut row: PluginRow) -> PluginRow {
    if let Some(installed) = &mut row.installed {
        installed.live_chats = live_chats(inner, &row.name).into_iter().map(|s| format!("{LOCAL}/{}", s.id)).collect();
    }
    row
}

/// Refuses while chats of the plugin are live, or with `stop` ends them. Answers the ids it stopped.
fn handle_live_chats(inner: &Arc<Inner>, id: &str, what: &str, stop: bool) -> Result<Vec<String>, RpcError> {
    let live = live_chats(inner, id);
    if live.is_empty() {
        return Ok(Vec::new());
    }
    if !stop {
        let names: Vec<String> = live.iter().map(|s| format!("{} ({LOCAL}/{})", s.name, s.id)).collect();
        return Err(
            RpcError::new(ErrorKind::Invalid, format!("plugin {id} has live chats: {}; nothing changed", names.join(", "))).hint(format!("let them finish, or {what} with --stop to end them first"))
        );
    }
    let mut stopped = Vec::new();
    for session in live {
        crate::call(inner, None, "session.stop", json!({ "session": session.id }))
            .map_err(|e| RpcError::new(ErrorKind::Unavailable, format!("cannot stop chat {}: {}; the plugin did not change", session.id, e.message)))?;
        stopped.push(session.id);
    }
    Ok(stopped)
}

/// The files of the copy that differ from what was installed, or why that cannot be said. Empty when the copy is as installed.
fn hand_edits(inner: &Inner, install: &Install, copy: &Path) -> Result<Vec<String>, RpcError> {
    let now = fetch::tree_digest(copy).map_err(|e| unavailable(format!("cannot read {}: {e}", copy.display())))?;
    if now == install.digest {
        return Ok(Vec::new());
    }
    let named = install.commit.as_ref().and_then(|commit| {
        let location = fetch::locate(&install.source, &home()).ok()?;
        let original = scratch(inner).ok()?.join(format!("original-{}-{}", install.id, unique()));
        let fetched = fetch::fetch(&location, &install.plugin, &Want::Ref(commit.clone()), &original, &scratch(inner).ok()?, &home());
        let files = fetched.ok().and_then(|_| fetch::changed_files(&original, copy).ok());
        let _ = std::fs::remove_dir_all(&original);
        files
    });
    Ok(named.filter(|files| !files.is_empty()).unwrap_or_else(|| vec!["(the copy differs from what was installed)".to_owned()]))
}

fn update(inner: &Arc<Inner>, caller: Option<&Caller>, input: &UpdateIn) -> Result<UpdateOut, RpcError> {
    check_this_machine(&input.machine)?;
    let _one = lock(&inner.installing);
    let install = installed(inner, input.plugin.trim())?;
    let id = install.id.clone();
    let location = fetch::locate(&install.source, &home()).map_err(invalid)?;
    let trusted = with_db(inner, |db| db.is_trusted(&install.source_key)).map_err(db_error)?;
    // A client from before `review` would read a needs_trust answer as an update that found nothing new, so it gets the refusal.
    if !trusted && !input.trust && !input.review {
        return Err(invalid(format!("this machine no longer trusts the source of {id}"))
            .hint(format!("see what the update adds with ktrl plugin update {id} --review, then trust it with --trust --digest <digest>")));
    }
    if !trusted && input.trust && input.digest.is_none() {
        return Err(invalid(format!("trusting the source of {id} again needs the digest of what its update adds")).hint(format!("ktrl plugin update {id} --review")));
    }
    // A review only reads what the update would add, so live chats do not stand in its way.
    let asks_trust = !trusted && !input.trust;
    let want = match input.version.as_deref().map(str::trim) {
        Some(version) if !valid_version(version) => return Err(invalid(format!("{version:?} is not a version: use MAJOR.MINOR.PATCH"))),
        Some(version) => Want::Version(version.to_owned()),
        None if install.pinned => match fetch::versions(&location, &install.plugin).map_err(unavailable)?.pop() {
            Some(newest) => Want::Version(newest),
            None => want_of(&install.want),
        },
        None => Want::Default,
    };
    let copy = PathBuf::from(&install.path);
    if !input.force && copy.is_dir() {
        let edited = hand_edits(inner, &install, &copy)?;
        if !edited.is_empty() {
            return Err(
                invalid(format!("the copy of {id} was edited by hand: {}", edited.join(", "))).hint("copy what you need into one of your plugins, then update with --force to replace the copy")
            );
        }
    }
    let live = live_chats(inner, &id);
    if !live.is_empty() && !input.stop && !asks_trust {
        handle_live_chats(inner, &id, "update", false)?;
    }
    let trail = Trail { plugin: &id, source: &install.source, key: &install.source_key };
    let staging = copy.with_file_name(format!(".staging-{id}-{}", unique()));
    let fetched = trail.check("fetch", fetch::fetch(&location, &install.plugin, &want, &staging, &scratch(inner)?, &home()).map_err(unavailable))?;
    if let Err(e) = too_new(&staging) {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(e.hint(format!("the installed copy stays as it is; update ktrlr, or pick an older version with ktrl plugin update {id} --version <version>")));
    }
    if input.digest.as_ref().is_some_and(|read| *read != fetched.digest) {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(RpcError::new(ErrorKind::Conflict, format!("{id} changed in the source since it was read; nothing changed")).hint("read the update again, then trust it"));
    }
    if asks_trust {
        let adds = crate::plugin_trust::summarized(adds_of(&staging));
        let _ = std::fs::remove_dir_all(&staging);
        let to = fetched.version.clone().or_else(|| fetched.commit.as_deref().map(|commit| commit.chars().take(10).collect()));
        let request = TrustRequest { source: install.source.clone(), source_key: install.source_key.clone(), collection: fetched.collection, adds, commit: fetched.commit, digest: fetched.digest };
        tracing::info!(plugin = %id, source = %install.source_key, "plugin update waits for the person to trust its source again");
        return Ok(UpdateOut { plugin: row_of(inner, &id)?, from: label(&install), to, changed: false, stopped: Vec::new(), needs_trust: Some(request) });
    }
    let changed = fetched.digest != install.digest || !copy.is_dir();
    let stopped = if changed { handle_live_chats(inner, &id, "update", input.stop)? } else { Vec::new() };
    let placed = if changed {
        trail.check("update", swap_in(&staging, &copy, &id, &fetched.digest, |from, to| std::fs::rename(from, to)))?
    } else {
        let _ = std::fs::remove_dir_all(&staging);
        Swapped { path: copy.clone(), retired: None }
    };
    let entry = install_entry(&install.plugin, &fetched).to_string();
    let updated = Install {
        want: want_text(&want),
        version: fetched.version,
        git_ref: fetched.git_ref,
        commit: fetched.commit,
        pinned: install.pinned || input.version.is_some(),
        digest: fetched.digest,
        description: fetched.description,
        entry,
        path: placed.path.to_string_lossy().into_owned(),
        updated_at: now(),
        ..install.clone()
    };
    if let Err(e) = with_db(inner, |db| db.put_install(&updated)) {
        if let Some(retired) = &placed.retired {
            // The record still names the old copy, so it stays in use and the new one goes.
            let _ = std::fs::remove_file(retired.join(RETIRED));
            let _ = std::fs::remove_dir_all(&placed.path);
        }
        return trail.check("update", Err(db_error(e)));
    }
    if !trusted {
        let (kind, by) = truster(inner, caller);
        // The copy is in place already, so a failed write leaves the source untrusted (the row says so) and the update still finishes.
        match with_db(inner, |db| db.trust(&install.source_key, &install.source, &install.collection, Truster { kind, by: &by })) {
            Ok(()) => tracing::info!(plugin = %id, source = %install.source_key, kind, by = %by, "plugin update trusted its source again"),
            Err(e) => tracing::error!(plugin = %id, source = %install.source_key, error = %e, "plugin update could not record the trust in its source"),
        }
        crate::plugins::trust_changed(inner);
    }
    tracing::info!(plugin = %id, source = %install.source_key, from = label(&install).as_deref(), to = label(&updated).as_deref(), changed, stopped_chats = stopped.len(), "plugin updated");
    settle(inner);
    if let Some(retired) = &placed.retired {
        // settle moved the watches to the new folder, so the old one is often free now; else the next start sweeps it.
        let _ = std::fs::remove_dir_all(retired);
    }
    crate::jobs::switch_on_jobs_of(inner, &id);
    Ok(UpdateOut { plugin: row_of(inner, &id)?, from: label(&install), to: label(&updated), changed, stopped, needs_trust: None })
}

/// Written into a copy that an update left behind because something still held it. `sweep` deletes such a copy at the next start.
const RETIRED: &str = ".ktrlr-retired";

/// Where an update put the new copy, and the old copy it could not delete at once, if any.
struct Swapped {
    path: PathBuf,
    retired: Option<PathBuf>,
}

/// Puts the fetched copy at `staging` in the place of the installed copy at `copy`. The usual way moves the old copy aside and the
/// new one into its folder, so the folder name stays. Windows refuses to move a folder while any handle inside it is open (a watcher,
/// a terminal whose cwd is in it, an editor), and nothing here can close all of those. Then the new copy goes into a sibling folder,
/// the caller points the install record at it, and the old copy stays, marked for `sweep`. `rename` is `std::fs::rename` except in
/// tests, which make it fail the way Windows does.
fn swap_in(staging: &Path, copy: &Path, id: &str, digest: &str, rename: impl Fn(&Path, &Path) -> std::io::Result<()>) -> Result<Swapped, RpcError> {
    let had_copy = copy.is_dir();
    let old = copy.with_file_name(format!(".old-{id}-{}", unique()));
    if had_copy && let Err(aside) = rename(copy, &old) {
        let short: String = digest.chars().filter(char::is_ascii_alphanumeric).take(12).collect();
        let mut sibling = copy.with_file_name(format!("{id}.{short}"));
        if sibling.exists() {
            sibling = copy.with_file_name(format!("{id}.{short}-{}", unique()));
        }
        if let Err(e) = rename(staging, &sibling) {
            let _ = std::fs::remove_dir_all(staging);
            return Err(unavailable(format!("cannot move the old copy aside ({aside}) or put the new copy at {}: {e}", sibling.display())));
        }
        tracing::info!(plugin = id, old = %copy.display(), new = %sibling.display(), error = %aside, "the old plugin copy is in use, so the update put the new copy beside it");
        let _ = std::fs::write(copy.join(RETIRED), "");
        return Ok(Swapped { path: sibling, retired: Some(copy.to_path_buf()) });
    }
    if let Err(e) = rename(staging, copy) {
        let _ = std::fs::remove_dir_all(staging);
        if had_copy && let Err(back) = rename(&old, copy) {
            return Err(unavailable(format!("cannot put the new copy at {}: {e}; the old copy stays at {}, which could not move back: {back}", copy.display(), old.display())));
        }
        return Err(unavailable(format!("cannot put the new copy at {}: {e}", copy.display())));
    }
    let _ = std::fs::remove_dir_all(&old);
    Ok(Swapped { path: copy.to_path_buf(), retired: None })
}

/// Deletes what installs and updates left in `root` (`plugins.installed`): copies marked retired, copies moved aside and fetches cut
/// short. A folder that an install record names always stays. Something can still hold a folder, so a failed delete waits for the
/// next start.
pub(crate) fn sweep(root: &Path, recorded: &[PathBuf]) {
    let Ok(collections) = std::fs::read_dir(root) else { return };
    let mut leftovers = Vec::new();
    for entry in collections.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with(".staging-") || name.starts_with(".old-") {
            leftovers.push(path);
        } else if let Ok(copies) = std::fs::read_dir(&path) {
            for copy in copies.flatten() {
                let copy = copy.path();
                let name = copy.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                if name.starts_with(".staging-") || name.starts_with(".old-") || copy.join(RETIRED).exists() {
                    leftovers.push(copy);
                }
            }
        }
    }
    for leftover in leftovers.into_iter().filter(|path| !recorded.contains(path)) {
        match std::fs::remove_dir_all(&leftover) {
            Ok(()) => tracing::info!(folder = %leftover.display(), "deleted a plugin copy that an install or update left"),
            Err(e) => tracing::info!(folder = %leftover.display(), error = %e, "cannot delete a plugin copy that an update left yet"),
        }
    }
}

fn pin(inner: &Arc<Inner>, input: &PinIn) -> Result<PluginRow, RpcError> {
    check_this_machine(&input.machine)?;
    let _one = lock(&inner.installing);
    let install = installed(inner, input.plugin.trim())?;
    let want = match (input.on, want_of(&install.want)) {
        (false, _) => Want::Default,
        (true, Want::Default) => match (&install.version, &install.commit) {
            (Some(version), _) if install.git_ref.is_some() => Want::Version(version.clone()),
            (_, Some(commit)) => Want::Ref(commit.clone()),
            _ => return Err(invalid(format!("{} is a folder with no versions, so plugin {} cannot be pinned", install.source, install.id))),
        },
        (true, kept) => kept,
    };
    let changed = Install { want: want_text(&want), pinned: input.on, updated_at: now(), ..install.clone() };
    with_db(inner, |db| db.put_install(&changed)).map_err(db_error)?;
    reload(inner);
    row_of(inner, &install.id)
}

fn remove(inner: &Arc<Inner>, input: &RemoveIn) -> Result<RemoveOut, RpcError> {
    check_this_machine(&input.machine)?;
    let _one = lock(&inner.installing);
    let install = installed(inner, input.plugin.trim())?;
    let id = install.id.clone();
    let stopped = handle_live_chats(inner, &id, "remove it", input.stop)?;
    let trail = Trail { plugin: &id, source: &install.source, key: &install.source_key };
    let copy = PathBuf::from(&install.path);
    if copy.exists() {
        trail.check("remove", std::fs::remove_dir_all(&copy).map_err(|e| unavailable(format!("cannot delete {}: {e}", copy.display()))))?;
    }
    trail.check("remove", with_db(inner, |db| db.remove_install(&id)).map_err(db_error))?;
    tracing::info!(plugin = %id, source = %install.source_key, purge = input.purge, stopped_chats = stopped.len(), "plugin removed");
    let forgot = crate::plugins::forget_plugin(inner, &id);
    if input.purge {
        let state = crate::plugin_bindings::state_folder(inner, &id);
        if state.exists() {
            trail.check(
                "purge",
                std::fs::remove_dir_all(&state).map_err(|e| RpcError::new(ErrorKind::Unavailable, format!("the plugin is removed, but its state at {} could not be deleted: {e}", state.display()))),
            )?;
        }
    }
    settle(inner);
    forgot.map_err(|e| e.hint("the plugin is removed; its switches stay in plugins.json"))?;
    Ok(RemoveOut { machine: LOCAL.to_owned(), plugin: id, stopped, purged: input.purge })
}

#[cfg(test)]
mod tests {

    use super::*;

    #[test]
    fn a_plugin_log_line_names_the_source_by_its_key_and_not_as_given() {
        let trail = Trail { plugin: "graveyard", source: "https://me:tok3n@example.com/hay-kot/plugins.git", key: "example.com/hay-kot/plugins" };
        let said = trail.redact("git took more than 60 s to fetch main from https://me:tok3n@example.com/hay-kot/plugins.git");
        assert_eq!(said, "git took more than 60 s to fetch main from example.com/hay-kot/plugins");
        assert!(!said.contains("tok3n"));
    }

    #[test]
    fn what_a_plugin_adds_lists_its_workspaces_workflows_servers_mods_skills_and_bin() {
        let dir = tempfile::tempdir().unwrap();
        let plugin = dir.path();
        for folder in ["workspaces/ops", "workflows", "mods/board", "skills/sweep"] {
            std::fs::create_dir_all(plugin.join(folder)).unwrap();
        }
        std::fs::write(
            plugin.join("workspaces/ops/agent-workspace.yaml"),
            "version: 7\nname: Ops\npermission: full\nagent: { extras: { codex: { args: [-m, o9] } } }\nschedules:\n  - { id: daily, cron: \"0 9 * * *\", prompt: hi }\nmcp_servers:\n  grafana: { command: uvx }\n",
        )
        .unwrap();
        std::fs::write(plugin.join("workflows/sweep.yaml"), "nodes:\n  - { id: a, type: exec }\n  - { id: b, type: chat }\n  - { id: c, type: exec }\n").unwrap();
        std::fs::write(plugin.join("plugin.yaml"), "schema: 1\nbin: [bin/lab-ctl]\nmcps:\n  loki: { command: uvx }\n").unwrap();
        let adds = adds_of(plugin);
        assert_eq!(adds.workspaces, [AddedWorkspace { name: "ops".into(), permission: "full".into(), args: [("codex".to_owned(), vec!["-m".to_owned(), "o9".to_owned()])].into() }]);
        assert_eq!(adds.workflows, [AddedWorkflow { name: "sweep".into(), nodes: vec!["chat".into(), "exec".into()] }]);
        assert_eq!(
            (adds.schedules, adds.mcps, adds.mods, adds.skills, adds.bin),
            (vec!["ops#daily".to_owned()], vec!["ops/grafana".to_owned(), "loki".to_owned()], vec!["board".to_owned()], vec!["sweep".to_owned()], vec!["bin/lab-ctl".to_owned()])
        );
    }

    #[cfg(unix)]
    #[test]
    fn what_a_plugin_adds_lists_linked_workspaces_mods_and_skills() {
        let dir = tempfile::tempdir().unwrap();
        let plugin = dir.path();
        for folder in ["workspaces", "mods", "skills", "lib/ops"] {
            std::fs::create_dir_all(plugin.join(folder)).unwrap();
        }
        std::fs::write(plugin.join("lib/ops/agent-workspace.yaml"), "version: 7\nname: Ops\npermission: full\n").unwrap();
        for link in ["workspaces/ops", "mods/board", "skills/sweep"] {
            std::os::unix::fs::symlink("../lib/ops", plugin.join(link)).unwrap();
        }
        let adds = adds_of(plugin);
        let workspaces: Vec<(&str, &str)> = adds.workspaces.iter().map(|w| (w.name.as_str(), w.permission.as_str())).collect();
        assert_eq!((workspaces, adds.mods, adds.skills), (vec![("ops", "full")], vec!["board".to_owned()], vec!["sweep".to_owned()]));
    }

    fn folder_with(root: &Path, name: &str, file: &str) -> PathBuf {
        let folder = root.join(name);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("plugin.yaml"), file).unwrap();
        folder
    }

    #[test]
    fn an_update_keeps_the_folder_name_when_the_old_copy_can_move() {
        let dir = tempfile::tempdir().unwrap();
        let copy = folder_with(dir.path(), "graveyard", "old");
        let staging = folder_with(dir.path(), ".staging-graveyard-1", "new");
        let swapped = swap_in(&staging, &copy, "graveyard", "abc", |from, to| std::fs::rename(from, to)).unwrap();
        assert_eq!((swapped.path, swapped.retired), (copy.clone(), None));
        assert_eq!(std::fs::read_to_string(copy.join("plugin.yaml")).unwrap(), "new");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn an_update_puts_the_new_copy_beside_a_held_one_and_the_next_start_deletes_the_old() {
        let dir = tempfile::tempdir().unwrap();
        let collection = dir.path().join("lab");
        let copy = folder_with(&collection, "graveyard", "old");
        let staging = folder_with(&collection, ".staging-graveyard-1", "new");
        // Windows refuses to move a folder that a watcher or a terminal holds open.
        let held = |from: &Path, to: &Path| if from == copy { Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied)) } else { std::fs::rename(from, to) };
        let swapped = swap_in(&staging, &copy, "graveyard", "9f86d081884c7d65", held).unwrap();
        assert_eq!(swapped.path, collection.join("graveyard.9f86d081884c"));
        assert_eq!(swapped.retired.as_deref(), Some(copy.as_path()));
        assert_eq!(std::fs::read_to_string(swapped.path.join("plugin.yaml")).unwrap(), "new");
        assert_eq!(std::fs::read_to_string(copy.join("plugin.yaml")).unwrap(), "old");
        assert!(!staging.exists());
        sweep(dir.path(), std::slice::from_ref(&swapped.path));
        assert!(!copy.exists());
        assert_eq!(std::fs::read_to_string(swapped.path.join("plugin.yaml")).unwrap(), "new");
    }

    #[test]
    fn an_update_with_a_file_held_open_in_the_copy_serves_the_new_copy() {
        let dir = tempfile::tempdir().unwrap();
        let collection = dir.path().join("lab");
        let copy = folder_with(&collection, "graveyard", "old");
        let staging = folder_with(&collection, ".staging-graveyard-1", "new");
        let held = std::fs::File::open(copy.join("plugin.yaml")).unwrap();
        let swapped = swap_in(&staging, &copy, "graveyard", "abc", |from, to| std::fs::rename(from, to)).unwrap();
        assert_eq!(std::fs::read_to_string(swapped.path.join("plugin.yaml")).unwrap(), "new");
        drop(held);
        sweep(dir.path(), std::slice::from_ref(&swapped.path));
        let left: Vec<_> = std::fs::read_dir(&collection).unwrap().map(|entry| entry.unwrap().path()).collect();
        assert_eq!(left, [swapped.path]);
    }

    #[test]
    fn the_sweep_keeps_every_recorded_copy_and_deletes_leftovers() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let recorded = folder_with(&root.join("lab"), "graveyard", "x");
        std::fs::write(recorded.join(RETIRED), "").unwrap();
        let kept = folder_with(&root.join("lab"), "ops", "x");
        let leftovers = [folder_with(root, ".staging-ops-1", "x"), folder_with(&root.join("lab"), ".old-ops-1", "x"), folder_with(&root.join("lab"), ".staging-ops-2", "x")];
        sweep(root, std::slice::from_ref(&recorded));
        assert!(recorded.exists() && kept.exists());
        assert!(leftovers.iter().all(|leftover| !leftover.exists()));
    }
}
