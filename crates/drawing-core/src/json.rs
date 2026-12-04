// SPDX-License-Identifier: AGPL-3.0-only
//! Order- and byte-preserving JSON objects.
//!
//! [`RawObject`] holds a JSON object as its entries in source order, each
//! value as the exact source text ([`RawValue`]). Reading a field parses only
//! that value; replacing one re-serializes only that value. Everything else
//! — unknown fields, number spellings, key order, whitespace inside values —
//! is written back exactly as it was read. This is what makes migration
//! lossless without the `serde_json` `preserve_order` feature.

use std::fmt;

use serde::de::{DeserializeOwned, MapAccess, Visitor};
use serde::ser::SerializeMap;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::value::RawValue;

/// A JSON object kept as raw entries in source order.
#[derive(Clone, Debug, Default)]
pub struct RawObject {
    /// Keys with their raw values, in source order (duplicates kept).
    entries: Vec<(String, Box<RawValue>)>,
}

impl PartialEq for RawObject {
    /// Compares keys and raw value texts in order.
    fn eq(&self, other: &Self) -> bool {
        self.entries.len() == other.entries.len()
            && self
                .entries
                .iter()
                .zip(&other.entries)
                .all(|((ka, va), (kb, vb))| ka == kb && va.get() == vb.get())
    }
}

impl RawObject {
    /// Returns an empty object.
    pub fn new() -> RawObject {
        RawObject::default()
    }

    /// Parses `text` as a JSON object, keeping every value's source text.
    pub fn parse(text: &str) -> serde_json::Result<RawObject> {
        serde_json::from_str(text)
    }

    /// Returns the raw value of the first entry named `key`.
    pub fn get(&self, key: &str) -> Option<&RawValue> {
        self.entries
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_ref())
    }

    /// Returns whether an entry is named `key`.
    pub fn contains(&self, key: &str) -> bool {
        self.get(key).is_some()
    }

    /// Parses the value of `key` as `T`: `None` when absent, an error when
    /// present but not a `T`.
    pub fn read<T: DeserializeOwned>(&self, key: &str) -> Result<Option<T>, serde_json::Error> {
        self.get(key)
            .map(|raw| serde_json::from_str(raw.get()))
            .transpose()
    }

    /// Replaces the value of `key` in place (keeping its position), or
    /// appends it when absent.
    pub fn set_raw(&mut self, key: &str, value: Box<RawValue>) {
        match self.entries.iter_mut().find(|(k, _)| k == key) {
            Some((_, slot)) => *slot = value,
            None => self.entries.push((key.to_owned(), value)),
        }
    }

    /// Serializes `value` and stores it under `key` as [`RawObject::set_raw`]
    /// does.
    pub fn set<T: Serialize + ?Sized>(&mut self, key: &str, value: &T) -> serde_json::Result<()> {
        self.set_raw(key, serde_json::value::to_raw_value(value)?);
        Ok(())
    }

    /// Removes every entry named `key`.
    pub fn remove(&mut self, key: &str) {
        self.entries.retain(|(k, _)| k != key);
    }

    /// Returns the entries in source order.
    pub fn entries(&self) -> impl Iterator<Item = (&str, &RawValue)> {
        self.entries.iter().map(|(k, v)| (k.as_str(), v.as_ref()))
    }

    /// Returns whether the object has no entries.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Returns the keys in source order.
    pub fn keys(&self) -> impl Iterator<Item = &str> {
        self.entries.iter().map(|(k, _)| k.as_str())
    }

    /// Returns the object as compact JSON text (values verbatim).
    pub fn to_json(&self) -> String {
        let mut out = String::from("{");
        for (i, (key, value)) in self.entries.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            // Serializing a string cannot fail.
            out.push_str(&serde_json::to_string(key).unwrap_or_default());
            out.push(':');
            out.push_str(value.get());
        }
        out.push('}');
        out
    }

    /// Returns the object as a boxed raw value.
    pub fn to_raw(&self) -> Box<RawValue> {
        raw(self.to_json())
    }
}

impl Serialize for RawObject {
    /// Writes the entries in order with their raw values.
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(self.entries.len()))?;
        for (key, value) in &self.entries {
            map.serialize_entry(key, value)?;
        }
        map.end()
    }
}

impl<'de> Deserialize<'de> for RawObject {
    /// Reads a JSON object keeping entries in source order.
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        /// Collects map entries in order.
        struct EntriesVisitor;

        impl<'de> Visitor<'de> for EntriesVisitor {
            type Value = RawObject;

            /// Describes the expected input.
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a JSON object")
            }

            /// Reads every entry with its raw value.
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<RawObject, A::Error> {
                let mut entries = Vec::with_capacity(map.size_hint().unwrap_or(0));
                while let Some((key, value)) = map.next_entry::<String, Box<RawValue>>()? {
                    entries.push((key, value));
                }
                Ok(RawObject { entries })
            }
        }

        deserializer.deserialize_map(EntriesVisitor)
    }
}

/// Wraps JSON text known to be valid as a raw value.
///
/// The text comes from this crate's own serializers or from a parsed raw
/// value, so it is valid JSON; invalid text yields `null`.
pub(crate) fn raw(text: String) -> Box<RawValue> {
    RawValue::from_string(text).unwrap_or_else(|_| null())
}

/// Returns a raw `null`.
pub(crate) fn null() -> Box<RawValue> {
    RawValue::NULL.to_owned()
}

/// Parses `text` as a JSON array of raw values.
pub(crate) fn raw_array(text: &str) -> serde_json::Result<Vec<Box<RawValue>>> {
    serde_json::from_str(text)
}

/// Writes raw values as a compact JSON array.
pub(crate) fn join_array<'a>(items: impl Iterator<Item = &'a str>) -> Box<RawValue> {
    let mut out = String::from("[");
    for (i, item) in items.enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(item);
    }
    out.push(']');
    raw(out)
}

/// Returns whether raw `value` is a JSON object.
pub(crate) fn is_object(value: &RawValue) -> bool {
    value.get().trim_start().starts_with('{')
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Untouched entries keep their exact text; replaced ones keep their
    /// position.
    #[test]
    fn preserves_order_and_spelling() {
        let text = r#"{"z": 1.50, "a": {"n": 1e400, "s": "x"}, "dup": 1, "dup": 2}"#;
        let mut object = RawObject::parse(text).unwrap();
        assert_eq!(object.keys().collect::<Vec<_>>(), ["z", "a", "dup", "dup"]);
        assert_eq!(object.get("a").unwrap().get(), r#"{"n": 1e400, "s": "x"}"#);
        object.set("z", &2).unwrap();
        object.set("new", "v").unwrap();
        assert_eq!(
            object.to_json(),
            r#"{"z":2,"a":{"n": 1e400, "s": "x"},"dup":1,"dup":2,"new":"v"}"#
        );
        assert_eq!(object.read::<i64>("dup").unwrap(), Some(1));
        assert!(object.read::<i64>("a").is_err());
        assert_eq!(object.read::<i64>("missing").unwrap(), None);
    }

    /// Non-objects are rejected.
    #[test]
    fn rejects_non_objects() {
        assert!(RawObject::parse("[1]").is_err());
        assert!(is_object(&raw(" {}".to_owned())));
        assert!(!is_object(&raw("[]".to_owned())));
    }
}
