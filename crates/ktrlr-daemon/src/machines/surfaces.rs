//! The surface of each linked machine (`ktrlr_proto::surface`), so the hub knows what a remote accepts before it
//! forwards a call. A link reads the hash from the remote's `hello` and fetches the surface with `daemon.surface` only
//! for a hash it has not seen: the cache folder keeps one file per hash, so a reconnect to the same build costs nothing.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use ktrlr_proto::surface::Surface;

use crate::lock;

pub(crate) struct Surfaces {
    dir: PathBuf,
    by_hash: Mutex<BTreeMap<String, Arc<Surface>>>,
}

impl Surfaces {
    pub(crate) fn open(dir: PathBuf) -> Surfaces {
        Surfaces { dir, by_hash: Mutex::default() }
    }

    /// The surface with `hash` from memory or the cache folder. A file whose content no longer has its hash is ignored.
    pub(crate) fn cached(&self, hash: &str) -> Option<Arc<Surface>> {
        if let Some(surface) = lock(&self.by_hash).get(hash) {
            return Some(Arc::clone(surface));
        }
        let path = self.file(hash)?;
        let surface: Surface = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
        if surface.hash() != hash {
            return None;
        }
        let surface = Arc::new(surface);
        lock(&self.by_hash).insert(hash.to_owned(), Arc::clone(&surface));
        Some(surface)
    }

    /// Keeps a surface a remote sent, under the hash it has. A failed or torn write costs only a fetch on the next
    /// link: `cached` checks the hash of what it reads.
    pub(crate) fn store(&self, surface: Surface) -> (String, Arc<Surface>) {
        let hash = surface.hash();
        if let Some(path) = self.file(&hash)
            && let Ok(text) = serde_json::to_vec(&surface)
            && let Err(e) = std::fs::create_dir_all(&self.dir).and_then(|()| std::fs::write(&path, &text))
        {
            tracing::debug!(path = %path.display(), "could not cache a machine's surface: {e}");
        }
        let surface = Arc::new(surface);
        lock(&self.by_hash).insert(hash.clone(), Arc::clone(&surface));
        (hash, surface)
    }

    /// The cache file of `hash`, which must be a SHA-256 in hex: the hash comes from the remote.
    fn file(&self, hash: &str) -> Option<PathBuf> {
        (hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit())).then(|| self.dir.join(format!("{hash}.json")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stored_surface_reads_back_from_the_folder_and_a_changed_file_does_not() {
        let dir = tempfile::tempdir().unwrap();
        let surface = Surface { ops: BTreeMap::from([("task.list".into(), vec!["status".into()])]), capabilities: vec!["tasks".into()] };
        let (hash, _) = Surfaces::open(dir.path().into()).store(surface.clone());
        let fresh = Surfaces::open(dir.path().into());
        assert_eq!(fresh.cached(&hash).as_deref(), Some(&surface));

        std::fs::write(dir.path().join(format!("{hash}.json")), serde_json::to_vec(&Surface::default()).unwrap()).unwrap();
        assert!(Surfaces::open(dir.path().into()).cached(&hash).is_none(), "a file that lost its hash is not used");
        assert!(fresh.cached("../escape").is_none());
    }
}
