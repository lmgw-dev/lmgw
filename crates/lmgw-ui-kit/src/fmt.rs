//! Small display helpers shared across pages.

/// Sizes in words: binary units through the one shared formatter
/// (`lmgw_api_types::units`, D160).
pub use lmgw_api_types::units::{fmt_bytes, fmt_bytes_of, fmt_bytes_so_far};

/// Integer with thin-space thousands grouping: 131072 → "131 072".
pub fn grouped(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push('\u{202F}');
        }
        out.push(c);
    }
    out
}

/// Seconds → a short human age ("12 s", "4 min", "3 h 12 min", "2 d 1 h"),
/// a space before every unit as everywhere else ("3.4 s"). Shared by
/// the gateway uptime and the per-model runtime table's started/last-used
/// columns (per-model-containers §8) — ages are as of the last fetch/frame,
/// not ticking live, same convention the gateway uptime already used.
pub fn age(secs: u64) -> String {
    match secs {
        s if s < 120 => format!("{s} s"),
        s if s < 7200 => format!("{} min", s / 60),
        s if s < 172_800 => format!("{} h {} min", s / 3600, (s % 3600) / 60),
        s => format!("{} d {} h", s / 86_400, (s % 86_400) / 3600),
    }
}

/// Deterministic identity hue (0..360) for a model name — drives the
/// `.model-chip` swatch via `--hue`. FNV-1a so the same alias always gets
/// the same color, everywhere.
pub fn hue_for(name: &str) -> u32 {
    let mut h: u32 = 0x811C9DC5;
    for b in name.bytes() {
        h ^= b as u32;
        h = h.wrapping_mul(0x0100_0193);
    }
    h % 360
}

/// Compact magnitude for a chart axis or a tile: 1_350_000 -> "1.4M".
/// Counts and tokens only — money is never compacted, because the cents are
/// the part a spend figure is read for.
pub fn compact(v: f64) -> String {
    let a = v.abs();
    if a >= 1e9 {
        format!("{:.1}B", v / 1e9)
    } else if a >= 1e6 {
        format!("{:.1}M", v / 1e6)
    } else if a >= 1e4 {
        format!("{:.0}K", v / 1e3)
    } else if a >= 1e3 {
        format!("{:.1}K", v / 1e3)
    } else {
        format!("{:.0}", v)
    }
}

/// Fraction -> percent, with one decimal only where it would otherwise read
/// as a flat zero.
pub fn pct(v: f64) -> String {
    if v.abs() < 0.1 && v != 0.0 {
        format!("{:.1}%", v * 100.0)
    } else {
        format!("{:.0}%", v * 100.0)
    }
}

/// "17 of 395", or just "395" when nothing is held back (UX plan §4 counts).
pub fn of(shown: usize, total: usize) -> String {
    if shown == total {
        grouped(total as u64)
    } else {
        format!("{} of {}", grouped(shown as u64), grouped(total as u64))
    }
}

/// A plural noun in the singular, for a count of one: "models" → "model",
/// "corpora" → "corpus", "entries" → "entry". The last word of a phrase
/// ("stopped models") is the one that changes.
pub fn singular(plural: &str) -> String {
    let (head, word) = match plural.rfind(' ') {
        Some(i) => plural.split_at(i + 1),
        None => ("", plural),
    };
    let one = match word {
        "corpora" => "corpus".to_string(),
        "aliases" => "alias".to_string(),
        "docs" => "doc".to_string(),
        w if w.ends_with("ies") => format!("{}y", &w[..w.len() - 3]),
        w if w.ends_with("ches") || w.ends_with("shes") || w.ends_with("xes") => {
            w[..w.len() - 2].to_string()
        }
        w => w.strip_suffix('s').unwrap_or(w).to_string(),
    };
    format!("{head}{one}")
}

/// "1 corpus", "3 corpora", "1 204 models": the count, grouped, and the
/// noun that agrees with it (UX review ux:U-7, no more "1 corpora").
pub fn count_of(n: usize, plural: &str) -> String {
    if n == 1 {
        format!("1 {}", singular(plural))
    } else {
        format!("{} {plural}", grouped(n as u64))
    }
}

/// A price as a person writes it: at most six significant digits, no float
/// noise (0.7999999999 → "0.8"), never an exponent, no trailing zeros.
/// Whole-number digits are never rounded away.
pub fn price(v: f64) -> String {
    if !v.is_finite() {
        return "—".to_string();
    }
    if v == 0.0 {
        return "0".to_string();
    }
    let mag = v.abs().log10().floor() as i32;
    let decimals = (5 - mag).clamp(0, 12) as usize;
    let s = format!("{v:.decimals$}");
    let s = if s.contains('.') {
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    } else {
        s
    };
    if s == "-0" {
        "0".to_string()
    } else {
        s
    }
}

/// An OpenAI-style per-token price string (`"0.0000008"`) as a price per
/// million tokens (`0.8`), with the float noise of the multiplication gone.
pub fn per_mtok(per_token: &str) -> Option<f64> {
    let v: f64 = per_token.trim().parse().ok()?;
    if !v.is_finite() {
        return None;
    }
    Some((v * 1e6 * 1e9).round() / 1e9)
}

/// How long ago `unix_s` was, as of `now_s`: "just now", "40 s ago",
/// "4 min ago", "3 h ago", "2 d ago"; a future time reads "in 5 min".
pub fn rel_time_at(unix_s: f64, now_s: f64) -> String {
    let d = now_s - unix_s;
    let (secs, future) = (d.abs().round() as u64, d < 0.0);
    if secs < 10 {
        return "just now".to_string();
    }
    let span = match secs {
        s if s < 60 => format!("{s} s"),
        s if s < 3600 => format!("{} min", s / 60),
        s if s < 172_800 => format!("{} h", s / 3600),
        s => format!("{} d", s / 86_400),
    };
    if future {
        format!("in {span}")
    } else {
        format!("{span} ago")
    }
}

/// [`rel_time_at`] against the clock.
#[allow(dead_code)] // the area phases' timestamps adopt it
pub fn rel_time(unix_s: f64) -> String {
    rel_time_at(unix_s, js_sys::Date::now() / 1000.0)
}

const DOW: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const MON: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// A local time in the parts a reader is shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Moment {
    year: i32,
    /// 0 = January.
    month: u32,
    day: u32,
    /// 0 = Sunday.
    weekday: u32,
    hour: u32,
    minute: u32,
    second: u32,
}

impl Moment {
    fn of(d: &js_sys::Date) -> Self {
        Self {
            year: d.get_full_year() as i32,
            month: d.get_month(),
            day: d.get_date(),
            weekday: d.get_day(),
            hour: d.get_hours(),
            minute: d.get_minutes(),
            second: d.get_seconds(),
        }
    }

    fn at(unix_s: f64) -> Self {
        Self::of(&js_sys::Date::new(&wasm_bindgen::JsValue::from_f64(
            unix_s * 1000.0,
        )))
    }

    /// "Wed 25 Nov", with the year when it is not `this_year` ("Mon 29 Sep 2025").
    fn day_label(self, this_year: i32) -> String {
        let base = format!(
            "{} {} {}",
            DOW[(self.weekday as usize).min(6)],
            self.day,
            MON[(self.month as usize).min(11)]
        );
        if self.year == this_year {
            base
        } else {
            format!("{base} {}", self.year)
        }
    }

    /// "09:24:51".
    fn clock(self) -> String {
        format!("{:02}:{:02}:{:02}", self.hour, self.minute, self.second)
    }

    /// "09:24".
    fn clock_hm(self) -> String {
        format!("{:02}:{:02}", self.hour, self.minute)
    }

    /// "Wed 25 Nov, 09:24:51", the year added when it is not `this_year`.
    fn for_people(self, this_year: i32) -> String {
        format!("{}, {}", self.day_label(this_year), self.clock())
    }

    /// "2026-11-25 09:24:51".
    fn iso(self) -> String {
        format!(
            "{:04}-{:02}-{:02} {}",
            self.year,
            self.month + 1,
            self.day,
            self.clock()
        )
    }
}

/// A rate (tokens per second) at the precision it is read at: whole and
/// grouped from 100 ("12 202"), one decimal from 10 ("69.0"), else two with
/// trailing zeros dropped ("1.66", "2"); "0" for none, "—" for a figure
/// that is not one.
pub fn rate(v: f64) -> String {
    if !v.is_finite() {
        return "—".into();
    }
    if v <= 0.0 {
        return "0".into();
    }
    if v >= 100.0 {
        grouped(v.round() as u64)
    } else if v >= 10.0 {
        format!("{v:.1}")
    } else {
        let s = format!("{v:.2}");
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

/// The reader's local year now.
fn this_year() -> i32 {
    js_sys::Date::new_0().get_full_year() as i32
}

/// `unix_s` as a person reads a time, in their local time: "Wed 25 Nov,
/// 09:24:51", and "Mon 29 Sep 2025, 22:45:56" when it is not this year.
/// Exports, logs and tooltips take [`iso_datetime`].
pub fn local_datetime(unix_s: f64) -> String {
    Moment::at(unix_s).for_people(this_year())
}

/// A stored time (SQLite's "2026-01-02 09:30:00", UTC, or RFC 3339 with a
/// zone) as a person reads a moment, [`local_datetime`] ("Fri 2 Jan,
/// 10:30:00", local); what does not read stays as stored.
pub fn stored_time(stored: &str) -> String {
    let iso = if stored.contains('T') {
        stored.to_string()
    } else {
        format!("{}Z", stored.replacen(' ', "T", 1))
    };
    let ms = js_sys::Date::parse(&iso);
    if ms.is_nan() {
        stored.to_string()
    } else {
        local_datetime(ms / 1000.0)
    }
}

/// `unix_s` in local time for tooltips and exports: "2026-11-25 09:24:51".
pub fn iso_datetime(unix_s: f64) -> String {
    Moment::at(unix_s).iso()
}

/// The local day of `unix_s` as a person reads it, the date part of
/// [`local_datetime`]: "Sun 7 Jun", and "Mon 29 Sep 2025" when it is not this
/// year. Two times on the same local day give the same string.
pub fn local_day(unix_s: f64) -> String {
    Moment::at(unix_s).day_label(this_year())
}

/// The local clock time of `unix_s`, the time part of [`local_datetime`]:
/// "09:24:51".
pub fn local_clock(unix_s: f64) -> String {
    Moment::at(unix_s).clock()
}

/// [`local_clock`] to the minute: "09:24".
pub fn local_clock_hm(unix_s: f64) -> String {
    Moment::at(unix_s).clock_hm()
}

/// A request-log timestamp in the reader's own time.
///
/// The log stores `YYYY-MM-DD HH:MM:SS` in UTC (SQLite's `datetime('now')`);
/// printed raw, a row at 23:30 UTC sits under the wrong day for anyone east
/// of Greenwich. `time` is the local clock time, `day` a sortable local day
/// key, `day_label` the separator a list prints ("Thu 24 Sep", with the year
/// when it is not this one) and `when` the whole time as a person reads it
/// ("Thu 24 Sep, 14:03:07", as [`local_datetime`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogTime {
    pub time: String,
    pub day: String,
    pub day_label: String,
    pub when: String,
    /// The stored value, said to be UTC, for a tooltip.
    pub utc: String,
}

pub fn log_time(ts: &str) -> LogTime {
    let utc = format!("{} UTC", ts.get(0..19).unwrap_or(ts));
    let zoned = ts.ends_with('Z') || ts.get(10..).is_some_and(|t| t.contains('+'));
    let iso = if zoned {
        ts.replacen(' ', "T", 1)
    } else {
        format!("{}Z", ts.get(0..19).unwrap_or(ts).replacen(' ', "T", 1))
    };
    let d = js_sys::Date::new(&wasm_bindgen::JsValue::from_str(&iso));
    if d.get_time().is_nan() {
        // Unparseable: show what was stored rather than nothing.
        return LogTime {
            time: ts.get(11..19).unwrap_or(ts).to_string(),
            day: ts.get(0..10).unwrap_or("").to_string(),
            day_label: ts.get(0..10).unwrap_or("").to_string(),
            when: ts.get(0..19).unwrap_or(ts).to_string(),
            utc,
        };
    }
    let m = Moment::of(&d);
    let year = this_year();
    LogTime {
        time: m.clock(),
        day: m.iso().get(0..10).unwrap_or("").to_string(),
        day_label: m.day_label(year),
        when: m.for_people(year),
        utc,
    }
}

// The area phases' timestamps adopt it; nothing renders one yet.
#[allow(unused_imports)]
pub use rel_time_view::RelTime;

#[allow(dead_code)]
mod rel_time_view {
    use leptos::prelude::*;

    /// A relative time ("4 min ago") with the absolute local time in its
    /// tooltip. As of when it was rendered — it does not tick, like
    /// [`super::age`].
    #[component]
    pub fn RelTime(
        /// Unix seconds.
        ts: f64,
    ) -> impl IntoView {
        view! {
            <time class="rel-time" title=super::iso_datetime(ts)>
                {super::rel_time(ts)}
            </time>
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_rate_is_read_at_its_precision() {
        assert_eq!(super::rate(12_202.1), "12\u{202F}202");
        assert_eq!(super::rate(464.0), "464");
        assert_eq!(super::rate(69.017), "69.0");
        assert_eq!(super::rate(1.6635), "1.66");
        assert_eq!(super::rate(2.0), "2");
        assert_eq!(super::rate(0.0), "0");
        assert_eq!(super::rate(f64::NAN), "—");
    }

    use super::*;

    #[test]
    fn a_count_of_one_takes_the_singular() {
        assert_eq!(count_of(1, "corpora"), "1 corpus");
        assert_eq!(count_of(2, "corpora"), "2 corpora");
        assert_eq!(count_of(1, "models"), "1 model");
        assert_eq!(count_of(0, "models"), "0 models");
        assert_eq!(count_of(1, "stopped models"), "1 stopped model");
        assert_eq!(count_of(1, "aliases"), "1 alias");
        assert_eq!(count_of(1, "entries"), "1 entry");
        assert_eq!(count_of(1, "price sheets"), "1 price sheet");
        assert_eq!(count_of(1, "matches"), "1 match");
        assert_eq!(count_of(12_000, "rows"), "12\u{202F}000 rows");
        for w in [
            "files",
            "tools",
            "upstreams",
            "prices",
            "docs",
            "agents",
            "conversations",
        ] {
            assert_eq!(singular(w), &w[..w.len() - 1]);
        }
    }

    #[test]
    fn of_says_the_total_alone_when_nothing_is_held_back() {
        assert_eq!(of(395, 395), "395");
        assert_eq!(of(17, 395), "17 of 395");
        assert_eq!(of(12, 12_000), "12 of 12\u{202F}000");
    }

    #[test]
    fn prices_have_no_float_noise_and_no_exponent() {
        assert_eq!(price(0.7999999999999999), "0.8");
        assert_eq!(price(0.8), "0.8");
        assert_eq!(price(15.0), "15");
        assert_eq!(price(0.0000125), "0.0000125");
        assert_eq!(price(1.23456789), "1.23457");
        assert_eq!(price(1234567.8), "1234568");
        assert_eq!(price(0.0), "0");
        assert_eq!(price(-2.5), "-2.5");
        assert!(!price(1e-9).contains('e'));
    }

    #[test]
    fn per_token_strings_become_per_million() {
        assert_eq!(per_mtok("0.0000008"), Some(0.8));
        assert_eq!(per_mtok("0.0000016"), Some(1.6));
        assert_eq!(per_mtok("0"), Some(0.0));
        assert_eq!(per_mtok(" 0.000015 "), Some(15.0));
        assert_eq!(per_mtok("free"), None);
    }

    fn moment(year: i32, month: u32, day: u32, weekday: u32, hms: (u32, u32, u32)) -> Moment {
        Moment {
            year,
            month,
            day,
            weekday,
            hour: hms.0,
            minute: hms.1,
            second: hms.2,
        }
    }

    #[test]
    fn a_time_reads_with_its_weekday_and_the_year_only_when_it_is_another() {
        let this = moment(2026, 10, 25, 3, (9, 24, 51));
        assert_eq!(this.for_people(2026), "Wed 25 Nov, 09:24:51");
        assert_eq!(this.iso(), "2026-11-25 09:24:51");
        let last = moment(2025, 8, 29, 1, (22, 45, 56));
        assert_eq!(last.for_people(2026), "Mon 29 Sep 2025, 22:45:56");
        assert_eq!(last.day_label(2026), "Mon 29 Sep 2025");
        // Midnight is the start of its day, written out.
        let midnight = moment(2026, 0, 1, 4, (0, 0, 0));
        assert_eq!(midnight.for_people(2026), "Thu 1 Jan, 00:00:00");
        assert_eq!(midnight.iso(), "2026-01-01 00:00:00");
        // A leap day, in a year that is not this one.
        let leap = moment(2028, 1, 29, 2, (12, 5, 9));
        assert_eq!(leap.for_people(2026), "Tue 29 Feb 2028, 12:05:09");
        assert_eq!(leap.iso(), "2028-02-29 12:05:09");
    }

    #[test]
    fn a_day_and_a_clock_are_the_parts_of_a_time() {
        // Single- and double-digit days, no padding.
        let june = moment(2026, 5, 7, 0, (9, 4, 5));
        assert_eq!(june.day_label(2026), "Sun 7 Jun");
        assert_eq!(june.clock(), "09:04:05");
        assert_eq!(june.clock_hm(), "09:04");
        let aug = moment(2026, 7, 28, 5, (21, 50, 0));
        assert_eq!(aug.day_label(2026), "Fri 28 Aug");
        assert_eq!(aug.clock_hm(), "21:50");
        // Across a year boundary: the old year's last second carries its
        // year once the new one has begun, the new year's first does not.
        let last = moment(2026, 11, 31, 4, (23, 59, 59));
        let first = moment(2027, 0, 1, 5, (0, 0, 0));
        assert_eq!(last.day_label(2027), "Thu 31 Dec 2026");
        assert_eq!(first.day_label(2027), "Fri 1 Jan");
        assert_eq!(last.day_label(2026), "Thu 31 Dec");
        assert_eq!(first.day_label(2026), "Fri 1 Jan 2027");
        assert_ne!(last.day_label(2027), first.day_label(2027));
        // Midnight is the start of its day, written out.
        assert_eq!(first.clock(), "00:00:00");
        assert_eq!(first.clock_hm(), "00:00");
        assert_eq!(last.clock_hm(), "23:59");
        // The parts are what the whole is made of.
        assert_eq!(
            aug.for_people(2026),
            format!("{}, {}", aug.day_label(2026), aug.clock())
        );
    }

    #[test]
    fn relative_times_read_like_speech() {
        assert_eq!(rel_time_at(1000.0, 1003.0), "just now");
        assert_eq!(rel_time_at(1000.0, 1040.0), "40 s ago");
        assert_eq!(rel_time_at(1000.0, 1000.0 + 4.0 * 60.0), "4 min ago");
        assert_eq!(rel_time_at(1000.0, 1000.0 + 3.0 * 3600.0), "3 h ago");
        assert_eq!(rel_time_at(1000.0, 1000.0 + 3.0 * 86_400.0), "3 d ago");
        assert_eq!(rel_time_at(1000.0 + 300.0, 1000.0), "in 5 min");
    }
}
