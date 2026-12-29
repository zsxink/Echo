//! Durable state payloads keep canonical JSON bytes instead of a parsed tree.
//!
//! A library replay holds every durable fact of the library at once. Keeping
//! those facts as parsed `serde_json::Value` trees costs about 4.6x the bytes
//! they were built from, so the replay carried hundreds of megabytes of JSON
//! tree for a library whose own content is a fraction of that. The payload
//! keeps the canonical JSON text instead and parses only when a rule needs a
//! field.
//!
//! The bytes are always the canonical text of one parsed document — the output
//! of `serde_json::to_string` on that document. Three consequences make this
//! shape safe to persist:
//!
//! - a batch digest, a checkpoint digest and the stored bytes stay identical
//!   to the parsed form, because the digest hashes the canonical text either
//!   way;
//! - equality stays equivalent to structural equality, because the canonical
//!   text of two equal documents is the same text;
//! - reading the bytes back cannot fail, because they are the canonical text
//!   of a document this type produced.

use serde::de::DeserializeOwned;
use serde::de::{DeserializeSeed, Error as _, IgnoredAny, MapAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::value::RawValue;
use serde_json::Value;
use std::borrow::Cow;
use std::fmt;
use std::marker::PhantomData;
use std::ops::Range;
use std::sync::Arc;

mod packing;
use packing::Block;

use crate::error::Error;

/// The canonical JSON text of one durable state payload.
#[derive(Clone)]
pub struct StatePayload(Storage);

impl fmt::Debug for StatePayload {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // A shared block also holds other facts. Never print those as part
        // of a single fact's diagnostic.
        f.debug_struct("StatePayload")
            .field("canonical_len", &self.canonical_len())
            .finish_non_exhaustive()
    }
}

#[derive(Clone)]
enum Storage {
    Plain(Box<RawValue>),
    Packed(Arc<Block>, Range<usize>),
}

impl StatePayload {
    /// The length prefix belongs to the in-memory block we created, not to
    /// input supplied by the caller. Capacity checks must use the JSON size.
    pub(crate) fn canonical_len(&self) -> usize {
        match &self.0 {
            Storage::Plain(raw) => raw.get().len(),
            Storage::Packed(block, range) => {
                lz4_flex::block::uncompressed_size(&block.bytes[range.clone()])
                    .expect("in-memory LZ4 block has a size prefix")
                    .0
            }
        }
    }

    /// Canonicalize a parsed payload.
    ///
    /// The text is produced by the JSON serializer itself, so it is valid
    /// JSON by construction and needs no second validation pass.
    ///
    /// # Panics
    ///
    /// Never. A `serde_json::Value` always serializes into one valid JSON
    /// document: its object keys are strings and its numbers are finite.
    #[must_use]
    pub fn from_value(value: &Value) -> Self {
        let raw = serde_json::value::to_raw_value(value).expect("a JSON value always serializes");
        Self(Storage::Plain(raw))
    }

    /// Adopt JSON text and canonicalize it.
    ///
    /// # Errors
    ///
    /// Rejects text that is not one complete JSON document.
    pub fn from_raw(text: &str) -> Result<Self, Error> {
        let value: Value = serde_json::from_str(text).map_err(decode)?;
        Ok(Self::from_value(&value))
    }

    /// The canonical JSON text of this payload.
    ///
    /// # Panics
    /// Only if an in-memory block fails to round-trip. Compressed bytes are
    /// produced here from canonical UTF-8 and never loaded from disk or peers.
    #[must_use]
    pub fn as_str(&self) -> Cow<'_, str> {
        match &self.0 {
            Storage::Plain(raw) => Cow::Borrowed(raw.get()),
            Storage::Packed(block, range) => {
                let text = lz4_flex::block::decompress_size_prepended_with_dict(
                    &block.bytes[range.clone()],
                    &block.dictionary,
                )
                .expect("in-memory LZ4 block must round-trip");
                Cow::Owned(String::from_utf8(text).expect("canonical JSON is UTF-8"))
            }
        }
    }

    /// The parsed payload.
    ///
    /// # Errors
    ///
    /// Reports a payload the JSON reader refuses. The text is always valid
    /// JSON, so the only refusal left is a document nested deeper than the
    /// reader accepts — a defect of the fact, reported rather than aborted.
    pub fn try_value(&self) -> Result<Value, Error> {
        serde_json::from_str(&self.as_str()).map_err(|error| unreadable(&error))
    }

    /// Read one field of the payload.
    ///
    /// The rest of the document is skipped, so reading one field does not
    /// build a tree of the whole payload.
    #[must_use]
    pub fn get(&self, field: &str) -> Option<Value> {
        self.decode_field::<Value>(field).ok().flatten()
    }

    /// Decode the payload into a typed fact.
    ///
    /// # Errors
    ///
    /// Reports a payload decoding failure.
    pub fn decode<T: DeserializeOwned>(&self) -> Result<T, serde_json::Error> {
        serde_json::from_str(&self.as_str())
    }

    /// Decode one field of the payload into a typed fact.
    ///
    /// An absent field is not an error: the caller decides whether the fact
    /// requires it.
    ///
    /// Only the named field is decoded. The other fields are skipped while
    /// reading, so no parsed tree of the whole payload is built.
    ///
    /// # Errors
    ///
    /// Reports a payload decoding failure.
    pub fn decode_field<T: DeserializeOwned>(
        &self,
        field: &str,
    ) -> Result<Option<T>, serde_json::Error> {
        let text = self.as_str();
        let mut deserializer = serde_json::Deserializer::from_str(&text);
        FieldSeed {
            name: field,
            marker: PhantomData,
        }
        .deserialize(&mut deserializer)
    }

    /// Decode one field the fact requires.
    ///
    /// A payload that does not carry the field is defective. The failure
    /// reads like a decode failure, so a caller reports it with the same
    /// class it uses for a malformed body.
    ///
    /// # Errors
    ///
    /// Reports a missing field or a payload decoding failure.
    pub fn decode_required_field<T: DeserializeOwned>(
        &self,
        field: &str,
    ) -> Result<T, serde_json::Error> {
        self.decode_field(field)?
            .ok_or_else(|| serde_json::Error::custom(format!("missing field `{field}`")))
    }

    /// Change the payload and canonicalize the result.
    ///
    /// This is the only way to edit a payload: the edited document is
    /// re-serialized, so the stored bytes stay canonical and a digest over
    /// them stays comparable with the pre-edit bytes.
    ///
    /// # Errors
    ///
    /// Reports a payload editing or serialization failure.
    pub fn mutate<F>(self, edit: F) -> Result<Self, Error>
    where
        F: FnOnce(&mut Value) -> Result<(), Error>,
    {
        let mut value = self.try_value()?;
        edit(&mut value)?;
        Ok(Self::from_value(&value))
    }
}

impl From<Value> for StatePayload {
    fn from(value: Value) -> Self {
        Self::from_value(&value)
    }
}

impl PartialEq for StatePayload {
    fn eq(&self, other: &Self) -> bool {
        self.as_str() == other.as_str()
    }
}

impl Eq for StatePayload {}

impl Serialize for StatePayload {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        match &self.0 {
            Storage::Plain(raw) => raw.serialize(serializer),
            Storage::Packed(block, range) => {
                // Most facts fit in a single page. Hashing and publishing
                // them need no per-body heap buffer. Larger facts use one
                // temporary allocation, released before the next record.
                let (len, compressed) =
                    lz4_flex::block::uncompressed_size(&block.bytes[range.clone()])
                        .map_err(serde::ser::Error::custom)?;
                let mut page = [0; 8192];
                let mut large;
                let target = if len <= page.len() {
                    &mut page[..len]
                } else {
                    large = vec![0; len];
                    &mut large[..]
                };
                let written = lz4_flex::block::decompress_into_with_dict(
                    compressed,
                    target,
                    &block.dictionary,
                )
                .map_err(serde::ser::Error::custom)?;
                serde_json::from_slice::<&RawValue>(&target[..written])
                    .map_err(serde::ser::Error::custom)?
                    .serialize(serializer)
            }
        }
    }
}

impl<'de> Deserialize<'de> for StatePayload {
    /// Reads the payload as a parsed document and re-serializes it, so the
    /// stored bytes are canonical no matter how the source document was
    /// formatted.
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = Value::deserialize(deserializer)?;
        let raw = serde_json::value::to_raw_value(&value).map_err(serde::de::Error::custom)?;
        Ok(Self(Storage::Plain(raw)))
    }
}

fn decode(error: serde_json::Error) -> Error {
    Error::unavailable_with_source("durable state", "cannot decode typed fact", error)
}

/// A payload the JSON reader refuses to read back.
///
/// The stored text is valid JSON by construction, so the only refusal left is
/// a document nested deeper than the reader accepts. That is a defect of the
/// fact, not a transient condition: it is reported as a permanent conflict.
fn unreadable(error: &serde_json::Error) -> Error {
    Error::conflict(format!(
        "durable state payload cannot be read back: {error}"
    ))
}

/// Reads one named field of a JSON object into a typed value.
struct FieldSeed<'a, T> {
    name: &'a str,
    marker: PhantomData<T>,
}

impl<'de, T: DeserializeOwned> DeserializeSeed<'de> for FieldSeed<'_, T> {
    type Value = Option<T>;

    fn deserialize<D>(self, deserializer: D) -> Result<Self::Value, D::Error>
    where
        D: Deserializer<'de>,
    {
        deserializer.deserialize_map(FieldVisitor {
            name: self.name,
            value: None,
        })
    }
}

/// Collects the named field while skipping every other one.
struct FieldVisitor<'a, T> {
    name: &'a str,
    value: Option<T>,
}

impl<'de, T: DeserializeOwned> Visitor<'de> for FieldVisitor<'_, T> {
    type Value = Option<T>;

    fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
        formatter.write_str("a JSON object")
    }

    fn visit_map<A>(mut self, mut map: A) -> Result<Self::Value, A::Error>
    where
        A: MapAccess<'de>,
    {
        while let Some(key) = map.next_key::<String>()? {
            if key == self.name {
                self.value = Some(map.next_value()?);
            } else {
                map.next_value::<IgnoredAny>()?;
            }
        }
        Ok(self.value)
    }
}

#[cfg(test)]
mod tests {
    use super::StatePayload;
    use serde_json::json;

    fn value() -> serde_json::Value {
        json!({
            "schema": "echo.sync.receipt.v2",
            "sequence": 7,
            "note": "unicode 周杰伦",
            "empty_object": {},
            "empty_array": [],
            "nothing": null,
            "nested": {"b": [1, 2, {"c": true}], "a": 1.5}
        })
    }

    #[test]
    fn canonical_bytes_match_the_serialized_value() {
        let payload = StatePayload::from_value(&value());
        assert_eq!(
            payload.as_str(),
            serde_json::to_string(&value()).expect("json")
        );
    }

    #[test]
    fn non_canonical_text_is_canonicalized() {
        let raw = StatePayload::from_raw("{ \"b\" : 2, \"a\" : { \"d\" : 4, \"c\" : 3 } }")
            .expect("payload");
        assert_eq!(raw.as_str(), r#"{"a":{"c":3,"d":4},"b":2}"#);
    }

    #[test]
    fn invalid_json_is_rejected() {
        assert!(StatePayload::from_raw("{").is_err());
    }

    #[test]
    fn equality_matches_structural_equality() {
        let left = StatePayload::from_value(&json!({"a": 1, "b": [2, 3]}));
        let right = StatePayload::from_raw(r#"{"b":[2,3],"a":1}"#).expect("right");
        let other = StatePayload::from_value(&json!({"a": 1, "b": [2, 4]}));
        assert_eq!(left, right);
        assert_ne!(left, other);
    }

    #[test]
    fn deserialization_canonicalizes_the_document() {
        #[derive(serde::Deserialize, Debug, PartialEq)]
        struct Body {
            schema: String,
            sequence: u64,
        }
        let payload: StatePayload =
            serde_json::from_str(r#"{ "schema" : "x" , "sequence" : 7 }"#).expect("payload");
        assert_eq!(payload.as_str(), r#"{"schema":"x","sequence":7}"#);
        let body: Body = payload.decode().expect("body");
        assert_eq!(
            body,
            Body {
                schema: "x".to_owned(),
                sequence: 7
            }
        );
    }

    #[test]
    fn mutation_keeps_the_bytes_canonical() {
        let payload = StatePayload::from_value(&json!({"a": 1}));
        let edited = payload
            .mutate(|value| {
                value
                    .as_object_mut()
                    .ok_or_else(|| crate::error::Error::conflict("not an object"))?
                    .insert("b".to_owned(), json!([1, 2]));
                Ok(())
            })
            .expect("edited");
        assert_eq!(edited.as_str(), r#"{"a":1,"b":[1,2]}"#);
    }

    #[test]
    fn reading_the_payload_back_returns_the_same_document() {
        let payload = StatePayload::from_value(&value());
        assert_eq!(payload.try_value().expect("payload"), value());
        assert_eq!(payload.get("schema"), Some(json!("echo.sync.receipt.v2")));
        assert_eq!(payload.get("missing"), None);
    }

    #[test]
    fn a_typed_field_is_decoded_without_the_whole_payload() {
        #[derive(serde::Deserialize, Debug, PartialEq)]
        struct Body {
            sequence: u64,
        }
        let payload = StatePayload::from_value(&value());
        assert_eq!(
            payload.decode_field::<u64>("sequence").expect("field"),
            Some(7)
        );
        assert_eq!(payload.decode_field::<u64>("missing").expect("field"), None);
        assert!(payload.decode_field::<Body>("sequence").is_err());
        assert!(payload.decode_field::<Body>("nested").is_err());
    }
}
