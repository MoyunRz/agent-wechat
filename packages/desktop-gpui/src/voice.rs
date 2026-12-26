//! Native WAV playback for voice messages verified by the hub.
//!
//! The hub decodes SILK and serves its verified copy as `audio/wav`, so the
//! desktop client does not carry a second SILK codec or cached audio store.

use anyhow::Result;
use std::{fs::File, io::Write};
use tempfile::NamedTempFile;
use wechat_hub_client::media::validate_wav;

/// Bundled notification chime (`assets/notification-chime.wav`).
#[allow(dead_code)]
pub const NOTIFICATION_CHIME_WAV: &[u8] = include_bytes!("../assets/notification-chime.wav");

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

    /// Plays an in-memory WAV (used for the bundled notification chime, so it
    /// needs no temp file or disk write).
    #[allow(dead_code)]
    pub fn play_wav_bytes(&mut self, wav: &'static [u8]) -> Result<()> {
        validate_wav(wav)?;
        if self.device.is_none() {
            let mut device = rodio::DeviceSinkBuilder::open_default_sink()?;
            device.log_on_drop(false);
            self.device = Some(device);
        }
        if let Some(player) = self.player.take() {
            player.stop();
        }
        let mixer = self
            .device
            .as_ref()
            .expect("audio device initialized")
            .mixer();
        let player = rodio::play(mixer, std::io::Cursor::new(wav))?;
        self.player = Some(player);
        self._file = None;
        Ok(())
    }

    pub fn stop(&mut self) {
        if let Some(player) = self.player.take() {
            player.stop();
        }
        self._file = None;
    }

    pub fn is_playing(&self) -> bool {
        self.player.as_ref().is_some_and(|player| !player.empty())
    }
}
