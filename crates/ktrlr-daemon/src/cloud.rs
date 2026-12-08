//! `cloud.*`: this hub's sign-in to a Ktrlr Cloud server and its pushes of Drive documents (Ktrlr Cloud slice 4).
//!
//! Home-only: the hub keeps the token and makes every call to the server (decision 6), so a linked machine needs no credentials and
//! no way out. A document on a linked machine is read through the hub with `drive.read` and `drive.file`, and the server records it
//! under that machine's name. The token lives in its own 0600 file, never in daemon.json, a reply, an event or a log.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use base64::Engine;
use ktrlr_cloud_proto::{Account, DocumentKind, DocumentPush, ProjectKind, Thread};
use ktrlr_kernel::Timestamp;
use ktrlr_ops::agent::cloud::{CloudAccount, CloudDelete, CloudDeleteIn, CloudDeleteOut, CloudLogin, CloudLoginIn, CloudLoginOut, CloudLogout, CloudLogoutOut, CloudPullComments, CloudPullCommentsIn, CloudPullCommentsOut, CloudPulled, CloudPush, CloudPushIn, CloudPushOut, CloudReply, CloudReplyIn, CloudReplyOut, CloudResolve, CloudResolveIn, CloudResolveOut, CloudShare, CloudShareIn, CloudShareLink, CloudShareOut, CloudShares, CloudSharesIn, CloudSharesOut, CloudStatus, CloudStatusIn, CloudStatusOut, CloudUnshare, CloudUnshareIn, CloudUnshareOut, CloudUpload, PERSON_ONLY, PERSON_ONLY_HINT};
use ktrlr_ops::agent::drive::DriveCloudThreadsOut;
use ktrlr_ops::core::drive::{DriveFileOut, DriveReadOut, EntryKind};
use ktrlr_ops::core::machines::LOCAL;
use ktrlr_proto::{ErrorKind, RpcError};
use reviews::{CloudAnchor, CloudCommentIn, CloudNews, CloudThreadIn, CloudThreads};
use serde_json::json;
use sha2::{Digest, Sha256};

use crate::cloud_client::{CallError, Client, Writer};
use crate::cloud_uploads::Upload;
use crate::config::{self, CloudConfig};
use crate::{Caller, Inner, Router, lock};

fn invalid(message: impl Into<String>) -> RpcError {
    RpcError::new(ErrorKind::Invalid, message)
}

/// The token decides whose account the hub writes to, so signing in or out is the person's call, as `plugin_secret.set` is.
fn refuse_agent(caller: Option<&Caller>) -> Result<(), RpcError> {
    if caller.is_some_and(|caller| caller.verified) {
        return Err(invalid(PERSON_ONLY).hint(PERSON_ONLY_HINT));
    }
    Ok(())
}

fn settings(inner: &Inner) -> (CloudConfig, PathBuf) {
    let cloud = lock(&inner.config).cloud.clone();
    let file = cloud.token_path(&inner.options.paths.config_home);
    (cloud, file)
}

fn read_token(file: &Path) -> Option<String> {
    std::fs::read_to_string(file).ok().map(|t| t.trim().to_owned()).filter(|t| !t.is_empty())
}

/// The server and token a call needs, or why the hub cannot make one.
fn ready(inner: &Inner) -> Result<(String, String), RpcError> {
    let (cloud, file) = settings(inner);
    let base = cloud.base_url().ok_or_else(|| invalid("cloud.url is not set").hint("run `ktrl cloud login --url <address>`"))?;
    let token = read_token(&file).ok_or_else(|| invalid(format!("no Ktrlr Cloud token in {}", file.display())).hint("run `ktrl cloud login`"))?;
    Ok((base, token))
}

fn account(account: Account) -> CloudAccount {
    CloudAccount { account: account.id, email: account.email, display_name: account.display_name }
}

/// Writes the token next to its final place with mode 0600, so a failed config write can drop it and leave the old token.
fn stage_token(file: &Path, token: &str) -> Result<PathBuf, RpcError> {
    let failed = |e: std::io::Error| RpcError::new(ErrorKind::Internal, format!("cannot write {}: {e}; nothing was saved", file.display()));
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir).map_err(failed)?;
    }
    let staged = file.with_extension("new");
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut out = options.open(&staged).map_err(failed)?;
    // A file that already existed keeps its mode through open, so set it again.
    #[cfg(unix)]
    std::fs::set_permissions(&staged, std::os::unix::fs::PermissionsExt::from_mode(0o600)).map_err(failed)?;
    out.write_all(format!("{token}\n").as_bytes()).map_err(failed)?;
    out.sync_all().map_err(failed)?;
    Ok(staged)
}

fn login(inner: &Arc<Inner>, caller: Option<&Caller>, input: CloudLoginIn) -> Result<CloudLoginOut, RpcError> {
    refuse_agent(caller)?;
    let token = input.token.trim();
    if token.is_empty() {
        return Err(invalid("no token: pipe it to `ktrl cloud login`, or type it when asked").hint("make a token with scope push on the cloud's account page"));
    }
    let (cloud, file) = settings(inner);
    let base = match input.url.as_deref().map(str::trim) {
        Some(url) => url.trim_end_matches('/').to_owned(),
        None => cloud.base_url().ok_or_else(|| invalid("cloud.url is not set: give the server's address").hint("ktrl cloud login --url https://cloud.example.com"))?,
    };
    config::check_cloud_url(&base).map_err(|e| invalid(format!("{e}; nothing was saved")))?;
    let who = Client::new(&base, token).me().map_err(|e| e.into_rpc("; nothing was saved"))?;
    let staged = stage_token(&file, token)?;
    if cloud.base_url().as_deref() != Some(base.as_str()) {
        let mut value = json!({ "url": base });
        if let Some(token_file) = &cloud.token_file {
            value["token_file"] = json!(token_file);
        }
        if let Err(e) = config::write_key(&inner.options.paths.config_home, "cloud", &value, |c| *lock(&inner.config) = c.clone()) {
            let _ = std::fs::remove_file(&staged);
            return Err(invalid(format!("{e}; nothing was saved")));
        }
    }
    std::fs::rename(&staged, &file).map_err(|e| RpcError::new(ErrorKind::Internal, format!("cannot move the token into {}: {e}", file.display())))?;
    inner.cloud_uploads.forget_other_accounts(&base, &who.id).map_err(|e| RpcError::new(ErrorKind::Internal, format!("cloud.db: {e}")))?;
    Ok(CloudLoginOut { url: base, account: account(who), token_file: file.display().to_string() })
}

/// Revokes the token on the server first, then deletes the file whatever the server said: a person signing out must not
/// be stuck holding the token because the server is down.
fn logout(inner: &Arc<Inner>, caller: Option<&Caller>) -> Result<CloudLogoutOut, RpcError> {
    refuse_agent(caller)?;
    let (cloud, file) = settings(inner);
    let (revoked, revoke_error) = match (cloud.base_url(), read_token(&file)) {
        (Some(base), Some(token)) => match Client::new(&base, &token).revoke_self() {
            Ok(()) => (true, None),
            // 401: the server already refuses it (revoked on the web, expired, or its account locked out).
            Err(CallError::Refused(401, _)) => (false, None),
            Err(e) => (false, Some(format!("{e}: revoke the token on the cloud's account page"))),
        },
        _ => (false, None),
    };
    let removed = match std::fs::remove_file(&file) {
        Ok(()) => true,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
        Err(e) => {
            let server = if revoked { "the server revoked the token, but " } else { "" };
            return Err(RpcError::new(ErrorKind::Internal, format!("{server}cannot remove {}: {e}", file.display())));
        }
    };
    Ok(CloudLogoutOut { token_file: file.display().to_string(), removed, revoked, revoke_error })
}

fn status(inner: &Arc<Inner>, input: CloudStatusIn) -> Result<CloudStatusOut, RpcError> {
    let (cloud, file) = settings(inner);
    let token = read_token(&file);
    let (account, error) = match (cloud.base_url(), &token) {
        (None, _) => (None, Some("cloud.url is not set: run `ktrl cloud login --url <address>`".to_owned())),
        (Some(_), None) => (None, Some(format!("no token in {}: run `ktrl cloud login`", file.display()))),
        (Some(base), Some(token)) => match Client::new(&base, token).me() {
            Ok(who) => (Some(self::account(who)), None),
            Err(e) => (None, Some(e.to_string())),
        },
    };
    // Only when the token works: a server that did not answer says nothing about what it holds.
    let held = match (&account, cloud.base_url(), &token) {
        (Some(_), Some(base), Some(token)) => Client::new(&base, token).document_ids().ok().map(|ids| (base, ids)),
        _ => None,
    };
    let machine = input.machine.as_deref().map(str::trim).filter(|m| !m.is_empty());
    let uploads = inner.cloud_uploads.list(machine).map_err(|e| RpcError::new(ErrorKind::Internal, format!("cloud.db: {e}")))?;
    let uploads = uploads
        .into_iter()
        .map(|u| CloudUpload {
            missing: held.as_ref().is_some_and(|(base, ids)| *base == u.server && !ids.contains(&u.document)),
            project: format!("{}/drive/{}", u.machine, u.project),
            url: Client::new(&u.server, "").document_url(&u.document),
            machine: u.machine,
            path: u.path,
            server: u.server,
            document: u.document,
            sha256: u.sha256,
            version: u.version,
            pushed_at: u.pushed_at.to_string(),
        })
        .collect();
    Ok(CloudStatusOut { url: cloud.base_url(), token_file: file.display().to_string(), has_token: token.is_some(), account, error, uploads, pull_minutes: cloud.pull_minutes(), inbox: cloud.inbox().map(str::to_owned) })
}

fn decode<T: serde::de::DeserializeOwned>(method: &str, value: serde_json::Value) -> Result<T, RpcError> {
    serde_json::from_value(value).map_err(|e| RpcError::new(ErrorKind::Internal, format!("{method} answered an unexpected shape: {e}")))
}

fn push(inner: &Arc<Inner>, caller: Option<&Caller>, input: CloudPushIn) -> Result<CloudPushOut, RpcError> {
    let (machine, project) = crate::machines::drive_route::split(input.project.trim()).ok_or_else(|| invalid(format!("{:?} is not a Drive project id", input.project)).hint("use the id drive.projects shows: <machine>/drive/<project>"))?;
    let (machine, project) = (machine.to_owned(), project.to_owned());
    let (base, token) = ready(inner)?;
    let target = json!({ "project": input.project.trim(), "path": input.path.trim() });
    let read: DriveReadOut = decode("drive.read", crate::call(inner, caller, "drive.read", target.clone())?)?;
    let kind = match read.kind {
        EntryKind::Markdown => DocumentKind::Markdown,
        EntryKind::Html => DocumentKind::Html,
        other => return Err(invalid(format!("{} is {}: only Markdown and HTML documents push", read.path, kind_words(other)))),
    };
    let file: DriveFileOut = decode("drive.file", crate::call(inner, caller, "drive.file", target)?)?;
    let bytes = base64::engine::general_purpose::STANDARD.decode(&file.data).map_err(|e| RpcError::new(ErrorKind::Internal, format!("drive.file answered bad base64: {e}")))?;
    let content = String::from_utf8(bytes).map_err(|_| invalid(format!("{} is not UTF-8 text", read.path)))?;
    let sha256: String = Sha256::digest(content.as_bytes()).iter().map(|b| format!("{b:02x}")).collect();
    let path = read.path;
    let client = Client::new(&base, &token);
    let recorded = inner.cloud_uploads.get(&base, &machine, &project, &path).map_err(|e| RpcError::new(ErrorKind::Internal, format!("cloud.db: {e}")))?;
    // The server keeps sources from every hub of the account, where `local` would mean a different computer each time.
    let source = if machine == LOCAL { host_name() } else { machine.clone() };
    // The record says what this hub sent, not what the server still holds: a delete on the web leaves the record behind,
    // and a skip then would keep the document off the server for good. So a skip asks first, and a failed ask pushes.
    let still_held = |upload: &Upload| client.held(&source, &project, &path).ok().flatten().is_some_and(|d| d.id == upload.document && d.sha256 == upload.sha256);
    if !input.force
        && let Some(upload) = recorded.filter(|u| u.sha256 == sha256 && still_held(u))
    {
        return Ok(CloudPushOut { url: client.document_url(&upload.document), machine, project: input.project.trim().to_owned(), path, document: upload.document, sha256, version: upload.version, skipped: true, changed: false });
    }
    let project_kind = Some(match ktrlr_drive::ProjectKind::of(&project) {
        ktrlr_drive::ProjectKind::Repo => ProjectKind::Repo,
        ktrlr_drive::ProjectKind::Workspace => ProjectKind::Workspace,
        ktrlr_drive::ProjectKind::Shared => ProjectKind::Shared,
        ktrlr_drive::ProjectKind::Personal => ProjectKind::Personal,
    });
    let body = DocumentPush { machine: source, project: project.clone(), path: path.clone(), kind, project_kind, title: read.title, content, sha256: sha256.clone() };
    let pushed = client.push(&body).map_err(|e| match e {
        CallError::Unreachable(_) => e.into_rpc("; the hub recorded nothing, and pushing again is safe"),
        _ => e.into_rpc("; nothing changed"),
    })?;
    let document = pushed.document;
    let upload = Upload { server: base, machine: machine.clone(), project, path: path.clone(), account: pushed.account, document: document.id.clone(), sha256, version: document.version, pushed_at: Timestamp::now() };
    inner.cloud_uploads.put(&upload).map_err(|e| RpcError::new(ErrorKind::Internal, format!("the server has the document, but cloud.db did not record it: {e}")))?;
    Ok(CloudPushOut { url: client.document_url(&document.id), machine, project: input.project.trim().to_owned(), path, document: document.id, sha256: upload.sha256, version: document.version, skipped: false, changed: pushed.changed })
}

fn db_error(e: rusqlite::Error) -> RpcError {
    RpcError::new(ErrorKind::Internal, format!("cloud.db: {e}"))
}

/// Pushes first, so the link always reads what the Drive holds now; an unchanged document costs no upload.
fn share(inner: &Arc<Inner>, caller: Option<&Caller>, input: CloudShareIn) -> Result<CloudShareOut, RpcError> {
    let pushed = push(inner, caller, CloudPushIn { project: input.project.clone(), path: input.path.clone(), force: false })?;
    let (base, token) = ready(inner)?;
    let client = Client::new(&base, &token);
    let expires_in = match input.expires.trim() {
        "never" => "",
        other => other,
    };
    let link = client.share(&pushed.document, expires_in).map_err(|e| e.into_rpc("; the link did not change"))?;
    Ok(CloudShareOut { url: client.share_url(&link.slug), expires_at: link.expires_at, machine: pushed.machine, project: pushed.project, path: pushed.path, document: pushed.document, pushed: pushed.changed })
}

fn unshare(inner: &Arc<Inner>, input: CloudUnshareIn) -> Result<CloudUnshareOut, RpcError> {
    let id = input.project.trim();
    let (machine, project) = crate::machines::drive_route::split(id).ok_or_else(|| invalid(format!("{:?} is not a Drive project id", input.project)).hint("use the id drive.projects shows: <machine>/drive/<project>"))?;
    let (base, token) = ready(inner)?;
    let path = input.path.trim();
    let upload = inner.cloud_uploads.get(&base, machine, project, path).map_err(db_error)?.ok_or_else(|| RpcError::new(ErrorKind::NotFound, format!("this hub never pushed {id} {path} to {base}, so it has no link here")).hint("ktrl cloud shares lists the account's links"))?;
    Client::new(&base, &token).unshare(&upload.document).map_err(|e| e.into_rpc("; the link did not change"))?;
    Ok(CloudUnshareOut { machine: machine.to_owned(), project: id.to_owned(), path: path.to_owned(), document: upload.document })
}

/// Deletes the cloud copy and forgets the upload, so the next push sends the document again. A copy the server no longer
/// holds is forgotten too: the person asked for it to be gone, and it is.
fn delete(inner: &Arc<Inner>, input: CloudDeleteIn) -> Result<CloudDeleteOut, RpcError> {
    let id = input.project.trim();
    let (machine, project) = crate::machines::drive_route::split(id).ok_or_else(|| invalid(format!("{:?} is not a Drive project id", input.project)).hint("use the id drive.projects shows: <machine>/drive/<project>"))?;
    let (base, token) = ready(inner)?;
    let path = input.path.trim();
    let upload = inner.cloud_uploads.get(&base, machine, project, path).map_err(db_error)?.ok_or_else(|| RpcError::new(ErrorKind::NotFound, format!("this hub never pushed {id} {path} to {base}, so it has no copy to delete")).hint("ktrl cloud status lists what this hub pushed"))?;
    let deleted = Client::new(&base, &token).delete(&upload.document).map_err(|e| e.into_rpc("; nothing was deleted"))?;
    inner.cloud_uploads.forget(&base, machine, project, path).map_err(|e| RpcError::new(ErrorKind::Internal, format!("the server deleted the copy, but cloud.db still records it: {e}")))?;
    Ok(CloudDeleteOut { machine: machine.to_owned(), project: id.to_owned(), path: path.to_owned(), document: upload.document, deleted })
}

fn shares(inner: &Arc<Inner>, input: CloudSharesIn) -> Result<CloudSharesOut, RpcError> {
    let (base, token) = ready(inner)?;
    let client = Client::new(&base, &token);
    let links = client.shares().map_err(|e| e.into_rpc(""))?;
    let ours: std::collections::HashMap<String, Upload> = inner.cloud_uploads.list(None).map_err(db_error)?.into_iter().filter(|u| u.server == base).map(|u| (u.document.clone(), u)).collect();
    let only = input.machine.as_deref().map(str::trim).filter(|m| !m.is_empty());
    let shares = links
        .into_iter()
        .map(|link| {
            let url = client.share_url(&link.slug);
            let doc = link.document;
            let (machine, project, from_this_hub) = match ours.get(&doc.id) {
                Some(upload) => (upload.machine.clone(), format!("{}/drive/{}", upload.machine, upload.project), true),
                None => (doc.machine, doc.project, false),
            };
            CloudShareLink { machine, project, path: doc.path, from_this_hub, document: doc.id, url, expires_at: link.expires_at, created_at: link.created_at }
        })
        .filter(|link| only.is_none_or(|m| link.machine == m))
        .collect();
    Ok(CloudSharesOut { url: base, shares })
}

/// The upload record of a document, for an op that names it by its Drive project and path.
fn uploaded(inner: &Inner, base: &str, id: &str, path: &str) -> Result<Upload, RpcError> {
    let (machine, project) = crate::machines::drive_route::split(id).ok_or_else(|| invalid(format!("{id:?} is not a Drive project id")).hint("use the id drive.projects shows: <machine>/drive/<project>"))?;
    inner
        .cloud_uploads
        .get(base, machine, project, path)
        .map_err(db_error)?
        .ok_or_else(|| RpcError::new(ErrorKind::NotFound, format!("this hub never pushed {id} {path} to {base}")).hint("ktrl cloud push it first; ktrl cloud status lists what this hub pushed"))
}

fn project_id(upload: &Upload) -> String {
    format!("{}/drive/{}", upload.machine, upload.project)
}

/// An RFC 3339 time from the server. One this build cannot read sorts first rather than failing the pull.
fn server_time(text: &str) -> Timestamp {
    serde_json::from_value(json!(text)).unwrap_or(Timestamp(0))
}

fn thread_in(thread: Thread) -> CloudThreadIn {
    let resolved_by = thread.resolved_at.as_ref().map(|_| thread.resolved_by.as_ref().map_or_else(|| "someone".to_owned(), |a| a.name.clone()));
    CloudThreadIn {
        id: thread.id,
        author: thread.author.name,
        agent: thread.author.agent,
        anchor: thread.anchor.map(|a| CloudAnchor { start_line: a.start_line, end_line: a.end_line, quote: a.quote }),
        outdated: thread.outdated,
        resolved_by,
        created_at: server_time(&thread.created_at),
        comments: thread
            .comments
            .into_iter()
            .map(|c| CloudCommentIn {
                author: c.author.as_ref().map(|a| a.name.clone()).unwrap_or_default(),
                agent: c.author.as_ref().and_then(|a| a.agent.clone()),
                author_id: c.author.and_then(|a| a.id),
                id: c.id,
                body: c.body,
                deleted: c.deleted,
                created_at: server_time(&c.created_at),
            })
            .collect(),
    }
}

/// Reads one document's threads from the server and stores them on its machine. Answers what it pulled and the comments by
/// other accounts that are new there: the hub's own replies and the owner's comments in the web are not news.
pub(crate) fn pull_one(inner: &Arc<Inner>, caller: Option<&Caller>, client: &Client, upload: &Upload) -> Result<(CloudPulled, Vec<CloudNews>), RpcError> {
    let list = client.threads(&upload.document).map_err(|e| e.into_rpc(""))?;
    let threads = CloudThreads { server: upload.server.clone(), document: upload.document.clone(), url: client.document_url(&upload.document), version: list.document_sha256, threads: list.threads.into_iter().map(thread_in).collect() };
    let project = project_id(upload);
    let stored: DriveCloudThreadsOut = decode("drive.cloud_threads", crate::call(inner, caller, "drive.cloud_threads", json!({ "project": project, "path": upload.path, "threads": threads }))?)?;
    let news: Vec<CloudNews> = stored.news.into_iter().filter(|n| n.author_id.as_deref() != Some(upload.account.as_str())).collect();
    let pulled = CloudPulled { machine: upload.machine.clone(), project, path: upload.path.clone(), document: upload.document.clone(), threads: stored.threads, new: news.len() as u32, error: None };
    Ok((pulled, news))
}

pub(crate) fn pull_comments(inner: &Arc<Inner>, caller: Option<&Caller>, input: CloudPullCommentsIn) -> Result<CloudPullCommentsOut, RpcError> {
    let (base, token) = ready(inner)?;
    let client = Client::new(&base, &token);
    let uploads = match (input.project.as_deref().map(str::trim), input.path.as_deref().map(|p| p.trim())) {
        (Some(project), Some(path)) => vec![uploaded(inner, &base, project, path)?],
        (Some(project), None) => {
            let (machine, name) = crate::machines::drive_route::split(project).ok_or_else(|| invalid(format!("{project:?} is not a Drive project id")).hint("use the id drive.projects shows: <machine>/drive/<project>"))?;
            inner.cloud_uploads.list(Some(machine)).map_err(db_error)?.into_iter().filter(|u| u.server == base && u.project == name).collect()
        }
        _ => inner.cloud_uploads.list(None).map_err(db_error)?.into_iter().filter(|u| u.server == base).collect(),
    };
    let single = input.path.is_some();
    let mut documents = Vec::new();
    for upload in &uploads {
        match pull_one(inner, caller, &client, upload) {
            Ok((pulled, news)) => {
                crate::cloud_news::post(inner, upload, &news);
                documents.push(pulled);
            }
            Err(e) if single => return Err(e),
            Err(e) => documents.push(CloudPulled { machine: upload.machine.clone(), project: project_id(upload), path: upload.path.clone(), document: upload.document.clone(), threads: 0, new: 0, error: Some(e.message) }),
        }
    }
    Ok(CloudPullCommentsOut { url: base, documents })
}

/// Whose write it is. A session `KTRLR_TOKEN` proved on this machine writes under its name as the badge. A caller that
/// proved no session is the person: the app, or ktrl in their own shell. A proved session this machine cannot name
/// writes under the token's name, so it never passes for the person.
fn writer(inner: &Inner, caller: Option<&Caller>) -> Writer {
    let Some(caller) = caller.filter(|c| c.verified) else { return Writer::Person };
    if caller.foreign_machine.is_some() {
        return Writer::Token;
    }
    crate::agent_sessions::resolve(&inner.state(), &caller.id).map_or(Writer::Token, |session| Writer::Agent(session.name))
}

/// Pulls the document again after a write, so drive.comments has it at once. A failed pull leaves it for the next one.
fn pull_after(inner: &Arc<Inner>, caller: Option<&Caller>, client: &Client, upload: &Upload) {
    match pull_one(inner, caller, client, upload) {
        Ok((_, news)) => crate::cloud_news::post(inner, upload, &news),
        Err(e) => tracing::warn!(error = %e.message, document = %upload.document, "the cloud write went through, but pulling the threads again failed"),
    }
}

fn reply(inner: &Arc<Inner>, caller: Option<&Caller>, input: CloudReplyIn) -> Result<CloudReplyOut, RpcError> {
    let (base, token) = ready(inner)?;
    let upload = uploaded(inner, &base, input.project.trim(), input.path.trim())?;
    let client = Client::new(&base, &token);
    let writer = writer(inner, caller);
    let thread = input.thread.trim();
    let comment = client.reply(&upload.document, thread, input.text.trim(), &writer).map_err(|e| e.into_rpc("; nothing was posted"))?;
    pull_after(inner, caller, &client, &upload);
    let agent = comment.author.and_then(|a| a.agent);
    Ok(CloudReplyOut { machine: upload.machine.clone(), project: project_id(&upload), path: upload.path, document: upload.document, thread: thread.to_owned(), comment: comment.id, agent })
}

fn resolve(inner: &Arc<Inner>, caller: Option<&Caller>, input: CloudResolveIn) -> Result<CloudResolveOut, RpcError> {
    let (base, token) = ready(inner)?;
    let upload = uploaded(inner, &base, input.project.trim(), input.path.trim())?;
    let client = Client::new(&base, &token);
    let thread = client.resolve(&upload.document, input.thread.trim(), !input.reopen, &writer(inner, caller)).map_err(|e| e.into_rpc("; the thread did not change"))?;
    pull_after(inner, caller, &client, &upload);
    Ok(CloudResolveOut { machine: upload.machine.clone(), project: project_id(&upload), path: upload.path, document: upload.document, thread: thread.id, resolved: thread.resolved_at.is_some() })
}

fn kind_words(kind: EntryKind) -> &'static str {
    match kind {
        EntryKind::Dir => "a folder",
        EntryKind::Image => "an image",
        _ => "not a document",
    }
}

pub fn handlers(router: &mut Router) {
    router.bind_free::<CloudLogin>(login);
    router.bind_free::<CloudLogout>(|inner, caller, _| logout(inner, caller));
    router.bind_free::<CloudStatus>(|inner, _, input| status(inner, input));
    router.bind_free::<CloudPush>(push);
    router.bind_free::<CloudShare>(share);
    router.bind_free::<CloudUnshare>(|inner, _, input| unshare(inner, input));
    router.bind_free::<CloudDelete>(|inner, _, input| delete(inner, input));
    router.bind_free::<CloudShares>(|inner, _, input| shares(inner, input));
    router.bind_free::<CloudPullComments>(pull_comments);
    router.bind_free::<CloudReply>(reply);
    router.bind_free::<CloudResolve>(resolve);
}

/// The name of this computer, for people to read.
/// `KTRLR_HOST_NAME` replaces it, so screenshots and recordings never show the real computer's name.
fn host_name() -> String {
    if let Some(name) = std::env::var("KTRLR_HOST_NAME").ok().map(|n| n.trim().to_owned()).filter(|n| !n.is_empty()) {
        return name;
    }
    #[cfg(unix)]
    {
        let mut buf = [0u8; 256];
        // SAFETY: the buffer is valid for its length, and gethostname writes at most that many bytes.
        let ok = unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len()) } == 0;
        if ok {
            let end = buf.iter().position(|b| *b == 0).unwrap_or(buf.len());
            let name = String::from_utf8_lossy(&buf[..end]).trim().to_owned();
            if !name.is_empty() {
                return name;
            }
        }
    }
    // Windows has no gethostname in std; COMPUTERNAME is the NetBIOS name Windows sets for the computer.
    std::env::var("COMPUTERNAME").ok().filter(|n| !n.trim().is_empty()).unwrap_or_else(|| "unknown".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_agent_cannot_sign_the_hub_in_or_out() {
        let agent = Caller { id: "s-1".into(), verified: true, foreign_machine: None };
        assert_eq!(refuse_agent(Some(&agent)).unwrap_err().message, PERSON_ONLY);
        assert!(refuse_agent(Some(&Caller::free("s-1"))).is_ok());
        assert!(refuse_agent(None).is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn a_staged_token_is_readable_only_by_its_user() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("cloud-token");
        std::fs::write(file.with_extension("new"), "old").unwrap();
        std::fs::set_permissions(file.with_extension("new"), std::fs::Permissions::from_mode(0o644)).unwrap();
        let staged = stage_token(&file, "kc_1").unwrap();
        assert_eq!(std::fs::metadata(&staged).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(std::fs::read_to_string(&staged).unwrap(), "kc_1\n");
    }
}
