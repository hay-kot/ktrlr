use super::*;

const REPO: &str = "hay-kot/ktrlr";

fn write(root: &Path, rel: &str, text: &str) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn vault() -> (tempfile::TempDir, Root) {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "hay-kot/ktrlr/plans/x.md", "# x\n");
    write(dir.path(), "hay-kot/ktrlr/plans/page.html", "<title>p</title>");
    write(dir.path(), "hay-kot/ktrlr/image.png", "png");
    write(dir.path(), "hay-kot/ktrlr/notes.txt", "txt");
    write(dir.path(), "hay-kot/ktrlr/a/inner.md", "# inner\n");
    write(dir.path(), "hay-kot/ktrlr/ab/other.md", "# other\n");
    write(dir.path(), "shared/s.md", "# s\n");
    write(dir.path(), "workspaces/home/todo.md", "todo\n");
    let root = Root::new(dir.path());
    (dir, root)
}

fn invalid(result: Result<impl std::fmt::Debug, DriveError>) -> String {
    match result {
        Err(DriveError::Invalid(text)) => text,
        other => panic!("expected Invalid, got {other:?}"),
    }
}

fn not_found(result: Result<impl std::fmt::Debug, DriveError>) {
    assert!(matches!(result, Err(DriveError::NotFound(_))), "{result:?}");
}

/// Every path under the root with its content, to prove a refusal changed nothing.
fn snapshot(root: &Path) -> Vec<(String, Option<String>)> {
    fn visit(dir: &Path, root: &Path, out: &mut Vec<(String, Option<String>)>) {
        let mut children: Vec<_> = fs::read_dir(dir).unwrap().map(|c| c.unwrap().path()).collect();
        children.sort();
        for child in children {
            let rel = child.strip_prefix(root).unwrap().display().to_string();
            if child.is_dir() {
                out.push((rel, None));
                visit(&child, root, out);
            } else {
                out.push((rel, Some(fs::read_to_string(&child).unwrap_or_default())));
            }
        }
    }
    let mut out = Vec::new();
    visit(root, root, &mut out);
    out
}

#[test]
fn mkdir_makes_nested_folders_shallowest_first() {
    let (dir, root) = vault();
    let created = root.mkdir(REPO, "notes/deep/er").unwrap();
    assert_eq!(created, ["notes", "notes/deep", "notes/deep/er"]);
    assert!(dir.path().join("hay-kot/ktrlr/notes/deep/er").is_dir());
    assert_eq!(root.mkdir(REPO, "a/new").unwrap(), ["a/new"]);
}

#[test]
fn mkdir_trims_and_drops_a_trailing_slash() {
    let (dir, root) = vault();
    assert_eq!(root.mkdir(REPO, "  fresh/  ").unwrap(), ["fresh"]);
    assert!(dir.path().join("hay-kot/ktrlr/fresh").is_dir());
}

#[test]
fn mkdir_refuses_an_existing_folder_or_file_with_the_project_name() {
    let (_dir, root) = vault();
    assert_eq!(invalid(root.mkdir(REPO, "plans")), r#""plans" already exists in hay-kot/ktrlr"#);
    assert_eq!(invalid(root.mkdir(REPO, "image.png")), r#""image.png" already exists in hay-kot/ktrlr"#);
    assert_eq!(invalid(root.mkdir("shared", "s.md")), r#""s.md" already exists in shared"#);
    assert_eq!(invalid(root.mkdir("workspaces/home", "todo.md")), r#""todo.md" already exists in home"#);
}

#[test]
fn mkdir_refuses_empty_absolute_dot_hidden_and_backslash_segments() {
    let (_dir, root) = vault();
    for path in ["", "/abs", "a//b", "a/./b", "../x", "a/../b", ".hidden", "a/.git", "node_modules", "a\\b"] {
        invalid(root.mkdir(REPO, path));
    }
    assert!(!root.project_path(REPO).unwrap().join("a/.git").exists());
}

#[test]
fn mkdir_refuses_a_file_in_the_middle_of_the_path_and_makes_nothing() {
    let (dir, root) = vault();
    let before = snapshot(dir.path());
    assert_eq!(invalid(root.mkdir(REPO, "image.png/sub")), r#""image.png" is a file, not a folder"#);
    assert_eq!(invalid(root.mkdir(REPO, "plans/x.md/a/b")), r#""x.md" is a file, not a folder"#);
    assert_eq!(snapshot(dir.path()), before);
}

#[test]
fn mkdir_in_a_project_that_is_a_file_refuses_without_a_panic() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "shared", "not a folder");
    let root = Root::new(dir.path());
    assert_eq!(invalid(root.mkdir("shared", "a")), r#""shared" is a file, not a folder"#);
}

#[test]
fn mkdir_never_makes_the_project_folder() {
    let (dir, root) = vault();
    not_found(root.mkdir("hay-kot/missing", "a"));
    not_found(root.mkdir("workspaces/nope", "a"));
    assert!(!dir.path().join("hay-kot/missing").exists());
}

#[test]
fn mkdir_refuses_a_text_that_is_not_a_project() {
    let (_dir, root) = vault();
    invalid(root.mkdir("hay-kot", "a"));
    invalid(root.mkdir("../x/y", "a"));
}

#[cfg(unix)]
#[test]
fn mkdir_refuses_a_symlink_on_the_way_and_writes_nothing_through_it() {
    let (dir, root) = vault();
    let outside = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink(outside.path(), dir.path().join("hay-kot/ktrlr/link")).unwrap();
    assert_eq!(invalid(root.mkdir(REPO, "link/new")), "hay-kot/ktrlr/link is a symlink");
    assert!(fs::read_dir(outside.path()).unwrap().next().is_none());
    std::os::unix::fs::symlink(outside.path(), dir.path().join("hay-kot/linked")).unwrap();
    assert_eq!(invalid(root.mkdir("hay-kot/linked", "new")), "hay-kot/linked is a symlink");
}

#[test]
fn rename_keeps_a_markdown_extension() {
    let (dir, root) = vault();
    let moved = root.move_to(REPO, "plans/x.md", "plans/b", true).unwrap();
    assert_eq!(moved, Moved { from: "plans/x.md".into(), to: "plans/b.md".into(), kind: EntryKind::Markdown, moved: true });
    assert!(dir.path().join("hay-kot/ktrlr/plans/b.md").is_file());
    assert!(!dir.path().join("hay-kot/ktrlr/plans/x.md").exists());
    let moved = root.move_to(REPO, "plans/b.md", "plans/b.txt", true).unwrap();
    assert_eq!(moved.to, "plans/b.txt.md");
    let moved = root.move_to(REPO, "plans/b.txt.md", "plans/B.MD", true).unwrap();
    assert_eq!(moved.to, "plans/B.MD");
}

#[test]
fn rename_keeps_an_html_extension() {
    let (_dir, root) = vault();
    let moved = root.move_to(REPO, "plans/page.html", "plans/doc", true).unwrap();
    assert_eq!((moved.to.as_str(), moved.kind), ("plans/doc.html", EntryKind::Html));
}

#[test]
fn rename_refuses_the_other_document_extension() {
    let (dir, root) = vault();
    let before = snapshot(dir.path());
    let text = invalid(root.move_to(REPO, "plans/x.md", "plans/b.html", true));
    assert_eq!(text, r#""b.html" would change its kind; keep the extension"#);
    invalid(root.move_to(REPO, "plans/page.html", "plans/p.md", true));
    assert_eq!(snapshot(dir.path()), before);
}

#[test]
fn a_file_of_another_kind_renames_freely_except_to_a_document_name() {
    let (dir, root) = vault();
    assert_eq!(root.move_to(REPO, "image.png", "photo.jpg", true).unwrap().to, "photo.jpg");
    assert_eq!(root.move_to(REPO, "notes.txt", "notes", true).unwrap().to, "notes");
    let before = snapshot(dir.path());
    assert_eq!(invalid(root.move_to(REPO, "photo.jpg", "photo.md", true)), r#""photo.md" would change its kind; keep the extension"#);
    invalid(root.move_to(REPO, "photo.jpg", "photo.HTML", true));
    assert_eq!(snapshot(dir.path()), before);
}

#[test]
fn a_folder_renames_without_an_extension_rule() {
    let (dir, root) = vault();
    let moved = root.move_to(REPO, "plans", "plans.md", true).unwrap();
    assert_eq!((moved.to.as_str(), moved.kind), ("plans.md", EntryKind::Dir));
    assert!(dir.path().join("hay-kot/ktrlr/plans.md/x.md").is_file());
}

#[test]
fn rename_refuses_a_slash_a_leading_dot_and_a_different_folder() {
    let (dir, root) = vault();
    let before = snapshot(dir.path());
    let text = invalid(root.move_to(REPO, "plans/x.md", "plans/.hid", true));
    assert_eq!(text, r#"".hid" is not a valid name: use one name with no slash that does not start with a dot"#);
    invalid(root.move_to(REPO, "plans/x.md", "plans/sub/y.md", true));
    invalid(root.move_to(REPO, "plans/x.md", "plans/", true));
    invalid(root.move_to(REPO, "plans/x.md", "plans/node_modules", true));
    invalid(root.move_to(REPO, "plans/x.md", "x.md", true));
    invalid(root.move_to(REPO, "plans/x.md", "a/x.md", true));
    invalid(root.move_to(REPO, "image.png", "a/b.png", true));
    invalid(root.move_to(REPO, "image.png", ".png", true));
    assert_eq!(snapshot(dir.path()), before);
}

#[test]
fn a_move_without_rename_may_change_the_folder_and_keeps_the_name() {
    let (dir, root) = vault();
    let moved = root.move_to(REPO, "plans/x.md", "a/x.md", false).unwrap();
    assert_eq!(moved.to, "a/x.md");
    assert!(dir.path().join("hay-kot/ktrlr/a/x.md").is_file());
    let moved = root.move_to(REPO, "a/x.md", "a/y", false).unwrap();
    assert_eq!(moved.to, "a/y.md");
}

#[test]
fn a_move_creates_missing_parents() {
    let (dir, root) = vault();
    let moved = root.move_to(REPO, "image.png", "assets/img/image.png", false).unwrap();
    assert_eq!(moved.to, "assets/img/image.png");
    assert!(dir.path().join("hay-kot/ktrlr/assets/img/image.png").is_file());
}

#[test]
fn the_same_name_is_a_no_op() {
    let (dir, root) = vault();
    let before = snapshot(dir.path());
    let moved = root.move_to(REPO, "plans/x.md", "plans/x.md", true).unwrap();
    assert_eq!(moved, Moved { from: "plans/x.md".into(), to: "plans/x.md".into(), kind: EntryKind::Markdown, moved: false });
    assert!(!root.move_to(REPO, "plans/x.md", "plans/x", false).unwrap().moved);
    assert!(!root.move_to(REPO, "plans", "plans", false).unwrap().moved);
    assert_eq!(snapshot(dir.path()), before);
}

#[test]
fn a_case_only_change_is_a_rename() {
    let (dir, root) = vault();
    let moved = root.move_to(REPO, "plans/x.md", "plans/X.md", true).unwrap();
    assert!(moved.moved);
    let names: Vec<_> = fs::read_dir(dir.path().join("hay-kot/ktrlr/plans")).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
    assert!(names.contains(&"X.md".to_owned()) && !names.contains(&"x.md".to_owned()), "{names:?}");
    root.move_to(REPO, "plans", "Plans", true).unwrap();
    assert!(fs::read_dir(dir.path().join("hay-kot/ktrlr")).unwrap().any(|e| e.unwrap().file_name() == "Plans"));
}

#[test]
fn a_case_only_change_to_another_existing_file_is_refused() {
    let (dir, root) = vault();
    write(dir.path(), "hay-kot/ktrlr/plans/Y.md", "other");
    if dir.path().join("hay-kot/ktrlr/plans/y.md").exists() {
        return;
    }
    write(dir.path(), "hay-kot/ktrlr/plans/y2.md", "second");
    invalid(root.move_to(REPO, "plans/y2.md", "plans/Y.md", true));
}

#[test]
fn an_existing_target_is_refused_with_the_project_name() {
    let (dir, root) = vault();
    write(dir.path(), "hay-kot/ktrlr/plans/y.md", "y");
    assert_eq!(invalid(root.move_to(REPO, "a/inner.md", "plans/y.md", false)), r#""plans/y.md" already exists in hay-kot/ktrlr"#);
    let before = snapshot(dir.path());
    invalid(root.move_to(REPO, "image.png", "plans", false));
    write(dir.path(), "shared/t.md", "t");
    assert_eq!(invalid(root.move_to("shared", "s.md", "t.md", true)), r#""t.md" already exists in shared"#);
    write(dir.path(), "workspaces/home/other.md", "o");
    assert_eq!(invalid(root.move_to("workspaces/home", "todo.md", "other.md", true)), r#""other.md" already exists in home"#);
    assert!(before.iter().all(|(rel, _)| dir.path().join(rel).exists()));
}

#[test]
fn a_folder_cannot_move_into_itself_or_its_subtree() {
    let (dir, root) = vault();
    let before = snapshot(dir.path());
    assert_eq!(invalid(root.move_to(REPO, "a", "a/b", false)), r#"cannot move "a" into itself"#);
    invalid(root.move_to(REPO, "a", "a/new/deeper/a", false));
    assert_eq!(snapshot(dir.path()), before);
}

#[test]
fn a_folder_may_move_into_a_sibling_whose_name_starts_the_same() {
    let (dir, root) = vault();
    let moved = root.move_to(REPO, "a", "ab/a", false).unwrap();
    assert_eq!(moved.to, "ab/a");
    assert!(dir.path().join("hay-kot/ktrlr/ab/a/inner.md").is_file());
    let moved = root.move_to(REPO, "ab", "a/ab", false).unwrap();
    assert!(moved.moved);
}

#[test]
fn a_refused_move_creates_no_folder() {
    let (dir, root) = vault();
    let before = snapshot(dir.path());
    invalid(root.move_to(REPO, "plans/x.md", "new/deep/page.html", false));
    invalid(root.move_to(REPO, "plans/x.md", "new/deep/.hidden", false));
    invalid(root.move_to(REPO, "a", "a/new/deep/a", false));
    invalid(root.move_to(REPO, "image.png", "image.png/sub/x.png", false));
    not_found(root.move_to(REPO, "gone.md", "new/deep/gone.md", false));
    assert_eq!(snapshot(dir.path()), before);
}

#[test]
fn a_moved_folder_keeps_its_contents() {
    let (dir, root) = vault();
    root.move_to(REPO, "plans", "archive/old-plans", false).unwrap();
    let base = dir.path().join("hay-kot/ktrlr/archive/old-plans");
    assert_eq!(fs::read_to_string(base.join("x.md")).unwrap(), "# x\n");
    assert!(base.join("page.html").is_file());
    assert!(!dir.path().join("hay-kot/ktrlr/plans").exists());
}

#[test]
fn the_project_folder_cannot_be_moved() {
    let (_dir, root) = vault();
    assert_eq!(invalid(root.move_to(REPO, "", "x", false)), "the project folder cannot be renamed or moved");
}

#[test]
fn a_missing_source_or_project_is_not_found() {
    let (_dir, root) = vault();
    not_found(root.move_to(REPO, "plans/none.md", "plans/y.md", false));
    not_found(root.move_to(REPO, "none/x.md", "y.md", false));
    not_found(root.move_to("hay-kot/missing", "x.md", "y.md", false));
    not_found(root.delete(REPO, "none.md"));
    not_found(root.delete("hay-kot/missing", "x.md"));
}

#[test]
fn a_destination_parent_that_is_a_file_is_refused() {
    let (dir, root) = vault();
    let before = snapshot(dir.path());
    assert_eq!(invalid(root.move_to(REPO, "plans/x.md", "image.png/x.md", false)), r#""image.png" is not a folder"#);
    assert_eq!(invalid(root.move_to(REPO, "plans/x.md", "notes.txt/a/b/x.md", false)), r#""notes.txt" is not a folder"#);
    assert_eq!(snapshot(dir.path()), before);
}

#[test]
fn a_move_target_cannot_escape_the_project() {
    let (dir, root) = vault();
    let before = snapshot(dir.path());
    for to in ["../x.md", "plans/../../x.md", "/abs/x.md", "a\\x.md", ".git/x.md", "", "plans//x.md"] {
        invalid(root.move_to(REPO, "plans/x.md", to, false));
    }
    invalid(root.move_to(REPO, "../shared/s.md", "s.md", false));
    invalid(root.move_to(REPO, "plans/../image.png", "i.png", false));
    invalid(root.move_to("../shared", "s.md", "t.md", false));
    assert_eq!(snapshot(dir.path()), before);
}

#[cfg(unix)]
#[test]
fn a_move_refuses_a_symlink_as_source_or_on_the_target_path() {
    let (dir, root) = vault();
    let outside = tempfile::tempdir().unwrap();
    write(outside.path(), "secret.md", "secret");
    let project = dir.path().join("hay-kot/ktrlr");
    std::os::unix::fs::symlink(outside.path(), project.join("link")).unwrap();
    std::os::unix::fs::symlink(outside.path().join("secret.md"), project.join("file-link.md")).unwrap();
    assert_eq!(invalid(root.move_to(REPO, "link", "moved", false)), "hay-kot/ktrlr/link is a symlink");
    invalid(root.move_to(REPO, "file-link.md", "moved.md", false));
    invalid(root.move_to(REPO, "link/secret.md", "moved.md", false));
    assert_eq!(invalid(root.move_to(REPO, "image.png", "link/image.png", false)), "hay-kot/ktrlr/link is a symlink");
    invalid(root.move_to(REPO, "image.png", "link", false));
    assert!(!outside.path().join("image.png").exists());
    assert!(project.join("image.png").exists());
}

#[test]
fn delete_removes_a_document() {
    let (dir, root) = vault();
    let deleted = root.delete(REPO, "plans/x.md").unwrap();
    assert_eq!(deleted, Deleted { path: "plans/x.md".into(), kind: EntryKind::Markdown });
    assert!(!dir.path().join("hay-kot/ktrlr/plans/x.md").exists());
    assert_eq!(root.delete(REPO, "image.png").unwrap().kind, EntryKind::Image);
}

#[test]
fn delete_removes_an_empty_folder_and_one_with_a_lone_ds_store() {
    let (dir, root) = vault();
    let project = dir.path().join("hay-kot/ktrlr");
    fs::create_dir(project.join("empty")).unwrap();
    assert_eq!(root.delete(REPO, "empty").unwrap(), Deleted { path: "empty".into(), kind: EntryKind::Dir });
    assert!(!project.join("empty").exists());
    write(dir.path(), "hay-kot/ktrlr/finder/.DS_Store", "x");
    root.delete(REPO, "finder").unwrap();
    assert!(!project.join("finder").exists());
}

#[test]
fn delete_refuses_a_folder_with_content_with_the_contract_text() {
    let (dir, root) = vault();
    let before = snapshot(dir.path());
    let text = invalid(root.delete(REPO, "plans"));
    assert_eq!(text, r#"folder "plans" is not empty; move or delete what is in it first"#);
    write(dir.path(), "hay-kot/ktrlr/keep/.keep", "");
    invalid(root.delete(REPO, "keep"));
    write(dir.path(), "hay-kot/ktrlr/two/.DS_Store", "");
    write(dir.path(), "hay-kot/ktrlr/two/.other", "");
    invalid(root.delete(REPO, "two"));
    fs::create_dir_all(dir.path().join("hay-kot/ktrlr/nested/.DS_Store")).unwrap();
    invalid(root.delete(REPO, "nested"));
    assert!(dir.path().join("hay-kot/ktrlr/two/.DS_Store").exists());
    assert!(before.iter().all(|(rel, _)| dir.path().join(rel).exists()));
}

#[cfg(unix)]
#[test]
fn delete_refuses_a_symlink_and_counts_a_symlink_inside_as_content() {
    let (dir, root) = vault();
    let outside = tempfile::tempdir().unwrap();
    write(outside.path(), "secret.md", "secret");
    let project = dir.path().join("hay-kot/ktrlr");
    std::os::unix::fs::symlink(outside.path().join("secret.md"), project.join("file-link.md")).unwrap();
    assert_eq!(invalid(root.delete(REPO, "file-link.md")), "hay-kot/ktrlr/file-link.md is a symlink");
    assert!(outside.path().join("secret.md").exists());
    fs::create_dir(project.join("holder")).unwrap();
    std::os::unix::fs::symlink(outside.path(), project.join("holder/link")).unwrap();
    invalid(root.delete(REPO, "holder"));
    std::os::unix::fs::symlink(outside.path(), project.join("dir-link")).unwrap();
    invalid(root.delete(REPO, "dir-link/secret.md"));
    assert!(outside.path().join("secret.md").exists());
}

#[test]
fn delete_refuses_the_project_folder_and_a_path_that_escapes() {
    let (dir, root) = vault();
    assert_eq!(invalid(root.delete(REPO, "")), "the project folder cannot be deleted");
    invalid(root.delete(REPO, "../../shared"));
    invalid(root.delete(REPO, "/etc/passwd"));
    assert!(dir.path().join("hay-kot/ktrlr").is_dir() && dir.path().join("shared/s.md").exists());
}

#[test]
fn project_path_joins_the_project_without_checking_it_exists() {
    let (dir, root) = vault();
    assert_eq!(root.project_path(REPO).unwrap(), dir.path().join("hay-kot/ktrlr"));
    assert_eq!(root.project_path("shared").unwrap(), dir.path().join("shared"));
    assert_eq!(root.project_path("workspaces/nope").unwrap(), dir.path().join("workspaces/nope"));
    invalid(root.project_path("hay-kot"));
    invalid(root.project_path("../x/y"));
}

#[test]
fn a_project_is_named_as_a_person_knows_it() {
    assert_eq!(project_name("hay-kot/ktrlr"), "hay-kot/ktrlr");
    assert_eq!(project_name("shared"), "shared");
    assert_eq!(project_name("workspaces/home"), "home");
}

#[test]
fn check_name_takes_one_plain_name() {
    for good in ["a", "a.md", "a b", "a.b.c", "x-y_z"] {
        assert!(check_name(good).is_ok(), "{good}");
    }
    for bad in ["", ".a", ".", "..", "a/b", "/a", "a/", "a\\b", "a\0b", "node_modules"] {
        assert!(check_name(bad).is_err(), "{bad:?}");
    }
}

#[test]
fn keep_kind_adds_keeps_or_refuses_the_extension() {
    assert_eq!(keep_kind("b", Some("md")).unwrap(), "b.md");
    assert_eq!(keep_kind("b.txt", Some("md")).unwrap(), "b.txt.md");
    assert_eq!(keep_kind("b.md", Some("md")).unwrap(), "b.md");
    assert_eq!(keep_kind("B.MD", Some("md")).unwrap(), "B.MD");
    assert_eq!(keep_kind("b", Some("html")).unwrap(), "b.html");
    assert_eq!(keep_kind("b.HTML", Some("html")).unwrap(), "b.HTML");
    assert_eq!(keep_kind("b.html", Some("md")).unwrap_err().to_string(), r#""b.html" would change its kind; keep the extension"#);
    assert!(keep_kind("b.MD", Some("html")).is_err());
    assert_eq!(keep_kind("b.png", None).unwrap(), "b.png");
    assert_eq!(keep_kind("mdx", None).unwrap(), "mdx");
    assert!(keep_kind("b.md", None).is_err());
    assert!(keep_kind("b.Html", None).is_err());
}

#[test]
fn is_inside_compares_whole_segments() {
    assert!(is_inside("a/b", "a"));
    assert!(is_inside("a/b/c", "a"));
    assert!(is_inside("a", "a"));
    assert!(!is_inside("ab", "a"));
    assert!(!is_inside("ab/c", "a"));
    assert!(!is_inside("a", "a/b"));
}

#[test]
fn is_empty_dir_allows_only_a_ds_store_file() {
    let dir = tempfile::tempdir().unwrap();
    assert!(is_empty_dir(dir.path()).unwrap());
    write(dir.path(), ".DS_Store", "");
    assert!(is_empty_dir(dir.path()).unwrap());
    write(dir.path(), ".keep", "");
    assert!(!is_empty_dir(dir.path()).unwrap());
    let only_keep = tempfile::tempdir().unwrap();
    write(only_keep.path(), ".keep", "");
    assert!(!is_empty_dir(only_keep.path()).unwrap());
    let ds_dir = tempfile::tempdir().unwrap();
    fs::create_dir(ds_dir.path().join(".DS_Store")).unwrap();
    assert!(!is_empty_dir(ds_dir.path()).unwrap());
    assert!(matches!(is_empty_dir(&dir.path().join("gone")), Err(DriveError::NotFound(_))));
}

#[test]
fn is_same_file_follows_the_file_not_the_spelling() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "a.txt", "a");
    write(dir.path(), "b.txt", "b");
    assert!(is_same_file(&dir.path().join("a.txt"), &dir.path().join("a.txt")));
    assert!(!is_same_file(&dir.path().join("a.txt"), &dir.path().join("b.txt")));
    assert!(!is_same_file(&dir.path().join("a.txt"), &dir.path().join("none.txt")));
}

#[test]
fn put_writes_a_new_file_and_never_replaces_one() {
    let (dir, root) = vault();
    assert_eq!(root.put(REPO, "plans/shot.png", b"\x89PNG").unwrap(), EntryKind::Image);
    assert_eq!(fs::read(dir.path().join("hay-kot/ktrlr/plans/shot.png")).unwrap(), b"\x89PNG");
    assert!(invalid(root.put(REPO, "plans/shot.png", b"again")).contains("already exists"));
    assert!(invalid(root.put(REPO, "plans", b"x")).contains("already exists"));
    assert!(matches!(root.put(REPO, "gone/shot.png", b"x"), Err(DriveError::NotFound(_))));
    assert!(invalid(root.put(REPO, "notes.txt/shot.png", b"x")).contains("not a folder"));
    for bad in ["../x.png", "/x.png", ".x.png", "plans/.x.png", ""] {
        invalid(root.put(REPO, bad, b"x"));
    }
    let big = vec![0u8; MAX_FILE_BYTES as usize + 1];
    assert!(matches!(root.put(REPO, "big.png", &big), Err(DriveError::TooLarge { .. })));
    let names: Vec<_> = fs::read_dir(dir.path().join("hay-kot/ktrlr/plans")).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
    assert!(!names.iter().any(|n| n.ends_with(".partial")), "{names:?}");
}
