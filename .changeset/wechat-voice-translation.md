---
"@agent-wechat/cli": minor
"@agent-wechat/rust-crates": minor
"@agent-wechat/shared": minor
---

Turn voice notes into text and translate messages with WeChat's own services.
`POST /v1/accounts/{account}/messages/{id}/transcript` sends a voice note's audio
to WeChat, waits for the text and saves it with the message as `transcript`;
`POST /v1/accounts/{account}/messages/{id}/translation` translates a text
message, the reply text of a quote or a saved transcript into one of eighteen
languages and saves it as `translation`, replacing an earlier one, and `DELETE`
on the same route removes it. Saved results are returned with the message on
every read and are removed when the message is recalled. Voice messages now
carry `voiceDurationMs` from the profile XML so the desktop can draw a compact
duration-scaled voice bar. The GPUI desktop shows voice transcripts and
translations in separate cards below the original voice bar or text bubble,
including WeChat's attribution, readable failure states, collapse/expand for
transcripts, and a right-click message menu for the actions the hub supports:
copy, enlarged reading, translate or clear translation, voice to text, search,
quote, ask AI and recall for eligible outgoing messages. The translation
language picker is anchored to the chat-header button and saves the target
language locally. The chat-list divider can be dragged to resize the list; the
width is clamped so the chat pane keeps a usable width, saved locally, and a
double-click restores the responsive default.
`wechat-protocol` adds the `check_voice_trans`, `upload_voice_for_trans`,
`get_voice_trans_result`, `translate_texts` and `detect_text_language` requests,
`wechat-profile` adds `Message::saved_transcript`, `Message::saved_translation`
and `apply_message_result`, and `wechat-calls` decodes WeChat's raw Opus voice
container (`#!OPUS_RAW_V1`) for the upload.
