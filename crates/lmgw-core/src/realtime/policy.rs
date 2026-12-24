//! A session's key policy (realtime design §10.2, §10.3).
//!
//! Scope and budget are checked with the session's key **before the 101**
//! for every alias the session starts with — chat, ASR and TTS — and again
//! whenever a `session.update` changes one ([`check`]). Every model call —
//! each chat stream, each ASR call, a response's first TTS call — is
//! checked again with [`check_call`], which also counts it against the
//! key's per-minute limits: rate limits count model calls, not the session,
//! while the session's one concurrency slot is held by the session itself
//! (§10.3). A refusal writes its `request_logs` row like any other, because
//! a refusal is traffic.
//!
//! Every row says `realtime` (`ClientProto::Realtime`, §11), like the
//! session's model calls.

use crate::error::GatewayError;
use crate::ingress::ClientProto;
use crate::proxy::RequestCtx;
use crate::state::SharedState;
use crate::telemetry::RequestClass;

use super::asr::{AsrResolution, AsrVia};
use super::resolve::{ChatResolution, Via};
use super::tts::{TtsResolution, TtsVia};

/// How a refusal names a model an owner's setting chose that the key may not
/// use: not by its name (usage-analytics design §4.2: a key is told no name
/// it may not ask for).
pub(crate) const OUTSIDE_SCOPE: &str = "a model outside this key's scope";

/// What chose the chat alias when the client did not name it: the words a
/// scope refusal says instead of its name ([`unnamed`]). `None`: the client
/// named it (§5.1 rule 3).
pub(crate) fn chat_chosen_by(r: &ChatResolution) -> Option<String> {
    match r.via {
        Via::Alias => None,
        Via::ModelMap => {
            Some("the realtime model the setting realtime.model_map maps this name to".into())
        }
        Via::RealtimeName | Via::Default => {
            Some("the default realtime model (the setting realtime.default_model)".into())
        }
    }
}

/// [`chat_chosen_by`] for the ASR alias (§5.2).
pub(crate) fn asr_chosen_by(r: &AsrResolution) -> Option<String> {
    match r.via {
        AsrVia::Alias => None,
        AsrVia::ModelMap => {
            Some("the speech-to-text model the setting realtime.model_map maps this name to".into())
        }
        AsrVia::Default(Some(setting)) => Some(format!(
            "the default speech-to-text model (the setting {setting})"
        )),
        AsrVia::Default(None) => Some("the default speech-to-text model".into()),
    }
}

/// [`chat_chosen_by`] for the TTS alias (§5.3).
pub(crate) fn tts_chosen_by(r: &TtsResolution) -> Option<String> {
    match r.via {
        TtsVia::Session => None,
        TtsVia::Setting => {
            Some("the default text-to-speech model (the setting realtime.tts_alias)".into())
        }
    }
}

/// `e`, a refusal of an alias, as the session's client is told it: a scope
/// refusal of an alias the owner's settings chose (`chosen_by`, from
/// [`chat_chosen_by`] and its siblings) says what chose it, not its name, so
/// a key learns no name of a model outside its scope. Its `request_logs` row,
/// written by the check, still names the alias for the owner. Every other
/// refusal, and one of a name the client sent, as it is.
pub(crate) fn unnamed(e: GatewayError, chosen_by: Option<String>) -> GatewayError {
    match (e, chosen_by) {
        (GatewayError::KeyScope { key, .. }, Some(what)) => GatewayError::Refused {
            status: 403,
            code: "key_scope",
            message: format!("{key} is not allowed to use {what}: it is outside this key's scope"),
        },
        (e, _) => e,
    }
}

/// The aliases a session must be allowed to use before it opens (§10.2),
/// with the request class each is logged under: the chat alias, and the ASR
/// and TTS aliases (`RequestClass::Audio`); and, for one the client did not
/// name, what chose it ([`unnamed`]).
pub(crate) fn session_aliases<'a>(
    chat: &'a ChatResolution,
    asr: &'a AsrResolution,
    tts: &'a TtsResolution,
) -> Vec<(&'a str, RequestClass, Option<String>)> {
    let chat = chat
        .alias
        .as_deref()
        .map(|a| (a, RequestClass::Chat, chat_chosen_by(chat)));
    let asr = asr
        .alias
        .as_deref()
        .map(|a| (a, RequestClass::Audio, asr_chosen_by(asr)));
    let tts = tts
        .alias
        .as_deref()
        .map(|a| (a, RequestClass::Audio, tts_chosen_by(tts)));
    chat.into_iter().chain(asr).chain(tts).collect()
}

/// Scope + budget for one alias with the session's key.
pub(crate) async fn check(
    state: &SharedState,
    ctx: &RequestCtx,
    alias: &str,
    class: RequestClass,
) -> Result<(), GatewayError> {
    crate::proxy::policy_checked(state, ClientProto::Realtime, ctx, alias, class).await
}

/// The per-model-call check (§10.3): scope and budget as [`check`], and the
/// call counted against the key's requests/minute and tokens/minute — never
/// against its concurrency, whose slot the session already holds.
pub(crate) async fn check_call(
    state: &SharedState,
    ctx: &RequestCtx,
    alias: &str,
    class: RequestClass,
) -> Result<(), GatewayError> {
    crate::proxy::policy_checked_call(state, ClientProto::Realtime, ctx, alias, class).await
}

/// [`check`] for every alias of [`session_aliases`], first refusal wins,
/// said without the name of an alias the client did not name ([`unnamed`]).
pub(crate) async fn check_session(
    state: &SharedState,
    ctx: &RequestCtx,
    chat: &ChatResolution,
    asr: &AsrResolution,
    tts: &TtsResolution,
) -> Result<(), GatewayError> {
    for (alias, class, chosen_by) in session_aliases(chat, asr, tts) {
        check(state, ctx, alias, class)
            .await
            .map_err(|e| unnamed(e, chosen_by))?;
    }
    Ok(())
}
