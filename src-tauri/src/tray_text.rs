//! The tray menu's lines that change while lmgw runs.

/// The second line: how many models run and how many of them serve a
/// request now, and the GPU hold while it is on.
pub(crate) fn models_line(running: usize, busy: usize, hold: bool) -> String {
    let hold = if hold { " · on hold" } else { "" };
    format!("Models: {running} running, {busy} busy{hold}")
}

/// The Quit item while `running` models run: quitting stops them, so it
/// says how many. "Quitting…" while the quit runs is `quit_feedback`'s.
pub(crate) fn quit_label(running: usize) -> String {
    match running {
        0 => "Quit".to_string(),
        1 => "Quit (stops 1 model)".to_string(),
        n => format!("Quit (stops {n} models)"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_models_line_counts_and_says_the_hold() {
        assert_eq!(models_line(0, 0, false), "Models: 0 running, 0 busy");
        assert_eq!(models_line(2, 1, false), "Models: 2 running, 1 busy");
        assert_eq!(
            models_line(1, 0, true),
            "Models: 1 running, 0 busy · on hold"
        );
    }

    #[test]
    fn quit_says_how_many_models_it_stops() {
        assert_eq!(quit_label(0), "Quit");
        assert_eq!(quit_label(1), "Quit (stops 1 model)");
        assert_eq!(quit_label(2), "Quit (stops 2 models)");
    }
}
