//! Back and forward through what the window showed (hc-7i3y36lb): the page
//! tab, the shown session and the selected task. One stack for the window, so
//! back after a go-to to another page tab returns to the tab it left (t-ooy6fcav).

/// Where the window was: the page tab shown, the space it showed and the task selected in it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Location {
    pub page: Option<String>,
    pub space: Option<String>,
    pub task: Option<String>,
}

const KEEP: usize = 100;

#[derive(Debug, Default)]
pub struct History {
    back: Vec<Location>,
    current: Option<Location>,
    forward: Vec<Location>,
}

impl History {
    /// Notes where the page is now. Closing a task's detail in the same
    /// space is not a place of its own, so back skips it.
    pub fn visit(&mut self, at: Location) {
        let Some(current) = self.current.take() else {
            self.current = Some(at);
            return;
        };
        if current == at || (at.task.is_none() && at.space == current.space && at.page == current.page) {
            self.current = Some(current);
            return;
        }
        self.back.push(current);
        if self.back.len() > KEEP {
            self.back.remove(0);
        }
        self.forward.clear();
        self.current = Some(at);
    }

    /// Steps back: the location to show, now the current one.
    pub fn back(&mut self) -> Option<Location> {
        let to = self.back.pop()?;
        self.forward.extend(self.current.replace(to.clone()));
        Some(to)
    }

    pub fn forward(&mut self) -> Option<Location> {
        let to = self.forward.pop()?;
        self.back.extend(self.current.replace(to.clone()));
        Some(to)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task(t: &str) -> Location {
        Location { page: Some("tasks".into()), space: Some("s".into()), task: Some(t.into()) }
    }

    #[test]
    fn back_and_forward_walk_the_visits() {
        let mut h = History::default();
        h.visit(task("a"));
        h.visit(task("b"));
        h.visit(task("b"));
        assert_eq!(h.back(), Some(task("a")));
        assert_eq!(h.back(), None, "nothing before the first");
        assert_eq!(h.forward(), Some(task("b")));
        assert_eq!(h.forward(), None);
        h.back();
        h.visit(task("c"));
        assert_eq!(h.forward(), None, "a new visit drops the forward stack");
        assert_eq!(h.back(), Some(task("a")));
    }

    #[test]
    fn closing_a_detail_is_not_a_stop() {
        let mut h = History::default();
        h.visit(task("a"));
        h.visit(Location { page: Some("tasks".into()), space: Some("s".into()), task: None });
        h.visit(task("b"));
        assert_eq!(h.back(), Some(task("a")));
        let other = Location { page: Some("tasks".into()), space: Some("t".into()), task: None };
        h.visit(other.clone());
        assert_eq!(h.back(), Some(task("a")), "another space is");
        assert_eq!(h.forward(), Some(other));
    }

    #[test]
    fn another_page_tab_is_a_stop() {
        let mut h = History::default();
        let code = Location { page: Some("code".into()), space: Some("s".into()), task: None };
        let bill = Location { page: Some("bill".into()), space: Some("s".into()), task: None };
        h.visit(code.clone());
        h.visit(bill);
        assert_eq!(h.back(), Some(code), "the same session in another tab");
    }
}
