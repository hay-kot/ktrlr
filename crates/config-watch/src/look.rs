//! How long a safety look waits beside a file watch.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// How often a look runs while nothing proves that its file watch works.
pub const LOOK_EVERY: Duration = Duration::from_secs(1);
/// How often it runs once the watch is proven: the longest a change whose event is lost stays unseen (Hayden, t-dzlgbdr1).
pub const LOOK_WHEN_PROVEN: Duration = Duration::from_secs(60);

/// Decides when the next look at a watched tree is due.
///
/// That the OS accepted a watch proves nothing: on a loaded macOS FSEvents can take many seconds to start a watch or deliver an
/// event (t-8gb3ncx8). So the watch is proven only when its events named everything a look found changed, and a look that finds a
/// change no event named takes the proof back. An event that comes after the look found its change proves nothing. A quiet tree
/// whose watch never had a change to name keeps the short wait.
///
/// One pace belongs to one watch: what one watch delivers says nothing about another.
pub struct LookPace {
    /// The tree's root as given and as the OS names it (FSEvents reports `/private/tmp` for `/tmp`).
    roots: Vec<PathBuf>,
    /// What the events since the last look named, relative to the root.
    named: BTreeSet<PathBuf>,
    proven: bool,
    /// The next look gives no proof, whatever the events named.
    doubted: bool,
}

impl LookPace {
    pub fn new(root: &Path) -> Self {
        let resolved = std::fs::canonicalize(root).ok().filter(|resolved| resolved != root);
        LookPace { roots: [Some(root.to_owned()), resolved].into_iter().flatten().collect(), named: BTreeSet::new(), proven: false, doubted: false }
    }

    /// An event came that named `paths`. One that names none says only that events were lost. The root itself does not count: it
    /// would vouch for every change below it.
    pub fn event(&mut self, paths: &[PathBuf]) {
        if paths.is_empty() {
            self.doubt();
        }
        let below = paths.iter().filter_map(|path| self.relative(path)).filter(|path| !path.as_os_str().is_empty());
        self.named.extend(below.collect::<Vec<_>>());
    }

    /// A look found that `changed` differ from the look before it. A change counts as named when an event named it, or a folder
    /// above it that came or went itself: a folder that moves gives one event for all it holds. Answers the changes no event named.
    pub fn looked<'a>(&mut self, changed: impl IntoIterator<Item = &'a PathBuf>) -> Vec<&'a PathBuf> {
        let named = std::mem::take(&mut self.named);
        let doubted = std::mem::take(&mut self.doubted);
        let changed: BTreeMap<PathBuf, &PathBuf> = changed.into_iter().filter_map(|path| Some((self.relative(path)?, path))).collect();
        let is_named = |path: &Path| path.ancestors().any(|above| named.contains(above) && changed.contains_key(above));
        let unnamed: Vec<&PathBuf> = changed.iter().filter(|(path, _)| !is_named(path)).map(|(_, given)| *given).collect();
        if !changed.is_empty() {
            self.proven = !doubted && unnamed.is_empty();
        }
        unnamed
    }

    /// Takes the proof back until a look after the next one, for a watch that lost events or may not cover the whole tree.
    pub fn doubt(&mut self) {
        self.proven = false;
        self.doubted = true;
    }

    pub fn is_proven(&self) -> bool {
        self.proven
    }

    pub fn wait(&self) -> Duration {
        if self.proven { LOOK_WHEN_PROVEN } else { LOOK_EVERY }
    }

    fn relative(&self, path: &Path) -> Option<PathBuf> {
        self.roots.iter().find_map(|root| path.strip_prefix(root).ok()).map(Path::to_owned)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn looked(pace: &mut LookPace, named: &[&str], changed: &[&str]) -> Duration {
        if !named.is_empty() {
            pace.event(&named.iter().map(PathBuf::from).collect::<Vec<_>>());
        }
        pace.looked(&changed.iter().map(PathBuf::from).collect::<Vec<_>>());
        pace.wait()
    }

    #[test]
    fn a_look_waits_long_only_once_events_named_all_it_found() {
        let mut pace = LookPace::new(Path::new("/d"));
        assert_eq!(pace.wait(), LOOK_EVERY, "a watch that delivered nothing yet");
        assert_eq!(looked(&mut pace, &["/d/a.md"], &[]), LOOK_EVERY, "an event that came after the look found its change");
        assert_eq!(looked(&mut pace, &[], &["/d/a.md"]), LOOK_EVERY, "an event counts for the next look only");
        assert_eq!(looked(&mut pace, &["/d/a.md"], &["/d/a.md", "/d/b.md"]), LOOK_EVERY, "one of two changes has no event");
        assert_eq!(looked(&mut pace, &["/d"], &["/d/a.md"]), LOOK_EVERY, "the root vouches for nothing");
        assert_eq!(looked(&mut pace, &["/d/a.md"], &["/d/a.md"]), LOOK_WHEN_PROVEN);
        assert_eq!(looked(&mut pace, &["/d/moved"], &["/d/moved", "/d/moved/in/c.md"]), LOOK_WHEN_PROVEN, "a moved folder");
        assert_eq!(looked(&mut pace, &["/d/stays"], &["/d/stays/c.md"]), LOOK_EVERY, "an event for a folder that stays says nothing of its files");
    }

    #[test]
    fn a_change_no_event_named_brings_the_short_wait_back_until_the_watch_is_proven_again() {
        let mut pace = LookPace::new(Path::new("/d"));
        looked(&mut pace, &["/d/a.md"], &["/d/a.md"]);
        assert_eq!(looked(&mut pace, &[], &[]), LOOK_WHEN_PROVEN, "a quiet look keeps the proof");
        assert_eq!(looked(&mut pace, &["/d/a.md"], &["/d/b.md"]), LOOK_EVERY);
        assert_eq!(looked(&mut pace, &["/d/b.md"], &[]), LOOK_EVERY, "its late event does not bring the proof back");
        assert_eq!(looked(&mut pace, &["/d/b.md"], &["/d/b.md"]), LOOK_WHEN_PROVEN);

        pace.event(&[]);
        assert_eq!(pace.wait(), LOOK_EVERY);
        assert_eq!(looked(&mut pace, &["/d/a.md"], &["/d/a.md"]), LOOK_EVERY, "events were lost before this look, so it proves nothing");
        assert_eq!(looked(&mut pace, &["/d/a.md"], &["/d/a.md"]), LOOK_WHEN_PROVEN);
    }

    #[cfg(unix)]
    #[test]
    fn an_event_under_the_resolved_root_names_a_change_under_the_given_one() {
        let dir = tempfile::tempdir().unwrap();
        let (real, link) = (dir.path().join("real"), dir.path().join("link"));
        std::fs::create_dir(&real).unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let mut pace = LookPace::new(&link);
        pace.event(&[std::fs::canonicalize(&real).unwrap().join("a.md")]);
        assert_eq!(pace.looked(&[link.join("a.md")]), Vec::<&PathBuf>::new());
        assert!(pace.is_proven());
        assert_eq!(pace.looked(&[link.join("b.md")]), [&link.join("b.md")], "the change comes back as it was given");
    }
}
