//! Lossless framing for a single operation receipt. The ledger always validates
//! the original commit, independently of this storage-level integrity check.

use std::io::Write as _;

use base64::{engine::general_purpose::STANDARD, Engine as _};
use flate2::{write::ZlibEncoder, Compression, Decompress, FlushDecompress, Status};
use serde::{Deserialize, Serialize};

use super::{invalid, LIMIT};
use crate::error::Error;

pub(super) const MIN_BYTES: usize = 16 * 1024;
const VERSION: u8 = 1;
const CODEC: &str = "zlib-base64";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PackedReceipt<'a> {
    // The discriminator is always emitted first. A legacy LibraryCommit
    // has no such field and rejects this envelope as an unknown document.
    echo_receipt: u8,
    codec: &'a str,
    original_len: usize,
    blake3: &'a str,
    payload: &'a str,
}

/// Keep small receipts and those saving less than 20% in their original form.
pub(super) fn pack(raw: &[u8]) -> Result<Option<Vec<u8>>, Error> {
    // Keep the checkpoint writer latency-sensitive. Only explicit maintenance
    // spends extra CPU to find longer matches in repetitive historical data.
    encode(raw, 2)
}

pub(super) fn pack_offline(raw: &[u8]) -> Result<Option<Vec<u8>>, Error> {
    encode(raw, 5)
}

fn encode(raw: &[u8], level: u32) -> Result<Option<Vec<u8>>, Error> {
    if raw.len() > LIMIT {
        return Err(invalid("operation receipt exceeds its size limit"));
    }
    if raw.len() < MIN_BYTES {
        return Ok(None);
    }
    let mut compressor = ZlibEncoder::new(Vec::new(), Compression::new(level));
    compressor
        .write_all(raw)
        .map_err(|_| invalid("cannot compress operation receipt"))?;
    let compressed = compressor
        .finish()
        .map_err(|_| invalid("cannot finish operation receipt compression"))?;
    let budget = raw.len() * 4 / 5;
    if base64::encoded_len(compressed.len(), true).is_none_or(|len| len > budget) {
        return Ok(None);
    }
    let payload = STANDARD.encode(compressed);
    let encoded = serde_json::to_vec(&PackedReceipt {
        echo_receipt: VERSION,
        codec: CODEC,
        original_len: raw.len(),
        blake3: blake3::hash(raw).to_hex().as_str(),
        payload: &payload,
    })
    .map_err(|_| invalid("cannot encode compressed operation receipt"))?;
    drop(payload);
    if encoded.len() > budget {
        return Ok(None);
    }
    // Verify the exact serialized bytes that will replace the only receipt.
    if decode_frame(&encoded)?.as_bytes() != raw {
        return Err(invalid("operation receipt compression round trip failed"));
    }
    Ok(Some(encoded))
}

pub(super) fn unpack(raw: String) -> Result<(String, bool), Error> {
    if raw.len() > LIMIT {
        return Err(invalid("operation receipt exceeds its size limit"));
    }
    if raw.starts_with(r#"{"echo_receipt":"#) {
        return decode_frame(raw.as_bytes()).map(|decoded| (decoded, true));
    }
    // No second deserialization of potentially large legacy documents.
    // The caller still requires a valid LibraryCommit, including its digest.
    Ok((raw, false))
}

fn decode_frame(bytes: &[u8]) -> Result<String, Error> {
    let frame: PackedReceipt<'_> = serde_json::from_slice(bytes)
        .map_err(|_| invalid("invalid compressed operation receipt"))?;
    if frame.echo_receipt != VERSION || frame.codec != CODEC {
        return Err(invalid("unsupported operation receipt encoding"));
    }
    if !(1..=LIMIT).contains(&frame.original_len) {
        return Err(invalid("invalid operation receipt length"));
    }
    let compressed = STANDARD
        .decode(frame.payload)
        .map_err(|_| invalid("invalid operation receipt base64"))?;
    // Finish must prove a complete zlib stream (including Adler-32). One
    // spare byte distinguishes excess output from an exactly full buffer.
    // decompress_vec never grows the buffer to satisfy untrusted input.
    let mut original = Vec::with_capacity(frame.original_len + 1);
    let mut decoder = Decompress::new(true);
    let status = decoder
        .decompress_vec(&compressed, &mut original, FlushDecompress::Finish)
        .map_err(|_| invalid("invalid operation receipt zlib stream"))?;
    if status != Status::StreamEnd
        || decoder.total_in() != compressed.len() as u64
        || original.len() != frame.original_len
        || blake3::hash(&original).to_hex().as_str() != frame.blake3
    {
        return Err(invalid("operation receipt integrity check failed"));
    }
    String::from_utf8(original).map_err(|_| invalid("operation receipt is not UTF-8"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame() -> String {
        String::from_utf8(pack(&vec![b'x'; MIN_BYTES]).unwrap().unwrap()).unwrap()
    }

    #[test]
    fn pack_preserves_the_original_bytes_and_skips_poor_savings() {
        let plain = r#"{"batch":{},"library_commit_seq":1}"#.to_owned();
        assert_eq!(unpack(plain.clone()).unwrap(), (plain, false));
        assert!(pack(&vec![b' '; MIN_BYTES - 1]).unwrap().is_none());
        let mut random = vec![0; MIN_BYTES];
        blake3::Hasher::new().finalize_xof().fill(&mut random);
        assert!(pack(STANDARD.encode(random).as_bytes()).unwrap().is_none());
        let original = "音乐库\n ".repeat(MIN_BYTES);
        let packed = pack(original.as_bytes()).unwrap().unwrap();
        assert!(packed.len() <= original.len() * 4 / 5);
        assert_eq!(
            unpack(String::from_utf8(packed).unwrap()).unwrap(),
            (original, true)
        );
    }

    #[test]
    fn reads_legacy_miniz_frame_and_recompresses_losslessly() {
        // 16 KiB of 'x', produced by flate2 1.1.10 / miniz_oxide at level 1.
        let payload = concat!(
            "eAHt0AENAAAAgrDaxrcHOw34RIAAAQIECBAgQIAAAQIECOQFDBIgQIAAAQIECBAg",
            "QIAAAQJ9AYcECBAgQIAAAQIECBAgQIBAX8AhAQIECBAgQIAAAQIECBAg0Bc4hCkBww=="
        );
        let raw = "x".repeat(16384);
        let legacy = serde_json::to_string(&PackedReceipt {
            echo_receipt: 1,
            codec: "zlib-base64",
            original_len: raw.len(),
            blake3: blake3::hash(raw.as_bytes()).to_hex().as_str(),
            payload,
        })
        .unwrap();
        let (decoded, packed) = unpack(legacy).unwrap();
        assert!(packed);
        assert_eq!(decoded, raw);
        let dense = pack_offline(decoded.as_bytes()).unwrap().unwrap();
        assert_eq!(decode_frame(&dense).unwrap(), raw);
    }

    #[test]
    fn corrupt_or_unsupported_frames_are_rejected() {
        let encoded = frame();
        for (key, value) in [
            ("echo_receipt", serde_json::json!(2)),
            ("codec", serde_json::json!("unknown")),
            ("original_len", serde_json::json!(LIMIT + 1)),
            ("original_len", serde_json::json!(1)),
            ("original_len", serde_json::json!(MIN_BYTES + 1)),
            ("blake3", serde_json::json!("invalid")),
            ("payload", serde_json::json!("!")),
            ("extra", serde_json::json!(false)),
        ] {
            let mut frame: serde_json::Value = serde_json::from_str(&encoded).unwrap();
            frame[key] = value;
            assert!(decode_frame(&serde_json::to_vec(&frame).unwrap()).is_err());
        }
        assert!(unpack(format!("{encoded}x")).is_err());
        assert!(pack(&vec![0xff; MIN_BYTES]).is_err());
    }

    #[test]
    fn one_complete_zlib_stream_is_required() {
        let encoded = frame();
        let mut frame: PackedReceipt<'_> = serde_json::from_str(&encoded).unwrap();
        let compressed = STANDARD.decode(frame.payload).unwrap();
        let truncated = STANDARD.encode(&compressed[..compressed.len() - 1]);
        let trailing = STANDARD.encode([compressed.as_slice(), &[0]].concat());
        for payload in [&truncated, &trailing] {
            frame.payload = payload;
            let invalid = serde_json::to_string(&frame).unwrap();
            assert!(unpack(invalid).is_err());
        }
    }
}
