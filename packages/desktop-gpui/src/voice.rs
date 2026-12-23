//! Native WAV playback for voice messages verified by the hub.
//!
//! The hub decodes SILK and serves its verified copy as `audio/wav`, so the
//! desktop client does not carry a second SILK codec or cached audio store.

use anyhow::{Result, bail};
use std::{fs::File, io::Write};
use tempfile::NamedTempFile;

fn validate_wav(bytes: &[u8]) -> Result<()> {
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        bail!("voice media is not a WAV stream");
    }
    Ok(())
}

pub struct VoicePlayer {
    device: Option<rodio::MixerDeviceSink>,
    player: Option<rodio::Player>,
    _file: Option<NamedTempFile>,
}

impl VoicePlayer {
    pub fn new() -> Self {
        Self {
            device: None,
            player: None,
            _file: None,
        }
    }

    pub fn play(&mut self, wav: &[u8]) -> Result<()> {
        validate_wav(wav)?;
        let mut file = NamedTempFile::with_suffix(".wav")?;
        file.write_all(wav)?;
        file.flush()?;
        if self.device.is_none() {
            let mut device = rodio::DeviceSinkBuilder::open_default_sink()?;
            device.log_on_drop(false);
            self.device = Some(device);
        }
        if let Some(player) = self.player.take() {
            player.stop();
        }
        let decoder = File::open(file.path())?;
        let mixer = self
            .device
            .as_ref()
            .expect("audio device initialized")
            .mixer();
        let player = rodio::play(mixer, decoder)?;
        self.player = Some(player);
        self._file = Some(file);
        Ok(())
    }

    pub fn stop(&mut self) {
        if let Some(player) = self.player.take() {
            player.stop();
        }
        self._file = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_non_wav_bytes() {
        assert!(validate_wav(b"#!SILK_V3").is_err());
        assert!(validate_wav(b"RIFF\x00\x00\x00\x00JUNK").is_err());
    }

    #[test]
    fn accepts_wav_header() {
        assert!(validate_wav(b"RIFF\x24\x00\x00\x00WAVEfmt ").is_ok());
    }
}
