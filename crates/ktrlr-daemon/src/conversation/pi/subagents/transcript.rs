//! The transcript of a subagent: the session file pi keeps for it. pi-subagents puts it in a folder beside the file of the conversation
//! that started it, and another extension can name one.

use std::fs::File;
use std::io::{self, BufRead, BufReader, Read as _, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use ktrlr_ops::agent::conversation::Item;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{background, text};
use crate::conversation::{Transcript, adapter, pi, record_time, store};
use crate::platform;

/// How much of the end of a file is read. A child at work is read again every two seconds.
const MAX_READ: u64 = 8 * 1024 * 1024;
/// pi's first line holds an id, a time and two paths.
const MAX_HEADER: u64 = 64 * 1024;
const MAX_PATH: usize = 4096;

const OUTSIDE: &str = "The transcript is not in pi's sessions folder, so ktrlr does not open it.";
const ITSELF: &str = "The transcript that the extension named is this conversation.";
const NO_FILE: &str = "The transcript is not a file of yours.";
const NO_SESSION: &str = "The file is not a pi session.";
const UNREADABLE: &str = "The transcript cannot be read.";

/// What is known of where a subagent's transcript is.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct Source {
    /// The file, as the extension named it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) file: Option<PathBuf>,
    /// Its run, from which the package builds the path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) run: Option<String>,
}

pub(crate) struct Ask<'a> {
    /// The file of the conversation that started the subagent.
    pub(in crate::conversation) conversation: Option<&'a Path>,
    /// pi's sessions folder.
    pub(in crate::conversation) sessions: &'a Path,
    pub(in crate::conversation) at_work: bool,
    pub(in crate::conversation) limit: usize,
}

#[derive(Debug)]
pub(crate) struct Read {
    pub(in crate::conversation) items: Vec<Item>,
    /// Older items are left out.
    pub(in crate::conversation) truncated: bool,
}

#[derive(Debug, PartialEq)]
pub(crate) enum Refusal {
    NotThere,
    Invalid(&'static str),
}

impl Source {
    /// The file that `value` names, when it names one.
    pub(super) fn named(value: &Value) -> Option<PathBuf> {
        text(value).filter(|path| path.len() <= MAX_PATH).map(PathBuf::from)
    }

    pub(super) fn of(file: &Value, run: Option<&str>) -> Source {
        Source { file: Source::named(file), run: run.map(str::to_owned) }
    }

    /// Reads the newest items. An extension names the file, so only a pi session in pi's own folder counts, wherever the symlinks on
    /// the way lead. The run's own file is found without a name too: the one that named it can be gone.
    pub(in crate::conversation) fn read(&self, ask: &Ask) -> Result<Read, Refusal> {
        let named = self.file.as_deref().map(|file| open(file, ask));
        let found = match named {
            None | Some(Err(Refusal::NotThere)) => self.built(ask.conversation).ok_or(Refusal::NotThere).and_then(|file| open(&file, ask)),
            Some(found) => found,
        };
        found.and_then(|(file, started)| tail(file, started, ask).map_err(|_| Refusal::Invalid(UNREADABLE)))
    }

    /// Where pi-subagents 0.90.0 puts the session of this run.
    fn built(&self, conversation: Option<&Path>) -> Option<PathBuf> {
        let run = self.run.as_deref().filter(|run| !run.is_empty() && run.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-'))?;
        let children = conversation?.with_extension("");
        let file = children.join(run).join("run-0/session.jsonl");
        if file.symlink_metadata().is_ok() {
            return Some(file);
        }
        let forks = std::fs::read_dir(children.join("forks").join(run)).ok()?;
        store::written_last(forks.flatten().map(|entry| entry.path()).filter(|path| path.extension().is_some_and(|extension| extension == "jsonl")))
    }
}

/// Opens `file` when it is a session this may show. Answers it with the time of its first line.
fn open(file: &Path, ask: &Ask) -> Result<(File, Option<u64>), Refusal> {
    let missing = |error: io::Error| if error.kind() == io::ErrorKind::NotFound { Refusal::NotThere } else { Refusal::Invalid(UNREADABLE) };
    if !file.is_absolute() {
        return Err(Refusal::Invalid(OUTSIDE));
    }
    let sessions = dunce::canonicalize(ask.sessions).map_err(missing)?;
    let real = dunce::canonicalize(file).map_err(missing)?;
    if !real.starts_with(&sessions) {
        return Err(Refusal::Invalid(OUTSIDE));
    }
    if ask.conversation.and_then(|own| dunce::canonicalize(own).ok()).is_some_and(|own| own == real) {
        return Err(Refusal::Invalid(ITSELF));
    }
    let is_ours = |meta: &std::fs::Metadata| meta.is_file() && platform::is_own(meta);
    // Before the open too: that of a named pipe would wait for a writer.
    if !is_ours(&real.symlink_metadata().map_err(missing)?) {
        return Err(Refusal::Invalid(NO_FILE));
    }
    let mut opened = File::open(&real).map_err(missing)?;
    if !is_ours(&opened.metadata().map_err(missing)?) {
        return Err(Refusal::Invalid(NO_FILE));
    }
    let mut first = Vec::new();
    BufReader::new(opened.by_ref().take(MAX_HEADER)).read_until(b'\n', &mut first).map_err(missing)?;
    let header: Value = serde_json::from_slice(&first).unwrap_or_default();
    if header["type"] != "session" {
        return Err(Refusal::Invalid(NO_SESSION));
    }
    Ok((opened, record_time(&header)))
}

/// The last items of `file`. A fork starts with a copy of the conversation it came from, whose entries keep their times, so
/// those from before the session `started` are not its own.
fn tail(mut file: File, started: Option<u64>, ask: &Ask) -> io::Result<Read> {
    let skipped = file.metadata()?.len().saturating_sub(MAX_READ);
    file.seek(SeekFrom::Start(skipped))?;
    let mut bytes = Vec::new();
    file.take(MAX_READ).read_to_end(&mut bytes)?;
    if skipped > 0 {
        let whole = bytes.iter().position(|byte| *byte == b'\n').map_or(bytes.len(), |end| end + 1);
        bytes.drain(..whole);
    }
    let (mut entries, _) = store::json_lines(&String::from_utf8_lossy(&bytes));
    let is_own = |entry: &Value| record_time(entry).zip(started).is_none_or(|(at, started)| at >= started);
    let cut_own = skipped > 0 && entries.first().is_none_or(is_own);
    entries.retain(is_own);
    let mut read: Transcript = if ask.at_work { pi::load_at_work(entries) } else { pi::load_entries(entries) };
    background::look_up(&mut read);
    let left_out = read.items.len().saturating_sub(ask.limit);
    let mut items = read.items.split_off(left_out);
    for item in &mut items {
        adapter::set_tool_kind(&pi::Adapter, item);
        // Only the conversation's own images can be asked for.
        item.images.iter_mut().for_each(|image| image.available = false);
    }
    Ok(Read { items, truncated: cut_own || left_out > 0 })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ktrlr_ops::agent::conversation::{ItemKind, ToolStatus};

    const CHILD: &str = include_str!("../../fixtures/pi-subagent-child.jsonl");
    const FORK: &str = include_str!("../../fixtures/pi-subagent-fork.jsonl");

    /// pi's sessions folder with one conversation, and a folder beside it that is not pi's.
    struct Lab {
        dir: tempfile::TempDir,
        sessions: PathBuf,
    }

    impl Lab {
        fn new() -> Lab {
            let dir = tempfile::tempdir().unwrap();
            let lab = Lab { sessions: dir.path().join("sessions"), dir };
            lab.put(&lab.conversation(), CHILD);
            lab
        }

        fn conversation(&self) -> PathBuf {
            self.sessions.join("--work--/2026-12-25T09-14-46-143Z_c1.jsonl")
        }

        /// Where the package puts what belongs to run "r1".
        fn run(&self) -> PathBuf {
            self.sessions.join("--work--/2026-12-25T09-14-46-143Z_c1/r1/run-0")
        }

        fn outside(&self) -> PathBuf {
            self.dir.path().join("elsewhere")
        }

        fn put(&self, path: &Path, text: &str) {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }

        fn read_as(&self, source: &Source, at_work: bool, limit: usize) -> Result<Read, Refusal> {
            source.read(&Ask { conversation: Some(&self.conversation()), sessions: &self.sessions, at_work, limit })
        }

        fn read(&self, source: &Source) -> Result<Read, Refusal> {
            self.read_as(source, false, 100)
        }

        fn refused(&self, source: &Source) {
            match self.read(source) {
                Err(Refusal::Invalid(why)) => assert!(!why.contains('/') && !why.contains(".jsonl"), "it names a path: {why}"),
                other => panic!("{source:?}: {other:?}"),
            }
        }
    }

    fn named(file: impl Into<PathBuf>) -> Source {
        Source { file: Some(file.into()), run: None }
    }

    fn built() -> Source {
        Source { file: None, run: Some("r1".to_owned()) }
    }

    fn texts(read: &Read) -> Vec<&str> {
        read.items.iter().map(|item| item.text.as_str()).filter(|text| !text.is_empty()).collect()
    }

    #[test]
    fn a_child_is_read_by_the_path_a_source_named_or_the_one_its_run_builds() {
        let lab = Lab::new();
        let file = lab.run().join("session.jsonl");
        lab.put(&file, CHILD);
        for source in [named(&file), built(), Source { file: Some(lab.run().join("gone.jsonl")), ..built() }] {
            let read = lab.read(&source).unwrap();
            assert!(texts(&read)[0].starts_with("Task: ") && !read.truncated, "{source:?}: {read:?}");
        }
    }

    #[test]
    fn a_file_that_is_not_a_transcript_in_pis_folder_is_refused() {
        let lab = Lab::new();
        let outside = lab.outside().join("session.jsonl");
        lab.put(&outside, CHILD);
        lab.refused(&named(&outside));
        lab.refused(&named(lab.sessions.join("../elsewhere/session.jsonl")));
        lab.refused(&named("sessions/session.jsonl"));
        lab.refused(&named(lab.conversation()));
        std::fs::create_dir_all(lab.run()).unwrap();
        lab.refused(&named(lab.run()));
        let plain = lab.run().join("plain.jsonl");
        for text in ["", "a note\n", "{\"type\":\"message\"}\n"] {
            lab.put(&plain, text);
            lab.refused(&named(&plain));
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_out_of_pis_folder_is_refused_and_one_that_leads_to_the_folder_is_not() {
        let lab = Lab::new();
        let outside = lab.outside().join("run-0/session.jsonl");
        lab.put(&outside, CHILD);
        let file = lab.run().join("session.jsonl");
        std::fs::create_dir_all(lab.run()).unwrap();
        std::os::unix::fs::symlink(&outside, &file).unwrap();
        lab.refused(&named(&file));
        lab.refused(&built());

        std::fs::remove_file(&file).unwrap();
        std::fs::remove_dir(lab.run()).unwrap();
        std::os::unix::fs::symlink(lab.outside().join("run-0"), lab.run()).unwrap();
        lab.refused(&named(&file));
        lab.refused(&built());

        std::fs::remove_file(lab.run()).unwrap();
        lab.put(&file, CHILD);
        let door = lab.dir.path().join("door");
        std::os::unix::fs::symlink(&lab.sessions, &door).unwrap();
        for source in [named(&file), named(door.join(file.strip_prefix(&lab.sessions).unwrap())), built()] {
            source.read(&Ask { conversation: Some(&lab.conversation()), sessions: &door, at_work: false, limit: 100 }).unwrap();
        }
    }

    #[test]
    fn a_run_id_that_is_a_path_builds_none() {
        let lab = Lab::new();
        lab.put(&lab.sessions.join("--work--/run-0/session.jsonl"), CHILD);
        // Without the folder a path through ".." leads nowhere, whatever the check does.
        std::fs::create_dir_all(lab.run()).unwrap();
        let run = |id: &str| Source { file: None, run: Some(id.to_owned()) };
        for id in ["..", "../r1", "r1/../..", ""] {
            assert_eq!(lab.read(&run(id)).unwrap_err(), Refusal::NotThere, "{id}");
        }
    }

    #[test]
    fn a_fork_shows_its_own_messages_and_none_of_the_conversation_it_started_from() {
        let lab = Lab::new();
        lab.put(&lab.sessions.join("--work--/2026-12-25T09-14-46-143Z_c1/forks/r1/2026-12-25T09-14-53-692Z_f1.jsonl"), FORK);
        let read = lab.read(&built()).unwrap();
        assert!(texts(&read)[0].starts_with("Task: You are a delegated subagent"), "{read:?}");
        assert!(!texts(&read).iter().any(|text| text.contains("plum")), "{read:?}");
        assert_eq!(read.items.iter().filter(|item| item.kind == ItemKind::Tool).count(), 1);
        assert!(!read.truncated, "what the parent said is not missing");
    }

    #[test]
    fn the_last_call_of_a_child_at_work_runs_and_that_of_an_ended_one_does_not() {
        let lab = Lab::new();
        let until_the_call: String = CHILD.lines().take_while(|line| !line.contains("\"toolResult\"")).map(|line| format!("{line}\n")).collect();
        let half = "{\"type\":\"message\",\"id\":\"x";
        lab.put(&lab.run().join("session.jsonl"), &format!("{until_the_call}{half}"));
        let last = |at_work| lab.read_as(&built(), at_work, 100).unwrap().items.last().and_then(|item| item.tool.clone()).unwrap().status;
        assert_eq!((last(true), last(false)), (ToolStatus::Running, ToolStatus::Done));
    }

    #[test]
    fn a_long_transcript_gives_its_last_items_and_says_that_older_ones_are_missing() {
        let lab = Lab::new();
        let mut text = CHILD.lines().next().unwrap().to_owned() + "\n";
        let mut parent = serde_json::Value::Null;
        for n in 0..12 {
            let id = format!("e{n}");
            let content = format!("message {n} {}", "x".repeat(1_000_000));
            text += &serde_json::json!({"type": "message", "id": id, "parentId": parent, "timestamp": "2026-12-25T10:00:00.000Z", "message": {"role": "user", "content": content, "timestamp": n}})
                .to_string();
            text += "\n";
            parent = id.into();
        }
        lab.put(&lab.run().join("session.jsonl"), &text);
        let read = lab.read(&built()).unwrap();
        assert!(read.truncated && read.items.len() < 9 && read.items.last().unwrap().text.starts_with("message 11 "), "{} items", read.items.len());
        let two = lab.read_as(&built(), false, 2).unwrap();
        assert!(two.truncated && two.items.len() == 2 && two.items[0].text.starts_with("message 10 "));
    }

    #[test]
    fn a_long_copy_of_the_parent_in_a_fork_is_not_missing_from_its_transcript() {
        let lab = Lab::new();
        let header = serde_json::json!({"type": "session", "version": 3, "id": "f", "timestamp": "2026-12-25T10:00:00.000Z", "cwd": "/w"});
        let entry = |id: String, parent: serde_json::Value, at: &str, content: String| {
            serde_json::json!({"type": "message", "id": id, "parentId": parent, "timestamp": at, "message": {"role": "user", "content": content, "timestamp": 1}}).to_string() + "\n"
        };
        let mut text = header.to_string() + "\n";
        let mut parent = serde_json::Value::Null;
        for n in 0..9 {
            text += &entry(format!("p{n}"), parent, "2026-12-25T09:00:00.000Z", "x".repeat(1_000_000));
            parent = format!("p{n}").into();
        }
        text += &entry("own".to_owned(), parent, "2026-12-25T10:00:01.000Z", "Task: mine".to_owned());
        lab.put(&lab.run().join("session.jsonl"), &text);
        let read = lab.read(&built()).unwrap();
        assert_eq!(texts(&read), ["Task: mine"]);
        assert!(!read.truncated, "only the parent's copy was cut");
    }

    #[test]
    fn an_image_of_a_transcript_is_not_available() {
        let lab = Lab::new();
        let header = CHILD.lines().next().unwrap();
        let message = serde_json::json!({"type": "message", "id": "a", "parentId": null, "timestamp": "2026-12-25T10:00:00.000Z", "message": {"role": "user", "content": [{"type": "image", "data": "AAAA", "mimeType": "image/png"}], "timestamp": 1}});
        lab.put(&lab.run().join("session.jsonl"), &format!("{header}\n{message}\n"));
        let read = lab.read(&built()).unwrap();
        let available: Vec<bool> = read.items.iter().flat_map(|item| &item.images).map(|image| image.available).collect();
        assert_eq!(available, [false]);
    }
}
