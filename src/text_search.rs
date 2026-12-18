//! Plain-text find, shared by the views that search what they show (the diff, the conversation).

use std::ops::Range;

/// Where `query` occurs in `text`, without overlaps. It ignores case unless the query has a
/// capital, as editors do. Only ASCII letters fold, so every range is a range of `text` itself:
/// lowercasing other letters can change their length in bytes.
pub fn occurrences(text: &str, query: &str) -> Vec<Range<usize>> {
    if query.is_empty() {
        return Vec::new();
    }
    let fold = !query.chars().any(char::is_uppercase);
    let (hay, needle) = if fold { (text.to_ascii_lowercase(), query.to_ascii_lowercase()) } else { (text.to_owned(), query.to_owned()) };
    let mut found = Vec::new();
    let mut from = 0;
    while let Some(at) = hay[from..].find(&needle) {
        let start = from + at;
        found.push(start..start + needle.len());
        from = start + needle.len();
    }
    found
}

#[cfg(test)]
mod tests {
    use super::occurrences;
    use std::ops::Range;

    #[test]
    fn a_lowercase_query_ignores_case_and_a_capital_makes_it_exact() {
        assert_eq!(occurrences("Foo foo FOO", "foo"), [0..3, 4..7, 8..11]);
        assert_eq!(occurrences("Foo foo FOO", "Foo"), [0..3]);
        assert_eq!(occurrences("aaaa", "aa"), [0..2, 2..4], "matches do not overlap");
        assert_eq!(occurrences("x", ""), Vec::<Range<usize>>::new());
    }

    #[test]
    fn ranges_stay_on_the_text_past_wider_letters() {
        let text = "ÄÖ let x";
        let found = occurrences(text, "let");
        assert_eq!(&text[found[0].clone()], "let");
    }
}
