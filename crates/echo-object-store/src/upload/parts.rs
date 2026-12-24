//! Reconstruct the BLAKE3 state from the confirmed prefix before adding
//! any new part. No intermediate hash state is trusted across restarts.
use super::{Receipt, Session, Source, UploadCheckpoint, MAX_PARTS};
use crate::{bounded, valid_token};
use echo_core::application::ports::object_store::{StoreError, StoreResult};
use echo_core::domain::object_store::Digest;
use reqwest::{Method, StatusCode};
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Listing {
    key: String,
    upload_id: String,
    part_number_marker: usize,
    next_part_number_marker: Option<usize>,
    is_truncated: bool,
    #[serde(default, rename = "Part")]
    parts: Vec<Part>,
}

#[derive(Deserialize)]
struct Part {
    #[serde(rename = "PartNumber")]
    number: usize,
    #[serde(rename = "ETag")]
    tag: String,
    #[serde(rename = "Size")]
    size: u64,
}

impl Session<'_> {
    pub(super) fn multipart(
        &mut self,
        source: &mut Source<'_>,
        part_size: usize,
    ) -> StoreResult<String> {
        if let Some(saved) = &self.pending {
            if saved.part_size != part_size || saved.parts.len() > MAX_PARTS {
                return Err(StoreError::Changed);
            }
            self.verify_parts(saved)?;
        } else {
            self.control.check()?;
            source.check()?;
            let upload_id = self.client.begin_upload(&self.key)?;
            self.pending = Some(UploadCheckpoint {
                binding: self.binding(&upload_id)?,
                upload_id,
                source: source.evidence.clone(),
                part_size,
                parts: vec![],
                in_flight: None,
            });
            if let Err(error) = self.control.replace(self.pending.as_ref()) {
                self.discard()?;
                return Err(error);
            }
        }
        let saved = self.pending.as_mut().ok_or(StoreError::Invalid)?;
        let mut hash = blake3::Hasher::new();
        let mut remaining = self.resource.byte_len;
        let mut index = 0;
        while remaining > 0 {
            let count = remaining.min(part_size as u64);
            let bytes = source.read(usize::try_from(count).map_err(|_| StoreError::Invalid)?)?;
            remaining -= count;
            hash.update(&bytes);
            let digest = Digest::of(&bytes);
            self.control.check()?;
            source.check()?;
            if let Some(receipt) = saved.parts.get(index) {
                if receipt.digest != digest {
                    return Err(StoreError::Changed);
                }
            } else {
                if saved.in_flight.is_some_and(|expected| expected != digest) {
                    return Err(StoreError::Changed);
                }
                saved.in_flight = Some(digest);
                self.control.replace(Some(saved))?;
                self.control.check()?;
                source.check()?;
                let number = u16::try_from(index + 1).map_err(|_| StoreError::Invalid)?;
                let tag = self
                    .client
                    .put_part(&self.key, &saved.upload_id, number, bytes)?;
                saved.in_flight = None;
                saved.parts.push(Receipt { digest, tag });
                self.control.replace(Some(saved))?;
            }
            index += 1;
        }
        if saved.in_flight.is_some()
            || index != saved.parts.len()
            || hash.finalize().to_hex().as_str() != self.resource.digest.to_string()
        {
            return Err(StoreError::Changed);
        }
        let tags: Vec<_> = saved.parts.iter().map(|part| part.tag.clone()).collect();
        self.control.check()?;
        source.check()?;
        let result = self
            .client
            .complete_upload(&self.key, &saved.upload_id, &tags);
        if result.is_ok() {
            self.pending = None;
            self.control.replace(None)?;
        }
        self.reconcile(result)
    }

    fn verify_parts(&self, saved: &UploadCheckpoint) -> StoreResult<()> {
        let mut seen = 0;
        let confirmed = saved.parts.len();
        let maximum = confirmed + usize::from(saved.in_flight.is_some());
        let mut remaining = self.resource.byte_len;
        let expected_key = format!("{}{}", self.client.endpoint.prefix, self.key);
        loop {
            let marker = seen.to_string();
            let query = [
                ("uploadId", saved.upload_id.as_str()),
                ("part-number-marker", marker.as_str()),
                ("max-parts", "1000"),
            ];
            let response = self
                .client
                .request(Method::GET, &self.key, &query, &[], vec![])?;
            if response.status() != StatusCode::OK {
                return Err(StoreError::Invalid);
            }
            let page: Listing =
                quick_xml::de::from_reader(bounded(response, 1024 * 1024)?.as_slice())
                    .map_err(|_| StoreError::Invalid)?;
            if page.key != expected_key
                || page.upload_id != saved.upload_id
                || page.part_number_marker != seen
                || page.parts.len() > 1000
            {
                return Err(StoreError::Invalid);
            }
            for part in page.parts {
                if seen >= maximum
                    || saved
                        .parts
                        .get(seen)
                        .is_some_and(|receipt| part.tag != receipt.tag)
                {
                    return Err(StoreError::Changed);
                }
                let count = remaining.min(saved.part_size as u64);
                if part.number != seen + 1
                    || !valid_token(&part.tag)
                    || count == 0
                    || part.size != count
                {
                    return Err(StoreError::Changed);
                }
                remaining -= count;
                seen += 1;
            }
            if !page.is_truncated {
                return if seen >= confirmed {
                    Ok(())
                } else {
                    Err(StoreError::Changed)
                };
            }
            if seen == page.part_number_marker
                || page.next_part_number_marker != Some(seen)
                || seen >= maximum
            {
                return Err(StoreError::Invalid);
            }
        }
    }
}
