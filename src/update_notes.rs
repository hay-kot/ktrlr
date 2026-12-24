//! Cumulative release notes and this launch's update range. Reading notes never
//! changes the last successful version; only expanded spotlights are recorded.
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct Note {
    pub version: String,
    pub date: String,
    pub items: Vec<Item>,
    pub spotlight: bool,
    /// A stable release's merged entry (`stable-<version>.md`): the dev releases it covers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stable: Option<Stable>,
    /// On a stable entry, the notes of the dev releases it covers that this build knows, newest
    /// first, for the disclosure under it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dev: Vec<Note>,
}

/// What `<!-- stable since <last>: <versions> -->` (or `<!-- stable first: <version> -->`) says,
/// as `scripts/changelog.ts` `stableNotes` writes it.
#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
pub struct Stable {
    /// The stable before this one; none for the first.
    pub since: Option<String>,
    /// The dev versions merged into this entry, oldest first.
    pub covers: Vec<String>,
}

fn stable_comment(line: &str) -> Option<Stable> {
    let (head, versions) = line.strip_prefix("<!-- stable ")?.strip_suffix("-->")?.split_once(':')?;
    let since = match head.trim() {
        "first" => None,
        head => Some(head.strip_prefix("since ")?.trim().to_owned()),
    };
    Some(Stable { since, covers: versions.split_whitespace().map(str::to_owned).collect() })
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct Item {
    /// The area the item touches: the `###` heading above its kind (Plugins, Cloud). Empty in releases before
    /// v0.1.176, whose kinds are `###` with no area.
    #[serde(default)]
    pub area: String,
    /// The item's kind (Features, Fixes, Improvements): its `####` heading, or the `###` one in older releases; empty
    /// before any.
    pub section: String,
    /// The item as Markdown, with its indented lines (a nested list, a second paragraph).
    pub markdown: String,
    /// A leading `[CLI only]`, `[Backend only]` or `[UI coming]`, without its brackets: the app
    /// shows it as a badge, never as text.
    pub marker: Option<String>,
    pub fixed: bool,
    pub media: Vec<Media>,
}

/// What the release gate may put in front of an item with no UI yet (`scripts/release`).
const MARKERS: [&str; 3] = ["CLI only", "Backend only", "UI coming"];

/// Splits a leading known marker off an item's text.
fn marker(text: &str) -> (Option<String>, &str) {
    for marker in MARKERS {
        if let Some(rest) = text.strip_prefix('[').and_then(|t| t.strip_prefix(marker)).and_then(|t| t.strip_prefix(']')) {
            return (Some(marker.to_owned()), rest.trim_start());
        }
    }
    (None, text)
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct Media {
    pub path: String,
    pub width: u32,
    pub height: u32,
}

pub fn parse(text: &str) -> Vec<Note> {
    parse_for_os(text, std::env::consts::OS)
}

fn parse_for_os(text: &str, os: &str) -> Vec<Note> {
    let mut notes: Vec<Note> = Vec::new();
    let mut fixed = false;
    let mut area = String::new();
    let mut section = String::new();
    let mut item_visible = true;
    // Indented lines after an item belong to it; a blank line between them is kept once one follows.
    let mut in_item = false;
    let mut blank = false;
    let applies = |platforms: &str| platforms.trim().is_empty() || platforms.split_whitespace().any(|platform| platform == os);
    let mut lines = text.lines().peekable();
    while let Some(raw) = lines.next() {
        let line = raw.trim();
        let indented = raw.starts_with([' ', '\t']) && !line.is_empty();
        if line.is_empty() {
            blank = in_item;
            continue;
        }
        if in_item && indented && !line.starts_with("<!--") && !line.starts_with("![") {
            if item_visible && let Some(item) = notes.last_mut().and_then(|n| n.items.last_mut()) {
                let dedented = raw.strip_prefix("  ").or_else(|| raw.strip_prefix('\t')).unwrap_or(raw);
                item.markdown.push_str(if blank { "\n\n" } else { "\n" });
                item.markdown.push_str(dedented.trim_end());
            }
            blank = false;
            continue;
        }
        blank = false;
        if !line.starts_with("<!--") && !line.starts_with("![") {
            in_item = false;
        }
        if let Some(heading) = line.strip_prefix("## [") {
            if let Some((version, date)) = heading.split_once("] - ") {
                notes.push(Note { version: version.into(), date: date.into(), ..Note::default() });
                fixed = false;
                area.clear();
                section.clear();
            }
        } else if let Some(note) = notes.last_mut() {
            if let Some(platforms) = line.strip_prefix("<!-- spotlight ").and_then(|s| s.strip_suffix("-->")) {
                note.spotlight |= applies(platforms);
            } else if let Some(stable) = stable_comment(line) {
                note.stable = Some(stable);
            } else if let Some(heading) = line.strip_prefix("#### ").or_else(|| line.strip_prefix("### ").filter(|_| !opens_area(lines.clone()))) {
                fixed = matches!(heading.trim(), "Fixes" | "Fixed");
                section = if fixed { "Fixes".to_owned() } else { heading.trim().to_owned() };
            } else if let Some(heading) = line.strip_prefix("### ") {
                area = heading.trim().to_owned();
                fixed = false;
                section.clear();
            } else if let Some(url) = line.strip_prefix("![").and_then(|s| s.split_once("](")).and_then(|(_, s)| s.strip_suffix(')')) {
                if item_visible
                    && url.starts_with("https://")
                    && let Some(item) = note.items.last_mut()
                {
                    item.media.push(Media { path: url.into(), ..Media::default() });
                }
            } else if let Some(text) = line.strip_prefix("- ") {
                in_item = true;
                item_visible = lines.peek().map(|line| line.trim()).and_then(|line| line.strip_prefix("<!-- only ")).and_then(|line| line.strip_suffix("-->")).is_none_or(applies);
                if !item_visible {
                    continue;
                }
                let (marker, text) = marker(text);
                note.items.push(Item { area: area.clone(), section: section.clone(), markdown: text.into(), marker, fixed, ..Item::default() });
            }
        }
    }
    notes
}

/// Whether the `###` heading just read is an area: the next line with text is a `####` kind under it. Without one it is
/// a kind itself, as in releases before v0.1.176.
fn opens_area<'a>(rest: impl Iterator<Item = &'a str>) -> bool {
    rest.map(str::trim).find(|line| !line.is_empty()).is_some_and(|line| line.starts_with("#### "))
}

#[derive(Default, Deserialize, Serialize)]
struct Record {
    last_run: Option<String>,
    #[serde(default)]
    presented: Vec<String>,
}

struct Launch {
    record: Record,
    previous: Option<String>,
    running: String,
    changed: bool,
}

impl Launch {
    fn new(mut record: Record, running: &str, first_install: bool) -> Self {
        let previous = record.last_run.clone();
        let changed = !first_install && previous.as_deref().is_none_or(|v| crate::update::newer(running, v));
        record.last_run = Some(running.into());
        Self { record, previous, running: running.into(), changed }
    }

    fn range(&self, notes: &[Note], target: Option<&str>) -> Vec<Note> {
        let (lower, upper) = match target {
            Some(target) => (Some(self.running.as_str()), target),
            None if self.previous.as_deref().is_some_and(|v| crate::update::newer(v, &self.running)) => return Vec::new(),
            // Since the last version that ran; with nothing new, this version's own notes.
            None => (self.previous.as_deref().filter(|v| crate::update::newer(&self.running, v)), self.running.as_str()),
        };
        notes.iter().filter(|n| !crate::update::newer(&n.version, upper) && lower.map_or(n.version == upper, |lower| crate::update::newer(&n.version, lower))).cloned().collect()
    }
}

static LAUNCH: Mutex<Option<Launch>> = Mutex::new(None);
static FETCHED: Mutex<Option<Vec<Note>>> = Mutex::new(None);
static STABLE: Mutex<Option<Vec<Note>>> = Mutex::new(None);
static MEDIA: LazyLock<Mutex<MediaCache>> = LazyLock::new(|| Mutex::new(MediaCache::default()));
/// This build's own notes. The window asks for its status several times a second, so they are parsed once.
static BUILT_IN: LazyLock<Vec<Note>> = LazyLock::new(|| parse(include_str!("../CHANGELOG.md")));
/// What `shown` made for each channel, until a fetch brings other notes.
static SHOWN: Mutex<Vec<(crate::settings::UpdateChannel, Arc<Vec<Note>>)>> = Mutex::new(Vec::new());

fn path(name: &str) -> std::path::PathBuf {
    crate::mods::app_dir().join(name)
}

fn save(record: &Record) {
    let result = serde_json::to_vec_pretty(record).map_err(std::io::Error::other).and_then(|bytes| {
        std::fs::create_dir_all(crate::mods::app_dir())?;
        let file = path("update-notes.json");
        let temp = file.with_extension("json.new");
        std::fs::write(&temp, bytes)?;
        std::fs::rename(temp, file)
    });
    if let Err(e) = result {
        tracing::warn!("update notes state: {e}");
    }
}

/// Called once the live window has connected and synchronized successfully.
pub fn started(first_install: bool) {
    // Test windows aren't launches: a spotlight release would open What's new over every one.
    if cfg!(test) {
        return;
    }
    let mut launch = LAUNCH.lock().unwrap();
    if launch.is_some() {
        return;
    }
    let record = std::fs::read(path("update-notes.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    let state = Launch::new(record, env!("CARGO_PKG_VERSION"), first_install);
    save(&state.record);
    *launch = Some(state);
    std::thread::spawn(|| fetch_media(&all()));
}

pub fn cache(text: &str) {
    let notes = parse(text);
    if notes.is_empty() {
        return;
    }
    *FETCHED.lock().unwrap() = Some(notes.clone());
    forget_shown();
    std::thread::spawn(move || fetch_media(&notes));
    if let Err(e) = std::fs::write(path("update-notes-cache.md"), text) {
        tracing::warn!("update notes cache: {e}");
    }
}

pub fn has(version: &str) -> bool {
    all().iter().any(|note| note.version == version)
}

/// Keeps a fetched `stable-<version>.md`. Each holds one entry, so the cache file is the entries
/// one after another.
pub fn cache_stable(text: &str) {
    let fetched: Vec<Note> = parse(text).into_iter().filter(|note| note.stable.is_some()).collect();
    if fetched.is_empty() {
        return;
    }
    let mut known = stable_notes();
    if fetched.iter().all(|note| known.iter().any(|k| k.version == note.version)) {
        return;
    }
    let new: Vec<Note> = fetched.into_iter().filter(|note| !known.iter().any(|k| k.version == note.version)).collect();
    known.extend(new);
    std::thread::spawn({
        let notes = known.clone();
        move || fetch_media(&notes)
    });
    *STABLE.lock().unwrap() = Some(known);
    forget_shown();
    let file = path("update-notes-stable.md");
    let previous = std::fs::read_to_string(&file).unwrap_or_default();
    let joined = if previous.trim().is_empty() { text.to_owned() } else { format!("{}\n\n{text}", previous.trim_end()) };
    if let Err(e) = std::fs::write(file, joined) {
        tracing::warn!("stable notes cache: {e}");
    }
}

pub fn has_stable(version: &str) -> bool {
    stable_notes().iter().any(|note| note.version == version)
}

fn stable_notes() -> Vec<Note> {
    STABLE.lock().unwrap().get_or_insert_with(|| std::fs::read_to_string(path("update-notes-stable.md")).map(|s| parse(&s)).unwrap_or_default()).clone()
}

/// The notes as the channel shows them. Dev: one entry per release. Stable: each stable's merged
/// entry in place of the dev releases it covers, which ride along under it. A dev release no
/// stable entry covers keeps its own entry (an older release, or a stable whose notes never came),
/// except one past the running build: on stable it is not coming.
fn for_channel(dev: Vec<Note>, stable: &[Note], channel: crate::settings::UpdateChannel, running: &str) -> Vec<Note> {
    if channel == crate::settings::UpdateChannel::Dev {
        return dev;
    }
    let covers = |note: &Note, version: &str| note.stable.as_ref().is_some_and(|s| s.covers.iter().any(|v| v == version));
    let mut shown: Vec<Note> = stable.iter().map(|entry| Note { dev: dev.iter().filter(|note| covers(entry, &note.version)).cloned().collect(), ..entry.clone() }).collect();
    shown.extend(dev.into_iter().filter(|note| !stable.iter().any(|entry| covers(entry, &note.version)) && !crate::update::newer(&note.version, running)));
    newest_first(&mut shown);
    shown
}

fn newest_first(notes: &mut [Note]) {
    notes.sort_by(|a, b| {
        if crate::update::newer(&a.version, &b.version) {
            std::cmp::Ordering::Less
        } else if crate::update::newer(&b.version, &a.version) {
            std::cmp::Ordering::Greater
        } else {
            std::cmp::Ordering::Equal
        }
    });
}

fn shown(channel: crate::settings::UpdateChannel) -> Arc<Vec<Note>> {
    // Held while the notes are put together, so a fetch that lands meanwhile drops them right after.
    let mut held = SHOWN.lock().unwrap();
    if let Some((_, notes)) = held.iter().find(|(of, _)| *of == channel) {
        return notes.clone();
    }
    let notes = Arc::new(for_channel(all(), &stable_notes(), channel, env!("CARGO_PKG_VERSION")));
    held.push((channel, notes.clone()));
    notes
}

fn forget_shown() {
    SHOWN.lock().unwrap().clear();
}

fn all() -> Vec<Note> {
    let mut notes = BUILT_IN.clone();
    let fetched = FETCHED.lock().unwrap().get_or_insert_with(|| std::fs::read_to_string(path("update-notes-cache.md")).map(|s| parse(&s)).unwrap_or_default()).clone();
    // The running binary's curated notes win over cached copies of its releases.
    for note in fetched {
        if !notes.iter().any(|n| n.version == note.version) {
            notes.push(note);
        }
    }
    newest_first(&mut notes);
    notes
}

fn media_path(url: &str) -> std::path::PathBuf {
    let preview = std::env::var_os("KTRLR_NOTES_MEDIA_DIR").is_some() && local_media_path(url, std::path::Path::new("")).is_some();
    path(if preview { "update-notes-preview" } else { "update-notes-media" }).join(crate::update::sha256(url.as_bytes()))
}

/// A release clip's URL is `https://<host>/<version>/<scene>.webp`, on whatever host the release uses: the preview maps it to
/// `<dir>/<version>/<scene>.webp`.
fn local_media_path(url: &str, dir: &std::path::Path) -> Option<std::path::PathBuf> {
    let (_host, key) = url.strip_prefix("https://")?.split_once('/')?;
    let parts: Vec<_> = key.split('/').collect();
    if parts.len() != 2 || parts.iter().any(|p| p.is_empty() || *p == "." || *p == ".." || !p.bytes().all(|b| b.is_ascii_alphanumeric() || b".-_".contains(&b))) {
        return None;
    }
    Some(dir.join(key))
}

fn preview_media(url: &str) -> bool {
    let Some(dir) = std::env::var_os("KTRLR_NOTES_MEDIA_DIR") else { return false };
    let Some(local) = local_media_path(url, std::path::Path::new(&dir)) else { return false };
    let file = media_path(url);
    let _ = std::fs::create_dir_all(path("update-notes-preview"));
    let temp = file.with_extension(format!("{:?}.new", std::thread::current().id()));
    if std::fs::copy(local, &temp).and_then(|_| std::fs::rename(&temp, &file)).is_err() {
        let _ = std::fs::remove_file(temp);
        // A missing preview must not silently display an old downloaded clip.
        let _ = std::fs::remove_file(file);
    }
    true
}

fn fetch_media(notes: &[Note]) {
    let dir = path("update-notes-media");
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    for media in notes.iter().flat_map(|n| &n.items).flat_map(|item| &item.media) {
        let url = &media.path;
        if preview_media(url) {
            continue;
        }
        let file = media_path(url);
        if file.is_file() {
            continue;
        }
        // The same URL may be in both the startup and newly fetched feed.
        let temp = file.with_extension(format!("{:?}.new", std::thread::current().id()));
        let result = crate::spawn::output(
            crate::spawn::command(crate::update::system("curl"))
                .args(crate::update::HTTPS_REDIRECTS)
                .args(["-fsSL", "--max-time", "30", "--max-filesize", "16777216", "-o"])
                .arg(&temp)
                .arg(url)
                .stdin(std::process::Stdio::null()),
        );
        if result.is_ok_and(|out| out.status.success()) && std::fs::rename(&temp, &file).is_ok() {
            MEDIA.lock().unwrap().0.remove(&file);
        }
        let _ = std::fs::remove_file(temp);
    }
}

fn cached_media(file: &std::path::Path, root: &std::path::Path) -> Option<Media> {
    let (width, height) = image::ImageReader::open(file).ok()?.with_guessed_format().ok()?.into_dimensions().ok()?;
    if width == 0 || height == 0 {
        return None;
    }
    Some(Media { path: file.strip_prefix(root).ok()?.to_string_lossy().into_owned(), width, height })
}

#[derive(Default)]
struct MediaCache(HashMap<PathBuf, Option<Media>>);

impl MediaCache {
    fn get(&mut self, file: &Path, root: &Path) -> Option<Media> {
        self.0.entry(file.to_owned()).or_insert_with(|| cached_media(file, root)).clone()
    }
}

pub fn notes(target: Option<&str>) -> Vec<Note> {
    let notes = shown(crate::update::picked_channel());
    let range = LAUNCH.lock().unwrap().as_ref().map(|l| l.range(&notes, target)).unwrap_or_default();
    with_media(range)
}

/// Every release's notes, newest first, for Settings > Updates. Only this binary's notes and
/// the cached feed: it never waits on the network.
pub fn feed() -> Vec<FeedNote> {
    marked(with_media(shown(crate::update::channel()).to_vec()), env!("CARGO_PKG_VERSION"))
}

#[derive(Clone, Debug, Serialize)]
pub struct FeedNote {
    #[serde(flatten)]
    pub note: Note,
    /// `installed` for the running version, `newer` for a release past it (an update waiting).
    pub state: Option<&'static str>,
}

fn marked(notes: Vec<Note>, running: &str) -> Vec<FeedNote> {
    notes
        .into_iter()
        .map(|note| {
            let state = if note.version == running {
                Some("installed")
            } else if crate::update::newer(&note.version, running) {
                Some("newer")
            } else {
                None
            };
            FeedNote { note, state }
        })
        .collect()
}

/// Keeps the media already on disk, as local paths; the rest is still downloading or failed.
fn with_media(mut notes: Vec<Note>) -> Vec<Note> {
    for note in &mut notes {
        note.dev = with_media(std::mem::take(&mut note.dev));
        for item in &mut note.items {
            item.media = item
                .media
                .iter()
                .filter_map(|media| {
                    let preview = preview_media(&media.path);
                    let file = media_path(&media.path);
                    let root = crate::mods::app_dir();
                    if preview { cached_media(&file, &root) } else { MEDIA.lock().unwrap().get(&file, &root) }
                })
                .collect();
        }
    }
    notes
}

pub fn spotlights() -> Vec<Note> {
    let notes = notes(None);
    let launch = LAUNCH.lock().unwrap();
    let Some(l) = launch.as_ref().filter(|l| l.changed) else { return Vec::new() };
    notes.into_iter().filter(|n| n.spotlight && !l.record.presented.contains(&n.version)).collect()
}

pub fn changed() -> bool {
    LAUNCH.lock().unwrap().as_ref().is_some_and(|l| l.changed)
}

pub fn presented(versions: &[String]) {
    let known = shown(crate::update::picked_channel());
    if let Some(l) = LAUNCH.lock().unwrap().as_mut() {
        for version in versions {
            if known.iter().any(|n| n.version == *version && n.spotlight) && !l.record.presented.contains(version) {
                l.record.presented.push(version.clone());
            }
        }
        save(&l.record);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture() -> Vec<Note> {
        parse("## [1.8.0] - 2026-10-23\n<!-- spotlight -->\n- New thing\n![demo](https://media.example.com/demo.png)\n## [1.7.0] - 2026-10-22\n- Another thing\n## [1.5.0] - 2026-10-20\n- Old thing\n")
    }
    fn from(version: Option<&str>, running: &str, fresh: bool) -> Launch {
        Launch::new(Record { last_run: version.map(str::to_owned), ..Record::default() }, running, fresh)
    }
    #[test]
    fn the_feed_marks_the_running_version_and_the_releases_past_it() {
        let states: Vec<_> = marked(fixture(), "1.7.0").into_iter().map(|n| (n.note.version, n.state)).collect();
        assert_eq!(states, [("1.8.0".to_owned(), Some("newer")), ("1.7.0".to_owned(), Some("installed")), ("1.5.0".to_owned(), None)]);
        let row = serde_json::to_value(&marked(fixture(), "1.7.0")[0]).unwrap();
        assert_eq!((row["version"].as_str(), row["state"].as_str()), (Some("1.8.0"), Some("newer")), "the note's fields sit beside its state");
    }

    #[test]
    fn the_feed_holds_every_release_this_build_knows() {
        assert!(feed().len() >= parse(include_str!("../CHANGELOG.md")).len());
        assert_eq!(feed().iter().filter(|n| n.state == Some("installed")).count(), 1);
    }

    #[test]
    fn platform_spotlight_is_recognized() {
        let text = format!("## [1.8.0] - 2026-10-23\n<!-- spotlight {} -->\n- New thing\n", std::env::consts::OS);
        assert!(parse(&text)[0].spotlight);
    }
    #[test]
    fn spotlight_platform_filter_keeps_normal_notes() {
        for platforms in ["", "macos", "linux", "windows", "macos linux", "macos linux windows", "plan9"] {
            let text = format!("## [1.8.0] - 2026-10-23\n<!-- spotlight {platforms} -->\n### New\n- **New thing.** Still visible.\n## [1.7.0] - 2026-10-22\n- Older thing.\n");
            for os in ["macos", "linux", "windows"] {
                let notes = parse_for_os(&text, os);
                assert_eq!(notes[0].spotlight, platforms.is_empty() || platforms.split_whitespace().any(|p| p == os), "{platforms:?} on {os}");
                assert_eq!(notes[0].items[0].markdown, "**New thing.** Still visible.");
                assert!(!notes[1].spotlight);
                let launch = from(Some("1.7.0"), "1.8.0", false);
                assert_eq!(launch.range(&notes, None).len(), 1);
            }
        }
    }
    #[test]
    fn spotlight_requires_its_own_comment() {
        for marker in ["<!-- spotlightmacos -->", "<!-- spotlighted -->", "<!-- spotlight macos", "- <!-- spotlight macos -->"] {
            let text = format!("## [1.8.0] - 2026-10-23\n{marker}\n");
            assert!(!parse_for_os(&text, "macos")[0].spotlight);
        }
    }
    #[test]
    fn item_platform_filter_keeps_media_with_its_item() {
        let text = "## [1.8.0] - 2026-10-23\n<!-- spotlight -->\n### New\n- Main layout\n- WSL support\n<!-- only windows -->\n![wsl](https://example.com/wsl.webp)\n### Fixed\n- Linux and macOS fix\n<!-- only linux macos -->\n- General fix\n## [1.7.0] - 2026-10-22\n- Previous release\n";
        for (os, extra) in [("windows", "WSL support"), ("linux", "Linux and macOS fix"), ("macos", "Linux and macOS fix")] {
            let notes = parse_for_os(text, os);
            let items = &notes[0].items;
            assert!(notes[0].spotlight);
            assert_eq!(items.iter().map(|item| item.markdown.as_str()).collect::<Vec<_>>(), ["Main layout", extra, "General fix"]);
            assert!(items[0].media.is_empty());
            assert_eq!(items[1].media.len(), usize::from(os == "windows"));
            assert_eq!(items[1].fixed, os != "windows");
            assert!(items[2].fixed);
            assert_eq!(notes[1].items[0].markdown, "Previous release");
        }
    }
    #[test]
    fn item_platform_filter_requires_its_own_comment_after_the_item() {
        for marker in ["<!-- onlywindows -->", "<!-- only windows", "<!-- only windows --> extra", "\n<!-- only windows -->", "<!-- only -->"] {
            let text = format!("## [1.8.0] - 2026-10-23\n- Still visible\n{marker}\n");
            assert_eq!(parse_for_os(&text, "linux")[0].items[0].markdown, "Still visible");
        }
    }
    #[test]
    fn cached_notes_are_read_once_and_version_specific() {
        let previous = FETCHED.lock().unwrap().take();
        all();
        assert!(FETCHED.lock().unwrap().is_some());
        *FETCHED.lock().unwrap() = Some(Vec::new());
        assert!(!has("99.0.0"));
        *FETCHED.lock().unwrap() = Some(parse("## [99.0.0] - 2026-10-30\n- Test release\n"));
        assert!(has("99.0.0"));
        assert!(!has("99.0.1"));

        let dev = crate::settings::UpdateChannel::Dev;
        forget_shown();
        let first = shown(dev);
        assert!(first.iter().any(|note| note.version == "99.0.0"));
        assert!(Arc::ptr_eq(&first, &shown(dev)), "the window's poll reads the same notes, not a new parse");
        *FETCHED.lock().unwrap() = previous;
        forget_shown();
        assert!(!shown(dev).iter().any(|note| note.version == "99.0.0"), "a fetch replaces what is shown");
    }
    #[test]
    fn first_install_only_welcomes() {
        let l = from(None, "1.8.0", true);
        assert!(!l.changed);
        assert_eq!(l.record.last_run.as_deref(), Some("1.8.0"));
    }
    #[test]
    fn skipped_versions_and_pending_range() {
        let l = from(Some("1.5.0"), "1.8.0", false);
        assert_eq!(l.range(&fixture(), None).iter().map(|n| n.version.as_str()).collect::<Vec<_>>(), ["1.8.0", "1.7.0"]);
        let before = from(Some("1.5.0"), "1.5.0", false);
        assert_eq!(before.range(&fixture(), Some("1.8.0")).len(), 2);
        assert_eq!(before.record.last_run.as_deref(), Some("1.5.0"));
    }
    #[test]
    fn downgrade_records_without_replaying_future_notes() {
        let l = from(Some("1.8.0"), "1.5.0", false);
        assert!(!l.changed);
        assert!(l.range(&fixture(), None).is_empty());
        assert_eq!(l.record.last_run.as_deref(), Some("1.5.0"));
    }
    #[test]
    fn missing_baseline_is_current_release_only() {
        let l = from(None, "1.8.0", false);
        assert!(l.changed);
        assert_eq!(l.range(&fixture(), None).len(), 1);
        // Nothing new since the last run: Settings still shows this version's notes.
        let same = from(Some("1.8.0"), "1.8.0", false);
        assert!(!same.changed);
        assert_eq!(same.range(&fixture(), None).iter().map(|n| n.version.as_str()).collect::<Vec<_>>(), ["1.8.0"]);
    }
    #[test]
    fn spotlight_presented_before_restart_does_not_replay() {
        let mut before = from(Some("1.5.0"), "1.5.0", false);
        before.record.presented.push("1.8.0".into());
        let after = Launch::new(before.record, "1.8.0", false);
        assert!(after.changed);
        assert!(!after.range(&fixture(), None).iter().any(|n| n.spotlight && !after.record.presented.contains(&n.version)));
    }
    #[test]
    fn local_media_is_limited_to_canonical_media_urls() {
        let dir = std::path::Path::new("/var/tmp/media");
        assert_eq!(local_media_path("https://media.example.com/0.1.4/peek.webp", dir), Some(dir.join("0.1.4/peek.webp")));
        for url in [
            "http://media.example.com/0.1.4/peek.webp",
            "https://media.example.com/../peek.webp",
            "https://media.example.com/0.1.4/a/b.webp",
            "https://media.example.com/0.1.4/%2e%2e",
            "https://media.example.com/0.1.4/a.webp?query",
        ] {
            assert!(local_media_path(url, dir).is_none());
        }
    }
    #[test]
    fn cached_media_reads_dimensions_from_extensionless_files() {
        let root = crate::test_tmp().join(format!("ktrlr-media-test-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let file = root.join("hashed-image");
        image::RgbaImage::new(12, 7).save_with_format(&file, image::ImageFormat::Png).unwrap();
        let media = cached_media(&file, &root).unwrap();
        assert_eq!((media.path.as_str(), media.width, media.height), ("hashed-image", 12, 7));
        std::fs::write(&file, b"not an image").unwrap();
        assert!(cached_media(&file, &root).is_none());
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn media_cache_reads_once_and_retries_after_download() {
        let root = crate::test_tmp().join(format!("ktrlr-media-cache-test-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let file = root.join("hashed-image");
        let mut cache = MediaCache::default();
        assert!(cache.get(&file, &root).is_none());
        image::RgbaImage::new(12, 7).save_with_format(&file, image::ImageFormat::Png).unwrap();
        assert!(cache.get(&file, &root).is_none());
        cache.0.remove(&file);
        let media = cache.get(&file, &root).unwrap();
        assert_eq!((media.width, media.height), (12, 7));
        std::fs::remove_file(&file).unwrap();
        let cached = cache.get(&file, &root).unwrap();
        assert_eq!((cached.width, cached.height), (12, 7));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn sections_and_item_media() {
        let notes = parse(
            "## [1.8.0] - 2026-10-23\n### New\n- **A headline.** Its detail.\n![demo](https://example.com/demo.png)\n- **Another headline.** More detail.\n![bad](http://example.com/no.png)\n### Fixed\n- A short fix.\n## [1.7.0] - 2026-10-22\n- Plain item.\n",
        );
        assert_eq!(notes[0].items.iter().map(|i| i.section.as_str()).collect::<Vec<_>>(), ["New", "New", "Fixes"], "Fixed reads as Fixes");
        assert_eq!(notes[1].items[0].section, "");
        let items = &notes[0].items;
        assert_eq!(items[0].markdown, "**A headline.** Its detail.");
        assert_eq!(items[0].media[0].path, "https://example.com/demo.png");
        assert!(items[1].media.is_empty());
        assert!(items[2].fixed);
        assert_eq!(items[2].markdown, "A short fix.");
        assert!(!notes[1].items[0].fixed);
        assert_eq!(notes[1].items[0].markdown, "Plain item.");
    }
    #[test]
    fn a_release_grouped_by_area_gives_each_item_its_area_and_kind() {
        let text = "## [0.1.176] - 2026-12-09\n\n### Plugins\n\n#### Features\n\n- [CLI only] A plugin thing.\n\n#### Fixes\n\n- A plugin fix.\n\n### Cloud\n\n#### Improvements\n\n- A cloud thing.\n\n## [0.1.175] - 2026-12-08\n\n### Fixes\n\n- An old fix.\n";
        let notes = parse(text);
        let shape = |note: &Note| note.items.iter().map(|i| (i.area.clone(), i.section.clone(), i.fixed)).collect::<Vec<_>>();
        let own = |a: &str, s: &str, f| (a.to_owned(), s.to_owned(), f);
        assert_eq!(shape(&notes[0]), [own("Plugins", "Features", false), own("Plugins", "Fixes", true), own("Cloud", "Improvements", false)]);
        assert_eq!(notes[0].items[0].marker.as_deref(), Some("CLI only"));
        assert_eq!(shape(&notes[1]), [own("", "Fixes", true)], "an older release has kinds with no area");
    }

    #[test]
    fn a_leading_marker_becomes_a_badge_and_indented_lines_stay_with_their_item() {
        let text = "## [0.1.38] - 2026-12-05\n### Features\n- [Backend only] The daemon announces changes. Try it: `ktrl events`.\n- Plain item with steps:\n  - one\n  - two\n\n  A second paragraph.\n- [Mystery] stays text.\n### Fixes\n- [UI coming] A fix.\n";
        let items = &parse(text)[0].items;
        assert_eq!(items.iter().map(|i| i.marker.as_deref()).collect::<Vec<_>>(), [Some("Backend only"), None, None, Some("UI coming")]);
        assert_eq!(items[0].markdown, "The daemon announces changes. Try it: `ktrl events`.");
        assert_eq!(items[1].markdown, "Plain item with steps:\n- one\n- two\n\nA second paragraph.");
        assert_eq!(items[2].markdown, "[Mystery] stays text.", "only the known markers are badges");
        assert_eq!((items[3].section.as_str(), items[3].fixed), ("Fixes", true));
    }

    #[test]
    fn fixes_and_fixed_both_mark_fixes() {
        let notes = parse("## [1.9.0] - 2026-12-05\n### Features\n- A feature.\n### Fixes\n- A fix.\n### Improvements\n- A polish.\n## [1.8.0] - 2026-10-23\n### Fixed\n- An older fix.\n");
        let fixed: Vec<bool> = notes[0].items.iter().map(|item| item.fixed).collect();
        assert_eq!(fixed, [false, true, false]);
        assert!(notes[1].items[0].fixed);
    }

    #[test]
    fn curated_markdown_and_remote_media() {
        let notes = fixture();
        assert!(notes[0].spotlight);
        assert_eq!(notes[0].items[0].media[0].path, "https://media.example.com/demo.png");
        assert_eq!(notes[1].items[0].markdown, "Another thing");
        assert!(!notes[1].items[0].fixed);
        assert_eq!(parse(include_str!("../CHANGELOG.md"))[0].version, env!("CARGO_PKG_VERSION"));
    }

    fn stable_fixture() -> Vec<Note> {
        parse(
            "## [1.8.0] - 2026-10-24\n\n<!-- stable since 1.5.0: 1.7.0 1.8.0 -->\n\n<!-- spotlight -->\n\n### Known issues\n\n- Search misses folders (t-abc)\n\n### Sessions\n\n#### Features\n\n- New thing\n- Another thing\n\n## [1.5.0] - 2026-10-20\n\n<!-- stable first: 1.5.0 -->\n\n### Other\n\n#### Features\n\n- Old thing\n",
        )
    }
    fn versions(notes: &[Note]) -> Vec<&str> {
        notes.iter().map(|n| n.version.as_str()).collect()
    }

    #[test]
    fn a_stable_entry_names_the_dev_releases_it_covers() {
        let notes = stable_fixture();
        assert_eq!(notes[0].stable, Some(Stable { since: Some("1.5.0".into()), covers: vec!["1.7.0".into(), "1.8.0".into()] }));
        assert!(notes[0].spotlight);
        let shape: Vec<_> = notes[0].items.iter().map(|i| (i.area.as_str(), i.section.as_str(), i.markdown.as_str())).collect();
        assert_eq!(
            shape,
            [("", "Known issues", "Search misses folders (t-abc)"), ("Sessions", "Features", "New thing"), ("Sessions", "Features", "Another thing")],
            "Known issues has no kind under it, so it is one"
        );
        assert_eq!(notes[1].stable, Some(Stable { since: None, covers: vec!["1.5.0".into()] }), "the first stable");
        assert_eq!(parse(include_str!("../CHANGELOG.md")).iter().filter(|n| n.stable.is_some()).count(), 0, "a dev entry is no stable one");
        for comment in ["<!-- stable since 1.5.0 1.7.0 -->", "<!-- stable 1.7.0 -->", "<!-- stablefirst: 1.7.0 -->", "<!-- stable since: 1.7.0 -->"] {
            assert_eq!(parse(&format!("## [1.8.0] - 2026-10-24\n{comment}\n- A thing\n"))[0].stable, None, "{comment}");
        }
    }

    #[test]
    fn dev_shows_every_release_on_its_own() {
        let shown = for_channel(fixture(), &stable_fixture(), crate::settings::UpdateChannel::Dev, "1.8.0");
        assert_eq!(versions(&shown), ["1.8.0", "1.7.0", "1.5.0"]);
        assert!(shown.iter().all(|n| n.stable.is_none() && n.dev.is_empty()));
    }

    #[test]
    fn stable_shows_one_entry_per_stable_with_its_dev_releases_under_it() {
        let shown = for_channel(fixture(), &stable_fixture(), crate::settings::UpdateChannel::Stable, "1.8.0");
        assert_eq!(versions(&shown), ["1.8.0", "1.5.0"]);
        assert!(shown.iter().all(|n| n.stable.is_some()));
        assert_eq!(versions(&shown[0].dev), ["1.8.0", "1.7.0"], "newest first, the dev entries as they shipped");
        assert_eq!(versions(&shown[1].dev), ["1.5.0"]);
        let json = serde_json::to_value(&shown[0]).unwrap();
        assert_eq!((json["stable"]["since"].as_str(), json["dev"].as_array().map(Vec::len)), (Some("1.5.0"), Some(2)));
        assert!(serde_json::to_value(&fixture()[0]).unwrap().get("dev").is_none(), "a dev entry carries no stable fields");
    }

    #[test]
    fn stable_without_a_stables_notes_shows_its_dev_releases_but_none_past_the_running_build() {
        let first_only: Vec<Note> = stable_fixture().into_iter().filter(|n| n.version == "1.5.0").collect();
        let shown = for_channel(fixture(), &first_only, crate::settings::UpdateChannel::Stable, "1.7.0");
        assert_eq!(versions(&shown), ["1.7.0", "1.5.0"], "1.8.0 is past the build and no stable brings it");
        assert!(shown[0].stable.is_none() && shown[1].stable.is_some());
        let none = for_channel(fixture(), &[], crate::settings::UpdateChannel::Stable, "1.8.0");
        assert_eq!(versions(&none), ["1.8.0", "1.7.0", "1.5.0"]);
    }

    #[test]
    fn whats_new_on_stable_shows_the_merged_entry_for_the_update() {
        let shown = for_channel(fixture(), &stable_fixture(), crate::settings::UpdateChannel::Stable, "1.8.0");
        let launch = from(Some("1.5.0"), "1.8.0", false);
        let range = launch.range(&shown, None);
        assert_eq!(versions(&range), ["1.8.0"]);
        assert!(range[0].spotlight && range[0].stable.is_some());
    }

    /// Sessions write notes under [Unreleased] between releases, and scripts/release turns it into the version's entry.
    /// Until then What's New must not show those lines, under no version or under the last one.
    #[test]
    fn unreleased_lines_are_not_notes() {
        let notes = parse("# changelog\n\n## [Unreleased]\n\n### Fixes\n\n- Not shipped yet.\n\n## [1.2.0] - 2026-01-02\n\n### Features\n\n- Shipped.\n");
        assert_eq!(notes.len(), 1);
        assert_eq!((notes[0].version.as_str(), notes[0].items.len(), notes[0].items[0].markdown.as_str()), ("1.2.0", 1, "Shipped."));
    }
}
