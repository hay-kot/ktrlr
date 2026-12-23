//! The little colour the demo shell uses, from the terminal's own 16 colour palette, and lines that fit a phone.

use unicode_width::UnicodeWidthChar;

/// Every line of output is narrower than this: an iPhone shows some 52 columns at the default text size.
pub(super) const WIDTH: usize = 50;

fn colored(code: u8, text: &str) -> String {
    format!("\x1b[{code}m{text}\x1b[0m")
}

pub(super) fn red(text: &str) -> String {
    colored(31, text)
}

pub(super) fn green(text: &str) -> String {
    colored(32, text)
}

pub(super) fn yellow(text: &str) -> String {
    colored(33, text)
}

pub(super) fn blue(text: &str) -> String {
    colored(34, text)
}

pub(super) fn columns(c: char) -> usize {
    c.width().unwrap_or(0)
}

/// Plain text broken at spaces, and inside a word only when the word alone is too long.
pub(super) fn wrap(text: &str) -> Vec<String> {
    let (mut lines, mut line, mut used) = (Vec::new(), String::new(), 0);
    for word in text.split_inclusive(' ') {
        let wide: usize = word.trim_end().chars().map(columns).sum();
        if used > 0 && used + wide >= WIDTH {
            lines.push(std::mem::take(&mut line).trim_end().to_owned());
            used = 0;
        }
        for c in word.chars() {
            if used + columns(c) >= WIDTH {
                lines.push(std::mem::take(&mut line));
                used = 0;
            }
            line.push(c);
            used += columns(c);
        }
    }
    lines.push(line.trim_end().to_owned());
    lines
}
