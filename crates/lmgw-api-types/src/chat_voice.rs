//! The Chat's voice rules both sides apply (chat-voice design §2): the
//! turn-detection and audio-input names with their labels, and the
//! voice languages' shape. The gateway checks with them, and the dashboard says before Save
//! what the gateway would refuse, so the two cannot drift.

use serde::{Deserialize, Serialize};

use crate::chat_threads::MessageVoice;

/// A speech model its language does not reach as set — the ASR the spoken
/// language, the TTS the reply language: a thread's `voice_resolved.language_notes`,
/// and Settings' `chat_voice_language_notes` for the Chat's own models.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct LanguageNote {
    /// `asr` or `tts`.
    pub stage: String,
    /// The stage's alias.
    pub alias: String,
    /// The whole sentence the page shows: the model, then what it does
    /// ("text-to-speech model 'audio/…' takes no language: …").
    pub message: String,
}

// The chat-voice design record, §4.3. The gateway writes these frames
// from its own struct (`realtime::warm::outcome::ModelState`, whose enums
// are its own); a test there reads every frame it writes into this type,
// field for field (review W6-9).
/// A voice stage's model state: a chat stream's `state` frame and a bound
/// realtime session's `lmgw.model.state` event.
/// Read leniently: a field a client does not know of is ignored, a missing
/// one is empty. Written as the gateway sends it: `ms` always, the other
/// optional facts only when the state has them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ModelState {
    /// `asr`, `chat` or `tts`.
    pub stage: String,
    pub alias: String,
    /// `loading`, `downloading`, `ready`, `held`, `fallback`, `skipped` or
    /// `failed`.
    pub state: String,
    /// How long the load took, for `ready`.
    pub ms: Option<u64>,
    /// `held`: `gpu_hold` or `benchmark`.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(
        feature = "schema",
        schemars(transform = crate::openapi_ext::non_null)
    )]
    pub cause: Option<String>,
    /// `fallback`: the alias that answers in its place.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(
        feature = "schema",
        schemars(transform = crate::openapi_ext::non_null)
    )]
    pub answered_by: Option<String>,
    /// `skipped`: `full`, `does_not_fit` or `cannot_speak`.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(
        feature = "schema",
        schemars(transform = crate::openapi_ext::non_null)
    )]
    pub reason: Option<String>,
    /// The sentence a client shows.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(
        feature = "schema",
        schemars(transform = crate::openapi_ext::non_null)
    )]
    pub message: Option<String>,
    /// `skipped` with `does_not_fit`: what the stage's group needs on the
    /// card, in bytes.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(
        feature = "schema",
        schemars(transform = crate::openapi_ext::non_null)
    )]
    pub needed_bytes: Option<u64>,
    /// `skipped` with `does_not_fit`: what the group could have together,
    /// in bytes.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(
        feature = "schema",
        schemars(transform = crate::openapi_ext::non_null)
    )]
    pub capacity_bytes: Option<u64>,
    /// `downloading`: the image the model runs in, being downloaded before
    /// its first start (machine-check design §5). A client says the
    /// download in plain words; the reference is a detail.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(
        feature = "schema",
        schemars(transform = crate::openapi_ext::non_null)
    )]
    pub image: Option<String>,
    /// `downloading`: compressed bytes downloaded so far.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(
        feature = "schema",
        schemars(transform = crate::openapi_ext::non_null)
    )]
    pub done_bytes: Option<u64>,
    /// `downloading`: the download's whole size; absent while it is not
    /// known.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(
        feature = "schema",
        schemars(transform = crate::openapi_ext::non_null)
    )]
    pub total_bytes: Option<u64>,
    /// `downloading`: why the size is not known, when it is not.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(
        feature = "schema",
        schemars(transform = crate::openapi_ext::non_null)
    )]
    pub size_note: Option<String>,
}

/// How realtime mode detects the end of a turn — the names
/// `chat_turn_detection` and a thread's `voice.turn_detection` take, with
/// the label the dashboard shows for each. The gateway's
/// `store::TurnDetection` parses exactly these names (its tests keep the
/// two in step).
pub const TURN_DETECTIONS: &[(&str, &str)] = &[
    ("semantic_vad", "Smart Turn"),
    ("server_vad", "Silence only"),
    ("push_to_talk", "Push to talk"),
];

/// The label of a turn-detection name; the name itself when it is none of
/// [`TURN_DETECTIONS`].
pub fn turn_detection_label(name: &str) -> &str {
    TURN_DETECTIONS
        .iter()
        .find(|(n, _)| *n == name)
        .map_or(name, |(_, label)| label)
}

/// Whether a voice turn may reach the chat model as audio — the names
/// `chat_voice_audio_input` and a thread's `voice.audio_input` take, with
/// the label the dashboard shows for each (voice-audio-input design §2.1).
/// The gateway's `store::AudioInputMode` parses exactly these names (its
/// tests keep the two in step).
pub const AUDIO_INPUTS: &[(&str, &str)] = &[
    ("off", "off: the model reads the transcript"),
    ("on", "on: models that take audio (experimental)"),
];

/// The label of an audio-input name ([`AUDIO_INPUTS`]); an unknown name is
/// shown as it is.
pub fn audio_input_label(name: &str) -> &str {
    AUDIO_INPUTS
        .iter()
        .find(|(n, _)| *n == name)
        .map_or(name, |(_, label)| label)
}

/// `^[a-z]{2}$` — both voice languages' shape (ISO 639-1), the
/// realtime session's own rule. Case is folded before the check by whoever
/// takes the text, so `DE` is a typing variant of `de`, not an error.
pub fn is_language_code(s: &str) -> bool {
    s.len() == 2 && s.bytes().all(|b| b.is_ascii_lowercase())
}

/// What a typed `chat_voice_language` or `chat_voice_reply_language` means:
/// `Some("")` for none (the spoken language: the ASR detects; the reply
/// language: it follows the spoken one), `Some(code)` folded to lowercase,
/// `None` when it is not two letters.
pub fn language_hint(typed: &str) -> Option<String> {
    let l = typed.trim().to_ascii_lowercase();
    (l.is_empty() || is_language_code(&l)).then_some(l)
}

/// A thread's (or a folder default's) `voice.language` that overrides a
/// language set in Settings → Chat → Voice with none: the ASR detects, as
/// with no language anywhere (chat-voice design §2.2). On
/// `voice.reply_language` it passes over Settings' reply language: replies
/// follow the thread's spoken language as resolved (changed 2026-10-05).
/// Only a thread or folder level takes it; the Chat's own keys say none by
/// being empty.
pub const FOLLOW_USER: &str = "auto";

/// What a typed thread `voice.language` or `voice.reply_language` means:
/// `Some("")` to inherit, `Some("auto")` ([`FOLLOW_USER`]), `Some(code)` folded to lowercase,
/// `None` when it is
/// neither two letters nor `auto`.
pub fn thread_language(typed: &str) -> Option<String> {
    let l = typed.trim().to_ascii_lowercase();
    (l.is_empty() || l == FOLLOW_USER || is_language_code(&l)).then_some(l)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_language_hint_is_two_letters_or_none() {
        for (typed, want) in [("", ""), (" DE ", "de"), ("en", "en")] {
            assert_eq!(language_hint(typed).as_deref(), Some(want), "{typed:?}");
        }
        for bad in ["deu", "d", "d1", "de-AT", "ü1"] {
            assert!(language_hint(bad).is_none(), "{bad}");
        }
        assert!(!is_language_code("DE"), "the code itself is lowercase");
    }

    #[test]
    fn a_thread_language_may_also_follow_the_user() {
        for (typed, want) in [("", ""), (" Auto ", "auto"), ("DE", "de")] {
            assert_eq!(thread_language(typed).as_deref(), Some(want), "{typed:?}");
        }
        for bad in ["deu", "automatic", "de-AT"] {
            assert!(thread_language(bad).is_none(), "{bad}");
        }
        assert!(language_hint("auto").is_none(), "not the Chat's own key");
    }

    #[test]
    fn a_turn_detection_label_falls_back_to_the_name() {
        assert_eq!(turn_detection_label("push_to_talk"), "Push to talk");
        assert_eq!(turn_detection_label("auto"), "auto");
    }
}

/// `POST /chat/api/threads/{id}/transcribe`'s answer (chat-voice design
/// §5): a recording transcribed by the thread's speech-to-text model —
/// dictation, and a voice answer to an approval that must stay out of the
/// conversation (client-apps design §6.4).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Dictation {
    pub text: String,
    /// The speech-to-text alias the thread resolves to.
    pub alias: String,
    /// The alias that answered in its place (a GPU-hold or outside-VRAM
    /// fallback); `null` when it answered itself.
    pub asr_answered_by: Option<String>,
    /// The transcription call, admission included.
    #[cfg_attr(feature = "schema", schemars(transform = crate::openapi_ext::non_null))]
    pub asr_ms: Option<u64>,
    /// The recording's length, from its WAV header; `null` for any other
    /// container.
    pub audio_ms: Option<u64>,
    /// What the model says it heard, in its own spelling, else the language
    /// the thread's user speaks; `null` when neither is known.
    pub language: Option<String>,
}

/// A bound realtime session's `lmgw.chat.reply` event: a spoken reply as
/// finalized, or finalized again (a later one for the same `message_id`
/// replaces the earlier). Three shapes, by which fields are set:
/// `content` (with `unheard` when the reply was cut) and `voice`; `removed`
/// alone; `skipped` (with `voice` when the finalize wrote it). Written flat
/// beside the event's `type`; a field that is not set is absent.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ChatReply {
    pub message_id: i64,
    /// The words heard (the reply's text from now on).
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(
        feature = "schema",
        schemars(transform = crate::openapi_ext::non_null)
    )]
    pub content: Option<String>,
    /// The words sent but not heard.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(
        feature = "schema",
        schemars(transform = crate::openapi_ext::non_null)
    )]
    pub unheard: Option<String>,
    /// The message's voice record.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(
        feature = "schema",
        schemars(transform = crate::openapi_ext::non_null)
    )]
    pub voice: Option<MessageVoice>,
    /// Heard by nobody, and no tool ran: the reply is gone from the thread.
    /// A reply nobody heard that is one of several answers with messages
    /// under it stays instead, with `content` empty and its text `unheard`.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub removed: bool,
    /// The reply was not cut to what was heard, and why: it stays whole.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(
        feature = "schema",
        schemars(transform = crate::openapi_ext::non_null)
    )]
    pub skipped: Option<String>,
}
