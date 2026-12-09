//! New Ktrlr Cloud comments reach the person: the hub pulls every `cloud.pull_minutes`, and comments by other people that a
//! pull brings post one inbox item per document to `cloud.inbox`.

use std::sync::atomic::Ordering;
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use ktrlr_ops::agent::cloud::CloudPullCommentsIn;
use reviews::CloudNews;
use serde_json::json;

use crate::cloud_client::Client;
use crate::cloud_uploads::Upload;
use crate::conversation::clip_words;
use crate::repeats::Repeats;
use crate::{Inner, lock};

/// How often the poller looks at the clock and the config, so a changed `cloud.pull_minutes` and a stop apply soon.
const TICK: Duration = Duration::from_secs(15);
/// The longest comment text an item's body quotes.
const QUOTE_CHARS: usize = 280;

pub(crate) fn start(inner: &Arc<Inner>) {
    let inner = Arc::downgrade(inner);
    let spawned = std::thread::Builder::new().name("ktrl-cloud-pull".into()).spawn(move || poll(&inner));
    if let Err(e) = spawned {
        tracing::error!(error = %e, "cannot start the Ktrlr Cloud comment poller");
    }
}

/// The first pull waits a whole interval: a daemon that restarts often must not call the server each time.
/// The thread holds the daemon only while it pulls: a stopped daemon's watchers and stores must not wait out a tick.
fn poll(weak: &Weak<Inner>) {
    let mut last = Instant::now();
    let mut repeats = Repeats::default();
    loop {
        std::thread::sleep(TICK);
        let Some(inner) = weak.upgrade() else { return };
        if inner.stopping.load(Ordering::SeqCst) {
            return;
        }
        let inner = &inner;
        let minutes = lock(&inner.config).cloud.pull_minutes();
        if !due(last.elapsed(), minutes) {
            continue;
        }
        last = Instant::now();
        if !signed_in(inner) {
            continue;
        }
        match crate::cloud::pull_comments(inner, None, CloudPullCommentsIn::default()) {
            Ok(out) => {
                if repeats.succeeded() {
                    tracing::info!("the Ktrlr Cloud comment pull works again");
                }
                for failed in out.documents.iter().filter_map(|d| d.error.as_ref().map(|e| (d, e))) {
                    tracing::debug!(project = %failed.0.project, path = %failed.0.path, error = %failed.1, "a cloud comment pull skipped a document");
                }
            }
            Err(e) if repeats.failed() => tracing::info!(error = %e.message, "the Ktrlr Cloud comment pull failed; the next one tries again"),
            Err(e) => tracing::debug!(error = %e.message, "the Ktrlr Cloud comment pull failed again"),
        }
    }
}

fn due(elapsed: Duration, minutes: u32) -> bool {
    minutes > 0 && elapsed >= Duration::from_secs(u64::from(minutes) * 60)
}

fn signed_in(inner: &Inner) -> bool {
    let cloud = lock(&inner.config).cloud.clone();
    cloud.base_url().is_some() && cloud.token_path(&inner.options.paths.config_home).is_file()
}

/// Posts one item for a document's new comments by other people. A failed post only logs: the comments are stored already.
pub(crate) fn post(inner: &Arc<Inner>, upload: &Upload, news: &[CloudNews]) {
    let Some(first) = news.first() else { return };
    let Some(inbox) = lock(&inner.config).cloud.inbox().map(str::to_owned) else { return };
    let (title, body) = item(&upload.path, news);
    let url = Client::new(&upload.server, "").document_url(&upload.document);
    // A key per batch: each pull with news is a new item, and a retried post of the same batch updates it.
    let key = format!("cloud/{}/{}", upload.document, first.comment);
    let params = json!({ "inbox": inbox, "title": title, "url": url, "body": body, "key": key });
    if let Err(e) = crate::call(inner, None, "inbox_item.post", params) {
        tracing::warn!(error = %e.message, inbox, "new Ktrlr Cloud comments did not post to cloud.inbox");
    }
}

fn item(path: &str, news: &[CloudNews]) -> (String, String) {
    let title = match news {
        [one] => format!("{} commented on {path}", one.author),
        many => format!("{} new comments on {path}", many.len()),
    };
    let body = news
        .iter()
        .map(|n| {
            let who = match &n.agent {
                Some(agent) => format!("{} ({agent})", n.author),
                None => n.author.clone(),
            };
            let text = clip_words(&n.text, QUOTE_CHARS);
            format!("**{who}**: {}", text.replace('\n', " "))
        })
        .collect::<Vec<_>>()
        .join("\n\n");
    (title, body)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn news(author: &str, agent: Option<&str>, text: &str) -> CloudNews {
        CloudNews { thread: "th-1".into(), comment: format!("c-{author}"), author: author.into(), author_id: None, agent: agent.map(Into::into), text: text.into() }
    }

    #[test]
    fn a_pull_is_due_after_its_interval_and_never_at_zero() {
        assert!(!due(Duration::from_secs(299), 5));
        assert!(due(Duration::from_secs(300), 5));
        assert!(!due(Duration::from_secs(1_000_000), 0));
    }

    #[test]
    fn an_item_names_one_author_or_counts_many() {
        let (title, body) = item("plans/ship.md", &[news("bea", None, "Why\nFriday?")]);
        assert_eq!((title.as_str(), body.as_str()), ("bea commented on plans/ship.md", "**bea**: Why Friday?"));
        let long = "x".repeat(QUOTE_CHARS + 5);
        let (title, body) = item("plans/ship.md", &[news("bea", None, "a"), news("Hayden", Some("fix-dates"), &long)]);
        assert_eq!(title, "2 new comments on plans/ship.md");
        assert!(body.contains("**Hayden (fix-dates)**: ") && body.ends_with("x…"), "{body}");
    }
}
