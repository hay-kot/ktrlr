//! Text that someone else chose, as a screen may draw it: a guest's name, a chat line, an error's words. The daemon, the Mac app, the iPhone
//! app and `ktrl` show one name for one guest, so they share this list of characters that draw nothing. What a name may hold when a guest joins
//! is the share crate's rule (`share::wire::clean_name`).

/// The most characters of a guest's name that any screen shows. A longer one must not fill a card.
pub const NAME_LIMIT: usize = 40;

/// Characters that draw nothing or turn the text around them: a direction mark, a zero-width space or a blank filler would let one name or
/// path pass for another. A few of them are part of ordinary words in some scripts: `drawn` keeps those where they do their work.
pub fn is_hidden(c: char) -> bool {
    matches!(c,
        '\u{00AD}' | '\u{034F}' | '\u{0600}'..='\u{0605}' | '\u{061C}' | '\u{06DD}' | '\u{070F}' | '\u{0890}'..='\u{0891}' | '\u{08E2}'
        | '\u{115F}' | '\u{1160}' | '\u{17B4}' | '\u{17B5}' | '\u{180B}'..='\u{180F}' | '\u{200B}'..='\u{200F}' | '\u{2028}'..='\u{202E}'
        | '\u{2060}'..='\u{206F}' | '\u{2800}' | '\u{3164}' | '\u{FE00}'..='\u{FE0F}' | '\u{FEFF}' | '\u{FFA0}' | '\u{FFF0}'..='\u{FFFB}'
        | '\u{110BD}' | '\u{110CD}' | '\u{13430}'..='\u{1343F}' | '\u{1BCA0}'..='\u{1BCA3}' | '\u{1D173}'..='\u{1D17A}' | '\u{E0000}'..='\u{E0FFF}')
}

/// A letter of a script whose words are written with joiners: Arabic and its neighbours, the Indic scripts, Myanmar, Khmer and Mongolian.
fn joins_letters(c: char) -> bool {
    !is_hidden(c) && matches!(c, '\u{0600}'..='\u{08FF}' | '\u{0900}'..='\u{0DFF}' | '\u{1000}'..='\u{109F}' | '\u{1780}'..='\u{18AF}')
}

fn is_symbol(c: char) -> bool {
    !is_hidden(c)
        && matches!(c,
            '\u{00A9}' | '\u{00AE}' | '\u{203C}' | '\u{2049}' | '\u{2122}' | '\u{2139}' | '\u{2190}'..='\u{2BFF}' | '\u{3030}' | '\u{303D}'
            | '\u{3297}' | '\u{3299}' | '\u{1F000}'..='\u{1FAFF}')
}

/// Whether the hidden character `c` changes how the characters beside it are drawn, as writers of the script expect: a joiner in a Persian or
/// Hindi word or between two emoji, the mark that gives a heart its colour, the variant of a kanji.
fn shapes(before: Option<char>, c: char, after: Option<char>) -> bool {
    let (Some(before), after) = (before, after.unwrap_or(' ')) else { return false };
    match c {
        '\u{200C}' | '\u{200D}' => joins_letters(before) && joins_letters(after) || (is_symbol(before) || before == '\u{FE0F}') && is_symbol(after),
        '\u{FE0E}' | '\u{FE0F}' => is_symbol(before) || matches!(before, '0'..='9' | '#' | '*') && after == '\u{20E3}',
        '\u{180B}'..='\u{180D}' | '\u{180F}' => matches!(before, '\u{1820}'..='\u{18AA}'),
        '\u{E0100}'..='\u{E01EF}' => matches!(before, '\u{3400}'..='\u{9FFF}' | '\u{F900}'..='\u{FAFF}' | '\u{20000}'..='\u{3FFFF}'),
        _ => false,
    }
}

/// `text` without its hidden characters, except where one shapes the characters beside it.
pub fn drawn(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    let mut before = None;
    while let Some(c) = chars.next() {
        if !is_hidden(c) || shapes(before, c, chars.peek().copied()) {
            out.push(c);
            before = Some(c);
        }
    }
    out
}

/// `raw` on one line for a screen: `drawn`, no control characters, at most `limit` characters, trimmed.
pub fn clean(raw: &str, limit: usize) -> String {
    let plain: String = raw.chars().filter(|c| !c.is_control()).collect();
    let cut: String = drawn(&plain).chars().take(limit).collect();
    // The cut can part a joiner from what it joined.
    drawn(&cut).trim().to_owned()
}

/// A guest's name as every screen shows it, and "A guest" when nothing is left of it.
pub fn shown_name(raw: &str) -> String {
    let name = clean(raw, NAME_LIMIT);
    if name.is_empty() { "A guest".to_owned() } else { name }
}

/// What the eye can tell of a name: `shown_name` without any hidden character, each run of spaces as one. Two names with one outline look alike.
pub fn outline(name: &str) -> String {
    let bare: String = shown_name(name).chars().filter(|c| !is_hidden(*c)).collect();
    bare.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_shows_nothing_that_hides() {
        for (raw, shown) in [
            ("Alex Kim", "Alex Kim"),
            ("  Alex  ", "Alex"),
            ("A\u{200B}l\u{FEFF}ex", "Alex"),
            ("\u{202E}Alex", "Alex"),
            ("Al\tex", "Alex"),
            ("Al\u{200D}ex\u{FE0F}", "Alex"),
            ("Alex\u{3164}", "Alex"),
            ("\u{2800}Al\u{115F}ex\u{FFA0}", "Alex"),
            ("\u{E0041}Zoe", "Zoe"),
            ("\u{3164}\u{2800}", "A guest"),
            ("\u{200B}\u{2060}", "A guest"),
            ("", "A guest"),
            ("   ", "A guest"),
            ("a guest", "a guest"),
            ("x".repeat(41).as_str(), "x".repeat(40).as_str()),
        ] {
            assert_eq!(shown_name(raw), shown, "{raw:?}");
        }
    }

    #[test]
    fn a_name_in_any_script_reads_as_its_owner_wrote_it() {
        for name in [
            "محمد",
            "علی\u{200C}رضا",
            "क्\u{200D}षितिज",
            "श्री राम",
            "김민준",
            "\u{1112}\u{1161}\u{11AB}",
            "葛\u{E0100}城",
            "ᠮᠣᠩᠭᠣᠯ\u{180B}",
            "Sam \u{1F469}\u{200D}\u{1F4BB}",
            "\u{1F469}\u{1F3FD}\u{200D}\u{1F680}",
            "\u{2764}\u{FE0F}\u{200D}\u{1F525} Mia",
            "Room 1\u{FE0F}\u{20E3}",
        ] {
            assert_eq!(shown_name(name), name, "{name:?}");
        }
    }

    #[test]
    fn a_joiner_with_nothing_to_join_is_dropped() {
        assert_eq!(drawn("\u{1F469}\u{200D}"), "\u{1F469}");
        assert_eq!(drawn("\u{1F469}\u{200D}\u{200D}\u{200B}\u{1F4BB}"), "\u{1F469}\u{1F4BB}");
        assert_eq!(drawn("\u{2764}\u{FE0F}\u{FE0F}"), "\u{2764}\u{FE0F}");
        assert_eq!(drawn("م\u{200D}a"), "مa");
        let cut = format!("{}\u{1F469}\u{200D}\u{1F4BB}", "x".repeat(38));
        assert_eq!(shown_name(&cut), format!("{}\u{1F469}", "x".repeat(38)), "nor one the cut left alone");
    }

    #[test]
    fn names_that_look_alike_have_one_outline() {
        for other in ["Alex Kim\u{3164}", "Alex\u{2800} Kim", "Alex\u{00A0}Kim", "Alex  Kim", "\u{202E}Alex Kim"] {
            assert_eq!(outline(other), "Alex Kim", "{other:?}");
        }
        assert_eq!(outline("\u{1F600}\u{200D}\u{1F600}"), outline("\u{1F600}\u{1F600}"), "a joiner that changes nothing on screen");
        assert_ne!(outline("Alex Kim"), outline("AlexKim"));
    }
}
