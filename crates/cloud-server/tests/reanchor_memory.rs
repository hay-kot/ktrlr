//! A push that rewrites an anchored document must not grow the server without bound (audit H1). This binary has its
//! own allocator, which records the peak, so it holds one test: another running beside it would move the peak.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

use ktrlr_cloud_proto::{Anchor, DocumentKind, DocumentPush, ThreadCreate};
use ktrlr_cloud_server::documents::sha256_hex;
use ktrlr_cloud_server::store::PageAt;
use ktrlr_cloud_server::store::Store;
use ktrlr_cloud_server::threads::Actor;

struct Peak;

static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for Peak {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let p = unsafe { System.alloc(layout) };
        if !p.is_null() {
            let live = LIVE.fetch_add(layout.size(), Ordering::Relaxed) + layout.size();
            PEAK.fetch_max(live, Ordering::Relaxed);
        }
        p
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) };
        LIVE.fetch_sub(layout.size(), Ordering::Relaxed);
    }
}

#[global_allocator]
static ALLOCATOR: Peak = Peak;

const LIMIT: usize = 64 * 1024 * 1024;

/// A heading, `lines` lines with every other one changed when `changed`, and the line the thread quotes.
fn document(lines: usize, changed: bool) -> String {
    let mut out = String::from("# Plan\n\n");
    for i in 0..lines {
        if changed && i % 2 == 1 {
            out.push_str(&format!("changed line {i}\n"));
        } else {
            out.push_str(&format!("line {i}\n"));
        }
    }
    out.push_str("Keep the old ones.\n");
    out
}

fn push(store: &Store, account: &str, content: &str) {
    store
        .push_document(
            account,
            &DocumentPush {
                machine: "box".into(),
                project: "shared".into(),
                path: "plan.md".into(),
                kind: DocumentKind::Markdown,
                title: None,
                content: content.into(),
                sha256: sha256_hex(content.as_bytes()),
                project_kind: None,
            },
            &Default::default(),
        )
        .unwrap();
}

#[test]
fn rewriting_every_other_line_under_an_anchored_thread_stays_under_64_mb() {
    // 2,000 lines is the audit's repro and diffs in full; 20,000 hits the edit ceiling; 200,000 the line ceiling.
    for lines in [2_000, 20_000, 200_000] {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let owner = store.create_account("owner@example.com").unwrap();
        let actor = Actor {
            account_id: owner.id.clone(),
            token: None,
        };
        push(&store, &owner.id, &document(lines, false));
        let id = store
            .documents(&owner.id, &PageAt::first(1000))
            .unwrap()
            .items[0]
            .id
            .clone();
        let doc = store.owned_doc(&owner.id, &id).unwrap().unwrap();
        let quoted = lines as u32 + 3;
        store
            .create_thread(
                &doc,
                &actor,
                &ThreadCreate {
                    document_sha256: doc.sha256.clone(),
                    anchor: Some(Anchor {
                        start_line: quoted,
                        end_line: quoted,
                        quote: "Keep the old ones.".into(),
                        ..Anchor::default()
                    }),
                    body: "why?".into(),
                    agent: None,
                    person: false,
                },
                1_000,
            )
            .unwrap();
        drop(doc);

        let next = document(lines, true);
        let base = LIVE.load(Ordering::Relaxed);
        PEAK.store(base, Ordering::Relaxed);
        push(&store, &owner.id, &next);
        let extra = PEAK.load(Ordering::Relaxed) - base;
        assert!(
            extra < LIMIT,
            "{lines} lines: the push took {} MB more",
            extra / (1024 * 1024)
        );

        let thread = &store
            .threads(
                &id,
                &ktrlr_cloud_server::threads::Readers::SignedIn,
                &PageAt::first(1000),
            )
            .unwrap()
            .items[0];
        let anchor = thread.anchor.as_ref().unwrap();
        assert_eq!(
            (anchor.start_line, thread.outdated),
            (quoted, false),
            "{lines} lines"
        );
    }
}
