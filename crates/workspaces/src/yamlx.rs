//! Strict YAML decoding with the empty-value rules Hive's loaders have.

use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer};

/// Decodes one document. An empty document, or one that is only comments,
/// is the type's default, which the version check then rejects with a
/// readable message instead of a parser one.
pub(crate) fn decode<T: DeserializeOwned + Default>(data: &[u8]) -> Result<T, serde_yaml::Error> {
    Ok(serde_yaml::from_slice::<Option<T>>(data)?.unwrap_or_default())
}

/// For a key written with no value (`mcps:`), which YAML reads as null and
/// Hive reads as the empty value.
pub(crate) fn null_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de> + Default,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}
