//! When the app opens the machine-update dialog (`defaults/mods/machine-update`):
//! a machine the daemon marks `outdated` that the person was not asked about
//! since the app started. Asking once per machine per run is what Later means;
//! a machine that was offline and connects outdated is new, so it asks again.

use serde_json::Value;
use std::collections::BTreeSet;

#[derive(Default)]
pub struct MachinePrompt {
    asked: BTreeSet<String>,
}

impl MachinePrompt {
    /// True when the dialog should open now. `machines` is `machine.list`'s rows,
    /// `enabled` settings.json's `machine_update_prompt`, `open` whether the dialog
    /// shows: an open one lists a newly outdated machine itself, so that counts as asked.
    pub fn due(&mut self, machines: &[Value], enabled: bool, open: bool) -> bool {
        let outdated: Vec<String> = machines
            .iter()
            .filter(|m| m["outdated"] == true)
            .filter_map(|m| m["name"].as_str().map(str::to_owned))
            .collect();
        if open {
            self.asked.extend(outdated);
            return false;
        }
        if !enabled || outdated.iter().all(|name| self.asked.contains(name)) {
            return false;
        }
        self.asked.extend(outdated);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn rows(outdated: &[&str], current: &[&str]) -> Vec<Value> {
        let row = |name: &&str, outdated| json!({"name": name, "link": "connected", "outdated": outdated});
        outdated
            .iter()
            .map(|n| row(n, true))
            .chain(current.iter().map(|n| row(n, false)))
            .collect()
    }

    #[test]
    fn it_asks_once_per_outdated_machine_and_again_for_one_it_never_asked_about() {
        let mut prompt = MachinePrompt::default();
        assert!(
            !prompt.due(&rows(&[], &["box"]), true, false),
            "nothing outdated"
        );
        assert!(
            prompt.due(&rows(&["box"], &[]), true, false),
            "box after an update"
        );
        assert!(
            !prompt.due(&rows(&["box"], &[]), true, false),
            "Later: not again for box"
        );
        assert!(
            prompt.due(&rows(&["box", "cloud"], &[]), true, false),
            "cloud connected outdated"
        );
    }

    #[test]
    fn an_open_dialog_or_the_setting_off_opens_nothing_and_an_open_one_counts_as_asked() {
        let mut prompt = MachinePrompt::default();
        assert!(
            !prompt.due(&rows(&["box"], &[]), false, false),
            "machine_update_prompt: false"
        );
        assert!(
            !prompt.due(&rows(&["box"], &[]), true, true),
            "the dialog already shows box"
        );
        assert!(
            !prompt.due(&rows(&["box"], &[]), true, false),
            "closed after it showed box"
        );
    }
}
