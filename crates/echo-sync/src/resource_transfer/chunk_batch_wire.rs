//! Bounded v1 framing shared by both HTTP adapters.

use super::{ResourceChunk, TransferError, MAX_RESOURCE_BATCH_CHUNKS};
use crate::protocol::MAX_RESOURCE_CHUNK_BYTES;

#[cfg(any(feature = "client", feature = "server"))]
pub(crate) const CONTENT_TYPE: &str = "application/vnd.echo.resource-chunk-batch.v1+octet-stream";
const DESCRIPTOR_BYTES: usize = 40;
#[cfg(any(test, feature = "server"))]
pub(crate) const MAX_BODY_BYTES: usize =
    1 + MAX_RESOURCE_BATCH_CHUNKS * (DESCRIPTOR_BYTES + MAX_RESOURCE_CHUNK_BYTES);

#[cfg(any(test, feature = "client"))]
pub(crate) fn encode(chunks: &[ResourceChunk<'_>]) -> Result<Vec<u8>, TransferError> {
    let count = checked_count(chunks.len())?;
    let mut size = 1 + usize::from(count) * DESCRIPTOR_BYTES;
    for chunk in chunks {
        size += checked_slice_length(chunk.bytes.len())?;
    }
    let mut body = Vec::with_capacity(size);
    body.push(count);
    for chunk in chunks {
        body.extend_from_slice(&chunk.index.to_be_bytes());
        let length = u32::try_from(chunk.bytes.len()).map_err(|_| TransferError::Invalid)?;
        body.extend_from_slice(&length.to_be_bytes());
        body.extend_from_slice(&chunk.digest);
    }
    for chunk in chunks {
        body.extend_from_slice(chunk.bytes);
    }
    Ok(body)
}

#[cfg(any(test, feature = "server"))]
pub(crate) fn decode(body: &[u8]) -> Result<Vec<ResourceChunk<'_>>, TransferError> {
    let (&count, rest) = body.split_first().ok_or(TransferError::Invalid)?;
    let count = usize::from(checked_count(usize::from(count))?);
    let header_length = count * DESCRIPTOR_BYTES;
    if body.len() > MAX_BODY_BYTES || rest.len() < header_length {
        return Err(TransferError::Invalid);
    }
    let (header, mut data) = rest.split_at(header_length);
    let mut batch = Vec::with_capacity(count);
    let mut prior = None;
    for descriptor in header.chunks_exact(DESCRIPTOR_BYTES) {
        let (index, tail) = descriptor
            .split_first_chunk::<4>()
            .ok_or(TransferError::Invalid)?;
        let (length, hash) = tail
            .split_first_chunk::<4>()
            .ok_or(TransferError::Invalid)?;
        let index = u32::from_be_bytes(*index);
        let length = checked_slice_length(u32::from_be_bytes(*length) as usize)?;
        if prior.is_some_and(|prior| prior >= index) || data.len() < length {
            return Err(TransferError::Invalid);
        }
        let (bytes, rest) = data.split_at(length);
        data = rest;
        batch.push(ResourceChunk {
            index,
            digest: hash.try_into().map_err(|_| TransferError::Invalid)?,
            bytes,
        });
        prior = Some(index);
    }
    if !data.is_empty() {
        return Err(TransferError::Invalid);
    }
    Ok(batch)
}

fn checked_count(count: usize) -> Result<u8, TransferError> {
    if !(1..=MAX_RESOURCE_BATCH_CHUNKS).contains(&count) {
        return Err(TransferError::Invalid);
    }
    u8::try_from(count).map_err(|_| TransferError::Invalid)
}

fn checked_slice_length(length: usize) -> Result<usize, TransferError> {
    if !(1..=MAX_RESOURCE_CHUNK_BYTES).contains(&length) {
        return Err(TransferError::Invalid);
    }
    Ok(length)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn binary_frame_allows_resume_gaps_and_rejects_truncation_or_trailing_bytes() {
        let chunks = [
            ResourceChunk {
                index: 2,
                digest: [1; 32],
                bytes: b"size",
            },
            ResourceChunk {
                index: 5,
                digest: [2; 32],
                bytes: b"short end",
            },
        ];
        let mut body = encode(&chunks).unwrap();
        let decoded = decode(&body).unwrap();
        for (actual, expected) in decoded.iter().zip(chunks) {
            assert_eq!(actual.index, expected.index);
            assert_eq!(actual.digest, expected.digest);
            assert_eq!(actual.bytes, expected.bytes);
        }
        for end in 0..body.len() {
            assert!(decode(&body[..end]).is_err());
        }
        body.push(1);
        assert!(decode(&body).is_err());
        let duplicate = [chunks[0], chunks[0]];
        assert!(decode(&encode(&duplicate).unwrap()).is_err());
        assert!(encode(&[chunks[0]; MAX_RESOURCE_BATCH_CHUNKS + 1]).is_err());
    }
}
