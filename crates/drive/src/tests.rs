use super::*;

fn write(root: &Path, rel: &str, text: &str) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn vault() -> (tempfile::TempDir, Root) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(root, "shared/notes.md", "# Shared notes\n");
    write(root, "personal/about-me.md", "# About me\n");
    write(root, "workspaces/home/todo.md", "no heading\n");
    write(root, "hay-kot/ktrlr/plans/x.md", "---\ntitle: The plan\ntags: [a, b]\n---\n# Heading\nbody\n");
    write(root, "hay-kot/ktrlr/plans/page.html", "<html><head><TITLE> A page </TITLE></head></html>");
    write(root, "hay-kot/ktrlr/image.png", "not text");
    write(root, "hay-kot/recipinned/.venv/lib/big.md", "# skipped\n");
    write(root, "hay-kot/recipinned/node_modules/m/readme.md", "# skipped\n");
    write(root, "hay-kot/recipinned/.hidden.md", "# skipped\n");
    write(root, ".git/config", "x");
    let root = Root::new(root);
    (dir, root)
}

#[test]
fn projects_follow_the_vault_layout_and_skip_dot_folders() {
    let (_dir, root) = vault();
    let found: Vec<_> = root.projects().unwrap().into_iter().map(|p| (p.path, p.kind, p.name, p.documents)).collect();
    assert_eq!(
        found,
        [
            ("hay-kot/ktrlr".to_owned(), ProjectKind::Repo, "hay-kot/ktrlr".to_owned(), 2),
            ("hay-kot/recipinned".to_owned(), ProjectKind::Repo, "hay-kot/recipinned".to_owned(), 0),
            ("shared".to_owned(), ProjectKind::Shared, "shared".to_owned(), 1),
            ("workspaces/home".to_owned(), ProjectKind::Workspace, "home".to_owned(), 1),
            ("personal".to_owned(), ProjectKind::Personal, "personal".to_owned(), 1),
        ]
    );
}

#[test]
fn a_project_id_alone_gives_the_kind_the_layout_does() {
    let (_dir, root) = vault();
    for project in root.projects().unwrap() {
        assert_eq!(ProjectKind::of(&project.path), project.kind, "{}", project.path);
    }
}

#[test]
fn a_missing_root_has_no_projects() {
    assert!(Root::new("/nonexistent/ktrlr-drive-test").projects().unwrap().is_empty());
}

#[test]
fn list_is_recursive_with_titles_and_folders_first() {
    let (_dir, root) = vault();
    let entries = root.list("hay-kot/ktrlr").unwrap();
    let summary: Vec<_> = entries.iter().map(|e| (e.path.as_str(), e.kind, e.title.as_deref())).collect();
    assert_eq!(
        summary,
        [("plans", EntryKind::Dir, None), ("image.png", EntryKind::Image, None), ("plans/page.html", EntryKind::Html, Some("A page")), ("plans/x.md", EntryKind::Markdown, Some("The plan")),]
    );
    assert!(entries.iter().all(|e| e.modified.ends_with('Z') && e.modified.contains('T')), "{entries:?}");
    assert_eq!(entries[3].size, "---\ntitle: The plan\ntags: [a, b]\n---\n# Heading\nbody\n".len() as u64);
}

#[test]
fn read_splits_front_matter() {
    let (_dir, root) = vault();
    let doc = root.read("hay-kot/ktrlr", "plans/x.md").unwrap();
    assert_eq!(doc.kind, EntryKind::Markdown);
    assert_eq!(doc.title.as_deref(), Some("The plan"));
    assert_eq!(doc.front_matter.unwrap(), serde_json::json!({"title": "The plan", "tags": ["a", "b"]}));
    assert_eq!((doc.body.as_str(), doc.body_offset), ("# Heading\nbody\n", 4));

    write(root.path(), "shared/empty.md", "---\n---\nbody\n");
    let doc = root.read("shared", "empty.md").unwrap();
    assert_eq!((doc.front_matter, doc.body.as_str()), (Some(serde_json::json!({})), "body\n"), "an empty block is empty front matter");
}

#[test]
fn titles_fall_back_to_the_heading_then_the_file_name() {
    let (_dir, root) = vault();
    assert_eq!(root.read("shared", "notes.md").unwrap().title.as_deref(), Some("Shared notes"));
    assert_eq!(root.read("workspaces/home", "todo.md").unwrap().title.as_deref(), Some("todo"));
    write(root.path(), "shared/fenced.md", "```\n# not a heading\n```\n# Real\n");
    assert_eq!(root.read("shared", "fenced.md").unwrap().title.as_deref(), Some("Real"));
    write(root.path(), "shared/bare.html", "<p>no title</p>");
    assert_eq!(root.read("shared", "bare.html").unwrap().title.as_deref(), Some("bare"));
}

#[test]
fn a_bad_front_matter_block_keeps_the_whole_text() {
    let (_dir, root) = vault();
    let bad = "---\ntitle: [unclosed\n---\n# Body\n";
    write(root.path(), "shared/bad.md", bad);
    let doc = root.read("shared", "bad.md").unwrap();
    assert_eq!((doc.front_matter, doc.body.as_str()), (None, bad));

    let unclosed = "---\ntitle: x\n# Body\n";
    write(root.path(), "shared/unclosed.md", unclosed);
    let doc = root.read("shared", "unclosed.md").unwrap();
    assert_eq!((doc.front_matter, doc.body.as_str()), (None, unclosed));

    write(root.path(), "shared/crlf.md", "---\r\ntitle: Win\r\n---\r\nbody\r\n");
    let doc = root.read("shared", "crlf.md").unwrap();
    assert_eq!((doc.title.as_deref(), doc.body.as_str()), (Some("Win"), "body\r\n"));
}

#[test]
fn unsafe_paths_are_invalid() {
    let (_dir, root) = vault();
    for (project, path) in [
        ("hay-kot/ktrlr", "../ktrlr/plans/x.md"),
        ("hay-kot/ktrlr", "/etc/passwd"),
        ("hay-kot/ktrlr", "plans//x.md"),
        ("hay-kot/ktrlr", "plans/./x.md"),
        ("hay-kot/ktrlr", ".hidden"),
        ("hay-kot/recipinned", ".venv/lib/big.md"),
        ("../shared", "notes.md"),
        ("/shared", "notes.md"),
        ("hay-kot", "x.md"),
        ("hay-kot/ktrlr/plans", "x.md"),
        ("workspaces", "x.md"),
        ("shared/extra", "notes.md"),
        ("shared", ""),
        ("hay-kot/ktrlr", "plans\\x.md"),
        ("hay-kot/ktrlr", "plans/x\0.md"),
    ] {
        assert!(matches!(root.read(project, path), Err(DriveError::Invalid(_))), "{project} {path}");
    }
    assert!(matches!(root.read("hay-kot/ktrlr", "plans"), Err(DriveError::Invalid(_))), "a folder is not a document");
}

#[test]
fn a_missing_document_is_not_found() {
    let (_dir, root) = vault();
    assert!(matches!(root.read("hay-kot/ktrlr", "nope.md"), Err(DriveError::NotFound(_))));
    assert!(matches!(root.list("nobody/nothing"), Err(DriveError::NotFound(_))));
}

#[cfg(unix)]
#[test]
fn symlinks_are_refused_and_skipped() {
    let (dir, root) = vault();
    let outside = tempfile::tempdir().unwrap();
    write(outside.path(), "secret.md", "# secret\n");
    std::os::unix::fs::symlink(outside.path(), dir.path().join("hay-kot/ktrlr/escape")).unwrap();
    std::os::unix::fs::symlink(outside.path().join("secret.md"), dir.path().join("hay-kot/ktrlr/link.md")).unwrap();
    std::os::unix::fs::symlink(outside.path(), dir.path().join("hay-kot/linked")).unwrap();

    assert!(matches!(root.read("hay-kot/ktrlr", "escape/secret.md"), Err(DriveError::Invalid(_))));
    assert!(matches!(root.read("hay-kot/ktrlr", "link.md"), Err(DriveError::Invalid(_))));
    assert!(matches!(root.list("hay-kot/linked"), Err(DriveError::Invalid(_))));
    let listed: Vec<_> = root.list("hay-kot/ktrlr").unwrap().into_iter().map(|e| e.path).collect();
    assert!(!listed.iter().any(|p| p.contains("escape") || p.contains("link.md")), "{listed:?}");
}

fn pages(root: &Root, path: &str, length: u64) -> Vec<Page> {
    let mut pages = Vec::new();
    let mut offset = 0;
    loop {
        let page = root.read_range("shared", path, offset, length).unwrap();
        let next = page.next_offset;
        pages.push(page);
        match next {
            Some(next) => offset = next,
            None => return pages,
        }
    }
}

#[test]
fn a_range_reads_the_start_middle_and_end_of_a_file_on_whole_lines() {
    let (_dir, root) = vault();
    write(root.path(), "shared/lines.md", "---\ntitle: x\n---\none\ntwo\nthree\n");
    let start = root.read_range("shared", "lines.md", 0, 20).unwrap();
    assert_eq!((start.text.as_str(), start.offset, start.next_offset, start.size), ("---\ntitle: x\n---\n", 0, Some(17), 31), "front matter stays in a page");
    let middle = root.read_range("shared", "lines.md", 17, 8).unwrap();
    assert_eq!((middle.text.as_str(), middle.next_offset), ("one\ntwo\n", Some(25)));
    let end = root.read_range("shared", "lines.md", 25, 100).unwrap();
    assert_eq!((end.text.as_str(), end.next_offset), ("three\n", None));
    let past = root.read_range("shared", "lines.md", 500, 10).unwrap();
    assert_eq!((past.text.as_str(), past.offset, past.next_offset), ("", 31, None), "past the end is an empty last page");
}

#[test]
fn a_file_over_the_cap_pages_through_to_its_end() {
    let (_dir, root) = vault();
    let line = "a line of text that repeats\n";
    let text = line.repeat((MAX_READ_BYTES as usize) / line.len() * 2 + 7);
    write(root.path(), "shared/big.md", &text);
    assert!(matches!(root.read("shared", "big.md"), Err(DriveError::TooLarge { .. })));
    let pages = pages(&root, "big.md", u64::MAX);
    assert_eq!(pages.len(), 3, "a length over the cap reads 2 MiB a page");
    assert!(pages.iter().all(|p| p.text.len() as u64 <= MAX_READ_BYTES && p.text.ends_with('\n')));
    assert_eq!(pages.iter().map(|p| p.text.as_str()).collect::<String>(), text);
}

#[test]
fn a_range_never_splits_a_character() {
    let (_dir, root) = vault();
    let text = "aé€😀b".repeat(5);
    write(root.path(), "shared/wide.md", &text);
    for length in 1..=6 {
        assert_eq!(pages(&root, "wide.md", length).iter().map(|p| p.text.as_str()).collect::<String>(), text, "length {length}");
    }
    let cuts: Vec<_> = pages(&root, "wide.md", 4).into_iter().take(4).map(|p| p.text).collect();
    assert_eq!(cuts, ["aé", "€", "😀", "baé"], "a page holds every whole character that fits");
    let inside = root.read_range("shared", "wide.md", 2, 4).unwrap();
    assert_eq!((inside.offset, inside.text.as_str()), (3, "€"), "an offset inside é starts at the next character");
    for offset in 0..text.len() as u64 {
        for length in 1..=3 {
            let page = root.read_range("shared", "wide.md", offset, length).unwrap_or_else(|e| panic!("offset {offset}, length {length}: {e:?}"));
            assert!(text.is_char_boundary(page.offset as usize) && text[page.offset as usize..].starts_with(&page.text), "offset {offset}, length {length}");
        }
    }
}

#[test]
fn a_range_refuses_a_zero_length_an_image_and_a_folder() {
    let (_dir, root) = vault();
    assert!(matches!(root.read_range("shared", "notes.md", 0, 0), Err(DriveError::Invalid(_))));
    assert!(matches!(root.read_range("hay-kot/ktrlr", "image.png", 0, 10), Err(DriveError::Invalid(m)) if m.contains("drive.file")));
    assert!(matches!(root.read_range("hay-kot/ktrlr", "plans", 0, 10), Err(DriveError::Invalid(_))));
    assert!(matches!(root.read_range("shared", "../escape.md", 0, 10), Err(DriveError::Invalid(_))));
}

#[test]
fn reads_over_the_cap_and_non_text_fail() {
    let (_dir, root) = vault();
    write(root.path(), "shared/ok.md", &"a".repeat(MAX_READ_BYTES as usize));
    assert_eq!(root.read("shared", "ok.md").unwrap().body.len() as u64, MAX_READ_BYTES);
    write(root.path(), "shared/big.md", &"a".repeat(MAX_READ_BYTES as usize + 1));
    assert!(matches!(root.read("shared", "big.md"), Err(DriveError::TooLarge { .. })));
    fs::write(root.path().join("shared/binary.md"), [0xff, 0xfe, 0x00]).unwrap();
    assert!(matches!(root.read("shared", "binary.md"), Err(DriveError::Invalid(_))));
}

#[test]
fn a_changed_path_lands_in_its_project_or_the_project_list() {
    use std::path::Path;
    let project = |project: &str, path: Option<&str>| Located::Project { project: project.into(), path: path.map(Into::into) };
    assert_eq!(locate(Path::new("hay-kot/ktrlr/plans/x.md")), project("hay-kot/ktrlr", Some("plans/x.md")));
    assert_eq!(locate(Path::new("hay-kot/ktrlr")), project("hay-kot/ktrlr", None));
    assert_eq!(locate(Path::new("shared/notes.md")), project("shared", Some("notes.md")));
    assert_eq!(locate(Path::new("shared")), project("shared", None));
    assert_eq!(locate(Path::new("./shared/notes.md")), project("shared", Some("notes.md")));
    assert_eq!(locate(Path::new("workspaces/home/a.md")), project("workspaces/home", Some("a.md")));
    for above in ["", "hay-kot", "workspaces"] {
        assert_eq!(locate(Path::new(above)), Located::Projects, "{above:?}");
    }
    for hidden in [".git/x", "hay-kot/recipinned/.venv/lib/a.py", "shared/node_modules/a.js", "hay-kot/ktrlr/.DS_Store", "../x"] {
        assert_eq!(locate(Path::new(hidden)), Located::Ignored, "{hidden}");
    }
}

#[test]
fn file_returns_bytes_and_mime_of_binary_and_non_utf8_files() {
    let (_dir, root) = vault();
    let png = [0x89, b'P', b'N', b'G', 0, 0xff, 0xfe];
    fs::create_dir_all(root.path().join("shared/img")).unwrap();
    fs::write(root.path().join("shared/img/dot.png"), png).unwrap();
    let file = root.file("shared", "img/dot.png").unwrap();
    assert_eq!((file.bytes.as_slice(), file.mime), (png.as_slice(), "image/png"));
    assert!(file.modified.ends_with('Z'), "{}", file.modified);

    let latin1 = [b'<', b'p', b'>', 0xe9, 0xff];
    fs::write(root.path().join("shared/page.html"), latin1).unwrap();
    let page = root.file("shared", "page.html").unwrap();
    assert_eq!((page.bytes.as_slice(), page.mime), (latin1.as_slice(), "text/html; charset=utf-8"));
}

#[cfg(unix)] // Windows needs Developer Mode or admin to make a symlink.
#[test]
fn file_refuses_what_read_refuses_and_hidden_names() {
    let (_dir, root) = vault();
    write(root.path(), "shared/ok.txt", "ok");
    write(root.path(), "hay-kot/ktrlr/.git/config", "x");
    write(root.path(), "hay-kot/ktrlr/node_modules/x.js", "x");
    fs::create_dir_all(root.path().join("shared/sub")).unwrap();
    std::os::unix::fs::symlink(root.path().join("shared/ok.txt"), root.path().join("shared/link.txt")).unwrap();
    std::os::unix::fs::symlink(root.path().join("shared/sub"), root.path().join("shared/linked")).unwrap();
    for (project, path) in [
        ("shared", "../x"),
        ("shared", "/etc/passwd"),
        ("shared", ""),
        ("shared", "sub"),
        ("shared", "link.txt"),
        ("shared", "linked/a"),
        ("hay-kot/ktrlr", ".git/config"),
        ("hay-kot/ktrlr", "node_modules/x.js"),
        ("bare", "a"),
    ] {
        assert!(matches!(root.file(project, path), Err(DriveError::Invalid(_))), "{project} {path}");
    }
    assert!(matches!(root.file("shared", "none.png"), Err(DriveError::NotFound(_))));
}

#[test]
fn file_stops_one_byte_over_the_cap() {
    let (_dir, root) = vault();
    let path = root.path().join("shared/big.bin");
    let handle = fs::File::create(&path).unwrap();
    handle.set_len(MAX_FILE_BYTES).unwrap();
    assert_eq!(root.file("shared", "big.bin").unwrap().bytes.len() as u64, MAX_FILE_BYTES);
    handle.set_len(MAX_FILE_BYTES + 1).unwrap();
    assert!(matches!(root.file("shared", "big.bin"), Err(DriveError::TooLarge { .. })));
}

#[test]
fn mime_of_covers_the_table_and_falls_back_to_octet_stream() {
    use std::path::Path;
    let table = [
        ("a.html", "text/html; charset=utf-8"),
        ("a.htm", "text/html; charset=utf-8"),
        ("a.css", "text/css; charset=utf-8"),
        ("a.js", "text/javascript; charset=utf-8"),
        ("a.mjs", "text/javascript; charset=utf-8"),
        ("a.json", "application/json"),
        ("a.svg", "image/svg+xml"),
        ("a.png", "image/png"),
        ("a.jpg", "image/jpeg"),
        ("a.jpeg", "image/jpeg"),
        ("a.gif", "image/gif"),
        ("a.webp", "image/webp"),
        ("a.avif", "image/avif"),
        ("a.ico", "image/x-icon"),
        ("a.woff", "font/woff"),
        ("a.woff2", "font/woff2"),
        ("a.ttf", "font/ttf"),
        ("a.otf", "font/otf"),
        ("a.mp4", "video/mp4"),
        ("a.webm", "video/webm"),
        ("a.mp3", "audio/mpeg"),
        ("a.wav", "audio/wav"),
        ("a.txt", "text/plain; charset=utf-8"),
        ("a.md", "text/markdown; charset=utf-8"),
        ("a.csv", "text/csv; charset=utf-8"),
        ("a.wasm", "application/wasm"),
        ("A.PNG", "image/png"),
    ];
    for (name, mime) in table {
        assert_eq!(mime_of(Path::new(name)), mime, "{name}");
    }
    for unknown in ["a.xyz", "noextension", "a."] {
        assert_eq!(mime_of(Path::new(unknown)), "application/octet-stream", "{unknown}");
    }
}

#[test]
fn ensure_projects_makes_missing_folders_and_reports_only_those() {
    let dir = tempfile::tempdir().unwrap();
    let root = Root::new(dir.path().join("vault"));
    write(dir.path(), "vault/workspaces/old/keep.md", "# keep\n");
    let wanted = ["shared", "workspaces/old", "workspaces/new"].map(String::from);
    assert_eq!(root.ensure_projects(&wanted).unwrap(), ["shared", "workspaces/new"]);
    assert!(root.ensure_projects(&wanted).unwrap().is_empty());
    let found: Vec<_> = root.projects().unwrap().into_iter().map(|p| (p.path, p.documents)).collect();
    assert_eq!(found, [("shared".to_owned(), 0), ("workspaces/new".to_owned(), 0), ("workspaces/old".to_owned(), 1)]);
}

#[test]
fn ensure_projects_rejects_bad_ids_before_making_anything() {
    let dir = tempfile::tempdir().unwrap();
    let root = Root::new(dir.path());
    for bad in ["workspaces", "workspaces/a/b", "../x", "workspaces/.hidden", ""] {
        let wanted = ["shared".to_owned(), bad.to_owned()];
        assert!(matches!(root.ensure_projects(&wanted), Err(DriveError::Invalid(_))), "{bad}");
    }
    assert!(!dir.path().join("shared").exists());
}

#[test]
fn ensure_projects_refuses_a_file_or_link_in_a_project_place() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "shared", "a file");
    let root = Root::new(dir.path());
    assert!(matches!(root.ensure_projects(&["shared".to_owned()]), Err(DriveError::Invalid(_))));
}

#[test]
fn rename_project_moves_the_folder_and_replaces_only_an_empty_target() {
    let dir = tempfile::tempdir().unwrap();
    let root = Root::new(dir.path());
    write(dir.path(), "workspaces/home/plans/a.md", "# a\n");
    write(dir.path(), "workspaces/full/b.md", "# b\n");
    write(dir.path(), "workspaces/hidden/.keep", "");
    fs::create_dir_all(dir.path().join("workspaces/lab")).unwrap();

    assert!(root.rename_project("workspaces/home", "workspaces/lab").unwrap(), "an empty target is replaced");
    assert!(dir.path().join("workspaces/lab/plans/a.md").is_file() && !dir.path().join("workspaces/home").exists());
    assert!(matches!(root.rename_project("workspaces/lab", "workspaces/full"), Err(DriveError::Invalid(_))));
    assert!(matches!(root.rename_project("workspaces/lab", "workspaces/hidden"), Err(DriveError::Invalid(_))), "a hidden file counts");
    assert!(dir.path().join("workspaces/lab/plans/a.md").is_file(), "a refused rename moves nothing");
    assert!(!root.rename_project("workspaces/none", "workspaces/other").unwrap(), "no folder, nothing to move");
    assert!(!dir.path().join("workspaces/other").exists());
    assert!(matches!(root.rename_project("workspaces/lab", "workspaces/a/b"), Err(DriveError::Invalid(_))));

    assert!(root.rename_project("workspaces/lab", "workspaces/new").unwrap(), "a target that does not exist is made");
    assert!(dir.path().join("workspaces/new/plans/a.md").is_file());
}

#[test]
fn rename_project_refuses_a_file_on_either_side_and_reports_a_broken_path() {
    let dir = tempfile::tempdir().unwrap();
    let root = Root::new(dir.path());
    write(dir.path(), "workspaces/file", "not a folder");
    write(dir.path(), "workspaces/home/a.md", "# a\n");
    assert!(matches!(root.rename_project("workspaces/file", "workspaces/lab"), Err(DriveError::Invalid(m)) if m.contains("not a folder")));
    assert!(!dir.path().join("workspaces/lab").exists());
    assert!(matches!(root.rename_project("workspaces/home", "workspaces/file"), Err(DriveError::Invalid(m)) if m.contains("not a folder")));

    write(dir.path(), "shared", "a file where a folder belongs");
    let under_a_file = Root::new(dir.path().join("shared"));
    assert!(matches!(under_a_file.rename_project("workspaces/a", "workspaces/b"), Err(DriveError::Io { .. })), "only a missing folder means nothing to move");
}

#[test]
fn read_file_reads_any_absolute_path_like_a_document() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "notes/plan.md", "---\ntitle: The plan\n---\n# Body\n");
    write(dir.path(), "notes/page.html", "<title>Page</title><p>x</p>");
    write(dir.path(), "notes/log.txt", "plain");
    let plan = read_file(&dir.path().join("notes/plan.md")).unwrap();
    assert_eq!((plan.kind, plan.title.as_deref(), plan.body.as_str()), (EntryKind::Markdown, Some("The plan"), "# Body\n"));
    let page = read_file(&dir.path().join("notes/page.html")).unwrap();
    assert_eq!((page.kind, page.title.as_deref()), (EntryKind::Html, Some("Page")));
    let log = read_file(&dir.path().join("notes/log.txt")).unwrap();
    assert_eq!((log.kind, log.body.as_str()), (EntryKind::Other, "plain"));
}

#[test]
fn an_image_reads_as_its_kind_with_no_text() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("notes")).unwrap();
    fs::write(dir.path().join("notes/Shot.JPG"), [0xff, 0xd8, 0xff, 0x00]).unwrap();
    let shot = read_file(&dir.path().join("notes/Shot.JPG")).unwrap();
    assert_eq!((shot.kind, shot.title, shot.body.as_str(), shot.body_offset, shot.pixels), (EntryKind::Image, None, "", 0, None));
    image::RgbaImage::new(7, 3).save(dir.path().join("notes/real.png")).unwrap();
    assert_eq!(read_file(&dir.path().join("notes/real.png")).unwrap().pixels, Some((7, 3)));
}

#[test]
fn read_file_refuses_a_relative_path_a_folder_a_missing_file_and_binary() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("blob.bin"), [0xff, 0xfe, 0x00]).unwrap();
    assert!(matches!(read_file(Path::new("notes/plan.md")), Err(DriveError::Invalid(_))));
    assert!(matches!(read_file(dir.path()), Err(DriveError::Invalid(_))));
    assert!(matches!(read_file(&dir.path().join("gone.md")), Err(DriveError::NotFound(_))));
    assert!(matches!(read_file(&dir.path().join("blob.bin")), Err(DriveError::Invalid(_))));
}

#[test]
fn file_bytes_reads_any_absolute_path_as_bytes_with_its_mime() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("logo.png"), [0x89, b'P', b'N', b'G', 0x00, 0xff]).unwrap();
    let file = file_bytes(&dir.path().join("logo.png")).unwrap();
    assert_eq!((file.bytes.as_slice(), file.mime), (&[0x89, b'P', b'N', b'G', 0x00, 0xff][..], "image/png"));
    assert!(matches!(file_bytes(Path::new("logo.png")), Err(DriveError::Invalid(_))));
    let big = dir.path().join("big.bin");
    let handle = fs::File::create(&big).unwrap();
    handle.set_len(MAX_FILE_BYTES).unwrap();
    assert_eq!(file_bytes(&big).unwrap().bytes.len() as u64, MAX_FILE_BYTES, "a file of exactly the cap is read");
    handle.set_len(MAX_FILE_BYTES + 1).unwrap();
    assert!(matches!(file_bytes(&big), Err(DriveError::TooLarge { .. })));
    assert!(matches!(file_bytes(dir.path()), Err(DriveError::Invalid(_))));
    assert!(matches!(file_bytes(&dir.path().join("gone.png")), Err(DriveError::NotFound(_))));
}

#[test]
fn a_full_path_splits_at_its_project_and_stat_says_what_is_there() {
    assert_eq!(split_project("hay-kot/ktrlr/plans/x.md"), Some(("hay-kot/ktrlr", "plans/x.md")));
    assert_eq!(split_project("shared/notes.md"), Some(("shared", "notes.md")));
    assert_eq!(split_project("workspaces/home/"), Some(("workspaces/home", "")));
    assert_eq!(split_project("shared"), Some(("shared", "")));
    assert_eq!(split_project("personal/notes/me.md"), Some(("personal", "notes/me.md")));
    assert_eq!(split_project("personal"), Some(("personal", "")));
    assert_eq!(split_project("hay-kot"), None, "an owner alone is no project");
    assert_eq!(split_project("workspaces"), None);
    let (_dir, root) = vault();
    assert_eq!(root.stat("hay-kot/ktrlr", "plans/x.md").unwrap(), EntryKind::Markdown);
    assert_eq!(root.stat("hay-kot/ktrlr", "plans").unwrap(), EntryKind::Dir);
    assert_eq!(root.stat("hay-kot/ktrlr", "").unwrap(), EntryKind::Dir);
    assert!(matches!(root.stat("hay-kot/ktrlr", "gone.md"), Err(DriveError::NotFound(_))));
    assert!(matches!(root.stat("hay-kot/ktrlr", "../recipinned"), Err(DriveError::Invalid(_))));
}

/// A project's files as a scan holds them, listed without `walk`: every shown file, in path order.
fn listed_files(dir: &Path, rel: &str, out: &mut Vec<String>) {
    let mut children: Vec<_> = fs::read_dir(dir).unwrap().map(|c| c.unwrap()).collect();
    children.sort_by_key(|c| c.file_name());
    for child in children {
        let name = child.file_name().to_string_lossy().into_owned();
        if is_skipped(&name) {
            continue;
        }
        let rel = if rel.is_empty() { name } else { format!("{rel}/{name}") };
        if child.file_type().unwrap().is_dir() {
            listed_files(&child.path(), &rel, out);
        } else {
            out.push(rel);
        }
    }
}

fn precomputed(root: &Root, project: &str) -> Option<ProjectFiles> {
    let mut files = Vec::new();
    listed_files(&root.path().join(project), "", &mut files);
    let documents = files.iter().filter(|f| matches!(kind_of(Path::new(f)), EntryKind::Markdown | EntryKind::Html)).cloned().collect();
    Some(ProjectFiles { project: project.to_owned(), files, documents })
}

#[test]
fn counted_and_precomputed_answers_match_the_walking_ones() {
    let (dir, root) = vault();
    write(dir.path(), "hay-kot/ktrlr/plans/deep/er/y.md", "# Y\n");
    write(dir.path(), "hay-kot/ktrlr/plans/deep/data.json", "{}");
    write(dir.path(), "hay-kot/ktrlr/plans/deep/.secret/z.md", "# skipped\n");
    write(dir.path(), "shared/a.md/b.md", "# a folder named like a document\n");
    write(dir.path(), "shared/a.md.html", "<p>x</p>");

    let counts = |from: Option<u32>| {
        root.projects_counted(|project| {
            // One project answers with a wrong number to prove the answer is used, the rest fall back to the walk.
            (project == "personal").then_some(from?)
        })
        .unwrap()
    };
    let walked = root.projects().unwrap();
    let all: Vec<_> = root
        .projects_counted(|project| {
            let mut files = Vec::new();
            listed_files(&root.path().join(project), "", &mut files);
            Some(files.iter().filter(|f| matches!(kind_of(Path::new(f)), EntryKind::Markdown | EntryKind::Html)).count() as u32)
        })
        .unwrap();
    assert_eq!(all, walked);
    assert_eq!(counts(None), walked, "None walks the project");
    let overridden = counts(Some(41));
    assert_eq!(overridden.iter().find(|p| p.path == "personal").unwrap().documents, 41);
    assert_eq!(overridden.iter().filter(|p| p.path != "personal").map(|p| p.documents).sum::<u32>(), walked.iter().filter(|p| p.path != "personal").map(|p| p.documents).sum::<u32>());

    let names = ["y", "x", "notes", "a", "a.md", "page", "er/y", "nope", "z", "about-me"].map(String::from);
    let paths = ["../notes.md", "deep/er/y.md", "deep/data.json", "x.md", "../image.png", "deep/.secret/z.md"].map(String::from);
    for (project, from) in [("hay-kot/ktrlr", "plans/x.md"), ("shared", "a.md.html"), ("personal", "about-me.md")] {
        let walked = root.resolve_links(project, Some(from), &names, &paths).unwrap();
        let given = root.resolve_links_with(project, Some(from), &names, &paths, |p| precomputed(&root, p)).unwrap();
        assert_eq!(given, walked, "{project}");
        let mixed = root.resolve_links_with(project, Some(from), &names, &paths, |p| (p != project).then(|| precomputed(&root, p)).flatten()).unwrap();
        assert_eq!(mixed, walked, "{project}, the own project walked");
    }
    assert!(root.resolve_links_with("shared/none", None, &[], &[], |_| None).is_err());
}
