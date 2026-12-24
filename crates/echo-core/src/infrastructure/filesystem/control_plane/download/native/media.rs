//! Probe the actual staged file before marking it ready. Do not open the
//! destination name or infer type from an extension.
use super::{invalid, File, Result};
use crate::domain::media::AudioFormat;
use crate::infrastructure::metadata::SymphoniaMediaProbe;
use std::io::{Read, Seek};

pub(super) fn validate(file: &File, mime: &str) -> Result<()> {
    let mut file = file.try_clone()?;
    file.rewind()?;
    let valid = if mime.starts_with("audio/") {
        matches!(
            (SymphoniaMediaProbe::probe_open(file), mime),
            (Some(AudioFormat::Mpeg), "audio/mpeg" | "audio/mp3")
                | (Some(AudioFormat::Flac), "audio/flac" | "audio/x-flac")
                | (
                    Some(AudioFormat::Wav),
                    "audio/wav" | "audio/x-wav" | "audio/wave"
                )
                | (
                    Some(AudioFormat::Mp4),
                    "audio/mp4" | "audio/m4a" | "audio/x-m4a"
                )
                | (Some(AudioFormat::Ape), "audio/ape" | "audio/x-ape")
                | (Some(AudioFormat::Ogg | AudioFormat::Opus), "audio/ogg")
                | (Some(AudioFormat::Opus), "audio/opus")
        )
    } else if mime.starts_with("image/") {
        let mut bytes = Vec::new();
        file.take(5 * 1024 * 1024 + 1).read_to_end(&mut bytes)?;
        crate::application::artwork::validate(&bytes, mime).is_ok()
    } else {
        let mut text = String::new();
        file.take(2 * 1024 * 1024 + 1).read_to_string(&mut text)?;
        mime.starts_with("text/") && text.len() <= 2 * 1024 * 1024 && !text.contains('\0')
    };
    if valid {
        Ok(())
    } else {
        Err(invalid())
    }
}
