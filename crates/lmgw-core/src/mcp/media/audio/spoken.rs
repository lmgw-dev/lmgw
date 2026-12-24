//! What `audio__speak` made of its clauses: who spoke them, and the one file
//! they become.
//!
//! A response's clauses are spoken on one route until a clause is handed
//! to the route's fallback (`proxy::synthesize::hand_on`), which speaks it
//! and every clause after it: a text can be spoken by the model asked for
//! and then by its fallback, at another sample rate. The file is at the
//! first clause's rate, a clause at another one resampled to it, and the
//! result names each model with the clauses it spoke.

use bytes::Bytes;

use crate::realtime::audio::{pcm, resample};

/// The models that spoke a text, in order, each with how many clauses it
/// spoke in a row.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(super) struct Speakers(Vec<(String, usize)>);

impl Speakers {
    /// One more clause, spoken by `by`.
    pub(super) fn spoke(&mut self, by: &str) {
        match self.0.last_mut() {
            Some((name, n)) if name == by => *n += 1,
            _ => self.0.push((by.to_string(), 1)),
        }
    }

    /// The model that spoke the last clause, when it is not `alias`: what
    /// the result's `answered_by` names.
    pub(super) fn answered_by(&self, alias: &str) -> Option<String> {
        self.0
            .last()
            .map(|(name, _)| name.clone())
            .filter(|name| name != alias)
    }

    /// The name the file is called after: the one model that spoke it, or
    /// `alias` when more than one did.
    pub(super) fn file_model<'a>(&'a self, alias: &'a str) -> &'a str {
        match self.0.as_slice() {
            [(only, _)] => only,
            _ => alias,
        }
    }

    /// Who spoke, for the result's text: "with B, the fallback for A", or,
    /// when the text was handed on mid-way, "with A (clauses 1–2), then B,
    /// the fallback for A (clauses 3–5)".
    pub(super) fn line(&self, alias: &str) -> String {
        let named = |name: &str| match name == alias {
            true => name.to_string(),
            false => format!("{name}, the fallback for {alias}"),
        };
        if let [(only, _)] = self.0.as_slice() {
            return format!("with {}", named(only));
        }
        let mut from = 1;
        let parts: Vec<String> = self
            .0
            .iter()
            .map(|(name, n)| {
                let to = from + n - 1;
                let which = match *n {
                    1 => format!("clause {from}"),
                    _ => format!("clauses {from}–{to}"),
                };
                from = to + 1;
                format!("{} ({which})", named(name))
            })
            .collect();
        format!("with {}", parts.join(", then "))
    }
}

/// The clauses' WAVs as one file, at the first clause's rate: a clause at
/// another rate (another model's, after a hand-over) is resampled to it.
pub(super) fn join_wavs(wavs: &[Bytes]) -> Result<Vec<u8>, String> {
    let mut samples: Vec<f32> = Vec::new();
    let mut rate = None;
    for w in wavs {
        let wav = pcm::parse_wav(w).map_err(|e| format!("a clause's audio is unreadable: {e}"))?;
        let to = *rate.get_or_insert(wav.rate);
        if wav.rate == to {
            samples.extend(wav.samples);
            continue;
        }
        // The exact length the conversion makes: the clause's own bound.
        let exact = (wav.samples.len() as u128 * u128::from(to)).div_ceil(u128::from(wav.rate));
        let exact = usize::try_from(exact).unwrap_or(usize::MAX);
        let out = resample::resample(&wav.samples, wav.rate, to, exact)
            .map_err(|e| format!("resampling a clause from {} to {to} Hz: {e}", wav.rate))?;
        samples.extend(out);
    }
    let rate = rate.ok_or("no audio came back")?;
    pcm::write_wav_pcm16_mono(&pcm::f32_to_pcm16(&samples), rate).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clauses_join_into_one_file_at_the_first_clause_s_rate() {
        let a = pcm::write_wav_pcm16_mono(&[0; 2400], 24_000).unwrap();
        let b = pcm::write_wav_pcm16_mono(&[0; 4800], 24_000).unwrap();
        let joined = join_wavs(&[Bytes::from(a), Bytes::from(b)]).unwrap();
        assert_eq!(pcm::wav_duration_ms(&joined).unwrap(), 300);
        // 100 ms at 16 kHz, resampled to 24 kHz: 400 ms in all.
        let c = pcm::write_wav_pcm16_mono(&[0; 1600], 16_000).unwrap();
        let mixed = join_wavs(&[Bytes::from(joined), Bytes::from(c)]).unwrap();
        assert_eq!(pcm::parse_wav(&mixed).unwrap().rate, 24_000);
        assert_eq!(pcm::wav_duration_ms(&mixed).unwrap(), 400);
    }

    #[test]
    fn the_speakers_are_named_with_their_clauses() {
        let mut s = Speakers::default();
        s.spoke("a");
        assert_eq!(s.line("a"), "with a");
        assert_eq!(s.answered_by("a"), None);
        s.spoke("a");
        s.spoke("f");
        s.spoke("f");
        s.spoke("f");
        assert_eq!(
            s.line("a"),
            "with a (clauses 1–2), then f, the fallback for a (clauses 3–5)"
        );
        assert_eq!(s.answered_by("a").as_deref(), Some("f"));
        assert_eq!(s.file_model("a"), "a");
        let mut only = Speakers::default();
        only.spoke("f");
        assert_eq!(only.line("a"), "with f, the fallback for a");
        assert_eq!(only.file_model("a"), "f");
    }
}
