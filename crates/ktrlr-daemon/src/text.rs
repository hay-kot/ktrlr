/// `text` cut after `max` characters with an ellipsis, or whole when it fits.
pub(crate) fn clip_words(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((at, _)) => format!("{}\u{2026}", &text[..at]),
        None => text.to_owned(),
    }
}
