//! Typing presence: when this app tells the daemon its composer has words in it, and how the words "Alex is typing" read. The daemon
//! expires a ping after five seconds and drops one that comes too soon, so the app sends one on the first edit and again every
//! `REPEAT` while the text keeps changing, and a stop as soon as the box empties, sends or loses focus. Presence is best effort: a
//! call that fails raises nothing.

use std::time::{Duration, Instant};

use gpui::{AnyElement, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement, Styled, div};

use super::state::{clean_text, initials_of, shown_name};
use crate::settings::{color as c, z};
use crate::ui::guest_avatar::guest_avatar;
use crate::ui::tokens;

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

/// "Alex is typing", "Alex and Sam are typing", "3 people are typing", for the guest's composer footer. None when nobody types.
pub fn typing_words(names: &[String]) -> Option<String> {
    let names: Vec<String> = names.iter().map(|name| shown_name(&clean_text(name))).collect();
    match names.as_slice() {
        [] => None,
        [one] => Some(format!("{one} is typing")),
        [a, b] => Some(format!("{a} and {b} are typing")),
        many => Some(format!("{} people are typing", many.len())),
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

/// Someone the typing line shows: the name, and the guest place that colours the disc as the share chip and the guest rows do (none: the
/// host's neutral disc, or a daemon that sent no places).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Typist {
    pub name: String,
    pub guest: Option<u8>,
}

/// The most discs the typing line draws; the words still count everyone.
const TILES: usize = 3;

/// The line right above a shared conversation's message box: a disc for each person who types, then "Alex is typing". The caller draws it
/// for as long as the conversation is shared, typing or not, so the box and the feed never move when typing starts or stops. Nothing moves
/// in it, so reduced motion needs nothing. A long name is cut at the line's end; the tooltip and the accessible label name everyone whole.
pub fn typing_line(id: &'static str, typists: &[Typist]) -> AnyElement {
    let names: Vec<String> = typists.iter().map(|t| t.name.clone()).collect();
    let line = div().id(id).debug_selector(move || id.into()).flex().flex_none().items_center().h(z(tokens::size::TYPING_LINE));
    let (Some(words), Some(whole)) = (typing_words(&names), typing_names(&names)) else { return line.into_any_element() };
    let discs = typists.iter().take(TILES).enumerate().map(|(at, t)| guest_avatar(initials_of(&t.name), t.guest, ("conversation-typing-tile", at)));
    line.gap(z(crate::conversation_view::space::ROW))
        .min_w_0()
        .text_size(z(tokens::text::DETAIL))
        .text_color(c("muted"))
        .tooltip(crate::ui::tip(whole.clone()))
        .aria_label(whole)
        .child(div().flex().flex_none().gap(z(crate::conversation_view::space::TIGHT)).children(discs))
        .child(div().debug_selector(move || format!("{id}-words")).min_w_0().truncate().child(words))
        .into_any_element()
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
        assert_eq!(typing_words(&[]), None);
        assert_eq!(typing_words(&names(&["Alex"])).as_deref(), Some("Alex is typing"));
        assert_eq!(typing_words(&names(&["Alex", "Sam"])).as_deref(), Some("Alex and Sam are typing"));
        assert_eq!(typing_words(&names(&["A", "B", "C"])).as_deref(), Some("3 people are typing"));
        assert_eq!(typing_names(&[]), None);
        assert_eq!(typing_names(&names(&["Alex", "Sam"])).as_deref(), Some("Alex and Sam are typing"));
        assert_eq!(typing_names(&names(&["Alex", "Sam", "Jo"])).as_deref(), Some("Alex, Sam and Jo are typing"), "a label names everyone");
        assert_eq!(typing_words(&names(&["\u{202e}"])).as_deref(), Some("A guest is typing"), "a name with nothing visible reads as a guest");
    }
}
