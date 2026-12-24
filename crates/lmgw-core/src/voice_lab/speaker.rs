//! Who spoke a round's candidates, read from the speech route after each one
//! is spoken: a candidate whose cloud upstream could not be reached or ran
//! out of quota is spoken by the alias's fallback, which then speaks the
//! rest of the round (`proxy::synthesize::hand_on`). The round names the
//! model that spoke its first candidate; a later candidate spoken by another
//! names it itself ([`VoiceCandidate::spoken_by`](lmgw_api_types::voice_lab::VoiceCandidate::spoken_by)).

use lmgw_api_types::voice_lab::{VoiceRound, VoiceSpeaker};

use super::facts;
use crate::proxy::synthesize::{seeds_voice, sends_seed, Synthesis};
use crate::state::SharedState;

/// The model a candidate was spoken by, and what it means for the round.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Speaker {
    pub(super) answered_by: String,
    pub(super) fallback_reason: Option<String>,
    pub(super) upstream: String,
    pub(super) upstream_model: String,
    /// The seed a candidate is sent reaches its model.
    pub(super) seeds_sent: bool,
}

impl Speaker {
    /// Who `syn` speaks with now, for a round on `alias`.
    pub(super) fn of(syn: &Synthesis, alias: &str) -> Self {
        let seeds_sent = syn.speech().is_some_and(|(row, s)| {
            sends_seed(
                s.profile.reads_seed,
                seeds_voice(&s.profile),
                row.default_request_options.contains_key("seed"),
                true,
            )
        });
        Self {
            answered_by: syn.fallback().unwrap_or(alias).to_string(),
            fallback_reason: syn.fallback_reason().map(|r| r.as_str().to_string()),
            upstream: syn.answering_route().upstream.name.clone(),
            upstream_model: syn.answering_route().upstream_model.clone(),
            seeds_sent,
        }
    }

    /// Whether `round` names this speaker as its own.
    pub(super) fn is_rounds(&self, round: &VoiceRound) -> bool {
        self.answered_by == round.answered_by
            && self.upstream == round.upstream
            && self.upstream_model == round.upstream_model
    }

    /// The round's facts about its speaker, from this one and `syn`'s row:
    /// its name, why it answered, where, the row and its licence, the seed
    /// and the language note.
    pub(super) async fn fill(
        &self,
        state: &SharedState,
        syn: &Synthesis,
        round: &mut VoiceRound,
        voice: Option<&str>,
    ) {
        let speech = syn.speech();
        round.answered_by = self.answered_by.clone();
        round.fallback_reason = self.fallback_reason.clone();
        round.upstream = self.upstream.clone();
        round.upstream_model = self.upstream_model.clone();
        round.row = speech.map(|(row, s)| facts::row_ref(row, &s.profile));
        round.licence = match speech {
            Some((row, _)) => facts::row_licence(state, row).await,
            None => None,
        };
        round.seeds_sent = self.seeds_sent;
        let by = &self.answered_by;
        round.language_note = round.language.as_deref().and_then(|code| match speech {
            Some((_, s)) => crate::audio::language::tts_fit(code, &s.profile, voice)
                .note
                .map(|n| format!("{by} {n}")),
            None => Some(format!(
                "{by} is a cloud model: lmgw sends it no language, it reads the text as written"
            )),
        });
    }

    /// A candidate's own record of this speaker, its text as it was sent
    /// (`None`: as the round asked).
    pub(super) async fn candidate(
        &self,
        state: &SharedState,
        syn: &Synthesis,
        sent_text: Option<String>,
    ) -> VoiceSpeaker {
        let speech = syn.speech();
        VoiceSpeaker {
            answered_by: self.answered_by.clone(),
            fallback_reason: self.fallback_reason.clone(),
            upstream: self.upstream.clone(),
            upstream_model: self.upstream_model.clone(),
            row: speech.map(|(row, s)| facts::row_ref(row, &s.profile)),
            licence: match speech {
                Some((row, _)) => facts::row_licence(state, row).await,
                None => None,
            },
            sent_text,
        }
    }
}
