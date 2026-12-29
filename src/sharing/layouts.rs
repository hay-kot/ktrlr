//! The tabs and splits of each share on the Share page. A share's space is window view state (`model::shared_space`), so no machine's
//! document holds it: this keeps it in shared.json until the share is gone.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::layout::Node;
use crate::model::{Model, Space, Tab, is_shared_space};

/// shared.json: the layout of each share's space, by the space's id.
const LAYOUTS: &str = "share.layouts";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct SavedTab {
    id: String,
    #[serde(default)]
    name: String,
    root: Node,
    #[serde(default)]
    focused: Option<String>,
    #[serde(default)]
    zoomed: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Saved {
    #[serde(default)]
    active: Option<String>,
    #[serde(default)]
    tabs: Vec<SavedTab>,
}

pub type Layouts = BTreeMap<String, Saved>;

/// The saved layouts. An entry this build cannot read is left out, and the others stay.
pub fn load() -> Layouts {
    let Some(serde_json::Value::Object(all)) = crate::mods::shared(LAYOUTS) else { return Layouts::default() };
    all.into_iter().filter_map(|(id, saved)| Some((id, serde_json::from_value(saved).ok()?))).collect()
}

fn capture(space: &Space) -> Saved {
    Saved {
        active: space.active.clone(),
        tabs: space.tabs.iter().map(|t| SavedTab { id: t.id.clone(), name: t.name.clone(), root: t.root.clone(), focused: t.focused.clone(), zoomed: t.zoomed.clone() }).collect(),
    }
}

/// `before` with what changed in this window since `own`, its last look. Every window shows a hosted share, so one that wrote all it holds
/// would put back the tabs another window closed. A share that is not shown keeps its layout, unless `gone` says it is over.
fn merged(before: &Layouts, own: &mut Layouts, model: &Model, gone: impl Fn(&str) -> bool) -> Layouts {
    let mut next = before.clone();
    let now: Layouts = model.spaces.iter().filter(|s| is_shared_space(&s.id)).map(|s| (s.id.clone(), capture(s))).collect();
    let unseen = Saved::default();
    for (id, now) in &now {
        let own = own.get(id).unwrap_or(&unseen);
        if own != now {
            let changed = with_changes(before.get(id).unwrap_or(&unseen), own, now);
            next.insert(id.clone(), changed);
        }
    }
    *own = now;
    next.retain(|id, saved| !saved.tabs.is_empty() && !gone(id));
    next
}

/// `before` with the tabs this window added, changed or closed between `own` and `now`.
fn with_changes(before: &Saved, own: &Saved, now: &Saved) -> Saved {
    let tab = |of: &Saved, id: &str| of.tabs.iter().find(|t| t.id == id).cloned();
    let here = now.tabs.iter().filter_map(|t| if tab(own, &t.id).as_ref() == Some(t) { tab(before, &t.id) } else { Some(t.clone()) });
    let elsewhere = before.tabs.iter().filter(|t| tab(own, &t.id).is_none() && tab(now, &t.id).is_none()).cloned();
    let active = if own.active == now.active { &before.active } else { &now.active };
    Saved { active: active.clone(), tabs: here.chain(elsewhere).collect() }
}

pub fn save(own: &mut Layouts, model: &Model, gone: impl Fn(&str) -> bool) {
    let before = load();
    let next = merged(&before, own, model, gone);
    if next != before {
        crate::mods::set_shared(LAYOUTS.to_owned(), serde_json::to_value(&next).expect("a layout serializes"));
    }
}

/// Forgets a share's layout: the person closed its last tab.
pub fn forget(space: &str) {
    let mut all = load();
    if all.remove(space).is_some() {
        crate::mods::set_shared(LAYOUTS.to_owned(), serde_json::to_value(&all).expect("a layout serializes"));
    }
}

/// Puts the saved tabs of `space` back, when it has none here. A tab whose id the window has already is left out. True: it has tabs now.
pub fn restore(model: &mut Model, space: &str, saved: &Saved) -> bool {
    if model.space(space).is_some() {
        return true;
    }
    for tab in &saved.tabs {
        let taken = model.tabs().any(|t| t.id == tab.id || t.root.panes().iter().any(|p| tab.root.find(&p.id).is_some()));
        if taken || tab.root.panes().is_empty() {
            continue;
        }
        let shown = model.active.clone();
        model.place_tab(space, Tab { focused: tab.focused.clone(), zoomed: tab.zoomed.clone(), ..Tab::with_root(&tab.id, &tab.name, tab.root.clone()) }, "", false);
        model.active = shown;
    }
    let Some(placed) = model.space_mut(space) else { return false };
    if let Some(active) = saved.active.clone().filter(|id| placed.tab(id).is_some()) {
        placed.active = Some(active);
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::{Axis, Content};
    use serde_json::json;

    fn pane(id: &str) -> Node {
        Node::block(id.to_owned(), Content::View { view: "shared-conversation".into(), props: json!({ "joined": "local/sj-1" }) })
    }

    fn split() -> Model {
        let mut model = Model::default();
        let root = Node::container("c1", Axis::Row, vec![pane("p1"), pane("p2")]);
        model.place_tab("shared:local/sj-1", Tab { focused: Some("p2".into()), ..Tab::with_root("t1", "", root) }, "", true);
        model.place_tab("shared:local/sj-1", Tab::with_pane("t2", "", pane("p3")), "", false);
        model
    }

    #[test]
    fn a_shares_tabs_splits_and_focus_come_back_and_do_not_take_the_window_over() {
        let model = split();
        let saved = merged(&Layouts::default(), &mut Layouts::default(), &model, |_| false);
        let read: Layouts = serde_json::from_value(serde_json::to_value(&saved).unwrap()).unwrap();
        let mut next = Model::default();
        assert!(restore(&mut next, "shared:local/sj-1", &read["shared:local/sj-1"]));
        assert_eq!(next.active, None, "a restore shows nothing by itself");
        assert_eq!(merged(&Layouts::default(), &mut Layouts::default(), &next, |_| false), saved);
    }

    #[test]
    fn a_share_that_is_not_shown_keeps_its_layout_until_it_is_over() {
        let saved = merged(&Layouts::default(), &mut Layouts::default(), &split(), |_| false);
        assert_eq!(merged(&saved, &mut Layouts::default(), &Model::default(), |_| false), saved);
        assert!(merged(&saved, &mut Layouts::default(), &Model::default(), |id| id == "shared:local/sj-1").is_empty());
    }

    #[test]
    fn a_window_does_not_put_back_the_tabs_another_window_closed() {
        let (mut model, mut own) = (split(), Layouts::default());
        assert_eq!(merged(&Layouts::default(), &mut own, &model, |_| false).len(), 1);
        assert!(merged(&Layouts::default(), &mut own, &model, |_| false).is_empty(), "nothing changed here since, so the other window's close stays");

        let ids = |all: &Layouts| all["shared:local/sj-1"].tabs.iter().map(|t| t.id.clone()).collect::<Vec<_>>();
        let mut other = split();
        other.remove_tab("t2");
        other.place_tab("shared:local/sj-1", Tab::with_pane("t3", "", pane("p4")), "", false);
        let elsewhere = merged(&Layouts::default(), &mut Layouts::default(), &other, |_| false);
        model.focus_pane("p1");
        let both = merged(&elsewhere, &mut own, &model, |_| false);
        assert_eq!(ids(&both), ["t1", "t3"], "a change of t1 brings t2 back no more than it drops t3");
        assert_eq!(both["shared:local/sj-1"].tabs[0].focused.as_deref(), Some("p1"));
        model.remove_tab("t1");
        assert_eq!(ids(&merged(&both, &mut own, &model, |_| false)), ["t3"], "a close here is written");
    }

    #[test]
    fn a_tab_the_window_has_already_is_not_added_twice() {
        let mut model = split();
        let saved = merged(&Layouts::default(), &mut Layouts::default(), &model, |_| false);
        assert!(!restore(&mut model, "shared:local/other", &saved["shared:local/sj-1"]));
        assert_eq!(model.tabs().count(), 2);
    }
}
