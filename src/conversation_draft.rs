//! The unsent words and files of each conversation's composer, kept in the app's home so a quit, a crash or a kill
//! loses at most the last moment of typing (t-xmx7ziu9). A draft belongs to this computer: the person typed it here,
//! so it is app state, as view.json is, not the daemon's.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

/// The longest a change waits before it is written. Steady typing still writes this often: the wait starts at the
/// first change not yet on disk, so a kill loses at most this much.
const WAIT: Duration = Duration::from_millis(400);

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Draft {
    #[serde(default)]
    pub text: String,
    /// The attached files, by their paths on this computer. A pasted image is already a file in the app's home.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<PathBuf>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub quotes: Vec<Quote>,
}

/// A quote waiting in the composer and the person's comment on it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Quote {
    pub text: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub comment: String,
}

impl Draft {
    pub fn is_empty(&self) -> bool {
        self.text.trim().is_empty() && self.files.is_empty() && self.quotes.is_empty()
    }
}

/// The file that keeps the draft of `agent` in `session`.
pub fn path(session: &str, agent: &str) -> PathBuf {
    let dir = crate::mods::app_dir().join("drafts");
    // Tests share one app home and reuse session names; a draft one test typed must not show up in another's view.
    #[cfg(test)]
    let dir = dir.join(format!("{:?}", std::thread::current().id()).replace(['(', ')'], ""));
    dir.join(file_name(session, agent))
}

/// The session and agent, each escaped so any id makes one safe name, joined by a `+` that escaping never leaves.
fn file_name(session: &str, agent: &str) -> String {
    format!("{}+{}.json", escape(session), escape(agent))
}

/// Capitals are escaped too: a Mac's disk does not tell `A` from `a`.
fn escape(id: &str) -> String {
    let mut name = String::new();
    for byte in id.bytes() {
        match byte {
            b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' => name.push(char::from(byte)),
            _ => name.push_str(&format!("%{byte:02X}")),
        }
    }
    name
}

/// The draft kept at `path`: the newest one kept in this run, which may still wait for the writer, else the file's;
/// none when there is no file or it cannot be read. Reads the disk: call it off the main thread.
pub fn load(path: &Path) -> Draft {
    let kept = KEPT.lock().unwrap_or_else(PoisonError::into_inner).as_ref().and_then(|kept| kept.get(path).cloned());
    kept.unwrap_or_else(|| read(path))
}

fn read(path: &Path) -> Draft {
    std::fs::read_to_string(path).ok().and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default()
}

enum Job {
    Keep(PathBuf, Draft),
    #[cfg(test)]
    Flush(Sender<()>),
}

/// The jobs, and a channel that closes when the writer's thread has ended.
static WRITER: Mutex<Option<(Sender<Job>, Receiver<()>)>> = Mutex::new(None);

/// The newest draft kept for each file in this run. A pane opened again reads it, since the file can still hold an
/// older one while the writer waits.
static KEPT: Mutex<Option<HashMap<PathBuf, Draft>>> = Mutex::new(None);

/// How long a quit waits for the drafts to reach the disk: a hung disk must not hang the quit.
const FINISH: Duration = Duration::from_secs(1);

/// Keeps `draft` at `path` soon, on the writer's thread; an empty draft removes the file. Cheap enough for every key.
pub fn keep(path: PathBuf, draft: Draft) {
    KEPT.lock().unwrap_or_else(PoisonError::into_inner).get_or_insert_with(HashMap::new).insert(path.clone(), draft.clone());
    send(Job::Keep(path, draft));
}

fn send(job: Job) {
    let mut writer = WRITER.lock().unwrap_or_else(PoisonError::into_inner);
    let (jobs, _) = writer.get_or_insert_with(|| {
        let (jobs, inbox) = channel();
        let (ended, stopped) = channel::<()>();
        std::thread::spawn(move || {
            write_until_closed(&inbox);
            drop(ended);
        });
        (jobs, stopped)
    });
    let _ = jobs.send(job);
}

/// Writes every draft still waiting and stops the writer, as the app quits.
pub fn finish() {
    let writer = WRITER.lock().unwrap_or_else(PoisonError::into_inner).take();
    if let Some((jobs, stopped)) = writer {
        drop(jobs);
        if stopped.recv_timeout(FINISH) == Err(RecvTimeoutError::Timeout) {
            tracing::warn!("the drafts did not reach the disk within {FINISH:?} of the quit");
        }
    }
}

/// Waits until every draft kept so far is on disk.
#[cfg(test)]
pub fn flush() {
    let (done, finished) = channel();
    send(Job::Flush(done));
    let _ = finished.recv();
}

fn write_until_closed(inbox: &Receiver<Job>) {
    let mut waiting = Waiting::default();
    loop {
        let job = match waiting.next_due() {
            Some(due) => inbox.recv_timeout(due.saturating_duration_since(Instant::now())),
            None => inbox.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };
        match job {
            Ok(Job::Keep(path, draft)) => waiting.put(path, draft, Instant::now()),
            #[cfg(test)]
            Ok(Job::Flush(done)) => {
                write_all(waiting.take_all());
                let _ = done.send(());
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                write_all(waiting.take_all());
                return;
            }
        }
        write_all(waiting.take_due(Instant::now()));
    }
}

fn write_all(drafts: Vec<(PathBuf, Draft)>) {
    for (path, draft) in drafts {
        if let Err(error) = write(&path, &draft) {
            tracing::warn!("cannot keep the draft in {}: {error}", path.display());
        }
    }
}

fn write(path: &Path, draft: &Draft) -> std::io::Result<()> {
    if draft.is_empty() {
        return match std::fs::remove_file(path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            done => done,
        };
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    crate::persist::write_atomic(path, serde_json::to_vec(draft).expect("a draft encodes as JSON"))
}

/// The newest draft of each file not yet written, and when it is due.
#[derive(Default)]
struct Waiting(BTreeMap<PathBuf, (Draft, Instant)>);

impl Waiting {
    /// A newer draft takes the place of the waiting one and keeps its time, so typing never puts the write off. An
    /// empty draft is due at once: the message went, and it must not come back after a kill.
    fn put(&mut self, path: PathBuf, draft: Draft, now: Instant) {
        let due = if draft.is_empty() { now } else { self.0.get(&path).map_or(now + WAIT, |(_, due)| *due) };
        self.0.insert(path, (draft, due));
    }

    fn next_due(&self) -> Option<Instant> {
        self.0.values().map(|(_, due)| *due).min()
    }

    fn take_due(&mut self, now: Instant) -> Vec<(PathBuf, Draft)> {
        let due: Vec<PathBuf> = self.0.iter().filter(|(_, (_, at))| *at <= now).map(|(path, _)| path.clone()).collect();
        due.into_iter().filter_map(|path| self.0.remove(&path).map(|(draft, _)| (path, draft))).collect()
    }

    fn take_all(&mut self) -> Vec<(PathBuf, Draft)> {
        std::mem::take(&mut self.0).into_iter().map(|(path, (draft, _))| (path, draft)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::{Draft, WAIT, Waiting, file_name, load, write};
    use std::path::PathBuf;
    use std::time::Instant;

    fn draft(text: &str) -> Draft {
        Draft { text: text.to_owned(), ..Draft::default() }
    }

    #[test]
    fn each_conversation_has_its_own_safe_file_name() {
        assert_eq!(file_name("s-1a2b", "claude"), "s-1a2b+claude.json");
        assert_eq!(file_name("box/s-1", "My Agent"), "box%2Fs-1+%4Dy%20%41gent.json", "a machine's slash and a capital are escaped");
        assert_ne!(file_name("s-1", "a+b"), file_name("s-1+a", "b"));
        assert_ne!(file_name("s-1", "A"), file_name("s-1", "a"), "a Mac's disk would take these for one file");
    }

    #[test]
    fn a_burst_of_keys_writes_once_and_steady_typing_still_writes() {
        let (mut waiting, start, file) = (Waiting::default(), Instant::now(), PathBuf::from("d.json"));
        waiting.put(file.clone(), draft("h"), start);
        waiting.put(file.clone(), draft("hello"), start + WAIT / 2);
        assert!(waiting.take_due(start + WAIT / 2).is_empty(), "nothing is due yet");
        assert_eq!(waiting.next_due(), Some(start + WAIT), "the newer key does not put the write off");
        assert_eq!(waiting.take_due(start + WAIT), vec![(file, draft("hello"))], "the newest text goes, once");
        assert_eq!(waiting.next_due(), None);
    }

    #[test]
    fn an_emptied_composer_is_written_at_once() {
        let (mut waiting, start, file) = (Waiting::default(), Instant::now(), PathBuf::from("d.json"));
        waiting.put(file.clone(), draft("sent soon"), start);
        waiting.put(file.clone(), Draft::default(), start);
        assert_eq!(waiting.take_due(start), vec![(file, Draft::default())]);
    }

    #[test]
    fn a_draft_with_files_survives_the_disk_and_an_empty_one_removes_its_file() {
        let dir = crate::mods::test_app_dir().join("draft-disk");
        let file = dir.join(file_name("s-disk", "claude"));
        let kept =
            Draft { text: "half a thought".to_owned(), files: vec![PathBuf::from("/tmp/shot.png")], quotes: vec![super::Quote { text: "the cache is stale".to_owned(), comment: "why?".to_owned() }] };
        write(&file, &kept).unwrap();
        assert_eq!(load(&file), kept);
        write(&file, &draft("  ")).unwrap();
        assert!(!file.exists(), "a blank draft leaves no file");
        write(&file, &Draft::default()).unwrap();
        assert_eq!(load(&dir.join("none.json")), Draft::default(), "no file is no draft");
    }
}
