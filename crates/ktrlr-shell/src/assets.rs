//! Assets an application ships with itself.
//!
//! `svg(path)` names a file, and the file has to come from somewhere. It comes
//! from the application directory and nowhere else — the same root that bounds
//! module resolution — so an application carries its own icons and cannot read
//! an image from outside the directory the user pointed the runtime at.
//!
//! Note the asymmetry, because it surprises people: `import "./counter.js"`
//! resolves against the *importing file*, the way every JavaScript module
//! system does, while `svg("icons/check.svg")` resolves against the
//! *application root*, the way a web application's public directory does. A
//! runtime cannot tell which module called `svg`, so per-file asset paths are
//! not available to it. The rule is therefore stated in the README, and a
//! missing asset says exactly where it was looked for rather than drawing
//! nothing.

use std::{
    borrow::Cow,
    cell::RefCell,
    collections::{HashSet, VecDeque},
    path::PathBuf,
    sync::Arc,
};

use cap_std::{ambient_authority, fs::Dir};
use gpui::{AssetSource, SharedString};

const MAX_ASSET_BYTES: u64 = 16 * 1024 * 1024;
const MAX_ASSET_LIST_ENTRIES: usize = 10_000;
const MAX_ASSET_LIST_NAME_BYTES: usize = 1024 * 1024;
const MAX_REPORTED_MISSING_ASSETS: usize = 256;
/// HERDR: an asset path that carries its own SVG, base64-encoded, instead of naming a file.
const SVG_DATA_URL: &str = "data:image/svg+xml;base64,";

/// Maps an asset path to a file outside the application directory, or `None` to read it from the directory.
pub type Redirect = Arc<dyn Fn(&str) -> Option<PathBuf> + Send + Sync>;

/// Serves files from one application directory.
#[derive(Clone)]
pub struct AppAssets {
    root: PathBuf,
    follow_links: bool,
    redirect: Option<Redirect>,
}

impl std::fmt::Debug for AppAssets {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AppAssets").field("root", &self.root).field("follow_links", &self.follow_links).field("redirect", &self.redirect.is_some()).finish()
    }
}

impl AppAssets {
    pub fn new(root: PathBuf) -> Self {
        Self { root, follow_links: false, redirect: None }
    }

    /// HERDR: the host names files that live outside the directory, for paths the
    /// directory no longer holds: a plugin's mods load from the plugin's own folder,
    /// and their `mods/<name>/icon.svg` paths still have to reach it. The redirect
    /// decides which paths it takes; the rest resolve as before.
    pub fn redirecting(mut self, redirect: impl Fn(&str) -> Option<PathBuf> + Send + Sync + 'static) -> Self {
        self.redirect = Some(Arc::new(redirect));
        self
    }

    /// HERDR: also serves a file that a link inside the directory points outside it
    /// (dotfiles, Nix and Home Manager link the user's files in). For a host
    /// whose scripts already have more than that, such as running programs, the
    /// refusal protects nothing and breaks those setups. `..` stays refused.
    pub fn following_links(mut self) -> Self {
        self.follow_links = true;
        self
    }

    /// The handle refused because a link leads out of the directory: with
    /// `follow_links`, the plain path, when it is only names (a Windows prefix
    /// like `C:` or `\\server` is refused the same way, and would replace the root).
    fn escaped(&self, error: &std::io::Error, resolved: &std::path::Path) -> Option<PathBuf> {
        let names = resolved.components().all(|c| matches!(c, std::path::Component::Normal(_)));
        (self.follow_links && names && error.kind() == std::io::ErrorKind::PermissionDenied).then(|| self.root.join(resolved))
    }

    pub fn root(&self) -> &PathBuf {
        &self.root
    }

    /// The cache identity of a local asset, using the same spelling as its
    /// resolved path. This is lexical so missing/deleted files keep their key.
    pub fn cache_key(path: &str) -> SharedString {
        if path.starts_with(SVG_DATA_URL) {
            return path.to_owned().into();
        }
        Self::relative_path(path).map(|path| path.to_string_lossy().into_owned()).unwrap_or_else(|| path.to_owned()).into()
    }

    fn relative_path(path: &str) -> Option<PathBuf> {
        let mut resolved = PathBuf::new();
        for component in std::path::Path::new(path).components() {
            match component {
                std::path::Component::ParentDir => return None,
                std::path::Component::CurDir | std::path::Component::RootDir => {}
                other => resolved.push(other),
            }
        }
        (!resolved.as_os_str().is_empty()).then_some(resolved)
    }

    /// Opens the application directory and answers the path within it.
    ///
    /// The same shape the `fs` capability uses, and for the same reason: a
    /// handle that cannot be made to name something outside itself, rather than
    /// a string that has to be judged and then trusted. An `icons` that is a
    /// link somewhere else is lexically inside the root and reads from outside
    /// it, and a link that appears between the judging and the reading is worse
    /// still.
    ///
    /// The lexical pass stays as the cheap half: it turns `../..` into a refusal
    /// here rather than an `errno` from below.
    fn resolve(&self, path: &str) -> Option<(Dir, PathBuf)> {
        let resolved = Self::relative_path(path)?;
        let dir = Dir::open_ambient_dir(&self.root, ambient_authority()).ok()?;
        Some((dir, resolved))
    }
}

impl AssetSource for AppAssets {
    fn image_resource(&self, resource: &gpui::Resource) -> gpui::Resource {
        match resource {
            // Path reads have no size limit; embedded reads enforce the mod limit.
            gpui::Resource::Embedded(path) => gpui::Resource::Embedded(Self::cache_key(path)),
            _ => resource.clone(),
        }
    }

    fn load(&self, path: &str) -> anyhow::Result<Option<Cow<'static, [u8]>>> {
        // HERDR: a daemon sends an icon file of its machine's config this way (an action's `icon` path), because the app reads
        // no file on another machine. It reads nothing from disk, so it needs none of the directory checks below.
        if let Some(encoded) = path.strip_prefix(SVG_DATA_URL) {
            use base64::Engine as _;
            anyhow::ensure!(encoded.len() as u64 <= MAX_ASSET_BYTES, "a data URL of {} bytes is over the asset limit", encoded.len());
            return Ok(Some(Cow::Owned(base64::engine::general_purpose::STANDARD.decode(encoded.trim())?)));
        }
        if let Some(file) = self.redirect.as_ref().and_then(|redirect| redirect(path)) {
            if let Some(bytes) = crate::embedded::read(&file) {
                anyhow::ensure!(bytes.len() as u64 <= MAX_ASSET_BYTES, "asset `{path}` is {} bytes, over the {MAX_ASSET_BYTES}-byte limit", bytes.len());
                return Ok(Some(Cow::Borrowed(bytes)));
            }
            return read_asset(path, &file, std::fs::File::open(&file).map(cap_std::fs::File::from_std));
        }
        let Some((dir, resolved)) = self.resolve(path) else {
            anyhow::bail!("`{path}` is outside the application directory");
        };

        let opened = match dir.open(&resolved) {
            Err(error) => match self.escaped(&error, &resolved) {
                Some(path) => std::fs::File::open(path).map(cap_std::fs::File::from_std),
                None => Err(error),
            },
            ok => ok,
        };
        read_asset(path, &self.root.join(&resolved), opened)
    }

    fn list(&self, path: &str) -> anyhow::Result<Vec<SharedString>> {
        if crate::embedded::contains(&self.root) {
            let names = crate::embedded::list(&self.root.join(path));
            if !names.is_empty() {
                return Ok(names.into_iter().map(SharedString::from).collect());
            }
        }
        let Some((dir, resolved)) = self.resolve(path) else {
            return Ok(Vec::new());
        };

        let mut names = Vec::new();
        let mut name_bytes = 0;
        let listing: Box<dyn Iterator<Item = std::io::Result<std::ffi::OsString>>> = match dir.read_dir(&resolved) {
            Ok(listing) => Box::new(listing.map(|e| e.map(|e| e.file_name()))),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => match self.escaped(&error, &resolved) {
                Some(path) => Box::new(std::fs::read_dir(path)?.map(|e| e.map(|e| e.file_name()))),
                None => return Err(error.into()),
            },
        };
        for entry in listing {
            let name = entry?.to_string_lossy().into_owned();
            name_bytes += name.len();
            check_asset_list_budget(names.len(), name_bytes).map_err(|error| anyhow::anyhow!("asset list `{path}` {error}"))?;
            names.push(SharedString::from(name));
        }
        names.sort();
        Ok(names)
    }
}

fn check_asset_list_budget(entries: usize, name_bytes: usize) -> Result<(), &'static str> {
    if entries == MAX_ASSET_LIST_ENTRIES {
        return Err("exceeded its entry limit");
    }
    if name_bytes > MAX_ASSET_LIST_NAME_BYTES {
        return Err("exceeded its name-byte limit");
    }
    Ok(())
}

#[derive(Default)]
struct MissingAssetReports {
    paths: HashSet<String>,
    order: VecDeque<String>,
}

impl MissingAssetReports {
    fn insert(&mut self, path: String) -> bool {
        if self.paths.contains(&path) {
            return false;
        }
        if self.paths.len() == MAX_REPORTED_MISSING_ASSETS
            && let Some(oldest) = self.order.pop_front()
        {
            self.paths.remove(&oldest);
        }
        self.order.push_back(path.clone());
        self.paths.insert(path)
    }

    #[cfg(test)]
    fn clear(&mut self) {
        self.paths.clear();
        self.order.clear();
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.paths.len()
    }
}

thread_local! {
    static REPORTED: RefCell<MissingAssetReports> = RefCell::new(MissingAssetReports::default());
}

/// Reads an opened asset under the size limit; a missing one is reported once and reads as nothing.
fn read_asset(path: &str, shown: &std::path::Path, opened: std::io::Result<cap_std::fs::File>) -> anyhow::Result<Option<Cow<'static, [u8]>>> {
    match opened {
        Ok(mut file) => {
            use std::io::Read as _;

            let size = file.metadata()?.len();
            if size > MAX_ASSET_BYTES {
                anyhow::bail!("asset `{path}` is {size} bytes, over the {MAX_ASSET_BYTES}-byte limit");
            }
            let mut bytes = Vec::with_capacity(size as usize);
            file.by_ref().take(MAX_ASSET_BYTES + 1).read_to_end(&mut bytes)?;
            if bytes.len() as u64 > MAX_ASSET_BYTES {
                anyhow::bail!("asset `{path}` grew over the {MAX_ASSET_BYTES}-byte limit");
            }
            Ok(Some(Cow::Owned(bytes)))
        }
        // A missing asset cannot be an error: GPUI asks for assets it may
        // not need, and returning one would fail the frame. But an icon
        // that silently does not appear is the hardest kind of mistake to
        // find, so it is reported — once per path, because this runs on
        // every paint.
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            report_missing(path, shown);
            Ok(None)
        }
        Err(error) => Err(error.into()),
    }
}

fn report_missing(requested: &str, resolved: &std::path::Path) {
    let first_time = REPORTED.with(|reported| reported.borrow_mut().insert(requested.to_owned()));
    if first_time {
        tracing::warn!(
            "asset `{requested}` was not found at {}; asset paths resolve against the \
             application directory, not against the file that asked for them",
            resolved.display()
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sandbox(name: &str) -> PathBuf {
        let base = std::env::temp_dir().join(format!("gpui-shell-assets-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("app")).expect("an application");
        base
    }

    #[test]
    fn a_redirected_path_reads_the_hosts_file_and_the_rest_read_the_directory() {
        let base = sandbox("redirect");
        std::fs::write(base.join("app/here.svg"), "here").unwrap();
        std::fs::create_dir_all(base.join("plugin")).unwrap();
        std::fs::write(base.join("plugin/icon.svg"), "plugin").unwrap();
        let plugin = base.join("plugin");
        let assets = AppAssets::new(base.join("app")).redirecting(move |path| (path == "mods/lab:board/icon.svg").then(|| plugin.join("icon.svg")));
        assert_eq!(assets.load("mods/lab:board/icon.svg").unwrap().as_deref(), Some(&b"plugin"[..]));
        assert_eq!(assets.load("here.svg").unwrap().as_deref(), Some(&b"here"[..]));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn a_redirect_to_an_embedded_file_serves_its_bytes() {
        crate::embedded::register("/ktrlr-embedded-test/assets/mods", &[("probe/icon.svg", b"embedded icon")]);
        let assets =
            AppAssets::new(PathBuf::from("/ktrlr-embedded-test/assets/app")).redirecting(|path| (path == "icon.svg").then(|| PathBuf::from("/ktrlr-embedded-test/assets/mods/probe/./icon.svg")));
        assert_eq!(assets.load("icon.svg").unwrap().as_deref(), Some(&b"embedded icon"[..]));
    }

    #[test]
    fn an_embedded_application_directory_lists_its_names() {
        crate::embedded::register("/ktrlr-embedded-test/assets-list/mods", &[("a/x.svg", b"x"), ("b.svg", b"b")]);
        let assets = AppAssets::new(PathBuf::from("/ktrlr-embedded-test/assets-list/mods"));
        assert_eq!(assets.list("").unwrap(), ["a", "b.svg"]);
    }

    #[test]
    fn a_data_url_draws_the_svg_it_carries_and_keeps_its_slashes_as_its_cache_key() {
        use base64::Engine as _;
        let svg = r#"<svg viewBox="0 0 24 24"><path d="M1 1h22"/></svg>"#;
        let url = format!("{SVG_DATA_URL}{}", base64::engine::general_purpose::STANDARD.encode(svg));
        let assets = AppAssets::new(std::env::temp_dir().join("no-app-here"));
        assert_eq!(assets.load(&url).unwrap().as_deref(), Some(svg.as_bytes()));
        assert_eq!(AppAssets::cache_key(&url).as_ref(), url, "a lexical cleanup would drop the // and /s of the encoding");
        assert!(assets.load(&format!("{SVG_DATA_URL}not base64!")).is_err());
    }

    #[test]
    fn traversal_is_refused() {
        let base = sandbox("traversal");
        let assets = AppAssets::new(base.join("app"));

        assert!(assets.resolve("../secret.svg").is_none());
        let (_, path) = assets.resolve("icons/check.svg").expect("a path inside");
        assert_eq!(path, PathBuf::from("icons/check.svg"));

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn a_missing_asset_is_not_an_error() {
        let assets = AppAssets::new(std::env::temp_dir());
        assert!(assets.load("definitely-not-here.svg").unwrap().is_none());
    }

    #[test]
    fn missing_asset_report_history_is_bounded() {
        REPORTED.with(|reported| {
            let mut reported = reported.borrow_mut();
            reported.clear();
            for index in 0..257 {
                reported.insert(format!("missing-{index}.svg"));
            }
            assert!(!reported.insert("missing-256.svg".to_owned()));
            assert!(reported.insert("missing-0.svg".to_owned()));
            assert!(reported.len() <= MAX_REPORTED_MISSING_ASSETS, "kept {} paths", reported.len());
        });
    }

    #[test]
    fn an_oversized_asset_is_refused_before_it_is_buffered() {
        let base = sandbox("oversized");
        let path = base.join("app/huge.svg");
        let file = std::fs::File::create(&path).expect("asset");
        file.set_len(MAX_ASSET_BYTES + 1).expect("sparse asset");

        let error = AppAssets::new(base.join("app")).load("huge.svg").expect_err("oversized asset must fail");
        assert!(error.to_string().contains("asset") && error.to_string().contains("limit"));
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn asset_lists_bound_entries_and_aggregate_name_bytes() {
        assert!(check_asset_list_budget(MAX_ASSET_LIST_ENTRIES, 1).is_err());
        assert!(check_asset_list_budget(0, MAX_ASSET_LIST_NAME_BYTES + 1).is_err());
    }

    /// An asset path is a grant like any other: it names the application's own
    /// directory, and a link inside it must not turn that into the filesystem.
    ///
    /// The refusal is at the read rather than at the resolution, because what
    /// protects the directory is the handle, not the judgement.
    #[test]
    #[cfg(unix)]
    fn an_asset_behind_a_symlink_is_refused() {
        let base = sandbox("symlink");
        let root = base.join("app");
        let outside = base.join("outside");
        std::fs::create_dir_all(&outside).expect("somewhere outside");
        std::fs::write(outside.join("secret.svg"), b"secret").expect("a secret");
        std::fs::write(root.join("real.svg"), b"real").expect("an asset");
        std::os::unix::fs::symlink(&outside, root.join("icons")).expect("a symlink");

        let assets = AppAssets::new(root);

        assert!(assets.load("icons/secret.svg").is_err(), "an asset was read through a symlink out of the application directory");
        assert_eq!(assets.load("real.svg").expect("an ordinary asset").expect("its bytes").as_ref(), b"real");
        assert!(assets.resolve("../outside/secret.svg").is_none());

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    #[cfg(unix)]
    fn following_links_serves_a_linked_folder_but_not_traversal() {
        let base = sandbox("following");
        let root = base.join("app");
        let outside = base.join("dotfiles");
        std::fs::create_dir_all(&outside).expect("somewhere outside");
        std::fs::write(outside.join("check.svg"), b"check").expect("an icon");
        std::fs::write(base.join("secret.svg"), b"secret").expect("a secret");
        std::os::unix::fs::symlink(&outside, root.join("icons")).expect("a linked folder");
        std::os::unix::fs::symlink(outside.join("check.svg"), root.join("one.svg")).expect("a linked file");

        let assets = AppAssets::new(root).following_links();

        let read = |path: &str| assets.load(path).expect("loads").expect("its bytes").into_owned();
        assert_eq!(read("icons/check.svg"), b"check");
        assert_eq!(read("one.svg"), b"check");
        assert_eq!(assets.list("icons").expect("lists"), vec![SharedString::from("check.svg")]);
        assert!(assets.load("../secret.svg").is_err(), "`..` still leaves the directory");

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    #[cfg(windows)]
    fn following_links_still_refuses_a_drive_path() {
        let base = sandbox("following-drive");
        let assets = AppAssets::new(base.join("app")).following_links();

        assert!(assets.load(r"\\?\C:\Windows\win.ini").is_err(), "a drive path leaves the directory");

        let _ = std::fs::remove_dir_all(&base);
    }
}
