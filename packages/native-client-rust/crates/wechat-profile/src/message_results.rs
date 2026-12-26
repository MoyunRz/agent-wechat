//! What the official client saves with a message in `packed_info_data`: the
//! transcript of a voice note (field 5) and a translation (field 6).
//!
//! The column holds other fields too, such as the endpoints and the group a
//! photo belongs to. A change here replaces only the values it names and keeps
//! every other byte, including fields this build doesn't know.
use crate::{
    projection::{ownership, proto_chunks, proto_var, var_out, MAX_PROTO_BYTES},
    reader::shard,
    schema::{message_table, quote_identifier},
    writer::open_write,
    KeyFile, Message, ProfileError, ProfileLocation, RawFields, Result, SourceMessageId, SqlValue,
    WriteOptions,
};
use base64::{engine::general_purpose::STANDARD, Engine};
use rusqlite::{types::Value, OptionalExtension, TransactionBehavior};

const TRANSCRIPT: u64 = 5;
const TRANSCRIPT_STATUS: u64 = 1;
const TRANSCRIPT_TEXT: u64 = 2;
const STATUS_DONE: u64 = 2;
const STATUS_FAILED: u64 = 3;

const TRANSLATION: u64 = 6;
const TRANSLATION_FLAGS: u64 = 1;
const TRANSLATION_TEXT: u64 = 3;
const TRANSLATION_LANGUAGE: u64 = 5;
const FLAG_ATTEMPTED: u64 = 1;

const RECALLED: i64 = 10_000;

/// The transcript saved with a voice message.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum SavedTranscript {
    /// The text of the note.
    Done(String),
    /// The last attempt gave no text: it failed, or there was no speech.
    Failed,
}

/// The translation saved with a message.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct SavedTranslation {
    /// The translated text.
    pub text: String,
    /// Language of the text, as WeChat names it. Empty when the row doesn't say.
    pub language: String,
}

/// A change of what is saved with a message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum MessageResult<'a> {
    /// Save the text of a voice note.
    Transcript(&'a str),
    /// Save that a voice note gave no text. Text saved earlier stays.
    TranscriptFailed,
    /// Save a translation in place of the one the message has.
    Translation {
        /// The translated text.
        text: &'a str,
        /// Language of the text, as WeChat names it.
        language: &'a str,
    },
    /// Save that a translation was asked for and gave none. One saved earlier stays.
    TranslationFailed,
    /// Empty the saved translation.
    TranslationCleared,
}

fn embedded(data: &[u8], field: u64) -> Result<Vec<u8>> {
    let mut value = Vec::new();
    for chunk in proto_chunks(data)? {
        if chunk.field == field {
            if chunk.wire != 2 {
                return Err(ProfileError::InvalidMetadata);
            }
            value.extend_from_slice(chunk.value);
        }
    }
    Ok(value)
}

fn number(data: &[u8], field: u64) -> Result<u64> {
    let mut number = 0;
    for chunk in proto_chunks(data)? {
        if chunk.field == field {
            if chunk.wire != 0 {
                return Err(ProfileError::InvalidMetadata);
            }
            number = proto_var(chunk.value, &mut 0)?;
        }
    }
    Ok(number)
}

fn text(data: &[u8], field: u64) -> Result<String> {
    let mut text = String::new();
    for chunk in proto_chunks(data)? {
        if chunk.field == field {
            let value = (chunk.wire == 2).then(|| std::str::from_utf8(chunk.value).ok());
            text = value.flatten().ok_or(ProfileError::InvalidMetadata)?.into();
        }
    }
    Ok(text)
}

fn number_field(field: u64, value: u64) -> Vec<u8> {
    let mut out = Vec::new();
    var_out(field << 3, &mut out);
    var_out(value, &mut out);
    out
}

fn bytes_field(field: u64, value: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    var_out(field << 3 | 2, &mut out);
    var_out(value.len() as u64, &mut out);
    out.extend_from_slice(value);
    out
}

fn replace(data: &[u8], field: u64, replacement: &[u8]) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(data.len() + replacement.len());
    let chunks = proto_chunks(data)?;
    let known = chunks.iter().any(|chunk| chunk.field == field);
    let mut placed = false;
    for chunk in chunks {
        let here = if known {
            chunk.field == field
        } else {
            chunk.field > field
        };
        if here && !placed {
            out.extend_from_slice(replacement);
            placed = true;
        }
        if chunk.field != field {
            out.extend_from_slice(chunk.raw);
        }
    }
    if !placed {
        out.extend_from_slice(replacement);
    }
    Ok(out)
}

fn transcript(packed: &[u8]) -> Result<Option<SavedTranscript>> {
    let saved = embedded(packed, TRANSCRIPT)?;
    let text = text(&saved, TRANSCRIPT_TEXT)?;
    if !text.is_empty() {
        return Ok(Some(SavedTranscript::Done(text)));
    }
    let failed = number(&saved, TRANSCRIPT_STATUS)? == STATUS_FAILED;
    Ok(failed.then_some(SavedTranscript::Failed))
}

fn translation(packed: &[u8]) -> Result<Option<SavedTranslation>> {
    let saved = embedded(packed, TRANSLATION)?;
    let text_value = text(&saved, TRANSLATION_TEXT)?;
    let language = text(&saved, TRANSLATION_LANGUAGE)?;
    Ok((!text_value.is_empty()).then_some(SavedTranslation {
        text: text_value,
        language,
    }))
}

fn updated(packed: &[u8], result: MessageResult<'_>) -> Result<Vec<u8>> {
    let field = match result {
        MessageResult::Transcript(_) | MessageResult::TranscriptFailed => TRANSCRIPT,
        _ => TRANSLATION,
    };
    let mut saved = embedded(packed, field)?;
    let set = |saved: &mut Vec<u8>, field: u64, encoded: Vec<u8>| -> Result<()> {
        *saved = replace(saved, field, &encoded)?;
        Ok(())
    };
    let set_status = |saved: &mut Vec<u8>, status: u64, text: &str| -> Result<()> {
        let status = number_field(TRANSCRIPT_STATUS, status);
        set(saved, TRANSCRIPT_STATUS, status)?;
        set(
            saved,
            TRANSCRIPT_TEXT,
            bytes_field(TRANSCRIPT_TEXT, text.as_bytes()),
        )
    };
    let set_translated = |saved: &mut Vec<u8>, text: &str| {
        set(
            saved,
            TRANSLATION_TEXT,
            bytes_field(TRANSLATION_TEXT, text.as_bytes()),
        )
    };
    let attempted = |saved: &mut Vec<u8>| -> Result<()> {
        let flags = number(saved, TRANSLATION_FLAGS)? | FLAG_ATTEMPTED;
        set(
            saved,
            TRANSLATION_FLAGS,
            number_field(TRANSLATION_FLAGS, flags),
        )
    };
    match result {
        MessageResult::Transcript("") | MessageResult::Translation { text: "", .. } => {
            return Err(ProfileError::InvalidMetadata);
        }
        MessageResult::Transcript(text) => set_status(&mut saved, STATUS_DONE, text)?,
        MessageResult::TranscriptFailed => {
            if !text(&saved, TRANSCRIPT_TEXT)?.is_empty() {
                return Ok(packed.to_vec());
            }
            set_status(&mut saved, STATUS_FAILED, "")?;
        }
        MessageResult::Translation { text, language } => {
            attempted(&mut saved)?;
            set_translated(&mut saved, text)?;
            set(
                &mut saved,
                TRANSLATION_LANGUAGE,
                bytes_field(TRANSLATION_LANGUAGE, language.as_bytes()),
            )?;
        }
        MessageResult::TranslationFailed => attempted(&mut saved)?,
        MessageResult::TranslationCleared => {
            if text(&saved, TRANSLATION_TEXT)?.is_empty() {
                return Ok(packed.to_vec());
            }
            set_translated(&mut saved, "")?;
        }
    }
    let changed = replace(packed, field, &bytes_field(field, &saved))?;
    if changed.len() > MAX_PROTO_BYTES {
        return Err(ProfileError::ResourceLimit);
    }
    Ok(changed)
}

pub(crate) fn packed_bytes(column: Value) -> Option<Vec<u8>> {
    match column {
        Value::Null => Some(Vec::new()),
        Value::Blob(bytes) => Some(bytes),
        Value::Text(text) => Some(text.into_bytes()),
        _ => None,
    }
}

pub(crate) fn without_results(packed: &[u8]) -> Result<Vec<u8>> {
    replace(&replace(packed, TRANSCRIPT, &[])?, TRANSLATION, &[])
}

fn packed_info(fields: &RawFields) -> Option<Vec<u8>> {
    match fields.get("packed_info_data")? {
        SqlValue::Blob(encoded) | SqlValue::TextBytes(encoded) => STANDARD.decode(encoded).ok(),
        SqlValue::Text(text) => Some(text.as_bytes().to_vec()),
        _ => None,
    }
}

impl Message {
    /// The transcript saved with this message, by the official client or by
    /// [`apply_message_result`]. `None` when there is none or it can't be read.
    pub fn saved_transcript(&self) -> Option<SavedTranscript> {
        let packed = packed_info(&self.raw_fields)?;
        transcript(&packed).ok().flatten()
    }

    /// The translation saved with this message, by the official client or by
    /// [`apply_message_result`]. `None` when there is none, it was cancelled
    /// or it can't be read.
    pub fn saved_translation(&self) -> Option<SavedTranslation> {
        let packed = packed_info(&self.raw_fields)?;
        translation(&packed).ok().flatten()
    }
}

/// Save a transcript or translation with the message `source`, as the official
/// client does.
pub fn apply_message_result(
    location: &ProfileLocation,
    keys: &KeyFile,
    source: &SourceMessageId,
    result: MessageResult<'_>,
    options: &WriteOptions,
) -> Result<bool> {
    ownership(location, keys, options)?;
    let local = source.local_id.parse::<i64>().ok();
    let Some(local) = local.filter(|id| *id > 0 && id.to_string() == source.local_id) else {
        return Err(ProfileError::InvalidQuery);
    };
    if !message_table(&source.table) || !shard(&source.database) {
        return Err(ProfileError::InvalidQuery);
    }
    let mut messages = open_write(location, &source.database, keys, options.allow_plaintext)?;
    crate::writer::exact_columns(
        &messages,
        &source.database,
        &source.table,
        crate::writer::MESSAGE_COLUMNS,
    )?;
    let table = quote_identifier(&source.table);
    let tx = messages.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let row: Option<(Option<i64>, Value)> = tx
        .query_row(
            &format!("SELECT local_type,packed_info_data FROM {table} WHERE local_id=?1"),
            [local],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    let Some((local_type, packed)) = row else {
        return Ok(false);
    };
    if local_type == Some(RECALLED) {
        return Ok(false);
    }
    let packed = packed_bytes(packed).ok_or(ProfileError::InvalidMetadata)?;
    let changed = updated(&packed, result)?;
    if changed != packed {
        tx.execute(
            &format!("UPDATE {table} SET packed_info_data=?2 WHERE local_id=?1"),
            rusqlite::params![local, changed],
        )?;
        tx.commit()?;
    }
    Ok(true)
}

#[cfg(test)]
#[path = "message_results_tests.rs"]
mod tests;
