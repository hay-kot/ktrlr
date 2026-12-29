//! YAML that someone else wrote, measured before it is parsed.

use std::cell::Cell;
use std::fmt;

use serde::de::{DeserializeSeed, Deserializer, EnumAccess, Error, MapAccess, SeqAccess, VariantAccess, Visitor};

/// What a small text may hold beyond twice its own size.
const SLACK: usize = 1024;

/// Refuses a text whose aliases make far more of it than it holds. The parser copies the anchor's value for every alias, and an alias can stand
/// inside another anchor, so a few hundred bytes can ask for more memory than the computer has. This walks the text with the same parser and
/// keeps nothing. A text it cannot walk to the end is refused too: a parse that skips a part could still pass the place where the walk stopped.
pub fn check_size(text: &str) -> Result<(), String> {
    if !(text.contains('&') && text.contains('*')) {
        return Ok(());
    }
    let room = Cell::new(text.len() * 2 + SLACK);
    Walk(&room).deserialize(serde_yaml::Deserializer::from_str(text)).map_err(|e| e.to_string())
}

/// Takes one unit of room for each value and each byte of its text.
#[derive(Clone, Copy)]
struct Walk<'a>(&'a Cell<usize>);

impl Walk<'_> {
    fn take<E: Error>(self, bytes: usize) -> Result<(), E> {
        let left = self.0.get().checked_sub(bytes + 1).ok_or_else(|| E::custom("the YAML aliases repeat too much"))?;
        self.0.set(left);
        Ok(())
    }
}

impl<'de> DeserializeSeed<'de> for Walk<'_> {
    type Value = ();

    fn deserialize<D: Deserializer<'de>>(self, value: D) -> Result<(), D::Error> {
        value.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for Walk<'_> {
    type Value = ();

    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("any YAML value")
    }

    fn visit_bool<E: Error>(self, _: bool) -> Result<(), E> {
        self.take(0)
    }

    fn visit_i64<E: Error>(self, _: i64) -> Result<(), E> {
        self.take(0)
    }

    fn visit_i128<E: Error>(self, _: i128) -> Result<(), E> {
        self.take(0)
    }

    fn visit_u64<E: Error>(self, _: u64) -> Result<(), E> {
        self.take(0)
    }

    fn visit_u128<E: Error>(self, _: u128) -> Result<(), E> {
        self.take(0)
    }

    fn visit_f64<E: Error>(self, _: f64) -> Result<(), E> {
        self.take(0)
    }

    fn visit_str<E: Error>(self, text: &str) -> Result<(), E> {
        self.take(text.len())
    }

    fn visit_unit<E: Error>(self) -> Result<(), E> {
        self.take(0)
    }

    fn visit_none<E: Error>(self) -> Result<(), E> {
        self.take(0)
    }

    fn visit_some<D: Deserializer<'de>>(self, value: D) -> Result<(), D::Error> {
        self.deserialize(value)
    }

    fn visit_newtype_struct<D: Deserializer<'de>>(self, value: D) -> Result<(), D::Error> {
        self.deserialize(value)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut items: A) -> Result<(), A::Error> {
        self.take(0)?;
        while items.next_element_seed(self)?.is_some() {}
        Ok(())
    }

    fn visit_map<A: MapAccess<'de>>(self, mut entries: A) -> Result<(), A::Error> {
        self.take(0)?;
        while entries.next_entry_seed(self, self)?.is_some() {}
        Ok(())
    }

    /// A value with a tag of its own.
    fn visit_enum<A: EnumAccess<'de>>(self, tagged: A) -> Result<(), A::Error> {
        let ((), value) = tagged.variant_seed(self)?;
        value.newtype_variant_seed(self)
    }
}

#[cfg(test)]
mod tests {
    use super::check_size;

    #[test]
    fn aliases_that_repeat_too_much_are_refused_wherever_the_anchor_stands() {
        let many = |count: usize| vec!["*x"; count].join(",");
        let long = "y".repeat(5_000);
        for text in [
            format!("a: &x {long}\nb: [{}]", many(100)),
            format!("k: [?&x {long} : 1]\nl: [{}]", many(100)),
            format!("a: !mine &x {long}\nb: !mine [{}]", many(100)),
            format!("? &x {long}\n: [{}]", many(100)),
        ] {
            assert!(check_size(&text).is_err_and(|e| e.contains("repeat too much")), "{}", &text[..20]);
        }
        let levels: String = (1..40).map(|n| format!("- &l{n} [*l{0}, *l{0}]\n", n - 1)).collect();
        assert!(check_size(&format!("- &l0 [1]\n{levels}")).is_err());
    }

    #[test]
    fn a_text_the_walk_cannot_finish_is_refused() {
        let deep = "[".repeat(300) + &"]".repeat(300);
        assert!(check_size(&format!("z: {deep}\na: &x 1\nb: *x")).is_err());
    }

    #[test]
    fn plain_text_and_a_few_aliases_pass() {
        for text in ["note: returns &mut T and takes *mut T", "a: R&D *R&D*", "a: &x {b: 1}\nc: *x", "- !tag 1\n- !other {a: '&*'}\n- 1.5\n- ~\n- true\n- -3", ""] {
            assert_eq!(check_size(text), Ok(()), "{text}");
        }
    }
}
