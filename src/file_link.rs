//! `ktrlr://file/<machine>/<path>` links: a file on a machine, opened in the Drive reader. `<machine>` is
//! `local` (the computer whose app opens the link) or a machine's name from `machine.list`, and `<path>` is
//! the file's absolute path on it, each segment percent-encoded. The app reads the file through that
//! machine's daemon (`file.read`), so a remote path works. macOS hands the app every `ktrlr:` URL a browser
//! or another app opens (Info.plist `CFBundleURLTypes`); they wait on a channel until a window takes them.

use std::sync::OnceLock;

pub const SCHEME: &str = "ktrlr://";
const FILE_PREFIX: &str = "ktrlr://file/";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileLink {
    pub machine: String,
    /// Absolute on its machine: `/Users/x/a.md`, or `C:/x/a.md` on Windows.
    pub path: String,
}

/// Whether a launch argument is a ktrlr link, which a desktop passes to the app to open.
pub fn is_link(arg: &str) -> bool {
    arg.get(..SCHEME.len())
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case(SCHEME))
}

impl FileLink {
    pub fn parse(url: &str) -> Result<FileLink, String> {
        let rest = url
            .strip_prefix(FILE_PREFIX)
            .ok_or_else(|| format!("{url} is not a {FILE_PREFIX}<machine>/<path> link"))?;
        // A fragment or query names a place in the file; the reader opens the whole file.
        let rest = rest.split(['#', '?']).next().unwrap_or_default();
        let (machine, path) = rest
            .split_once('/')
            .ok_or_else(|| format!("{url} names no path after its machine"))?;
        let machine = decode(machine)?;
        let path = decode(path)?;
        if machine.is_empty() || machine.contains('/') {
            return Err(format!("{url} names no machine"));
        }
        if path.is_empty() {
            return Err(format!("{url} names no path"));
        }
        let path = if is_windows_drive(&path) {
            path
        } else {
            format!("/{path}")
        };
        Ok(FileLink { machine, path })
    }

    /// The file's name, for its tab.
    pub fn name(&self) -> &str {
        self.path
            .rsplit('/')
            .next()
            .filter(|n| !n.is_empty())
            .unwrap_or(&self.path)
    }
}

fn is_windows_drive(path: &str) -> bool {
    let bytes = path.as_bytes();
    bytes.len() >= 2
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes.len() == 2 || bytes[2] == b'/')
}

pub(crate) fn decode(text: &str) -> Result<String, String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = text
                .get(i + 1..i + 3)
                .filter(|h| h.bytes().all(|b| b.is_ascii_hexdigit()))
                .ok_or_else(|| format!("{text:?} has a bad %-escape"))?;
            out.push(u8::from_str_radix(hex, 16).map_err(|e| e.to_string())?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| format!("{text:?} is not UTF-8 once decoded"))
}

fn channel() -> &'static (
    async_channel::Sender<String>,
    async_channel::Receiver<String>,
) {
    static CHANNEL: OnceLock<(
        async_channel::Sender<String>,
        async_channel::Receiver<String>,
    )> = OnceLock::new();
    CHANNEL.get_or_init(async_channel::unbounded)
}

/// URLs the system asked the app to open. They wait until a window takes them, so a link that
/// launched the app opens once its window is up.
pub fn deliver(urls: Vec<String>) {
    for url in urls {
        let _ = channel().0.try_send(url);
    }
}

pub fn incoming() -> async_channel::Receiver<String> {
    channel().1.clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn link(machine: &str, path: &str) -> FileLink {
        FileLink {
            machine: machine.into(),
            path: path.into(),
        }
    }

    #[test]
    fn a_link_names_a_machine_and_an_absolute_path() {
        assert_eq!(
            FileLink::parse("ktrlr://file/local/Users/me/notes/plan.md"),
            Ok(link("local", "/Users/me/notes/plan.md"))
        );
        assert_eq!(
            FileLink::parse("ktrlr://file/box/home/me/a%20b/r%C3%A9sum%C3%A9.md"),
            Ok(link("box", "/home/me/a b/résumé.md"))
        );
        assert_eq!(
            FileLink::parse("ktrlr://file/win/C:/Users/me/a.md"),
            Ok(link("win", "C:/Users/me/a.md"))
        );
        assert_eq!(
            FileLink::parse("ktrlr://file/box/srv/a.md#intro"),
            Ok(link("box", "/srv/a.md"))
        );
    }

    #[test]
    fn a_link_without_a_machine_or_a_path_or_with_a_bad_escape_is_refused() {
        for bad in [
            "ktrlr://file/",
            "ktrlr://file/box",
            "ktrlr://file/box/",
            "ktrlr://file//etc/hosts",
            "ktrlr://file/box/a%2",
            "ktrlr://file/box/%FF",
            "ktrlr://drive/box/a.md",
            "file:///etc/hosts",
            "ktrlr://file/a%2Fb/x",
        ] {
            assert!(FileLink::parse(bad).is_err(), "{bad} must be refused");
        }
    }

    #[test]
    fn escapes_decode_in_the_machine_and_every_segment() {
        assert_eq!(
            FileLink::parse("ktrlr://file/my%20box/srv/100%25/%23x%3F.md"),
            Ok(link("my box", "/srv/100%/#x?.md"))
        );
    }

    #[test]
    fn a_launch_argument_is_a_link_by_its_scheme_in_any_case() {
        assert!(is_link("ktrlr://file/local/tmp/a.md"));
        assert!(is_link("KTRLR://file/box/a.md"));
        assert!(!is_link("--help") && !is_link("ktrlr") && !is_link("https://example.com"));
    }

    #[test]
    fn name_is_the_last_segment() {
        assert_eq!(link("box", "/srv/notes/plan.md").name(), "plan.md");
    }
}
