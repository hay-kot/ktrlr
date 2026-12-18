//! One-time share codes: `<nameplate>-<word>-<word>`, and the `ktrlr://join#<code>` link that carries one.

use std::fmt;

use crate::mailbox::Nameplate;
use crate::words;

/// The code rides in the fragment, as the phone pairing link does, so it never reaches a server log.
pub const LINK_PREFIX: &str = "ktrlr://join#";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Code {
    pub nameplate: Nameplate,
    words: [u8; 2],
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CodeError {
    #[error("a code looks like 7-amber-kelp")]
    Shape,
    #[error("{0:?} is not one of the code words")]
    UnknownWord(String),
}

impl Code {
    /// A fresh code for a nameplate the code server handed out.
    pub fn generate(nameplate: Nameplate) -> Code {
        let mut words = [0u8; 2];
        getrandom::fill(&mut words).expect("the OS random source works");
        Code { nameplate, words }
    }

    /// Reads a code or a join link as a person pastes it: any case, spaces or hyphens between the parts.
    pub fn parse(text: &str) -> Result<Code, CodeError> {
        let text = text.trim().to_lowercase();
        let text = text.strip_prefix(LINK_PREFIX).unwrap_or(&text);
        let parts: Vec<&str> = text.split(|c: char| c == '-' || c.is_whitespace()).filter(|p| !p.is_empty()).collect();
        let [nameplate, first, second] = parts[..] else {
            return Err(CodeError::Shape);
        };
        let nameplate = nameplate.parse::<u32>().map_err(|_| CodeError::Shape)?;
        let index = |w: &str| words::index_of(w).ok_or_else(|| CodeError::UnknownWord(w.to_owned()));
        Ok(Code { nameplate: Nameplate(nameplate), words: [index(first)?, index(second)?] })
    }

    pub fn link(&self) -> String {
        format!("{LINK_PREFIX}{self}")
    }
}

impl fmt::Display for Code {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}-{}-{}", self.nameplate.0, words::word(self.words[0]), words::word(self.words[1]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_code_reads_back_from_its_text_and_its_link() {
        let code = Code::generate(Nameplate(7));
        assert_eq!(Code::parse(&code.to_string()), Ok(code));
        assert_eq!(Code::parse(&code.link()), Ok(code));
        assert_eq!(Code::parse(&code.link().to_uppercase()), Ok(code));
        assert!(code.link().starts_with("ktrlr://join#7-"));
    }

    #[test]
    fn parsing_forgives_case_and_spacing_but_not_unknown_words() {
        let code = Code::parse(" 7 Amber  KELP ").unwrap();
        assert_eq!(code.to_string(), "7-amber-kelp");
        assert_eq!(Code::parse("7-amber-help"), Err(CodeError::UnknownWord("help".into())));
        assert_eq!(Code::parse("amber-kelp"), Err(CodeError::Shape));
        assert_eq!(Code::parse("x-amber-kelp"), Err(CodeError::Shape));
        assert_eq!(Code::parse("7-amber-kelp-lemon"), Err(CodeError::Shape));
    }
}
