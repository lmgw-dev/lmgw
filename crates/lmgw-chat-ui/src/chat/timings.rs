//! The timings line under a reply, in the app's number format: figures
//! grouped by thousands ("1 645 ms"), a rate to the precision it is read at
//! ("464 tok/s", "38.2 tok/s", "4.25 tok/s"), and every figure with its unit
//! as one part the line never breaks inside (the parts are drawn as their
//! own boxes, `.stats-row .stat`).

use super::Stats;
use lmgw_ui_kit::fmt::{grouped, rate};

/// The line's parts, in order: time to first token, total, the rate, the
/// prefill rate, cached tokens, the drafter's acceptance. `~` marks a rate
/// the page measured itself (no server timings).
pub(super) fn parts(s: &Stats) -> Vec<String> {
    let tilde = if s.server { "" } else { "~" };
    let mut parts: Vec<String> = Vec::new();
    if let Some(v) = s.ttft_ms {
        parts.push(format!("ttft {} ms", whole(v)));
    }
    if let Some(v) = s.total_ms {
        parts.push(format!("total {} s", seconds(v / 1000.0)));
    }
    if let Some(v) = s.tps {
        parts.push(format!("{tilde}{} tok/s", rate(v)));
    }
    if let Some(v) = s.prefill {
        parts.push(format!("prefill {tilde}{} tok/s", rate(v)));
    }
    if let Some(v) = s.cached {
        parts.push(format!("{} cached", grouped(v.max(0) as u64)));
    }
    if let (Some(n), Some(a)) = (s.draft_n, s.draft_accepted) {
        if n > 0 {
            parts.push(format!("spec {:.0}%", a as f64 / n as f64 * 100.0));
        }
    }
    parts
}

/// A figure rounded to a whole, grouped.
fn whole(v: f64) -> String {
    grouped(v.round().max(0.0) as u64)
}

/// Seconds with one decimal, the whole part grouped ("1 234.5").
fn seconds(v: f64) -> String {
    let tenths = (v.max(0.0) * 10.0).round() as u64;
    format!("{}.{}", grouped(tenths / 10), tenths % 10)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn figures_are_grouped_and_rates_read_at_their_precision() {
        let s = Stats {
            server: true,
            ttft_ms: Some(1645.2),
            total_ms: Some(1702.0),
            tps: Some(464.0),
            prefill: Some(2274.4),
            cached: Some(12_288),
            ..Stats::default()
        };
        assert_eq!(
            parts(&s),
            [
                "ttft 1\u{202F}645 ms",
                "total 1.7 s",
                "464 tok/s",
                "prefill 2\u{202F}274 tok/s",
                "12\u{202F}288 cached",
            ]
        );
    }

    #[test]
    fn a_rate_the_page_measured_is_marked_and_small_rates_keep_decimals() {
        let s = Stats {
            tps: Some(38.24),
            prefill: Some(4.5),
            total_ms: Some(1_234_560.0),
            ..Stats::default()
        };
        assert_eq!(
            parts(&s),
            [
                "total 1\u{202F}234.6 s",
                "~38.2 tok/s",
                "prefill ~4.5 tok/s"
            ]
        );
    }
}
