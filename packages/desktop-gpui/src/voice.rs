//! Native WAV playback for voice messages verified by the hub.
//!
//! The hub decodes SILK and serves its verified copy as `audio/wav`, so the
//! desktop client does not carry a second SILK codec or cached audio store.

use anyhow::Result;
use std::{fs::File, io::Write};
use tempfile::NamedTempFile;
use wechat_hub_client::media::validate_wav;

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
