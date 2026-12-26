//! The transcript and the translation a message has. They are saved with the
//! message, in the official profile row where the official client keeps them.
use super::*;
use anyhow::ensure;
use serde_json::Map;
use wechat_profile::{MessageResult, SavedTranscript, SavedTranslation};

/// Who made a text. Only WeChat's own results are saved in the official
/// profile, so a result read from there is WeChat's.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS, schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum MessageResultProvider {
    /// WeChat's own service.
    Wechat,
}

/// How a transcription ended.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS, schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum TranscriptStatus {
    /// `text` is what the note says.
    Done,
    /// There is no text: no speech was heard, or the last attempt failed.
    Failed,
}

/// The text of a voice note, saved with its message.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MessageTranscript {
    /// Who made the transcript.
    #[schemars(with = "String")]
    #[ts(type = "\"wechat\" | (string & {})")]
    pub provider: MessageResultProvider,
    /// `done` when `text` is what the note says; `failed` when there is no text.
    pub status: TranscriptStatus,
    /// The recognised text. Empty when `status` is `failed`.
    pub text: String,
}

impl From<SavedTranscript> for MessageTranscript {
    fn from(saved: SavedTranscript) -> Self {
        let (status, text) = match saved {
            SavedTranscript::Done(text) => (TranscriptStatus::Done, text),
            _ => (TranscriptStatus::Failed, String::new()),
        };
        Self {
            provider: MessageResultProvider::Wechat,
            status,
            text,
        }
    }
}

/// The language to translate a message to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MessageTranslationRequest {
    /// Language to translate to: `zh_CN`, `zh_TW`, `zh_HK`, `en`, `id`, `ms`, `es`, `ko`, `it`,
    /// `ja`, `pt`, `ru`, `th`, `vi`, `ar`, `tr`, `de` or `fr`. Any other is refused.
    pub to: String,
}

/// A message's text in another language, saved with the message.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MessageTranslation {
    /// Who made the translation: `wechat` for WeChat's own. Accept values you don't know, because
    /// others may be added.
    #[schemars(with = "String")]
    #[ts(type = "\"wechat\" | (string & {})")]
    pub provider: MessageResultProvider,
    /// The translated text.
    pub text: String,
    /// Language of `text`, as WeChat names it, such as `en` or `zh_CN`. Empty when the saved
    /// message doesn't say.
    pub to: String,
}

impl From<SavedTranslation> for MessageTranslation {
    fn from(saved: SavedTranslation) -> Self {
        Self {
            provider: MessageResultProvider::Wechat,
            text: saved.text,
            to: saved.language,
        }
    }
}

/// A message whose translation was removed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MessageTranslationRemoval {
    /// ID of the message.
    pub message_id: String,
}

/// The fields of a message's API payload that hold what is saved with it.
pub(crate) const RESULT_FIELDS: [&str; 2] = ["transcript", "translation"];

/// The saved results of `message`, by the field of its API payload.
pub(crate) fn saved_results(message: &wechat_profile::Message) -> Result<Map<String, Value>> {
    let mut results = Map::new();
    if let Some(saved) = message.saved_transcript() {
        results.insert(
            "transcript".into(),
            serde_json::to_value(MessageTranscript::from(saved))?,
        );
    }
    if let Some(saved) = message.saved_translation() {
        results.insert(
            "translation".into(),
            serde_json::to_value(MessageTranslation::from(saved))?,
        );
    }
    Ok(results)
}

const RESULT_OPERATION: &str = "message-result:";

fn has_code(error: &anyhow::Error, code: &str) -> bool {
    error.chain().any(|cause| cause.to_string() == code)
}

impl Core {
    pub(crate) fn ensure_running(&self) -> Result<()> {
        ensure!(!self.stopping.load(Ordering::Acquire), "service_stopping");
        Ok(())
    }

    pub(crate) async fn signed_in(self: &Arc<Self>, account: &str) -> Result<bool> {
        let (core, name) = (self.clone(), account.to_owned());
        blocking(move || Ok(core.account_status(&name)?["authenticated"] == true)).await
    }

    /// Read a message and what is saved with it. An account that has never
    /// signed in has no profile, and says that it isn't signed in.
    pub(crate) async fn read_for_result<T: Send + 'static>(
        self: &Arc<Self>,
        account: &str,
        read: impl FnOnce(&Core) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let error = match self.read(account, read).await {
            Err(error) if has_code(&error, "profile_keys_missing") => error,
            answer => return answer,
        };
        ensure!(self.signed_in(account).await?, "auth_required");
        Err(error)
    }

    /// Get one result of a message at a time: a request for the same message
    /// waits, and then finds what the first one saved.
    pub(crate) async fn lock_message_result(
        &self,
        account: &str,
        message_id: &str,
    ) -> Result<tokio::sync::OwnedMutexGuard<()>> {
        self.operation_gates
            .lock()
            .map_err(|_| anyhow::anyhow!("operation manager unavailable"))?
            .retain(|(_, kind), gate| {
                !kind.starts_with(RESULT_OPERATION) || Arc::strong_count(gate) > 1
            });
        self.lock_operation(account, &format!("{RESULT_OPERATION}{message_id}"))
            .await
    }

    /// Save `result` with the message `message_id`. Returns `false`, and saves
    /// nothing, when the message is gone or was recalled.
    pub(crate) fn save_message_result(
        &self,
        account: &str,
        message_id: &str,
        result: MessageResult<'_>,
    ) -> Result<bool> {
        let source = crate::source_message_id(message_id)?;
        let (location, keys) = self.profile_location_keys(account)?;
        let options = self.write_options(account, &format!("message-result:{message_id}"))?;
        Ok(wechat_profile::apply_message_result(
            &location, &keys, &source, result, &options,
        )?)
    }

    pub(crate) fn saved_message(
        reader: &wechat_profile::ProfileReader,
        id: &str,
        own: Option<&str>,
    ) -> Result<wechat_profile::Message> {
        let id = crate::source_message_id(id).context("message_not_found")?;
        match reader.message(&id, own) {
            Err(
                wechat_profile::ProfileError::NotCached
                | wechat_profile::ProfileError::InvalidQuery,
            ) => bail!("message_not_found"),
            message => Ok(message?),
        }
    }

    /// The saved message, or `message_recalled` when it was recalled.
    pub(crate) fn unrecalled_message(
        &self,
        account: &str,
        message_id: &str,
        own: &str,
    ) -> Result<wechat_profile::Message> {
        let reader = self.profile_reader_owned(account)?;
        let message = Self::saved_message(&reader, message_id, Some(own))?;
        ensure!(
            self.observe_profile_recall(account, &message)?.is_none(),
            "message_recalled"
        );
        Ok(message)
    }
}
