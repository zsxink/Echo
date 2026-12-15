//! A type index is a sorted, sparse list of single-slot ranges. The schema
//! permits exactly one level of overflow pages and no recursive page links.
use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{
    bounded, check, version, Digest, Document, Kind, ProtocolError, Record, Result,
    MAX_INDEX_BYTES, MAX_PAGES_PER_SLOT, MAX_PAGE_BYTES,
};

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PageRef {
    pub key: String,
    pub byte_len: usize,
    pub digest: Digest,
}

impl PageRef {
    /// Build an immutable page key from a fresh publication and node identity.
    #[must_use]
    pub fn new(publish_id: Uuid, node_id: Uuid, bytes: &[u8]) -> Self {
        Self {
            key: format!("pages/{publish_id}/{node_id}"),
            byte_len: bytes.len(),
            digest: Digest::of(bytes),
        }
    }

    /// # Errors
    /// Rejects keys outside the exact v1 page grammar, including path aliases.
    pub fn validate(&self, limit: usize) -> Result<()> {
        let mut parts = self.key.split('/');
        let canonical =
            |s: &str| Uuid::parse_str(s).is_ok_and(|id| !id.is_nil() && id.to_string() == s);
        check(
            parts.next() == Some("pages")
                && parts.next().is_some_and(canonical)
                && parts.next().is_some_and(canonical)
                && parts.next().is_none()
                && self.byte_len > 0,
            ProtocolError::Reference,
        )?;
        bounded(self.byte_len, limit)
    }

    /// # Errors
    /// Checks the actual encoded bytes before decoding a referenced page.
    pub fn read<T: Document>(&self, bytes: &[u8]) -> Result<T> {
        self.validate(T::MAX_BYTES)?;
        check(
            self.byte_len == bytes.len() && self.digest == Digest::of(bytes),
            ProtocolError::Reference,
        )?;
        T::decode(bytes)
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IndexRef {
    pub kind: Kind,
    pub page: PageRef,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PageRange {
    pub first: Digest,
    pub last: Digest,
    pub page: PageRef,
}

impl PageRange {
    /// # Errors
    /// Rejects a valid page substituted for another type or range.
    pub fn read(&self, kind: Kind, bytes: &[u8]) -> Result<DataPage> {
        let data = self.page.read::<DataPage>(bytes)?;
        check(
            data.kind == kind
                && data.records.first().map(Record::key) == Some(self.first)
                && data.records.last().map(Record::key) == Some(self.last),
            ProtocolError::Reference,
        )?;
        Ok(data)
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TypeIndex {
    pub format_version: u32,
    pub kind: Kind,
    pub ranges: Vec<PageRange>,
}

impl Document for TypeIndex {
    const MAX_BYTES: usize = MAX_INDEX_BYTES;

    fn validate(&self) -> Result<()> {
        version(self.format_version)?;
        let mut keys = BTreeSet::new();
        let mut counts = [0usize; 256];
        let mut last = None;
        check(!self.ranges.is_empty(), ProtocolError::Reference)?;
        for range in &self.ranges {
            let slot = range.first.slot();
            let count = &mut counts[usize::from(slot)];
            *count += 1;
            bounded(*count, MAX_PAGES_PER_SLOT)?;
            range.page.validate(MAX_PAGE_BYTES)?;
            check(
                range.last.slot() == slot
                    && range.first <= range.last
                    && last.is_none_or(|prev| prev < range.first)
                    && keys.insert(&range.page.key),
                ProtocolError::Reference,
            )?;
            last = Some(range.last);
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DataPage {
    pub format_version: u32,
    pub kind: Kind,
    pub slot: u8,
    pub records: Vec<Record>,
}

impl Document for DataPage {
    const MAX_BYTES: usize = MAX_PAGE_BYTES;

    fn validate(&self) -> Result<()> {
        version(self.format_version)?;
        check(!self.records.is_empty(), ProtocolError::Record)?;
        let mut last = None;
        for record in &self.records {
            record.validate()?;
            let key = record.key();
            check(
                self.kind == record.kind()
                    && self.slot == key.slot()
                    && last.is_none_or(|prev| prev < key),
                ProtocolError::Identity,
            )?;
            last = Some(key);
        }
        Ok(())
    }
}
