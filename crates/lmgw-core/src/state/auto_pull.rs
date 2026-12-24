//! Whether lmgw downloads a container image by itself (`LMGW_AUTO_PULL`).
//!
//! Every download lmgw begins without being asked for that image goes
//! through [`crate::backends::pull::begin`]: the machine check's engine
//! pre-fetch ([`crate::machine::Prefetched`]), the engine a model download
//! fetches with it (`web::hf::engine`), and a start's download of its
//! missing engine (`vram::download`, a guest's start included, and the
//! starts a benchmark or a model get waits on). While the switch is off,
//! `begin` refuses with [`crate::backends::pull::PullFailed::Off`], the
//! pre-fetch asks podman nothing, and the start's answer says which image
//! to pull. A pull somebody asks for by name (the Engines page's Pull, the
//! `container_image_pull` op), a build's base images and an agent's own pull
//! policy are not automatic and are not touched by it.
//!
//! On unless the variable says otherwise: unset, empty, `on`, `1`, `true`
//! and `yes` mean on; `off` and **anything else** mean off, so a value
//! nobody anticipated errs on the side of downloading nothing.
//! `scripts/dev-copy.sh` (start and fresh, on the runner's command line,
//! after the lines of the copy's `dev-copy.env`, so no line there turns it
//! on) and `scripts/dev-instance.sh` set it `off`: a dev
//! instance shares production's image store and network, and an engine is
//! gigabytes from the internet. The boot log says once that it is off.

/// The environment variable.
pub const ENV: &str = "LMGW_AUTO_PULL";

/// The switch as the environment sets it (module doc).
pub fn from_env() -> bool {
    flag(std::env::var(ENV).ok().as_deref())
}

/// [`from_env`]'s reading of a value (`None`: unset).
pub fn flag(v: Option<&str>) -> bool {
    match v.map(|v| v.trim().to_ascii_lowercase()) {
        None => true,
        Some(v) => matches!(v.as_str(), "" | "on" | "1" | "true" | "yes"),
    }
}

/// The boot's line when it is off (module doc).
pub(super) fn say_at_boot(on: bool) {
    if !on {
        tracing::info!(
            "automatic image downloads are off ({ENV}=off): the machine check's engine \
             pre-fetch, the engine a model download fetches with it and a start's missing \
             engine are not downloaded, so this instance pulls nothing from a registry by \
             itself; a pull asked for on the Engines page still runs"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::flag;

    #[test]
    fn on_unless_it_says_otherwise_and_off_for_anything_unexpected() {
        for on in [
            None,
            Some(""),
            Some("on"),
            Some(" ON "),
            Some("1"),
            Some("true"),
            Some("yes"),
        ] {
            assert!(flag(on), "{on:?}");
        }
        for off in [
            Some("off"),
            Some("OFF"),
            Some("0"),
            Some("false"),
            Some("no"),
            Some("of"),
        ] {
            assert!(!flag(off), "{off:?}");
        }
    }
}
