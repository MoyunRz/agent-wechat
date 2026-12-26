//! Stable error codes shared by message transcripts and translations.

pub(crate) mod codes {
    pub(crate) const EMPTY_VOICE_PAYLOAD: &str = "empty_voice_payload";
    pub(crate) const AUTH_REQUIRED: &str = "auth_required";
    pub(crate) const INVALID_TRANSLATION_LANGUAGE: &str = "invalid_translation_language";
    pub(crate) const INVALID_WAV_FORMAT: &str = "invalid_wav_format";
    pub(crate) const MEDIA_INTEGRITY_FAILED: &str = "media_integrity_failed";
    pub(crate) const MESSAGE_NOT_FOUND: &str = "message_not_found";
    pub(crate) const MESSAGE_RECALLED: &str = "message_recalled";
    pub(crate) const OPUS_DECODE_FAILED: &str = "opus_decode_failed";
    pub(crate) const SERVICE_STOPPING: &str = "service_stopping";
    pub(crate) const SESSION_SUPERSEDED: &str = "session_superseded";
    pub(crate) const TRANSLATION_FAILED: &str = "translation_failed";
    pub(crate) const TRANSLATION_NOT_NEEDED: &str = "translation_not_needed";
    pub(crate) const TRANSLATION_TEXT_REQUIRED: &str = "translation_text_required";
    pub(crate) const TRANSLATION_TEXT_TOO_LONG: &str = "translation_text_too_long";
    pub(crate) const UNSUPPORTED_VOICE_CODEC: &str = "unsupported_voice_codec";
    pub(crate) const VOICE_AUDIO_UNAVAILABLE: &str = "voice_audio_unavailable";
    pub(crate) const VOICE_CANCELLED: &str = "voice_cancelled";
    pub(crate) const VOICE_DECODE_FAILED: &str = "voice_decode_failed";
    pub(crate) const VOICE_DURATION_LIMIT: &str = "voice_duration_limit";
    pub(crate) const VOICE_MESSAGE_REQUIRED: &str = "voice_message_required";
    pub(crate) const VOICE_TRANSCRIPT_REQUIRED: &str = "voice_transcript_required";
    pub(crate) const VOICE_TRANSCRIPTION_FAILED: &str = "voice_transcription_failed";
    pub(crate) const VOICE_TRANSCRIPTION_TIMEOUT: &str = "voice_transcription_timeout";
}

const KNOWN: &[&str] = &[
    codes::EMPTY_VOICE_PAYLOAD,
    codes::INVALID_TRANSLATION_LANGUAGE,
    codes::INVALID_WAV_FORMAT,
    codes::MEDIA_INTEGRITY_FAILED,
    codes::OPUS_DECODE_FAILED,
    codes::TRANSLATION_FAILED,
    codes::TRANSLATION_NOT_NEEDED,
    codes::TRANSLATION_TEXT_REQUIRED,
    codes::TRANSLATION_TEXT_TOO_LONG,
    codes::UNSUPPORTED_VOICE_CODEC,
    codes::VOICE_AUDIO_UNAVAILABLE,
    codes::VOICE_CANCELLED,
    codes::VOICE_DECODE_FAILED,
    codes::VOICE_DURATION_LIMIT,
    codes::VOICE_MESSAGE_REQUIRED,
    codes::VOICE_TRANSCRIPT_REQUIRED,
    codes::VOICE_TRANSCRIPTION_FAILED,
    codes::VOICE_TRANSCRIPTION_TIMEOUT,
    codes::AUTH_REQUIRED,
    codes::MESSAGE_NOT_FOUND,
    codes::MESSAGE_RECALLED,
    codes::SERVICE_STOPPING,
    codes::SESSION_SUPERSEDED,
    "invalid_detect_text",
    "invalid_target_lang",
    "invalid_translate_batch",
    "invalid_translate_text",
    "invalid_translated_text",
    "invalid_voice_chunk",
    "invalid_voice_id",
    "media_authorization_changed",
    "media_cancelled",
    "media_circuit_open",
    "media_disconnected",
    "media_backoff",
    "media_encoder_unavailable",
    "media_not_available",
    "media_queue_full",
    "media_worker_stopping",
    "profile_busy",
    "profile_keys_missing",
    "repeated_translated_text",
    "unsupported_simulator_operation",
    "unsupported_voice_trans_audio",
    "unsupported_voice_size",
    "unsupported_media_variant",
];

pub(crate) fn code_of(error: &anyhow::Error) -> Option<&'static str> {
    error.chain().find_map(|cause| {
        let text = cause.to_string();
        KNOWN.iter().copied().find(|code| *code == text)
    })
}
