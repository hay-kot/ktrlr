use super::*;

const PATH: &str = "plans/address-form.md";
const TEXT: &str = "# Address form\n\nStreet and number are one field.\n\nThe postcode is checked.\n";

fn doc() -> Board {
    Board::Document(PATH.into())
}

fn send_doc() -> SendBoard {
    SendBoard::Document(PATH.into())
}

fn guest(id: u8) -> Who {
    Who { by: Author::Guest { id, name: format!("Guest {id}") }, sees_from: 0 }
}

fn host() -> Who {
    Who { by: Author::Host { name: "Priya".into() }, sees_from: 0 }
}

fn agent() -> Who {
    Who { by: Author::Agent { name: "claude".into() }, sees_from: 0 }
}

fn started(threads: &mut Threads, who: &Who, id: &str) {
    threads.start(who, id.into(), &doc(), place(TEXT, "one field", 3).unwrap(), "Split this?", 1_000).unwrap();
}

fn send(threads: &Threads, seen: u64) -> Result<Sending, ThreadRefused> {
    let none = HashSet::new();
    threads.to_send(&Named { board: &send_doc(), file: None }, seen, &Scope { sees_from: 0, takes: &|_| true, under_way: &none, shown: &|_| true })
}

fn place_again(threads: &mut Threads, text: &str, now: u64) -> Vec<Change> {
    let found = find_again(text, threads.quotes(&doc()));
    threads.place_at(&doc(), &found, now)
}

fn why(result: Result<Change, ThreadRefused>) -> Option<ThreadRefused> {
    result.err()
}

#[test]
fn only_the_author_edits_and_only_the_author_or_the_hosts_side_deletes() {
    let mut threads = Threads::default();
    started(&mut threads, &guest(1), "aaaa");
    threads.reply(&host(), "aaaa", "From the host", 1_001).unwrap();
    threads.reply(&agent(), "aaaa", "From the agent", 1_002).unwrap();
    for (who, comment) in [(guest(2), "c1"), (host(), "c1"), (agent(), "c1"), (guest(1), "c2"), (agent(), "c2"), (guest(1), "c3"), (host(), "c3")] {
        assert_eq!(why(threads.edit(&who, "aaaa", comment, "Other words", 1_003)), Some(ThreadRefused::NotAllowed), "{who:?} on {comment}");
    }
    for (who, comment) in [(guest(2), "c1"), (guest(1), "c2"), (guest(1), "c3")] {
        assert_eq!(why(threads.delete(&who, "aaaa", comment, 1_003)), Some(ThreadRefused::NotAllowed), "{who:?} on {comment}");
    }
    let (_, Some(edited)) = threads.edit(&guest(1), "aaaa", "c1", "Split it.", 1_004).unwrap().now.unwrap() else { panic!("the comment") };
    assert!(edited.edited && edited.text == "Split it.");
    threads.delete(&agent(), "aaaa", "c2", 1_005).unwrap();
    threads.delete(&host(), "aaaa", "c3", 1_006).unwrap();
    assert_eq!(threads.list(&doc(), 0).0[0].comments.len(), 1);
}

#[test]
fn a_guest_resolves_and_reopens_only_what_it_started_and_the_hosts_side_any() {
    let mut threads = Threads::default();
    started(&mut threads, &guest(1), "aaaa");
    assert_eq!(why(threads.resolve(&guest(2), "aaaa", true, 1_001)), Some(ThreadRefused::NotAllowed));
    for who in [guest(1), host(), agent()] {
        for resolved in [true, false] {
            let (head, _) = threads.resolve(&who, "aaaa", resolved, 1_002).unwrap().now.unwrap();
            assert_eq!(head.resolved_by.is_some(), resolved);
        }
    }
    threads.resolve(&host(), "aaaa", true, 1_003).unwrap();
    let (head, _) = threads.reply(&guest(2), "aaaa", "One more", 1_004).unwrap().now.unwrap();
    assert!(head.resolved_by.is_some(), "a reply does not reopen");
}

#[test]
fn a_first_comment_stays_as_deleted_while_others_follow_and_an_empty_thread_goes() {
    let mut threads = Threads::default();
    started(&mut threads, &guest(1), "aaaa");
    threads.reply(&guest(2), "aaaa", "Yes", 1_001).unwrap();
    let (_, Some(comment)) = threads.delete(&guest(1), "aaaa", "c1", 1_002).unwrap().now.unwrap() else { panic!("the comment") };
    assert!(comment.deleted && comment.text.is_empty(), "its words are gone");
    assert_eq!(why(threads.edit(&guest(1), "aaaa", "c1", "Back", 1_003)), Some(ThreadRefused::Gone));
    assert!(threads.delete(&guest(2), "aaaa", "c2", 1_004).unwrap().now.is_none());
    assert!(threads.list(&doc(), 0).0.is_empty() && !threads.knows("aaaa"));
}

#[test]
fn a_guest_that_came_late_gets_gone_for_an_older_thread_and_no_sign_of_it() {
    let mut threads = Threads::default();
    started(&mut threads, &guest(1), "aaaa");
    let late = Who { sees_from: threads.started(), ..guest(2) };
    let gone = Some(ThreadRefused::Gone);
    let long = "x".repeat(::share::wire::MAX_THREAD_TEXT_BYTES + 1);
    assert_eq!(why(threads.reply(&late, "aaaa", "Hi", 1_001)), gone);
    assert_eq!(why(threads.reply(&late, "aaaa", &long, 1_001)), gone, "not even that the text is too long");
    assert_eq!(why(threads.edit(&late, "aaaa", "c1", "Hi", 1_001)), gone);
    assert_eq!(why(threads.delete(&late, "aaaa", "c1", 1_001)), gone);
    assert_eq!(why(threads.resolve(&late, "aaaa", true, 1_001)), gone);
    assert_eq!(threads.board_of(&late, "aaaa"), Err(ThreadRefused::Gone));
    let shared = SharedThreads(Mutex::new(threads));
    let frames = frames(&shared, "d-1", &doc(), late.sees_from);
    assert_eq!(frames, [HostMsg::Threads { document: "d-1".into(), revision: 0, from: 0, total: 0, threads: Vec::new() }], "the counts and the revision tell nothing");
}

#[test]
fn a_guests_room_depends_on_what_it_wrote_itself() {
    let mut threads = Threads::default();
    let start = |threads: &mut Threads, who: &Who, n: usize| threads.start(who, format!("t{n}"), &doc(), Place { quote: "q".into(), line: 1, span: None, kinds: Vec::new() }, "x", 1_000).map(|_| ());
    (0..GUEST_ROOM.threads).for_each(|n| start(&mut threads, &guest(1), n).unwrap());
    assert_eq!(start(&mut threads, &guest(1), 900), Err(ThreadRefused::TooMany));
    start(&mut threads, &guest(2), 901).unwrap();
    (0..LATER_ROOM.threads).for_each(|n| start(&mut threads, &guest(FULL_ROOMS + 1), 1_000 + n).unwrap());
    assert_eq!(start(&mut threads, &guest(FULL_ROOMS + 1), 902), Err(ThreadRefused::TooMany));
    start(&mut threads, &host(), 903).unwrap();

    let words = "x".repeat(::share::wire::MAX_THREAD_TEXT_BYTES);
    let kept = (0..200).take_while(|n| threads.reply(&guest(3), &format!("t{n}"), &words, 1_000).is_ok()).count();
    assert!(kept * words.len() <= GUEST_ROOM.bytes && (kept + 1) * (words.len() + COST) > GUEST_ROOM.bytes, "{kept}");
}

#[test]
fn a_thread_never_outgrows_its_frame() {
    let mut threads = Threads::default();
    started(&mut threads, &host(), "aaaa");
    let words = "x".repeat(::share::wire::MAX_THREAD_TEXT_BYTES);
    let refused = (1..=8).flat_map(|id| (0..40).map(move |_| guest(id))).find_map(|who| threads.reply(&who, "aaaa", &words, 1_001).err());
    assert_eq!(refused, Some(ThreadRefused::TooMany));
    let shared = SharedThreads(Mutex::new(threads));
    assert!(frames(&shared, "d-1", &doc(), 0).iter().all(|frame| serde_json::to_vec(frame).unwrap().len() <= ::share::MAX_FRAME as usize));
}

#[test]
fn a_thread_moves_with_its_passage_and_is_outdated_without_it() {
    let mut threads = Threads::default();
    started(&mut threads, &guest(1), "aaaa");
    assert!(place_again(&mut threads, TEXT, 1_001).is_empty(), "nothing moved");
    let moved = place_again(&mut threads, &format!("New first line\n\n{TEXT}"), 1_002);
    assert_eq!(moved[0].now.as_ref().map(|(head, _)| (head.line, head.outdated)), Some((5, false)));
    let moved = place_again(&mut threads, "Something else\n", 1_003);
    assert_eq!(moved[0].now.as_ref().map(|(head, _)| (head.line, head.outdated)), Some((5, true)));
    assert_eq!(place_again(&mut threads, TEXT, 1_004)[0].now.as_ref().map(|(head, _)| head.outdated), Some(false), "the passage is back");
    threads.moved("plans", "done/plans");
    assert_eq!(threads.list(&Board::Document("done/plans/address-form.md".into()), 0).0.len(), 1);
    threads.moved("done/plan", "elsewhere");
    assert_eq!(threads.list(&Board::Document("done/plans/address-form.md".into()), 0).0.len(), 1, "a folder with a longer name is another folder");
}

#[test]
fn a_send_holds_open_threads_with_news_from_people_once() {
    let mut threads = Threads::default();
    for id in ["aaaa", "bbbb", "cccc"] {
        started(&mut threads, &guest(1), id);
    }
    threads.resolve(&host(), "bbbb", true, 1_001).unwrap();
    let seen = threads.list(&doc(), 0).1;
    threads.reply(&guest(2), "cccc", "Written after the sender looked", 1_010).unwrap();
    let sending = send(&threads, seen).unwrap();
    assert_eq!(sending.ids().collect::<Vec<_>>(), ["aaaa"]);
    assert!(threads.sent(&sending, true, 1_020).iter().all(|change| change.now.as_ref().is_some_and(|(head, _)| head.sent)));
    assert_eq!(send(&threads, seen), Err(ThreadRefused::NothingNew));
    threads.reply(&agent(), "aaaa", "Done", 1_021).unwrap();
    assert_eq!(send(&threads, u64::MAX).unwrap().ids().collect::<Vec<_>>(), ["cccc"], "the agent's own answer is no news to it");
    threads.sent(&sending, false, 1_022);
    assert_eq!(send(&threads, u64::MAX).unwrap().count(), 2, "one that was not delivered can be sent again");
    threads.edit(&guest(1), "cccc", "c1", "Other words", 1_023).unwrap();
    assert!(send(&threads, u64::MAX).unwrap().text.contains("Other words"));
}

#[test]
fn a_send_leaves_out_a_thread_with_words_of_a_guest_whose_words_may_not_go() {
    let mut threads = Threads::default();
    started(&mut threads, &guest(1), "aaaa");
    started(&mut threads, &guest(2), "bbbb");
    threads.reply(&guest(3), "aaaa", "Hi", 1_001).unwrap();
    let none = HashSet::new();
    let scope = Scope { sees_from: 0, takes: &|id| id != 3, under_way: &none, shown: &|_| true };
    let named = Named { board: &send_doc(), file: None };
    let sending = threads.to_send(&named, u64::MAX, &scope).unwrap();
    assert_eq!(sending.ids().collect::<Vec<_>>(), ["bbbb"]);
    let not_two = Scope { sees_from: 0, takes: &|id| id == 1, under_way: &none, shown: &|_| true };
    assert!(!threads.still_holds(&sending, &not_two) && threads.write_again(&sending, &named, false, &not_two).is_none());
    threads.delete(&guest(2), "bbbb", "c1", 1_002).unwrap();
    assert!(!threads.still_holds(&sending, &scope));
}

#[test]
fn a_send_of_the_diff_holds_no_thread_of_a_file_that_is_not_shown_now() {
    let mut threads = Threads::default();
    let on = |path: &str| Board::Diff(path.into());
    let span =
        ::share::wire::DiffSpan { start: ::share::wire::DiffPoint { side: ::share::wire::DiffSide::New, line: 1 }, end: ::share::wire::DiffPoint { side: ::share::wire::DiffSide::New, line: 1 } };
    let at = || Place { quote: "fn main() {}".into(), line: 1, span: Some(span), kinds: vec![RowKind::Addition] };
    threads.start(&guest(1), "aaaa".into(), &on("src/a.rs"), at(), "Why?", 1_000).unwrap();
    threads.start(&host(), "bbbb".into(), &on(".env"), at(), "And this?", 1_001).unwrap();
    let none = HashSet::new();
    let named = Named { board: &SendBoard::Diff, file: None };
    let all = Scope { sees_from: 0, takes: &|_| true, under_way: &none, shown: &|_| true };
    let sending = threads.to_send(&named, u64::MAX, &all).unwrap();
    assert_eq!(sending.count(), 2);
    let not_held = |board: &Board| *board != on(".env");
    let shown = Scope { sees_from: 0, takes: &|_| true, under_way: &none, shown: &not_held };
    assert_eq!(threads.to_send(&named, u64::MAX, &shown).unwrap().ids().collect::<Vec<_>>(), ["aaaa"], "a held file's thread does not go");
    assert!(!threads.still_holds(&sending, &shown), "a send that waits stops holding once one of its files is held");
    assert_eq!(threads.write_again(&sending, &named, false, &shown).unwrap().ids().collect::<Vec<_>>(), ["aaaa"], "written again, it holds the shown one only");
    let nothing = Scope { sees_from: 0, takes: &|_| true, under_way: &none, shown: &|_| false };
    assert_eq!(threads.to_send(&named, u64::MAX, &nothing), Err(ThreadRefused::NothingNew));
}

#[test]
fn a_send_of_the_diff_goes_by_file_then_by_line_and_a_documents_oldest_first() {
    let mut threads = Threads::default();
    let at = |line: u32| {
        let point = ::share::wire::DiffPoint { side: ::share::wire::DiffSide::New, line };
        Place { quote: format!("row {line}"), line, span: Some(::share::wire::DiffSpan { start: point, end: point }), kinds: vec![RowKind::Addition] }
    };
    for (id, path, line) in [("aaaa", "src/b.rs", 9), ("bbbb", "src/a.rs", 30), ("cccc", "src/b.rs", 2), ("dddd", "src/a.rs", 4)] {
        threads.start(&guest(1), id.into(), &Board::Diff(path.into()), at(line), "Why?", 1_000).unwrap();
    }
    let none = HashSet::new();
    let all = Scope { sees_from: 0, takes: &|_| true, under_way: &none, shown: &|_| true };
    let sending = threads.to_send(&Named { board: &SendBoard::Diff, file: None }, u64::MAX, &all).unwrap();
    assert_eq!(sending.ids().collect::<Vec<_>>(), ["dddd", "bbbb", "cccc", "aaaa"]);
    let headings: Vec<&str> = sending.text.lines().filter(|line| line.starts_with("## ")).collect();
    assert_eq!(headings, ["## 1. src/a.rs (line 4)", "## 2. src/a.rs (line 30)", "## 3. src/b.rs (line 2)", "## 4. src/b.rs (line 9)"]);

    let mut threads = Threads::default();
    started(&mut threads, &guest(1), "late");
    let first = place(TEXT, "Street and number", 3).unwrap();
    threads.start(&guest(1), "soon".into(), &doc(), first, "Why?", 1_001).unwrap();
    assert_eq!(send(&threads, u64::MAX).unwrap().ids().collect::<Vec<_>>(), ["late", "soon"], "a document's send keeps the order threads came in");
}

#[test]
fn a_diff_thread_found_again_takes_the_kinds_of_its_rows_there() {
    let mut threads = Threads::default();
    let point = ::share::wire::DiffPoint { side: ::share::wire::DiffSide::New, line: 3 };
    let span = ::share::wire::DiffSpan { start: point, end: point };
    let board = Board::Diff("src/a.rs".into());
    threads.start(&guest(1), "aaaa".into(), &board, Place { quote: "}".into(), line: 3, span: Some(span), kinds: vec![RowKind::Addition] }, "Why?", 1_000).unwrap();
    let found = Found::from([("aaaa".to_owned(), Some(Spot { line: 3, span: Some(span), kinds: vec![RowKind::Context] }))]);
    assert!(threads.place_at(&board, &found, 1_001).is_empty(), "the kinds are the agent's only, so guests hear of no change");
    let none = HashSet::new();
    let all = Scope { sees_from: 0, takes: &|_| true, under_way: &none, shown: &|_| true };
    let sending = threads.to_send(&Named { board: &SendBoard::Diff, file: None }, u64::MAX, &all).unwrap();
    assert!(sending.text.contains("\n    | }\n"), "{}", sending.text);
}

#[test]
fn a_guest_takes_as_many_threads_as_everyone_together_can_start() {
    let later = usize::from(u8::MAX - FULL_ROOMS) * LATER_ROOM.threads;
    assert!(HOST_ROOM.threads + usize::from(FULL_ROOMS) * GUEST_ROOM.threads + later <= ::share::wire::MAX_THREADS);
}
