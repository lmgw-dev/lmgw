//! The Chat API's thread routes: creating a thread, reading one whole (its
//! messages, drafts and tasks), changing its settings, and the actions on a
//! thread and its messages — pin, archive, move, keep, delete, edit — and
//! the full-text search.
//!
//! The gateway builds its answers from these types, and the API document is
//! generated from them, so the two cannot drift. A reader of
//! `GET /chat/api/threads/{id}` deserializes [`ThreadDetail`]: it reads
//! leniently (a field a newer gateway adds is ignored), which is why the
//! gateway's own test compares what it sends with what this type writes
//! back, key by key.

use serde::{Deserialize, Serialize};

use crate::chat::{present, ContinueState, Thread, ThreadMcp, ThreadVoice};
use crate::chat::{MessageTask, ThreadTask};
use crate::chat_approvals::ApprovalRequest;
use crate::chat_frames::LabelNotice;
use crate::voice_resolved::VoiceResolved;

/// `POST /chat/api/threads`'s body.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ThreadCreate {
    /// The alias the thread's turns go to. In a folder, the folder's
    /// defaults may name the model instead.
    pub model_alias: String,
    /// `chat` (the default) or `admin`, a thread that drives the gateway's
    /// own configuration (not for a device key: 403 `forbidden`).
    pub kind: String,
    /// A temporary chat: kept in memory only, with a negative id, and gone
    /// at the gateway's next start unless it is kept
    /// (`POST /chat/api/threads/{id}/persist`). Always a `chat` thread,
    /// whatever `kind` says, and not with `folder_id`.
    pub temporary: bool,
    /// Create the thread in this folder, starting from the folder's
    /// defaults laid over the Chat's own.
    pub folder_id: Option<i64>,
}

/// `POST /chat/api/threads/{id}/pin`'s body.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct PinRequest {
    /// Pin (`true`) or unpin the thread. Pinning an archived thread also
    /// restores it.
    pub pinned: bool,
}

/// `POST /chat/api/threads/{id}/title`'s body.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct TitleRequest {
    /// The new title. Trimmed; empty after that is a 400. A thread named
    /// this way is never named again by its first send.
    pub title: String,
}

/// `POST /chat/api/threads/{id}/archive`'s body.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ArchiveRequest {
    /// Archive (`true`) the thread by hand, or restore it.
    pub archived: bool,
}

/// `POST /chat/api/threads/{id}/move`'s body.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct MoveRequest {
    /// The target folder; `null` takes the thread out of any folder.
    pub folder_id: Option<i64>,
}

/// The `voice` of a settings patch in the document: the thread's own voice
/// settings, or `null` to clear them all.
#[cfg(feature = "schema")]
type VoicePatch = Option<Option<ThreadVoice>>;

/// `POST /chat/api/threads/{id}/settings`'s body: a **patch**. An absent
/// field leaves that setting alone; for the settings that can be unset,
/// `null` clears it back to the route's default. The thread's title is not
/// here: it names itself on the first send, and `POST …/title` renames it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct SettingsPatch {
    /// The alias the thread's turns go to.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model_alias: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub system_prompt: Option<String>,
    /// Sampling overrides sent with every turn: a number sets one, `null`
    /// clears it.
    #[serde(deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub temperature: Option<Option<f64>>,
    #[serde(deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<Option<i64>>,
    #[serde(deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub top_p: Option<Option<f64>>,
    #[serde(deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub top_k: Option<Option<i64>>,
    #[serde(deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub min_p: Option<Option<f64>>,
    #[serde(deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub repeat_penalty: Option<Option<f64>>,
    #[serde(deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub presence_penalty: Option<Option<f64>>,
    #[serde(deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub frequency_penalty: Option<Option<f64>>,
    #[serde(deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub seed: Option<Option<i64>>,
    /// The whole list of stop sequences; `[]` clears it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stop: Option<Vec<String>>,
    /// The tool servers the thread uses, as a whole list (`[]` detaches
    /// all). A device key's labels pass its tool scope first.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mcp_tools: Option<Vec<ThreadMcp>>,
    /// Reasoning overrides sent with every turn; `null` clears one.
    #[serde(deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub reasoning_enabled: Option<Option<bool>>,
    #[serde(deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<Option<String>>,
    #[serde(deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub reasoning_budget: Option<Option<i64>>,
    /// The thread's knowledge bases, as a whole selection (`[]` clears it).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kb_ids: Option<Vec<i64>>,
    /// `auto` or `tool`: how the bases reach the model.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kb_mode: Option<String>,
    /// The retrieval budget of `auto` mode in tokens; `null` takes the
    /// Chat's setting.
    #[serde(deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub kb_budget_tokens: Option<Option<i64>>,
    /// The thread's voice overrides as a whole object; `null` clears them.
    /// An unknown key or value is a 400 `bad_request`.
    #[serde(deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schemars(with = "VoicePatch"))]
    pub voice: Option<serde_json::Value>,
    /// The personality profile, an id from `GET /chat/api/profiles`; `null`
    /// for none. An unknown id is a 400 `unknown_profile`.
    #[serde(deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub profile_id: Option<Option<i64>>,
    /// The image and audio tools' default models, as a whole object (`{}`
    /// inherits everything): a field names a model of the tool's `model`
    /// enum (`""` for none), or the voice. A name the tool cannot use for
    /// this caller is a 400 `bad_request`; one the thread already holds
    /// passes, so a model switched off since does not block other changes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub media_defaults: Option<crate::chat_media::MediaDefaults>,
}

/// `POST /chat/api/threads/{id}/settings`'s answer.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct SettingsAck {
    /// Always `true`.
    pub ok: bool,
    /// Whether the last reply can be continued under the new settings (a
    /// model switch or a reasoning toggle changes it).
    #[serde(rename = "continue")]
    pub continue_state: ContinueState,
    /// The thread's own voice settings as stored now.
    pub voice: ThreadVoice,
    /// What the voice resolves to now, as `voice_resolved` of
    /// `GET /chat/api/threads/{id}`: `asr` and `tts` (alias, whether it runs
    /// on this machine, what answers for it while the GPU is held), `voice`,
    /// `speech_style`, `language`, `reply_language`, `language_notes`,
    /// `read_aloud`, `turn_detection`, `audio_input`, `seed`, the `problems`
    /// that block a voice feature now, and `realtime`.
    pub voice_resolved: VoiceResolved,
}

/// `POST /chat/api/threads/{id}/speech/stop`'s answer.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct SpeechStopped {
    /// Always `true`.
    pub ok: bool,
    /// How many read-alouds of the thread were running and are stopped; `0`
    /// when none ran.
    pub stopped: u64,
}

/// `POST /chat/api/threads/{id}/persist`'s answer.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ThreadKept {
    /// The stored thread's new, positive id.
    pub id: i64,
    /// The stored thread.
    pub thread: Thread,
}

/// `POST /chat/api/threads/{id}/messages/{mid}/edit`'s body.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct MessageEdit {
    /// The new text.
    pub content: String,
    /// A user message's knowledge bases for itself (`#`), replacing the
    /// ones it had; absent keeps them. Ignored for a reply.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kb_refs: Option<Vec<i64>>,
    /// Read the new answer aloud as it streams. Ignored for a reply, which
    /// is not answered again.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub speak: bool,
    /// A user message's new origin (`origin` of a send): where the user
    /// writes the edit from. Absent, or blank, keeps the one it had.
    /// Ignored for a reply.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
}

/// `POST /chat/api/threads/{id}/messages/{mid}/edit`'s JSON answer, for a
/// reply: rewritten in place, nothing sent.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ReplyEdited {
    /// Always `true`.
    pub ok: bool,
    /// The reply as `GET /chat/api/threads/{id}` lists it.
    pub message: Message,
}

/// `POST /chat/api/threads/{id}/messages/{mid}/delete`'s body, which may be
/// absent.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct MessageDelete {
    /// How many messages the client told the user go along with the
    /// message: its `following` as the client read it. When the message has
    /// another number under it at the delete (another device added a turn
    /// meanwhile), nothing is deleted and the answer is `409
    /// following_changed` with the number now ([`FollowingChanged`]).
    /// Absent: the delete takes what is under it, whatever that is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schemars(transform = crate::openapi_ext::non_null))]
    pub expect: Option<u32>,
}

/// `409 following_changed` from `POST …/messages/{mid}/delete`: the
/// message has another number of messages under it than the body's
/// `expect`, and nothing was deleted. The house error's `code`, `message`
/// and `field` (`expect`), with the number now.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct FollowingChanged {
    /// `following_changed`.
    pub code: String,
    pub message: String,
    /// `expect`.
    pub field: Option<String>,
    /// How many messages are under the message now: what a delete of it
    /// takes along, and the `expect` to send when the user agrees to that.
    pub following: u32,
}

/// `POST /chat/api/threads/{id}/messages/{mid}/delete`'s answer: the
/// message went with everything under it — what followed it, and the answers
/// kept aside below it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct MessageDeleted {
    /// Always `true`.
    pub ok: bool,
    /// How many messages went, the message itself included.
    pub deleted: u32,
    /// Their ids, the message first.
    pub ids: Vec<i64>,
    /// When the message was the chosen one of several answers: the answer
    /// the conversation follows in its place (the one written just before
    /// it, else the one after). Absent otherwise.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schemars(transform = crate::openapi_ext::non_null))]
    pub chosen: Option<i64>,
}

/// `POST /chat/api/threads/{id}/variant`'s body: the answer the
/// conversation follows from here.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct VariantChoice {
    /// A message of the thread: one of the ids a message's `variants` lists.
    pub message_id: i64,
}

// ---------------------------------------------------------------------------
// The open thread
// ---------------------------------------------------------------------------

/// `GET /chat/api/threads/{id}`'s answer: the thread with its whole
/// history.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ThreadDetail {
    /// The thread with `voice_resolved` and `continue`: whether its last
    /// reply can be continued.
    pub thread: Thread,
    /// The conversation as it is followed, oldest first: from the first
    /// message, at each step the chosen answer (`Message::variants` names
    /// the others). Answers kept aside, and what follows them, are not in
    /// it.
    pub messages: Vec<Message>,
    /// Files attached to the next message, not sent yet.
    pub draft_attachments: Vec<AttachmentMeta>,
    /// The thread's MCP tasks still running, and the results waiting to
    /// enter it.
    pub tasks: Vec<ThreadTask>,
}

/// One stored message of a thread.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Message {
    pub id: i64,
    pub thread_id: i64,
    /// The message before this one in its conversation; absent on the
    /// thread's first message. Answers given to one message again share it.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schemars(transform = crate::openapi_ext::non_null))]
    pub parent_id: Option<i64>,
    /// On a message whose parent has more than one child — a reply whose
    /// message was answered more than once (Regenerate keeps the earlier
    /// answers): which of them this is, and all of them (`POST
    /// /chat/api/threads/{id}/variant` picks another). Absent on a message
    /// its parent has alone. A regenerate never forks a user message or a
    /// task result off the line, so in practice only replies carry it.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schemars(transform = crate::openapi_ext::non_null))]
    pub variants: Option<Variants>,
    /// How many messages a delete of this one takes with it: everything
    /// under it, what follows it in the conversation and the answers kept
    /// aside below it (the delete's `deleted` is this plus one). Absent (0)
    /// on a message with nothing under it: the conversation's last message,
    /// or the last of an answer kept aside.
    #[serde(skip_serializing_if = "is_zero")]
    pub following: u32,
    /// On a user message: how many messages an edit and resend of it
    /// deletes. That is everything under it (`following`) but the late MCP
    /// task results among them, which stay after it and are answered again.
    /// Absent (0) when it deletes none, and on every other role.
    #[serde(skip_serializing_if = "is_zero")]
    pub resend_deletes: u32,
    /// `user`, `assistant`, or `tool` (a late MCP task result).
    pub role: String,
    pub content: String,
    /// A reasoning model's thinking trace; empty otherwise.
    pub reasoning: String,
    pub prompt_tokens: Option<i64>,
    pub completion_tokens: Option<i64>,
    /// An agentic turn's tool calls and results as JSON text; `null` for a
    /// plain chat turn.
    pub ir_messages: Option<String>,
    /// Knowledge bases picked with `#` for this user message only.
    pub kb_refs: Vec<i64>,
    /// The retrieval that ran for this user message; `null` when none ran.
    pub context: Option<MessageContext>,
    /// A reply's model: the alias its turn asked for. `null` on user
    /// messages and on replies saved before it was recorded.
    pub model: Option<String>,
    /// The alias that actually answered, when it was not `model` (a
    /// fallback); `null` when `model` itself answered.
    pub answered_by: Option<String>,
    /// For a reply that a fallback without sight answered: who, for which
    /// model, and what went to it in the images' place. Absent otherwise.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schemars(transform = crate::openapi_ext::non_null))]
    pub images_note: Option<String>,
    /// On a reply: the MCP labels its thread or folder attached that
    /// offered the turn no tools, as the turn's `error` frames said them
    /// (`chat_frames::LabelNotice`), in the order they came. Absent when
    /// there were none.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notices: Vec<LabelNotice>,
    /// How the turn was spoken; `null` for a typed turn.
    pub voice: Option<MessageVoice>,
    /// A user message's origin: the sentence its client sent with it about
    /// where the user wrote it (`origin` of the send or the edit), which
    /// the model reads before the message's text. `null` when its client
    /// sent none, and on every other role.
    pub origin: Option<String>,
    /// On a late MCP task result (role `tool`): the task's facts. Absent
    /// otherwise.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schemars(transform = crate::openapi_ext::non_null))]
    pub task: Option<MessageTask>,
    /// When the message was written (UTC, `YYYY-MM-DD HH:MM:SS`).
    pub created_at: String,
    /// The files sent with this message.
    pub attachments: Vec<AttachmentMeta>,
    /// The calls a gated turn's reply still waits on
    /// (`POST /chat/api/threads/{id}/approvals` decides them). Absent when
    /// none wait.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schemars(transform = crate::openapi_ext::non_null))]
    pub pending_approvals: Option<Vec<ApprovalRequest>>,
    /// On a reply: how it ended, when it did not end as the model's whole
    /// answer. Absent for a whole answer, on every other role, and on
    /// replies saved before it was recorded.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schemars(transform = crate::openapi_ext::non_null))]
    pub end: Option<TurnEnd>,
    /// On a reply whose `end` is `failed` or `cut`: what went wrong, in a
    /// sentence. Absent otherwise.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schemars(transform = crate::openapi_ext::non_null))]
    pub error: Option<String>,
    /// On a `failed` reply: the code its turn's `error` frame carried
    /// (`chat_frames::ErrorFrame::code`), so a reload words it the same.
    /// Absent otherwise, and on replies saved before it was recorded.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schemars(transform = crate::openapi_ext::non_null))]
    pub error_code: Option<String>,
    /// On a `failed` reply: that frame's facts
    /// (`chat_frames::ErrorFrame::facts`). Absent where it had none.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schemars(transform = crate::openapi_ext::non_null))]
    pub error_facts: Option<crate::chat_frames::TurnErrorFacts>,
}

/// The answers given to one message ([`Message::variants`]).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Variants {
    /// Which answer this is, from 1, in the order they were written.
    pub index: u32,
    /// How many answers there are.
    pub count: u32,
    /// Their ids, in the order they were written (`ids[index - 1]` is this
    /// one).
    pub ids: Vec<i64>,
}

/// How a reply ended when it was not the model's whole answer
/// ([`Message::end`], the `done` frame's `end`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum TurnEnd {
    /// Its reader stopped it: the page's Stop, a reload or a closed page
    /// (the server cannot tell these apart), or its caller's own stop.
    Stopped,
    /// The model ran out of room: its output limit (`max_tokens`) or its
    /// context filled up (finish reason `length`).
    Length,
    /// Refused or failed before any of the answer came. Its row holds no
    /// text, `error` says why, and it is left out of what the next turn
    /// sends the model.
    Failed,
    /// The upstream's stream ended without its last event (its finish), or
    /// broke part way: a container that was killed, a dropped connection.
    /// `error` says what happened.
    Cut,
}

impl TurnEnd {
    /// The value as it is stored and sent.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Stopped => "stopped",
            Self::Length => "length",
            Self::Failed => "failed",
            Self::Cut => "cut",
        }
    }

    /// [`Self::as_str`]'s value back; `None` for anything else.
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "stopped" => Some(Self::Stopped),
            "length" => Some(Self::Length),
            "failed" => Some(Self::Failed),
            "cut" => Some(Self::Cut),
            _ => None,
        }
    }
}

/// What extraction found in an attachment (`AttachmentMeta::meta`): which
/// keys are there depends on the kind. A key a gateway version adds is kept
/// beside these, so a reader never loses it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct AttachmentFacts {
    /// The extracted text's token estimate (text, PDF, office files and
    /// transcribed audio).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens: Option<u64>,
    /// A PDF's page count.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pages: Option<u32>,
    /// A PDF's pages without a text layer, numbered from 1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub textless: Option<Vec<u32>>,
    /// A PDF's class: `text`, `scanned` or `hybrid`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(
        feature = "schema",
        schemars(extend("enum" = ["text", "scanned", "hybrid"]))
    )]
    pub class: Option<String>,
    /// An office file's or audio clip's format, as sniffed (`docx`, `wav`, ...).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<String>,
    /// How many parts an office file has.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parts: Option<u64>,
    /// A spreadsheet's sheet names.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sheets: Option<Vec<String>>,
    /// The speech-to-text alias that wrote an audio clip's transcript.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transcript_alias: Option<String>,
    /// Why an audio clip's transcription failed, until a retry succeeds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transcript_error: Option<String>,
    /// A file an image or audio tool made: the model, its parameters and
    /// times (chat-media-tools design §9).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media: Option<crate::chat_media::MediaFacts>,
    /// Any other key.
    #[serde(flatten)]
    pub other: serde_json::Map<String, serde_json::Value>,
}

/// One attachment's metadata, never its bytes.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct AttachmentMeta {
    pub id: i64,
    /// `image`, `pdf`, `text`, `audio`, ... as the upload was classified.
    pub kind: String,
    pub name: String,
    pub mime: String,
    /// Size in bytes.
    pub size: i64,
    /// A text-class PDF's choice, `text` or `images`; `null` when it does
    /// not apply or is not chosen yet.
    pub mode: Option<String>,
    /// What extraction found: pages, text-less pages, class, sheets,
    /// transcript alias or error, tokens. `{}` for an image.
    #[cfg_attr(feature = "schema", schemars(with = "AttachmentFacts"))]
    pub meta: serde_json::Value,
    /// The extracted text's token estimate; `null` when there is none.
    pub extracted_tokens: Option<i64>,
    /// Where the file came from: `upload` (the user sent it), `tool` (an
    /// image or audio tool of a turn made it) or `action` (an image card's
    /// action made it).
    #[cfg_attr(
        feature = "schema",
        schemars(extend("enum" = ["upload", "tool", "action"]))
    )]
    #[serde(default = "upload_source")]
    pub source: String,
    /// The tool call that made a `tool` file, or the card action that made
    /// an `action` file (its `act-<boot>-<n>` id, the one its stream's
    /// frames carried); absent for an upload.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(
        feature = "schema",
        schemars(transform = crate::openapi_ext::non_null)
    )]
    pub call_id: Option<String>,
    /// For a draft: why it cannot be sent to the thread's current model.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(
        feature = "schema",
        schemars(transform = crate::openapi_ext::non_null)
    )]
    pub blockers: Option<Vec<String>>,
    /// For a draft: what it becomes on the way, sent all the same (an image
    /// as a placeholder, a PDF's pages as its text) under a fallback that
    /// cannot see.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(
        feature = "schema",
        schemars(transform = crate::openapi_ext::non_null)
    )]
    pub hints: Option<Vec<String>>,
}

fn upload_source() -> String {
    crate::chat_media::SOURCE_UPLOAD.to_string()
}

/// The retrieval that ran for one user message. Excerpt `n` in the
/// `<context>` block (and `[n]` in the answer) is `excerpts[n - 1]`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct MessageContext {
    pub excerpts: Vec<ContextExcerpt>,
    /// Tokens the excerpts use, heading paths included.
    pub tokens: u64,
    /// Excerpts that ranked but did not fit the budget.
    pub dropped: u64,
    /// The budget the retrieval ran with.
    pub budget_tokens: u64,
    /// Why something was not searched, or not fully: one sentence each.
    pub notes: Vec<String>,
    /// The bases that were searched, by name.
    pub searched: Vec<String>,
    /// The bases asked for: the thread's and the message's, as they were
    /// then.
    pub kb_ids: Vec<i64>,
    /// What was searched for.
    pub query: String,
    /// How long the retrieval took.
    pub ms: f64,
}

/// One retrieved excerpt, as a user message stores it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ContextExcerpt {
    pub kb_id: i64,
    /// The base's name when it was retrieved.
    pub kb: String,
    pub file_id: i64,
    /// The file's name when it was retrieved.
    pub file: String,
    /// 1-based PDF page; `null` for other files.
    pub page: Option<i64>,
    pub chunk_id: String,
    pub heading_path: String,
    /// The chunk's text, verbatim.
    pub text: String,
    pub score: f32,
    pub tokens: u64,
    /// Byte range in the file's extracted text.
    pub span_start: i64,
    pub span_end: i64,
    /// The sha256 of the file version the chunk was cut from; empty for a
    /// context stored before it was kept.
    pub file_sha: String,
}

/// How a turn was spoken, on its message: `null` on the message for a typed
/// turn. On a user message: how it was dictated or spoken in realtime mode,
/// the speech-to-text alias that was asked and the one that answered, and
/// the audio's length. On a spoken reply: the text-to-speech alias, the
/// voice, the part that was never heard and the turn's timing.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct MessageVoice {
    /// `dictation` or `realtime`.
    pub via: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(
        feature = "schema",
        schemars(transform = crate::openapi_ext::non_null)
    )]
    pub asr: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(
        feature = "schema",
        schemars(transform = crate::openapi_ext::non_null)
    )]
    pub asr_answered_by: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(
        feature = "schema",
        schemars(transform = crate::openapi_ext::non_null)
    )]
    pub asr_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(
        feature = "schema",
        schemars(transform = crate::openapi_ext::non_null)
    )]
    pub audio_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(
        feature = "schema",
        schemars(transform = crate::openapi_ext::non_null)
    )]
    pub tts: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(
        feature = "schema",
        schemars(transform = crate::openapi_ext::non_null)
    )]
    pub tts_answered_by: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(
        feature = "schema",
        schemars(transform = crate::openapi_ext::non_null)
    )]
    pub voice: Option<String>,
    /// The reply's text after the heard part, shown behind a "not heard"
    /// marker. Not in `content`, so the model never sees it.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(
        feature = "schema",
        schemars(transform = crate::openapi_ext::non_null)
    )]
    pub unheard: Option<String>,
    /// On a user message: `audio` when the chat model heard the turn;
    /// absent on the transcript path.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(
        feature = "schema",
        schemars(transform = crate::openapi_ext::non_null)
    )]
    pub input: Option<InputPath>,
    /// On a user message the model heard: why its transcription failed.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(
        feature = "schema",
        schemars(transform = crate::openapi_ext::non_null)
    )]
    pub transcript_error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(
        feature = "schema",
        schemars(transform = crate::openapi_ext::non_null)
    )]
    pub timing: Option<VoiceTiming>,
}

/// How a voice turn's words reached the chat model.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[non_exhaustive]
pub enum InputPath {
    /// The model heard the turn's audio.
    Audio,
    /// The model read the speech-to-text transcript.
    Transcript,
    /// A value this build does not know (a newer gateway's), as sent.
    #[serde(untagged)]
    #[cfg_attr(feature = "schema", schemars(skip))]
    Unknown(String),
}

impl InputPath {
    /// The value as the wire spells it.
    pub fn as_str(&self) -> &str {
        match self {
            Self::Audio => "audio",
            Self::Transcript => "transcript",
            Self::Unknown(s) => s,
        }
    }
}

/// What a reader that finds no value holds: an empty unknown value.
impl Default for InputPath {
    fn default() -> Self {
        Self::Unknown(String::new())
    }
}

/// A spoken reply's timing: each stage measured from the one before,
/// `to_first_audio_ms` their sum from the end of speech, `cold` the stages
/// that loaded during the turn.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct VoiceTiming {
    pub response_id: Option<String>,
    pub message_id: Option<i64>,
    pub end_of_turn_ms: Option<u64>,
    pub asr_ms: Option<u64>,
    pub first_token_ms: Option<u64>,
    /// How long the chat model reasoned before its first token (part of
    /// `first_token_ms`); absent when it did not reason.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(
        feature = "schema",
        schemars(transform = crate::openapi_ext::non_null)
    )]
    pub reasoning_ms: Option<u64>,
    pub first_clause_ms: Option<u64>,
    pub first_audio_ms: Option<u64>,
    pub total_ms: Option<u64>,
    pub to_first_audio_ms: Option<u64>,
    /// The stages that loaded during the turn.
    pub cold: Vec<String>,
    /// `announcement` when the first clause said was an announcement of a
    /// skipped block.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(
        feature = "schema",
        schemars(transform = crate::openapi_ext::non_null)
    )]
    pub first_clause: Option<String>,
    pub models: VoiceModels,
    /// How the turn reached the chat model; absent with audio input off.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(
        feature = "schema",
        schemars(transform = crate::openapi_ext::non_null)
    )]
    pub input: Option<InputPath>,
    /// Why the transcript went where audio input is on.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(
        feature = "schema",
        schemars(transform = crate::openapi_ext::non_null)
    )]
    pub input_why: Option<String>,
    /// How long the first output was held for the turn's transcript; absent
    /// on the transcript path.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(
        feature = "schema",
        schemars(transform = crate::openapi_ext::non_null)
    )]
    pub transcript_wait_ms: Option<u64>,
}

/// The models one spoken turn went through.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct VoiceModels {
    pub asr: Option<ServedModel>,
    pub chat: Option<ServedModel>,
    pub tts: Option<ServedModel>,
}

/// An alias a stage asked for, the one that answered when it was another,
/// and (for the text-to-speech stage) the voice.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ServedModel {
    pub alias: String,
    pub answered_by: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(
        feature = "schema",
        schemars(transform = crate::openapi_ext::non_null)
    )]
    pub voice: Option<String>,
}

// ---------------------------------------------------------------------------
// Search
// ---------------------------------------------------------------------------

/// `GET /chat/api/search`'s answer: one page of matching threads.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct SearchPage {
    /// How many threads match in all.
    pub total_threads: i64,
    /// This page's threads, best match first.
    pub threads: Vec<SearchThread>,
    /// The `offset` of the next page; `null` on the last.
    pub next_offset: Option<i64>,
}

/// A thread with matches.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct SearchThread {
    pub thread_id: i64,
    pub title: String,
    /// `null` for a thread in no folder, and for one in a folder the
    /// caller cannot see.
    pub folder_id: Option<i64>,
    pub archived: bool,
    pub updated_at: String,
    /// How many places in the thread match.
    pub match_count: i64,
    /// The best matches, up to three.
    pub hits: Vec<SearchHit>,
}

/// One place that matches.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct SearchHit {
    /// `t` the title, `m` a message, `a` an attachment's name.
    pub kind: String,
    /// The message, for kind `m`.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schemars(transform = crate::openapi_ext::non_null))]
    pub message_id: Option<i64>,
    /// The message's role, for kind `m`.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schemars(transform = crate::openapi_ext::non_null))]
    pub role: Option<String>,
    /// The text around the match, with the match between U+E000 and U+E001
    /// (private-use characters; escape the text before turning them into
    /// markup).
    pub snippet: String,
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_settings_patch_tells_absent_from_null() {
        let p: SettingsPatch =
            serde_json::from_value(json!({"temperature": null, "top_k": 4, "voice": null}))
                .unwrap();
        assert_eq!(p.temperature, Some(None));
        assert_eq!(p.top_k, Some(Some(4)));
        assert_eq!(p.voice, Some(serde_json::Value::Null));
        assert_eq!(p.seed, None);
        assert_eq!(
            serde_json::to_value(&p).unwrap(),
            json!({"temperature": null, "top_k": 4, "voice": null})
        );
    }

    #[test]
    fn an_unknown_input_path_is_kept_as_sent() {
        let v: MessageVoice =
            serde_json::from_value(json!({"via": "realtime", "input": "x"})).unwrap();
        assert_eq!(v.input, Some(InputPath::Unknown("x".into())));
        assert_eq!(serde_json::to_value(&v).unwrap()["input"], "x");
    }
}
