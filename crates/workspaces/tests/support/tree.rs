//! The tree file format the Go harness in `testdata/hive-golden` also reads
//! and writes:
//!
//! ```text
//! ktrlr-tree 1
//! dir <path> <octal mode>
//! file <path> <octal mode> <byte length>
//! <bytes>
//! ```
//!
//! Records are sorted by path. Every `file` record is followed by exactly
//! `<byte length>` bytes and a newline. The root directory has no record.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

const HEADER: &str = "ktrlr-tree 1";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Entry {
    Dir { mode: u32 },
    File { mode: u32, data: Vec<u8> },
}

pub type Tree = BTreeMap<String, Entry>;

/// Reads the directory at `root` into a tree. Symlinks are an error: the
/// format cannot hold them.
pub fn pack(root: &Path) -> Tree {
    let mut tree = Tree::new();
    walk(root, "", &mut tree);
    tree
}

fn walk(dir: &Path, prefix: &str, tree: &mut Tree) {
    for entry in fs::read_dir(dir).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name().into_string().unwrap();
        assert!(
            !name.contains('\n'),
            "a newline in {name:?} does not fit the tree format"
        );
        let path = format!("{prefix}{name}");
        let meta = fs::symlink_metadata(entry.path()).unwrap();
        let mode = mode_of(&meta);
        if meta.is_dir() {
            tree.insert(path.clone(), Entry::Dir { mode });
            walk(&entry.path(), &format!("{path}/"), tree);
        } else if meta.is_file() {
            let data = fs::read(entry.path()).unwrap();
            tree.insert(path, Entry::File { mode, data });
        } else {
            panic!("{path} is neither a file nor a directory");
        }
    }
}

#[cfg(unix)]
fn mode_of(meta: &fs::Metadata) -> u32 {
    std::os::unix::fs::PermissionsExt::mode(&meta.permissions()) & 0o777
}

#[cfg(not(unix))]
fn mode_of(meta: &fs::Metadata) -> u32 {
    if meta.is_dir() { 0o700 } else { 0o600 }
}

/// Writes `tree` under `root`, which must exist. Modes are set exactly, so
/// the umask does not change what the test starts from.
pub fn unpack(tree: &Tree, root: &Path) {
    for (path, entry) in tree {
        let target = root.join(path);
        match entry {
            Entry::Dir { .. } => fs::create_dir_all(&target).unwrap(),
            Entry::File { data, .. } => {
                fs::create_dir_all(target.parent().unwrap()).unwrap();
                fs::write(&target, data).unwrap();
            }
        }
    }
    // Deepest first, so a read-only directory is still writable while its
    // children are set.
    for (path, entry) in tree.iter().rev() {
        let mode = match entry {
            Entry::Dir { mode } | Entry::File { mode, .. } => *mode,
        };
        set_mode(&root.join(path), mode);
    }
}

#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) {
    fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(mode)).unwrap();
}

#[cfg(not(unix))]
fn set_mode(_path: &Path, _mode: u32) {}

pub fn encode(tree: &Tree) -> Vec<u8> {
    let mut out = format!("{HEADER}\n").into_bytes();
    for (path, entry) in tree {
        match entry {
            Entry::Dir { mode } => out.extend(format!("dir {path} {mode:o}\n").bytes()),
            Entry::File { mode, data } => {
                out.extend(format!("file {path} {mode:o} {}\n", data.len()).bytes());
                out.extend(data);
                out.push(b'\n');
            }
        }
    }
    out
}

pub fn decode(bytes: &[u8]) -> Result<Tree, String> {
    let mut rest = bytes;
    let mut tree = Tree::new();
    let header = take_line(&mut rest).ok_or("empty tree file")?;
    if header != HEADER.as_bytes() {
        return Err(format!(
            "unknown header {:?}",
            String::from_utf8_lossy(header)
        ));
    }
    while !rest.is_empty() {
        let line = take_line(&mut rest).ok_or("record without a line end")?;
        let line = std::str::from_utf8(line).map_err(|e| e.to_string())?;
        let (kind, fields) = line
            .split_once(' ')
            .ok_or_else(|| format!("bad record {line:?}"))?;
        match kind {
            "dir" => {
                let (path, mode) = fields
                    .rsplit_once(' ')
                    .ok_or_else(|| format!("bad record {line:?}"))?;
                tree.insert(
                    path.to_owned(),
                    Entry::Dir {
                        mode: parse_mode(mode)?,
                    },
                );
            }
            "file" => {
                let mut parts = fields.rsplitn(3, ' ');
                let (len, mode, path) = (parts.next(), parts.next(), parts.next());
                let (Some(len), Some(mode), Some(path)) = (len, mode, path) else {
                    return Err(format!("bad record {line:?}"));
                };
                let len: usize = len.parse().map_err(|_| format!("bad length in {line:?}"))?;
                if rest.len() < len + 1 || rest[len] != b'\n' {
                    return Err(format!("{path}: content is not {len} bytes and a newline"));
                }
                tree.insert(
                    path.to_owned(),
                    Entry::File {
                        mode: parse_mode(mode)?,
                        data: rest[..len].to_vec(),
                    },
                );
                rest = &rest[len + 1..];
            }
            _ => return Err(format!("unknown record {line:?}")),
        }
    }
    Ok(tree)
}

fn take_line<'a>(rest: &mut &'a [u8]) -> Option<&'a [u8]> {
    let end = rest.iter().position(|&b| b == b'\n')?;
    let line = &rest[..end];
    *rest = &rest[end + 1..];
    Some(line)
}

fn parse_mode(text: &str) -> Result<u32, String> {
    u32::from_str_radix(text, 8).map_err(|_| format!("bad mode {text:?}"))
}

/// One line per difference, with a line diff of the content when both sides
/// are UTF-8. Empty when the trees are equal.
pub fn diff(want: &Tree, got: &Tree) -> String {
    let mut out = String::new();
    let paths: std::collections::BTreeSet<&String> = want.keys().chain(got.keys()).collect();
    for path in paths {
        match (want.get(path), got.get(path)) {
            (Some(w), Some(g)) if w == g => {}
            (Some(_), None) => out.push_str(&format!("{path}: missing from the port's output\n")),
            (None, Some(_)) => out.push_str(&format!("{path}: only in the port's output\n")),
            // Off Unix there are no modes to compare: mode_of makes them up.
            (Some(Entry::Dir { mode: wm }), Some(Entry::Dir { mode: gm })) => {
                if cfg!(unix) {
                    out.push_str(&format!("{path}: dir mode golden {wm:o}, port {gm:o}\n"));
                }
            }
            (
                Some(Entry::File { mode: wm, data: wd }),
                Some(Entry::File { mode: gm, data: gd }),
            ) => {
                if cfg!(unix) && wm != gm {
                    out.push_str(&format!("{path}: file mode golden {wm:o}, port {gm:o}\n"));
                }
                if wd != gd {
                    out.push_str(&format!(
                        "{path}: content differs (golden {} bytes, port {} bytes)\n",
                        wd.len(),
                        gd.len()
                    ));
                    out.push_str(&content_diff(wd, gd));
                }
            }
            (Some(_), Some(_)) => out.push_str(&format!("{path}: kind differs (dir vs file)\n")),
            (None, None) => unreachable!(),
        }
    }
    out
}

fn content_diff(want: &[u8], got: &[u8]) -> String {
    let (Ok(want), Ok(got)) = (std::str::from_utf8(want), std::str::from_utf8(got)) else {
        return "  (not UTF-8; bytes differ)\n".to_owned();
    };
    let (w, g): (Vec<&str>, Vec<&str>) = (want.split('\n').collect(), got.split('\n').collect());
    let mut out = String::new();
    for i in 0..w.len().max(g.len()) {
        match (w.get(i), g.get(i)) {
            (Some(a), Some(b)) if a == b => {}
            (a, b) => {
                if let Some(a) = a {
                    out.push_str(&format!("  line {}: - {a:?}\n", i + 1));
                }
                if let Some(b) = b {
                    out.push_str(&format!("  line {}: + {b:?}\n", i + 1));
                }
            }
        }
    }
    out
}
