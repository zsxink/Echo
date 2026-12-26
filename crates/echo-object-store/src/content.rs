//! Streaming S3 content port. The receiver owns the complete BLAKE3 check,
//! including any prefix already flushed to its local staging file.
use crate::{etag, S3Client, UploadPolicy};
use echo_core::application::ports::object_store::{
    ContentStore, ContentStream, Start, StoreError, StoreResult,
};
use echo_core::application::read_accounting::ReadStage;
use echo_core::domain::object_store::{Digest, Record, Resource};
use reqwest::blocking::Response;
use reqwest::header::{CONTENT_ENCODING, CONTENT_RANGE};
use reqwest::{Method, StatusCode};
use std::io::{self, Read};

impl ContentStore for S3Client {
    fn open(&self, resource: &Resource, start: Start<'_>) -> StoreResult<ContentStream> {
        Record::Resource {
            resource: resource.clone(),
        }
        .validate()?;
        let key = resource.key();
        let (response, offset) = match start {
            Start::Beginning => {
                let res = self.request(Method::GET, &key, &[], &[], vec![])?;
                if res.status() != StatusCode::OK
                    || res.headers().contains_key(CONTENT_RANGE)
                    || res.content_length() != Some(resource.byte_len)
                {
                    return Err(StoreError::Invalid);
                }
                (res, 0)
            }
            Start::Resume { offset, token } => {
                let res = self.range(&key, token, offset, resource.byte_len)?;
                (res, offset)
            }
        };
        if response
            .headers()
            .get_all(CONTENT_ENCODING)
            .iter()
            .any(|value| !value.as_bytes().eq_ignore_ascii_case(b"identity"))
        {
            return Err(StoreError::Invalid);
        }
        let token = etag(&response)?;
        Ok(ContentStream {
            token,
            reader: Box::new(Body {
                response,
                remaining: resource.byte_len - offset,
            }),
        })
    }

    // Anonymous readers cannot be resumed after a crash. File transfers use
    // upload_file, which also checks file identity and durable part receipts.
    fn create(&self, resource: &Resource, reader: &mut dyn Read) -> StoreResult<String> {
        self.require_verified()?;
        Record::Resource {
            resource: resource.clone(),
        }
        .validate()?;
        let policy = UploadPolicy::default();
        let key = resource.key();
        if !policy.multipart(resource.byte_len)? {
            let bytes = chunk(reader, resource.byte_len)?;
            let read = bytes.len() as u64;
            if let Err(error) = require_eof(reader) {
                let stage = if error == StoreError::Invalid {
                    ReadStage::UploadSourceChanged
                } else {
                    ReadStage::UploadSend
                };
                self.accounting.add(stage, read);
                return Err(error);
            }
            if Digest::of(&bytes) != resource.digest {
                self.accounting.add(ReadStage::UploadSourceChanged, read);
                return Err(StoreError::Invalid);
            }
            self.accounting.add(ReadStage::UploadSend, read);
            return self.put_original(&key, bytes);
        }
        if !self.multipart_verified {
            return Err(StoreError::Incompatible);
        }
        let id = self.begin_upload(&key)?;
        let result = self.stream_parts(&key, &id, resource, reader, policy.part_size);
        if result.is_err() && result != Err(StoreError::Denied) {
            self.abort_upload(&key, &id)?;
        }
        result
    }
}

/// Redact the HTTP client's error chain and never turn premature EOF into
/// the successful end of an original.
struct Body {
    response: Response,
    remaining: u64,
}

impl Read for Body {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let limit = buf
            .len()
            .min(usize::try_from(self.remaining).unwrap_or(usize::MAX));
        if limit == 0 {
            return Ok(0);
        }
        let n = self
            .response
            .read(&mut buf[..limit])
            .map_err(|e| io::Error::from(e.kind()))?;
        if n == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        self.remaining -= n as u64;
        Ok(n)
    }
}

impl S3Client {
    pub(crate) fn put_original(&self, key: &str, bytes: Vec<u8>) -> StoreResult<String> {
        self.require_verified()?;
        let response = self.request(Method::PUT, key, &[], &[("if-none-match", "*")], bytes)?;
        if response.status() != StatusCode::OK {
            return Err(StoreError::Unknown);
        }
        etag(&response).map_err(|_| StoreError::Unknown)
    }

    fn stream_parts(
        &self,
        key: &str,
        id: &str,
        resource: &Resource,
        reader: &mut dyn Read,
        part_size: usize,
    ) -> StoreResult<String> {
        let mut tags = vec![];
        let mut hash = blake3::Hasher::new();
        let mut remaining = resource.byte_len;
        let mut read_total = 0u64;
        while remaining > 0 {
            let len = remaining.min(part_size as u64);
            let bytes = match chunk(reader, len) {
                Ok(bytes) => bytes,
                Err(error) => {
                    self.accounting.add(ReadStage::UploadSend, read_total);
                    return Err(error);
                }
            };
            read_total = read_total.saturating_add(bytes.len() as u64);
            hash.update(&bytes);
            let number = u16::try_from(tags.len() + 1).map_err(|_| StoreError::Invalid)?;
            match self.put_part(key, id, number, bytes) {
                Ok(tag) => tags.push(tag),
                Err(error) => {
                    self.accounting.add(ReadStage::UploadSend, read_total);
                    return Err(error);
                }
            }
            remaining -= len;
        }
        if let Err(error) = require_eof(reader) {
            let stage = if error == StoreError::Invalid {
                ReadStage::UploadSourceChanged
            } else {
                ReadStage::UploadSend
            };
            self.accounting.add(stage, read_total);
            return Err(error);
        }
        if hash.finalize().to_hex().as_str() != resource.digest.to_string() {
            self.accounting
                .add(ReadStage::UploadSourceChanged, read_total);
            return Err(StoreError::Invalid);
        }
        self.accounting.add(ReadStage::UploadSend, read_total);
        self.complete_upload(key, id, &tags)
    }
}

fn chunk(reader: &mut dyn Read, len: u64) -> StoreResult<Vec<u8>> {
    let mut buf = vec![0; usize::try_from(len).map_err(|_| StoreError::Invalid)?];
    reader.read_exact(&mut buf).map_err(|e| match e.kind() {
        io::ErrorKind::UnexpectedEof => StoreError::Invalid,
        _ => StoreError::Unavailable,
    })?;
    Ok(buf)
}

fn require_eof(reader: &mut dyn Read) -> StoreResult<()> {
    match reader.read(&mut [0]) {
        Ok(0) => Ok(()),
        Ok(_) => Err(StoreError::Invalid),
        Err(_) => Err(StoreError::Unavailable),
    }
}
