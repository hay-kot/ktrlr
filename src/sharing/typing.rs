//! Typing presence: when this app tells the daemon its composer has words in it, and how the words "Alex is typing" read. The daemon
//! expires a ping after five seconds and drops one that comes too soon, so the app sends one on the first edit and again every
//! `REPEAT` while the text keeps changing, and a stop as soon as the box empties, sends or loses focus. Presence is best effort: a
//! call that fails raises nothing.

use std::time::{Duration, Instant};

use super::state::{clean_text, shown_name};

/// The least time between two pings while the text keeps changing. The daemon lets a ping last five seconds.
pub const REPEAT: Duration = Duration::from_secs(3);

/// What this app last told the daemon about one composer. The caller passes the clock, so a test moves time without waiting.
#[derive(Debug, Default)]
pub struct Pinger {
    announced: Option<Instant>,
}

impl Pinger {
    /// The composer's text changed. Answers the `on` to send, or none when the last ping still holds. `allowed` is whether the
    /// role lists typing: without it nothing is ever sent.
    pub fn edited(&mut self, now: Instant, empty: bool, allowed: bool) -> Option<bool> {
        if !allowed || empty {
            return self.stop();
        }
        match self.announced {
            Some(at) if now.saturating_duration_since(at) < REPEAT => None,
            _ => {
                self.announced = Some(now);
                Some(true)
            }
        }
    }

    /// Send, an empty box or a blur. Answers `false` only when a ping is out, so a stop is never sent for nothing.
    pub fn stop(&mut self) -> Option<bool> {
        self.announced.take().map(|_| false)
    }
}

/// "Alex is typing", "Alex and Sam are typing", "3 guests are typing". `crowd` names the many ("guests" on the host's chip, "people" for
/// a guest). None when nobody types.
pub fn typing_words(names: &[String], crowd: &str) -> Option<String> {
    let names: Vec<String> = names.iter().map(|name| shown_name(&clean_text(name))).collect();
    match names.as_slice() {
        [] => None,
        [one] => Some(format!("{one} is typing")),
        [a, b] => Some(format!("{a} and {b} are typing")),
        many => Some(format!("{} {crowd} are typing", many.len())),
    }
}

/// Every name that types, for a label with room for them all: "Alex is typing", "Alex and Sam are typing", "Alex, Sam and Jo are
/// typing". None when nobody types.
pub fn typing_names(names: &[String]) -> Option<String> {
    let names: Vec<String> = names.iter().map(|name| shown_name(&clean_text(name))).collect();
    match names.as_slice() {
        [] => None,
        [one] => Some(format!("{one} is typing")),
        [rest @ .., last] => Some(format!("{} and {last} are typing", rest.join(", "))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_edit_pings_and_the_next_waits_three_seconds() {
        let (mut pinger, start) = (Pinger::default(), Instant::now());
        assert_eq!(pinger.edited(start, false, true), Some(true));
        assert_eq!(pinger.edited(start + Duration::from_millis(2999), false, true), None);
        assert_eq!(pinger.edited(start + REPEAT, false, true), Some(true), "after three seconds the next edit pings again");
        assert_eq!(pinger.edited(start + REPEAT + Duration::from_secs(1), false, true), None, "the three seconds count from the last ping");
    }

    #[test]
    fn an_empty_box_stops_once_and_a_stop_with_nothing_out_sends_nothing() {
        let (mut pinger, start) = (Pinger::default(), Instant::now());
        assert_eq!(pinger.stop(), None);
        assert_eq!(pinger.edited(start, true, true), None, "an empty box that never had words sends nothing");
        pinger.edited(start, false, true);
        assert_eq!(pinger.edited(start + Duration::from_secs(1), true, true), Some(false));
        assert_eq!(pinger.edited(start + Duration::from_secs(2), true, true), None);
        assert_eq!(pinger.edited(start + Duration::from_secs(2), false, true), Some(true), "new words ping at once after a stop");
    }

    #[test]
    fn without_typing_in_can_nothing_is_ever_sent() {
        let (mut pinger, start) = (Pinger::default(), Instant::now());
        assert_eq!(pinger.edited(start, false, false), None);
        assert_eq!(pinger.stop(), None);
    }

    #[test]
    fn the_words_name_one_two_or_count_many() {
        let names = |list: &[&str]| list.iter().map(|n| (*n).to_owned()).collect::<Vec<_>>();
        assert_eq!(typing_words(&[], "guests"), None);
        assert_eq!(typing_words(&names(&["Alex"]), "guests").as_deref(), Some("Alex is typing"));
        assert_eq!(typing_words(&names(&["Alex", "Sam"]), "guests").as_deref(), Some("Alex and Sam are typing"));
        assert_eq!(typing_words(&names(&["A", "B", "C"]), "guests").as_deref(), Some("3 guests are typing"));
        assert_eq!(typing_words(&names(&["A", "B", "C"]), "people").as_deref(), Some("3 people are typing"));
        assert_eq!(typing_names(&[]), None);
        assert_eq!(typing_names(&names(&["Alex", "Sam"])).as_deref(), Some("Alex and Sam are typing"));
        assert_eq!(typing_names(&names(&["Alex", "Sam", "Jo"])).as_deref(), Some("Alex, Sam and Jo are typing"), "a label names everyone");
        assert_eq!(typing_words(&names(&["\u{202e}"]), "people").as_deref(), Some("A guest is typing"), "a name with nothing visible reads as a guest");
    }
}
