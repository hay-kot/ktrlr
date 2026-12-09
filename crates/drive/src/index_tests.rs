use super::*;
use crate::index::Index;

fn write(root: &Path, rel: &str, text: &str) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn vault() -> (tempfile::TempDir, Root, Index) {
    let dir = tempfile::tempdir().unwrap();
    let root = Root::new(dir.path());
    (dir, root, Index::open_in_memory().unwrap())
}

fn paths(hits: &[Hit]) -> Vec<String> {
    hits.iter().map(|h| format!("{}:{}", h.project, h.path)).collect()
}

fn search(index: &Index, query: &str) -> Vec<String> {
    paths(&index.search(query, None, 20).unwrap())
}

#[test]
fn a_second_sync_reads_nothing_and_a_touched_file_is_the_only_one_read_again() {
    let (dir, root, mut index) = vault();
    write(dir.path(), "shared/a.md", "# Alpha\nfirst body\n");
    write(dir.path(), "shared/b.md", "# Beta\nsecond body\n");
    write(dir.path(), "hay-kot/ktrlr/c.html", "<html><title>Gamma</title><body>third body</body></html>");

    assert_eq!(index.sync_all(&root).unwrap(), Synced { indexed: 3, removed: 0 });
    assert_eq!(index.sync_all(&root).unwrap(), Synced { indexed: 0, removed: 0 });

    write(dir.path(), "shared/b.md", "# Beta\nsecond body, now longer\n");
    assert_eq!(index.sync_all(&root).unwrap(), Synced { indexed: 1, removed: 0 });
    assert_eq!(search(&index, "longer"), ["shared:b.md"]);
}

#[test]
fn a_delete_a_move_and_a_removed_project_leave_no_hits() {
    let (dir, root, mut index) = vault();
    write(dir.path(), "shared/a.md", "# A\nzebra\n");
    write(dir.path(), "hay-kot/ktrlr/b.md", "# B\nzebra\n");
    index.sync_all(&root).unwrap();
    assert_eq!(search(&index, "zebra"), ["hay-kot/ktrlr:b.md", "shared:a.md"]);

    fs::remove_file(dir.path().join("shared/a.md")).unwrap();
    assert_eq!(index.sync_project(&root, "shared").unwrap(), Synced { indexed: 0, removed: 1 });
    assert_eq!(search(&index, "zebra"), ["hay-kot/ktrlr:b.md"]);

    fs::create_dir_all(dir.path().join("hay-kot/ktrlr/old")).unwrap();
    fs::rename(dir.path().join("hay-kot/ktrlr/b.md"), dir.path().join("hay-kot/ktrlr/old/b.md")).unwrap();
    assert_eq!(index.sync_project(&root, "hay-kot/ktrlr").unwrap(), Synced { indexed: 1, removed: 1 });
    assert_eq!(search(&index, "zebra"), ["hay-kot/ktrlr:old/b.md"]);

    fs::remove_dir_all(dir.path().join("hay-kot")).unwrap();
    assert_eq!(index.sync_all(&root).unwrap().removed, 1);
    assert!(search(&index, "zebra").is_empty());
}

#[test]
fn a_new_root_clears_the_index_first() {
    let (first, root_a, mut index) = vault();
    let second = tempfile::tempdir().unwrap();
    write(first.path(), "shared/a.md", "# A\nlion\n");
    write(second.path(), "shared/a.md", "# A\ntiger\n");
    index.sync_all(&root_a).unwrap();
    assert_eq!(search(&index, "lion"), ["shared:a.md"]);

    let synced = index.sync_all(&Root::new(second.path())).unwrap();
    assert_eq!(synced, Synced { indexed: 1, removed: 1 });
    assert!(search(&index, "lion").is_empty(), "the same project and path under the old root is gone");
    assert_eq!(search(&index, "tiger"), ["shared:a.md"]);
}

#[test]
fn only_markdown_and_html_are_indexed_and_big_or_hidden_files_are_not() {
    let (dir, root, mut index) = vault();
    write(dir.path(), "shared/a.md", "# A\nvisible\n");
    write(dir.path(), "shared/data.json", "{\"visible\": 1}");
    write(dir.path(), "shared/.hidden/x.md", "visible\n");
    write(dir.path(), "shared/node_modules/x.md", "visible\n");
    write(dir.path(), "shared/big.md", &format!("visible {}", "x".repeat(MAX_READ_BYTES as usize)));
    write(dir.path(), "shared/binary.md", "visible");
    fs::write(dir.path().join("shared/binary.md"), [0xff, 0xfe, 0x00]).unwrap();
    index.sync_all(&root).unwrap();
    assert_eq!(search(&index, "visible"), ["shared:a.md"]);
    assert_eq!(index.sync_all(&root).unwrap(), Synced::default(), "a file that is not text is not read again");
}

#[test]
fn a_query_never_reaches_fts5_syntax() {
    let (dir, root, mut index) = vault();
    write(dir.path(), "shared/a.md", "# A\nplain words and a near miss, with-dash \"quoted\" star*\n");
    index.sync_all(&root).unwrap();
    for query in ["\"", "\"quoted", "*", "-", "NEAR(a b)", "a OR", "word*", "col:value", "(", "AND", "\"\"\"", "---", "^x", "near"] {
        index.search(query, None, 20).unwrap_or_else(|e| panic!("{query:?}: {e}"));
    }
    assert!(index.search("", None, 20).unwrap().is_empty());
    assert!(index.search("   ", None, 20).unwrap().is_empty());
    assert!(index.search("- *", None, 20).unwrap().is_empty());
    assert_eq!(search(&index, "NEAR"), ["shared:a.md"], "NEAR is a word");
    assert_eq!(search(&index, "\"quoted\""), ["shared:a.md"]);
    assert_eq!(search(&index, "with-dash"), ["shared:a.md"]);
    assert_eq!(search(&index, "pla wor"), Vec::<String>::new(), "only the last term is a prefix");
    assert_eq!(search(&index, "plain wor"), ["shared:a.md"]);
}

#[test]
fn every_term_must_match() {
    let (dir, root, mut index) = vault();
    write(dir.path(), "shared/a.md", "# A\napple banana\n");
    write(dir.path(), "shared/b.md", "# B\napple cherry\n");
    index.sync_all(&root).unwrap();
    assert_eq!(search(&index, "apple banana"), ["shared:a.md"]);
    assert_eq!(search(&index, "apple").len(), 2);
}

#[test]
fn a_title_hit_ranks_before_a_body_hit_and_a_project_limits_the_search() {
    let (dir, root, mut index) = vault();
    write(dir.path(), "shared/body.md", "# Notes\nkubernetes rollout kubernetes rollout\n");
    write(dir.path(), "shared/title.md", "# Kubernetes\nnothing else\n");
    write(dir.path(), "hay-kot/ktrlr/other.md", "# Other\nkubernetes\n");
    index.sync_all(&root).unwrap();
    assert_eq!(search(&index, "kubernetes")[0], "shared:title.md");
    assert_eq!(index.search("kubernetes", Some("shared"), 20).unwrap().len(), 2);
    assert_eq!(index.search("kubernetes", None, 2).unwrap().len(), 2);
    assert_eq!(index.search("kubernetes", None, 20).unwrap().len(), 3);
}

#[test]
fn a_snippet_is_plain_text_with_character_ranges_of_the_match() {
    let (dir, root, mut index) = vault();
    write(dir.path(), "shared/a.md", "---\ntitle: Front\n---\n# Heading\n\nThe quick   brown\nfox jumps over the lazy dog\n");
    index.sync_all(&root).unwrap();
    let hit = index.search("fox", None, 5).unwrap().remove(0);
    assert!(!hit.snippet.contains(['\u{1}', '\u{2}', '\n']), "{:?}", hit.snippet);
    assert!(!hit.snippet.contains("  "), "whitespace runs fold: {:?}", hit.snippet);
    let chars: Vec<char> = hit.snippet.chars().collect();
    let matched: Vec<String> = hit.ranges.iter().map(|&(s, e)| chars[s as usize..e as usize].iter().collect()).collect();
    assert_eq!(matched, ["fox"]);
    assert_eq!((hit.title.as_deref(), hit.kind, hit.project.as_str(), hit.path.as_str()), (Some("Front"), EntryKind::Markdown, "shared", "a.md"));
    assert!(hit.modified.ends_with('Z'), "{}", hit.modified);
}

#[test]
fn a_title_only_match_falls_back_to_the_title_snippet() {
    let (dir, root, mut index) = vault();
    write(dir.path(), "shared/a.md", "---\ntitle: Quarterly roadmap\n---\nunrelated words only\n");
    index.sync_all(&root).unwrap();
    let hit = index.search("roadmap", None, 5).unwrap().remove(0);
    assert_eq!(hit.snippet, "Quarterly roadmap");
    assert_eq!(hit.ranges, [(10, 17)]);
}

#[test]
fn html_is_searched_by_its_text_not_its_markup() {
    let (dir, root, mut index) = vault();
    write(
        dir.path(),
        "shared/p.html",
        "<html><head><title>Report</title><style>.zzstyle { color: red }</style></head><body><!-- zzcomment --><script>var zzscript = 1;</script><p class=\"zzattr\">Fish &amp; chips</p></body></html>",
    );
    index.sync_all(&root).unwrap();
    assert_eq!(search(&index, "chips"), ["shared:p.html"]);
    assert_eq!(search(&index, "fish"), ["shared:p.html"]);
    for hidden in ["zzstyle", "zzcomment", "zzscript", "zzattr", "html"] {
        assert!(search(&index, hidden).is_empty(), "{hidden}");
    }
    assert_eq!(index.search("report", None, 5).unwrap()[0].title.as_deref(), Some("Report"));
}

#[test]
fn an_index_file_reopens_with_its_content_and_refuses_another_schema() {
    let (dir, root, _) = vault();
    write(dir.path(), "shared/a.md", "# A\npersisted\n");
    let file = dir.path().join("index.db");
    Index::open(&file).unwrap().sync_all(&root).unwrap();
    let reopened = Index::open(&file).unwrap();
    assert_eq!(paths(&reopened.search("persisted", None, 5).unwrap()), ["shared:a.md"]);
    drop(reopened);

    rusqlite::Connection::open(&file).unwrap().execute("UPDATE meta SET value = '0' WHERE key = 'schema'", []).unwrap();
    assert!(Index::open(&file).is_err());
}

const GLOSSARY: &str = "# Terms\n\n```glossary\n- term: gate session\n  aliases: [the gate]\n  def: The one session that runs the full build. It also cuts releases.\n- term: bad\n```\n";

fn term_names(index: &Index, projects: &[&str], doc: Option<(&str, &str)>) -> Vec<String> {
    index.terms(projects, doc).unwrap().into_iter().map(|t| format!("{}:{}:{}", t.project, t.path, t.entry.term)).collect()
}

#[test]
fn glossary_files_index_their_terms_and_errors_and_a_docs_own_fence_stays_with_it() {
    let (dir, root, mut index) = vault();
    write(dir.path(), "hay-kot/ktrlr/glossary.md", GLOSSARY);
    write(dir.path(), "hay-kot/ktrlr/glossary/ops.md", "```ktrlr-glossary\n- term: trim\n  def: Drops stale build output.\n```\n");
    write(dir.path(), "hay-kot/ktrlr/plan.md", "# Plan\n\n```glossary\n- term: slice\n  def: One pushed step.\n```\n");
    write(dir.path(), "hay-kot/ktrlr/docs/glossary.md", "```glossary\n- term: nested\n  def: Not a glossary file.\n```\n");
    write(dir.path(), "shared/glossary.md", "```glossary\n- term: Drive\n  def: The documents.\n```\n");
    index.sync_all(&root).unwrap();

    assert_eq!(term_names(&index, &["hay-kot/ktrlr"], None), ["hay-kot/ktrlr:glossary.md:gate session", "hay-kot/ktrlr:glossary/ops.md:trim"]);
    assert_eq!(term_names(&index, &["hay-kot/ktrlr", "shared"], Some(("hay-kot/ktrlr", "plan.md"))).len(), 4, "the doc's own term joins when it is named");
    assert_eq!(term_names(&index, &[], Some(("hay-kot/ktrlr", "docs/glossary.md"))), ["hay-kot/ktrlr:docs/glossary.md:nested"]);
    assert_eq!(index.glossary_projects().unwrap(), ["hay-kot/ktrlr", "shared"]);
    let errors = index.term_errors(&["hay-kot/ktrlr"], None).unwrap();
    assert_eq!(errors.len(), 1);
    assert!(errors[0].error.starts_with("line 3: entry 2:"), "{errors:?}");

    write(dir.path(), "hay-kot/ktrlr/glossary.md", "```glossary\n- term: gate\n  def: Shorter now.\n```\n");
    fs::remove_file(dir.path().join("hay-kot/ktrlr/glossary/ops.md")).unwrap();
    index.sync_all(&root).unwrap();
    assert_eq!(term_names(&index, &["hay-kot/ktrlr"], None), ["hay-kot/ktrlr:glossary.md:gate"], "an edit replaces the file's terms and a delete drops them");
    assert!(index.term_errors(&["hay-kot/ktrlr"], None).unwrap().is_empty());
}

#[test]
fn a_glossary_term_and_error_count_lines_from_the_top_of_the_file_past_its_front_matter() {
    let (dir, root, mut index) = vault();
    write(dir.path(), "shared/glossary.md", "---\ntitle: Terms\n---\n```glossary\n- term: slice\n  def: One pushed step.\n- term: bad\n```\n");
    index.sync_all(&root).unwrap();
    let lines: Vec<u32> = index.terms(&["shared"], None).unwrap().into_iter().map(|t| t.line).collect();
    assert_eq!(lines, [4], "the fence opens on the file's line 4");
    let errors = index.term_errors(&["shared"], None).unwrap();
    assert!(errors.len() == 1 && errors[0].error.starts_with("line 4: "), "{errors:?}");
}
