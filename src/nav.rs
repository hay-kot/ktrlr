//! Where a "go to" lands: which page tab shows a target (`nav.go`,
//! `.hive/design-docs/2026-12-10-navigation-routing.md`). Every page tab owns
//! its pane area (t-f7r1jv7g), so going to a session means picking the page
//! tab first and only then its space, tab and pane.
//!
//! The rules (Hayden, t-ooy6fcav):
//! 1. A page tab that holds the target (shows it now, or showed it when it was
//!    left) and still lists it.
//! 2. Else the page tab whose filter lists it and is the narrowest (most
//!    terms). Ties go to the shown tab, then the most recently shown, then the
//!    first in the bar.
//! 3. Else a new Code tab with no filter.
//!
//! Sidebar row clicks do not come here: a row is in its own tab's list, and
//! rule 2 would move a click in the plain Code tab to a narrower tab.

use crate::sessions::filter::Filter;

/// A page tab as routing sees it.
#[derive(Clone, Debug)]
pub struct Page {
    pub id: String,
    /// Its layout can show a space: Code, or a layout with a pane area (`page_fits`).
    pub pane_area: bool,
    pub filter: Filter,
    /// It shows the target's space now, or showed it when it was left.
    pub holds: bool,
    pub shown: bool,
    pub shown_at: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Pick {
    /// Show this page tab (it may be the shown one).
    Page(String),
    /// Open a new Code tab with no filter: no open tab lists the target.
    NewCode,
}

/// Picks the page tab for a target. `lists` says whether a filter lets the target through.
pub fn pick(pages: &[Page], lists: impl Fn(&Filter) -> bool) -> Pick {
    let fits: Vec<(usize, &Page)> = pages.iter().enumerate().filter(|(_, p)| p.pane_area && lists(&p.filter)).collect();
    let best = |candidates: &[(usize, &Page)]| {
        candidates
            .iter()
            .max_by(|(ia, a), (ib, b)| {
                a.filter
                    .terms()
                    .cmp(&b.filter.terms())
                    .then(a.shown.cmp(&b.shown))
                    .then(a.shown_at.cmp(&b.shown_at))
                    // The earlier tab in the bar wins a full tie.
                    .then(ib.cmp(ia))
            })
            .map(|(_, p)| p.id.clone())
    };
    let holding: Vec<(usize, &Page)> = fits.iter().copied().filter(|(_, p)| p.holds).collect();
    best(&holding).or_else(|| best(&fits)).map_or(Pick::NewCode, Pick::Page)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(id: &str, query: &str) -> Page {
        Page { id: id.into(), pane_area: true, filter: Filter::parse(query), holds: false, shown: false, shown_at: 0 }
    }

    /// The three tabs of Hayden's report: Code, Chats (`kind:chat`) and one filtered by tag.
    fn hayden() -> Vec<Page> {
        vec![page("code", ""), page("chats", "kind:chat"), page("billing", "tag:billing")]
    }

    fn session(tags: &[&str], chat: bool) -> crate::sessions::Session {
        crate::sessions::Session { name: "s".into(), chat, tags: tags.iter().map(|t| (*t).to_owned()).collect(), ..Default::default() }
    }

    fn billing_session(f: &Filter) -> bool {
        f.matches(&session(&["billing"], false))
    }

    fn chat(f: &Filter) -> bool {
        f.matches(&session(&[], true))
    }

    fn plain_session(f: &Filter) -> bool {
        f.matches(&session(&[], false))
    }

    #[test]
    fn the_narrowest_tab_that_lists_it_wins() {
        let mut pages = hayden();
        pages[0].shown = true;
        assert_eq!(pick(&pages, billing_session), Pick::Page("billing".into()), "a tagged session goes to its tag's tab, not the shown Code tab");
        assert_eq!(pick(&pages, chat), Pick::Page("chats".into()), "a chat goes to Chats");
        pages[0].shown = false;
        pages[1].shown = true;
        assert_eq!(pick(&pages, plain_session), Pick::Page("code".into()), "from Chats, a code session goes to Code");
    }

    #[test]
    fn the_tab_that_holds_it_wins_over_a_narrower_one() {
        let mut pages = hayden();
        pages[0].holds = true;
        assert_eq!(pick(&pages, billing_session), Pick::Page("code".into()));
    }

    #[test]
    fn a_holding_tab_whose_filter_excludes_it_does_not_count() {
        let mut pages = hayden();
        pages[1].holds = true;
        assert_eq!(pick(&pages, plain_session), Pick::Page("code".into()), "Chats showed it by mistake once; it still goes to Code");
    }

    #[test]
    fn ties_go_to_the_shown_tab_then_the_most_recent_then_the_first() {
        let mut pages = vec![page("a", "tag:x"), page("b", "tag:y"), page("c", "tag:z")];
        let any = |_: &Filter| true;
        assert_eq!(pick(&pages, any), Pick::Page("a".into()), "the first in the bar");
        pages[2].shown_at = 5;
        assert_eq!(pick(&pages, any), Pick::Page("c".into()), "the most recently shown");
        pages[1].shown = true;
        assert_eq!(pick(&pages, any), Pick::Page("b".into()), "the shown tab");
    }

    #[test]
    fn no_tab_lists_it_opens_a_new_code_tab() {
        let pages = vec![page("chats", "kind:chat"), page("billing", "tag:billing")];
        assert_eq!(pick(&pages, plain_session), Pick::NewCode);
    }

    #[test]
    fn a_page_without_a_pane_area_never_shows_a_session() {
        let mut pages = vec![page("tasks", ""), page("code", "")];
        pages[0].pane_area = false;
        pages[0].shown = true;
        pages[0].holds = true;
        assert_eq!(pick(&pages, |_| true), Pick::Page("code".into()));
    }
}
