//! Voice metadata parsing, format detection, multi-codec WAV decoding, and
//! original-format preservation for incoming and outgoing voice notes.
use super::*;
use crate::result_codes::codes;

/// Parsed attributes from a type-34 `<msg><voicemsg .../></msg>` payload.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct VoiceXmlMeta {
    pub length: Option<u32>,
    pub voice_length_ms: Option<u32>,
    pub voice_format: Option<u32>,
    pub end_flag: Option<u32>,
    pub cancel_flag: Option<u32>,
}

/// Detected container/codec format of raw voice bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum VoiceFormatKind {
    Silk,
    OpusRawV1,
    Amr,
    Wav,
    Mp3,
    Speex,
    Unknown,
}

impl VoiceFormatKind {
    pub(crate) fn content_type(self) -> &'static str {
        match self {
            Self::Silk => "audio/silk",
            Self::OpusRawV1 => "audio/opus",
            Self::Amr => "audio/amr",
            Self::Wav => "audio/wav",
            Self::Mp3 => "audio/mpeg",
            Self::Speex => "audio/x-speex",
            Self::Unknown => "application/octet-stream",
        }
    }
}

/// Strip an optional `<sender>:\n` chatroom prefix and parse `<voicemsg>` attributes.
pub(crate) fn parse_voice_xml(content: &str, peer: Option<&str>) -> Option<VoiceXmlMeta> {
    if content.len() > 1024 * 1024 || content.contains('\0') {
        return None;
    }
    let mut xml = content.trim_start();
    if !xml.starts_with('<')
        && peer.is_some_and(|p| p.ends_with("@chatroom") || p.ends_with("@im.chatroom"))
    {
        if let Some((prefix, rest)) = xml.split_once(":\n") {
            if !prefix.is_empty()
                && prefix.len() <= 128
                && prefix
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_.@-".contains(&b))
            {
                xml = rest.trim_start();
            }
        }
    }
    if xml.to_ascii_uppercase().contains("<!DOCTYPE")
        || xml.to_ascii_uppercase().contains("<!ENTITY")
    {
        return None;
    }
    let doc = roxmltree::Document::parse_with_options(
        xml,
        roxmltree::ParsingOptions {
            allow_dtd: false,
            nodes_limit: 4096,
            ..Default::default()
        },
    )
    .ok()?;
    let node = doc
        .descendants()
        .find(|n| n.is_element() && n.tag_name().name() == "voicemsg")?;
    let attr_u32 = |name: &str| -> Option<u32> {
        node.attribute(name)
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .and_then(|v| v.parse::<u32>().ok())
    };
    Some(VoiceXmlMeta {
        length: attr_u32("length"),
        voice_length_ms: attr_u32("voicelength"),
        voice_format: attr_u32("voiceformat"),
        end_flag: attr_u32("endflag"),
        cancel_flag: attr_u32("cancelflag"),
    })
}

/// Detect the container format of raw voice bytes using magic bytes first, then XML hints.
pub(crate) fn detect_voice_format(bytes: &[u8], voice_format_hint: Option<u32>) -> VoiceFormatKind {
    if wechat_protocol::silk::is_silk(bytes) {
        VoiceFormatKind::Silk
    } else if bytes.starts_with(wechat_calls::opus::RAW_OPUS_V1_MAGIC) {
        VoiceFormatKind::OpusRawV1
    } else if bytes.starts_with(b"#!AMR\n") || bytes.starts_with(b"#!AMR-WB\n") {
        VoiceFormatKind::Amr
    } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WAVE" {
        VoiceFormatKind::Wav
    } else if bytes.starts_with(b"ID3") || voice_format_hint == Some(2) {
        VoiceFormatKind::Mp3
    } else if voice_format_hint == Some(0) {
        VoiceFormatKind::Amr
    } else if voice_format_hint == Some(1) {
        VoiceFormatKind::Speex
    } else {
        VoiceFormatKind::Unknown
    }
}

/// Prepend `#!AMR\n` to raw AMR frames when `voiceformat == 0` and the header is missing,
/// matching the official client's voice storage behavior.
pub(crate) fn normalize_encoded_voice(bytes: Vec<u8>, voice_format_hint: Option<u32>) -> Vec<u8> {
    if voice_format_hint == Some(0)
        && !bytes.is_empty()
        && !bytes.starts_with(b"#!AMR")
        && !wechat_protocol::silk::is_silk(&bytes)
        && !bytes.starts_with(wechat_calls::opus::RAW_OPUS_V1_MAGIC)
    {
        let mut out = Vec::with_capacity(6 + bytes.len());
        out.extend_from_slice(b"#!AMR\n");
        out.extend_from_slice(&bytes);
        return out;
    }
    bytes
}

/// Validate `#!OPUS_RAW_V1` header and complete packet framing to exact EOF.
pub(crate) fn validate_raw_opus_v1(bytes: &[u8]) -> bool {
    if bytes.len() < 18
        || !bytes.starts_with(wechat_calls::opus::RAW_OPUS_V1_MAGIC)
        || bytes[13] > 4
        || !matches!(bytes[14], 1 | 2)
        || bytes[15] != 0
    {
        return false;
    }
    let mut pos = 16usize;
    let mut packets = 0usize;
    while pos < bytes.len() {
        if bytes.len() - pos < 2 {
            return false;
        }
        let len = usize::from(u16::from_le_bytes([bytes[pos], bytes[pos + 1]]));
        pos += 2;
        if len > wechat_calls::opus::MAX_OPUS_PACKET_BYTES || len > bytes.len() - pos {
            return false;
        }
        pos += len;
        packets += 1;
        if packets > 15_000 {
            return false;
        }
    }
    packets > 0
}

/// Validate RFC 4867 AMR-NB or AMR-WB frame boundaries to exact EOF.
pub(crate) fn validate_amr_framing(bytes: &[u8], raw_nb_allowed: bool) -> bool {
    const NB_SIZES: [Option<usize>; 16] = [
        Some(12),
        Some(13),
        Some(15),
        Some(17),
        Some(19),
        Some(20),
        Some(26),
        Some(31),
        Some(5),
        None,
        None,
        None,
        None,
        None,
        None,
        Some(0),
    ];
    const WB_SIZES: [Option<usize>; 16] = [
        Some(17),
        Some(23),
        Some(32),
        Some(36),
        Some(40),
        Some(46),
        Some(50),
        Some(58),
        Some(60),
        Some(5),
        None,
        None,
        None,
        None,
        Some(0),
        Some(0),
    ];
    let (mut pos, sizes) = if bytes.starts_with(b"#!AMR\n") {
        (6usize, &NB_SIZES)
    } else if bytes.starts_with(b"#!AMR-WB\n") {
        (9usize, &WB_SIZES)
    } else if raw_nb_allowed && !bytes.is_empty() {
        (0usize, &NB_SIZES)
    } else {
        return false;
    };
    let mut frames = 0usize;
    while pos < bytes.len() {
        let toc = bytes[pos];
        if (toc & 0x83) != 0 {
            return false;
        }
        let ft = usize::from((toc >> 3) & 0x0f);
        let Some(payload_len) = sizes[ft] else {
            return false;
        };
        pos += 1;
        if payload_len > bytes.len() - pos {
            return false;
        }
        pos += payload_len;
        frames += 1;
        if frames > 15_000 {
            return false;
        }
    }
    frames > 0
}

/// Whether inline voice bytes from an `AddMsg` payload are usable without a network fetch.
pub(crate) fn is_usable_inline_voice(
    bytes: &[u8],
    advertised_length: u32,
    voice_format_hint: Option<u32>,
) -> bool {
    if bytes.len() <= 1 || bytes.len() > 16 * 1024 * 1024 {
        return false;
    }
    if bytes.len() == advertised_length as usize {
        return true;
    }
    if wechat_protocol::silk::validate_framing(bytes).is_ok() {
        return true;
    }
    if validate_raw_opus_v1(bytes) {
        return true;
    }
    if validate_amr_framing(bytes, voice_format_hint == Some(0)) {
        return true;
    }
    false
}

/// Validate raw encoded voice bytes before persisting to write-once profile voice data.
pub(crate) fn validate_encoded_voice(
    bytes: &[u8],
    voice_format_hint: Option<u32>,
    early_eof: bool,
    from_profile: bool,
) -> Result<()> {
    ensure!(!bytes.is_empty(), "{}", codes::EMPTY_VOICE_PAYLOAD);
    match detect_voice_format(bytes, voice_format_hint) {
        VoiceFormatKind::Silk => {
            wechat_protocol::silk::validate_framing(bytes)
                .map_err(|_| anyhow::anyhow!("{}", codes::MEDIA_INTEGRITY_FAILED))?;
        }
        VoiceFormatKind::OpusRawV1 => {
            ensure!(
                validate_raw_opus_v1(bytes),
                "{}",
                codes::MEDIA_INTEGRITY_FAILED
            );
        }
        VoiceFormatKind::Amr => {
            ensure!(
                validate_amr_framing(bytes, from_profile),
                "{}",
                codes::MEDIA_INTEGRITY_FAILED
            );
        }
        VoiceFormatKind::Wav => {
            ensure!(
                bytes.len() >= 44 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WAVE",
                "{}",
                codes::MEDIA_INTEGRITY_FAILED
            );
            let riff_len = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]) as usize;
            ensure!(
                riff_len >= 36 && riff_len.saturating_add(8) <= bytes.len(),
                "{}",
                codes::MEDIA_INTEGRITY_FAILED
            );
        }
        VoiceFormatKind::Mp3 | VoiceFormatKind::Speex | VoiceFormatKind::Unknown => {
            ensure!(!early_eof, "{}", codes::MEDIA_INTEGRITY_FAILED);
        }
    }
    Ok(())
}

/// Encode signed 16-bit interleaved PCM samples into a standard RIFF/WAVE container.
pub(crate) fn pcm_to_wav(samples: &[i16], sample_rate: u32, channels: u16) -> Result<Vec<u8>> {
    ensure!(
        !samples.is_empty()
            && sample_rate > 0
            && matches!(channels, 1 | 2)
            && samples.len() <= (sample_rate as usize) * usize::from(channels) * 300,
        "{}",
        codes::VOICE_DURATION_LIMIT
    );
    let data_bytes = u32::try_from(samples.len().saturating_mul(2))?;
    let byte_rate = sample_rate
        .checked_mul(u32::from(channels))
        .and_then(|v| v.checked_mul(2))
        .context(codes::INVALID_WAV_FORMAT)?;
    let block_align = channels * 2;
    let mut out = Vec::with_capacity(44 + data_bytes as usize);
    out.extend(b"RIFF");
    out.extend((36 + data_bytes).to_le_bytes());
    out.extend(b"WAVEfmt ");
    out.extend(16u32.to_le_bytes());
    out.extend(1u16.to_le_bytes());
    out.extend(channels.to_le_bytes());
    out.extend(sample_rate.to_le_bytes());
    out.extend(byte_rate.to_le_bytes());
    out.extend(block_align.to_le_bytes());
    out.extend(16u16.to_le_bytes());
    out.extend(b"data");
    out.extend(data_bytes.to_le_bytes());
    for s in samples {
        out.extend(s.to_le_bytes());
    }
    Ok(out)
}

fn decode_via_ffmpeg_to_wav(
    bytes: &[u8],
    input_formats: &str,
    cancelled: impl FnMut() -> Result<()>,
) -> Result<Vec<u8>> {
    let raw = super::run_ffmpeg(
        bytes,
        "voice.pcm",
        input_formats,
        &[
            "-vn", "-ac", "1", "-ar", "16000", "-f", "s16le", "-t", "301",
        ],
        cancelled,
    )?;
    ensure!(
        !raw.is_empty() && raw.len() % 2 == 0 && raw.len() <= 300 * 16000 * 2,
        "{}",
        codes::VOICE_DURATION_LIMIT
    );
    let pcm: Vec<i16> = raw
        .chunks_exact(2)
        .map(|s| i16::from_le_bytes([s[0], s[1]]))
        .collect();
    pcm_to_wav(&pcm, 16000, 1)
}

/// Decode downloaded raw voice bytes (SILK, `#!OPUS_RAW_V1`, AMR, WAV, MP3, or
/// other FFmpeg-readable containers) into a playable PCM16 WAV payload.
pub(crate) fn decode_voice_to_wav(
    bytes: &[u8],
    voice_format_hint: Option<u32>,
    cancelled: impl FnMut() -> Result<()>,
) -> Result<Vec<u8>> {
    ensure!(!bytes.is_empty(), "{}", codes::EMPTY_VOICE_PAYLOAD);
    match detect_voice_format(bytes, voice_format_hint) {
        VoiceFormatKind::Silk => {
            let pcm = wechat_protocol::silk::decode(bytes)?;
            wechat_protocol::silk::wav(&pcm)
        }
        VoiceFormatKind::OpusRawV1 => {
            let decoded = wechat_calls::opus::decode_raw_opus_v1(bytes)
                .map_err(|_| anyhow::anyhow!("{}", codes::OPUS_DECODE_FAILED))?;
            pcm_to_wav(&decoded.samples, decoded.sample_rate, decoded.channels)
        }
        VoiceFormatKind::Wav => {
            if super::pcm16k_wav(bytes)?.is_some() {
                Ok(bytes.to_vec())
            } else {
                decode_via_ffmpeg_to_wav(bytes, "wav", cancelled)
            }
        }
        VoiceFormatKind::Amr => {
            let normalized = normalize_encoded_voice(bytes.to_vec(), Some(0));
            decode_via_ffmpeg_to_wav(&normalized, "amr", cancelled)
        }
        VoiceFormatKind::Mp3 => decode_via_ffmpeg_to_wav(bytes, "mp3", cancelled),
        VoiceFormatKind::Speex => bail!("{}", codes::UNSUPPORTED_VOICE_CODEC),
        VoiceFormatKind::Unknown => decode_via_ffmpeg_to_wav(
            bytes,
            "wav,mp3,flac,ogg,aac,mov,matroska,webm,caf,amr",
            cancelled,
        )
        .map_err(|error| {
            let classified = super::classify_error(&error);
            if local_file_failed(&error) {
                return error;
            }
            if matches!(
                classified.as_str(),
                "media_cancelled"
                    | "media_disconnected"
                    | "auth_required"
                    | "media_worker_stopping"
                    | "media_encoder_unavailable"
                    | "voice_duration_limit"
            ) {
                error
            } else {
                anyhow::anyhow!("{}", codes::VOICE_DECODE_FAILED)
            }
        }),
    }
}

/// Whether a conversion failed on its temporary files, for example because the
/// disk is full, which says nothing about the audio.
pub(crate) fn local_file_failed(error: &anyhow::Error) -> bool {
    use std::io::ErrorKind::{InvalidData, UnexpectedEof};
    error
        .chain()
        .filter_map(|cause| cause.downcast_ref::<std::io::Error>())
        .any(|cause| !matches!(cause.kind(), InvalidData | UnexpectedEof))
}

/// The audio to send for transcription: a SILK or AMR note as it is, and any
/// other note WeChat stores converted to SILK.
pub(crate) fn transcription_audio(
    bytes: Vec<u8>,
    voice_format_hint: Option<u32>,
    mut cancelled: impl FnMut() -> Result<()>,
) -> Result<Vec<u8>> {
    let bytes = normalize_encoded_voice(bytes, voice_format_hint);
    if wechat_protocol::voice_trans::supported_voice_trans_audio(&bytes) {
        return Ok(bytes);
    }
    let wav = decode_voice_to_wav(&bytes, voice_format_hint, &mut cancelled)?;
    wechat_protocol::silk::encode(&super::audio_pcm(&wav, cancelled)?)
}
