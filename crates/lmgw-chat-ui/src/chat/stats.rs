//! The stats row of a reply, from the gateway's `Timings`: the `stats` frame
//! while it streams, and the `timings` of its `done`.

use std::time::Duration;

use leptos::prelude::*;
use lmgw_api_types::chat_frames::Timings;

use super::Stats;

/// The reasoning card's summary words: `Some(ms)` thinking so far while the
/// reply streams with no answer yet, `took` once the page measured it, else
/// a stored reply's plain "Reasoning" (it has no duration).
pub(super) fn think_words(thinking_for: Option<f64>, took: Option<f64>) -> String {
    let secs = |ms: f64| (ms / 1000.0).round().max(0.0) as u64;
    match (thinking_for, took) {
        (Some(ms), _) => format!("Thinking… {} s", secs(ms)),
        (None, Some(ms)) => format!("Thought for {} s", secs(ms).max(1)),
        (None, None) => "Reasoning".to_string(),
    }
}

/// The reasoning card's summary ([`think_words`]): a counter that ticks once
/// a second while the model thinks, the time it took after.
#[component]
pub(super) fn ThinkLabel(
    streaming: RwSignal<bool>,
    #[prop(into)] answered: Signal<bool>,
    start: RwSignal<Option<f64>>,
    took: RwSignal<Option<f64>>,
) -> impl IntoView {
    let now = RwSignal::new(js_sys::Date::now());
    let thinking = Memo::new(move |_| streaming.get() && !answered.get() && took.get().is_none());
    let tick = StoredValue::new(None::<IntervalHandle>);
    let stop = move || {
        if let Some(h) = tick.try_get_value().flatten() {
            h.clear();
            tick.try_set_value(None);
        }
    };
    Effect::new(move |_| {
        stop();
        if thinking.get() {
            now.set(js_sys::Date::now());
            if let Ok(h) = set_interval_with_handle(
                move || now.set(js_sys::Date::now()),
                Duration::from_secs(1),
            ) {
                tick.set_value(Some(h));
            }
        }
    });
    on_cleanup(stop);
    move || {
        let so_far = thinking
            .get()
            .then(|| start.get().map_or(0.0, |t| now.get() - t));
        think_words(so_far, took.get())
    }
}

/// A count the page holds as `i64`.
fn count(n: u64) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}

impl Stats {
    /// Map a llama.cpp `timings` block (cache_n prompt tokens were KV-reused;
    /// full prompt = processed + cached). First-token decode rates are noise.
    pub(crate) fn from_timings(t: &Timings, ctx_max: Option<i64>) -> Stats {
        let cached = t.cache_n.map_or(0, count);
        let predicted_n = count(t.predicted_n);
        Stats {
            server: true,
            ctx_max,
            prefill: t.prompt_per_second,
            tps: if predicted_n >= 2 {
                t.predicted_per_second
            } else {
                None
            },
            prompt_tokens: Some(count(t.prompt_n) + cached),
            completion_tokens: Some(predicted_n),
            cached: (cached > 0).then_some(cached),
            draft_n: t.draft_n.map(count).filter(|n| *n > 0),
            draft_accepted: t.draft_n_accepted.map(count),
            ..Default::default()
        }
    }
}

/// A context size as context sizes are quoted (K = 1 024 tokens): the used
/// part under 1 000 tokens as a whole number, else one decimal and " K",
/// from 1 024 K one decimal and " M"; `whole` gives a whole number of K or
/// M when it is one (the maximum: "16 K").
pub(super) fn ctx_figure(n: i64, whole: bool) -> String {
    const K: f64 = 1024.0;
    let n = n.max(0) as f64;
    let (v, unit) = if n >= K * K {
        (n / (K * K), "M")
    } else if n >= 1000.0 {
        (n / K, "K")
    } else {
        return format!("{n:.0}");
    };
    if whole && (v - v.round()).abs() < 1e-9 {
        format!("{v:.0}\u{202F}{unit}")
    } else {
        format!("{v:.1}\u{202F}{unit}")
    }
}

/// How full the context is, for its colour: from 80 % a warning, at 100 %
/// full.
pub(super) fn ctx_level(used: i64, max: i64) -> &'static str {
    if max <= 0 {
        ""
    } else if used >= max {
        "full"
    } else if used * 5 >= max * 4 {
        "warn"
    } else {
        ""
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_reasoning_card_says_how_long_it_thought() {
        assert_eq!(think_words(Some(12_400.0), None), "Thinking… 12 s");
        assert_eq!(think_words(Some(0.0), None), "Thinking… 0 s");
        assert_eq!(think_words(None, Some(38_200.0)), "Thought for 38 s");
        assert_eq!(think_words(None, Some(200.0)), "Thought for 1 s");
        assert_eq!(think_words(None, None), "Reasoning");
    }

    fn timings() -> Timings {
        Timings {
            prompt_n: 20,
            prompt_ms: Some(40.0),
            prompt_per_second: Some(500.0),
            predicted_n: 30,
            predicted_ms: Some(600.0),
            predicted_per_second: Some(50.0),
            cache_n: Some(100),
            draft_n: Some(10),
            draft_n_accepted: Some(7),
        }
    }

    #[test]
    fn the_row_counts_the_cache_in_the_prompt() {
        let s = Stats::from_timings(&timings(), Some(8192));
        assert_eq!(
            (s.prompt_tokens, s.completion_tokens, s.cached, s.ctx_max),
            (Some(120), Some(30), Some(100), Some(8192))
        );
        assert_eq!((s.prefill, s.tps), (Some(500.0), Some(50.0)));
        assert_eq!((s.draft_n, s.draft_accepted), (Some(10), Some(7)));
        assert!(s.server && !s.live);
    }

    #[test]
    fn the_first_token_has_no_decode_rate_and_nothing_cached_or_drafted_is_left_out() {
        let t = Timings {
            predicted_n: 1,
            cache_n: None,
            draft_n: Some(0),
            draft_n_accepted: None,
            ..timings()
        };
        let s = Stats::from_timings(&t, None);
        assert_eq!(
            (s.tps, s.cached, s.draft_n, s.draft_accepted),
            (None, None, None, None)
        );
        assert_eq!(s.prompt_tokens, Some(20));
    }

    #[test]
    fn an_absent_rate_shows_no_rate() {
        // A rate llama.cpp gave no number for is left out of the frame; an
        // older stored one reads `null` the same.
        let sent = serde_json::json!({
            "prompt_n": 20, "prompt_ms": 40.0, "prompt_per_second": null,
            "predicted_n": 30, "predicted_ms": 600.0, "predicted_per_second": null
        });
        let t: Timings = serde_json::from_value(sent).expect("a null rate reads");
        let s = Stats::from_timings(&t, None);
        assert_eq!((s.prefill, s.tps), (None, None));
        assert_eq!((s.prompt_tokens, s.completion_tokens), (Some(20), Some(30)));
    }

    #[test]
    fn the_context_is_quoted_in_k_of_1024_tokens() {
        assert_eq!(ctx_figure(16_384, false), "16.0\u{202F}K");
        assert_eq!(ctx_figure(16_384, true), "16\u{202F}K");
        assert_eq!(ctx_figure(999, false), "999");
        assert_eq!(ctx_figure(8_400, false), "8.2\u{202F}K");
        assert_eq!(ctx_figure(131_072, true), "128\u{202F}K");
        assert_eq!(ctx_figure(1_048_576, true), "1\u{202F}M");
        assert_eq!(ctx_figure(40_000, true), "39.1\u{202F}K");
        assert_eq!(ctx_level(8_192, 16_384), "");
        assert_eq!(ctx_level(13_108, 16_384), "warn");
        assert_eq!(ctx_level(16_384, 16_384), "full");
    }
}
