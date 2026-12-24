//! A Chat thread's sampling parameters: `top_p`, `top_k`, `min_p`,
//! `repeat_penalty`, the two penalties, `seed` and `stop`, kept with the
//! thread and sent with every turn on top of the alias's own defaults, like
//! `temperature` and `max_tokens`.
//!
//! The Chat never sends a parameter the route cannot take ([`split`]): the
//! thread's own choice that the route refuses is reported with the turn
//! rather than sent to be silently dropped — or worse, rejected — upstream.
//! An API client's request is not filtered; this is Chat-only.

use crate::config::{Protocol, Route};
use crate::ir::Params;
use crate::store::ChatThread;

/// The thread's sampling choices as request params; everything else unset.
pub(super) fn params_of(t: &ChatThread) -> Params {
    Params {
        temperature: t.temperature,
        top_p: t.top_p,
        top_k: t.top_k.and_then(|k| u32::try_from(k).ok()),
        min_p: t.min_p,
        repeat_penalty: t.repeat_penalty,
        presence_penalty: t.presence_penalty,
        frequency_penalty: t.frequency_penalty,
        seed: t.seed,
        stop: t.stop.clone(),
        ..Default::default()
    }
}

/// Normalise and check a thread's sampling values before they are stored: a
/// blank stop sequence is no sequence, and every number must be one the
/// samplers accept — refused by name, nothing half-applied.
pub(super) fn check(t: &mut ChatThread) -> Result<(), String> {
    t.stop.retain(|s| !s.is_empty());
    let unit = |name: &str, v: Option<f64>| match v {
        Some(x) if !(0.0..=1.0).contains(&x) => {
            let what = match name {
                "top_p" => "Top-p",
                _ => "Min-p",
            };
            Err(format!("{what} ({name}) is a number from 0 to 1, not {x}"))
        }
        _ => Ok(()),
    };
    unit("top_p", t.top_p)?;
    unit("min_p", t.min_p)?;
    if let Some(k) = t.top_k {
        if !(0..=i64::from(u32::MAX)).contains(&k) {
            return Err(format!(
                "Top-k (top_k) is a whole number from 0 to {}, not {k}",
                u32::MAX
            ));
        }
    }
    if let Some(r) = t.repeat_penalty.filter(|r| *r <= 0.0 || r.is_nan()) {
        return Err(format!(
            "The repeat penalty (repeat_penalty) is a number above 0, not {r}"
        ));
    }
    for (name, v) in [
        ("presence_penalty", t.presence_penalty),
        ("frequency_penalty", t.frequency_penalty),
    ] {
        if let Some(x) = v.filter(|x| !(-2.0..=2.0).contains(x)) {
            let what = match name {
                "presence_penalty" => "The presence penalty",
                _ => "The frequency penalty",
            };
            return Err(format!("{what} ({name}) is a number from -2 to 2, not {x}"));
        }
    }
    Ok(())
}

/// Split the thread's own params into what `route` takes and the names of
/// what it does not, by the egress's own table
/// ([`crate::egress::sampling`]): llama-server and OpenAI-compatible
/// providers take all of them; the OpenAI platform no `top_k`, `min_p` or
/// `repeat_penalty`; Anthropic `temperature`, `top_p`, `top_k` and `stop`
/// and nothing else; Gemini those and `seed`. Only fields the thread set are
/// reported, in a fixed order; `max_tokens` and `reasoning` are not sampling
/// and pass through untouched.
pub(super) fn split(params: &Params, route: &Route) -> (Params, Vec<&'static str>) {
    split_for(params, route.upstream.protocol)
}

/// [`split`] on the one fact it reads.
fn split_for(params: &Params, protocol: Protocol) -> (Params, Vec<&'static str>) {
    crate::egress::sampling::split(params, protocol)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all() -> Params {
        Params {
            temperature: Some(0.5),
            top_p: Some(0.9),
            top_k: Some(40),
            min_p: Some(0.05),
            repeat_penalty: Some(1.1),
            presence_penalty: Some(0.1),
            frequency_penalty: Some(0.2),
            seed: Some(7),
            stop: vec!["END".into()],
            ..Default::default()
        }
    }

    #[test]
    fn llama_server_takes_everything() {
        let (sent, ignored) = split_for(&all(), Protocol::LlamaCpp);
        assert_eq!(sent, all());
        assert!(ignored.is_empty());
    }

    /// A compatible row's egress writes the llama samplers, so the Chat sends
    /// them; the OpenAI platform's leaves them out.
    #[test]
    fn a_compatible_row_takes_everything_the_platform_no_llama_samplers() {
        let (sent, ignored) = split_for(&all(), Protocol::OpenaiCompatible);
        assert_eq!(sent, all());
        assert!(ignored.is_empty());
        let (sent, ignored) = split_for(&all(), Protocol::Openai);
        assert_eq!(ignored, ["top_k", "min_p", "repeat_penalty"]);
        assert_eq!(sent.top_k, None);
        assert_eq!(sent.min_p, None);
        assert_eq!(sent.repeat_penalty, None);
        assert_eq!(sent.presence_penalty, Some(0.1));
        assert_eq!(sent.seed, Some(7));
        assert_eq!(sent.stop, ["END"]);
    }

    #[test]
    fn anthropic_takes_top_k_and_stop_but_no_penalties_or_seed() {
        let (sent, ignored) = split_for(&all(), Protocol::Anthropic);
        assert_eq!(
            ignored,
            [
                "min_p",
                "repeat_penalty",
                "presence_penalty",
                "frequency_penalty",
                "seed"
            ]
        );
        assert_eq!(sent.top_k, Some(40));
        assert_eq!(sent.top_p, Some(0.9));
        assert_eq!(sent.stop, ["END"]);
    }

    #[test]
    fn gemini_takes_seed_and_top_k() {
        let (sent, ignored) = split_for(&all(), Protocol::Gemini);
        assert_eq!(
            ignored,
            [
                "min_p",
                "repeat_penalty",
                "presence_penalty",
                "frequency_penalty"
            ]
        );
        assert_eq!(sent.seed, Some(7));
        assert_eq!(sent.top_k, Some(40));
    }

    #[test]
    fn unset_params_are_never_reported() {
        let (_, ignored) = split_for(&Params::default(), Protocol::Anthropic);
        assert!(ignored.is_empty());
    }

    /// A setter that puts one sampling field out of range, and the name the refusal must carry.
    type BadValue = (fn(&mut ChatThread), &'static str);

    fn thread() -> ChatThread {
        ChatThread::default()
    }

    #[test]
    fn check_refuses_out_of_range_values_by_name() {
        let cases: [BadValue; 6] = [
            (|t| t.top_p = Some(1.5), "top_p"),
            (|t| t.min_p = Some(-0.1), "min_p"),
            (|t| t.top_k = Some(-1), "top_k"),
            (|t| t.repeat_penalty = Some(0.0), "repeat_penalty"),
            (|t| t.presence_penalty = Some(2.5), "presence_penalty"),
            (|t| t.frequency_penalty = Some(-3.0), "frequency_penalty"),
        ];
        for (set, name) in cases {
            let mut t = thread();
            set(&mut t);
            let err = check(&mut t).unwrap_err();
            assert!(err.contains(&format!("({name})")), "{err}");
        }
    }

    #[test]
    fn check_accepts_the_edges_and_drops_blank_stops() {
        let mut t = thread();
        t.top_p = Some(1.0);
        t.min_p = Some(0.0);
        t.top_k = Some(0);
        t.presence_penalty = Some(-2.0);
        t.frequency_penalty = Some(2.0);
        t.stop = vec!["a".into(), String::new()];
        assert!(check(&mut t).is_ok());
        assert_eq!(t.stop, ["a"]);
    }
}
