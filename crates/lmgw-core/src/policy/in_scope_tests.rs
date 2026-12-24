//! [`super::in_scope`]: the listing's verdict is the request gate's, for
//! every kind of name a catalog carries.

use super::{check_scope, in_scope};
use crate::config::{ApiKey, KeyPolicy, ScopeMode, Snapshot};

/// One name of each kind `GET /v1/models` lists: a local row, an alias, a
/// candidate alias, a passthrough id with the provider's own slash, and the
/// aux, decision, audio and image prefixes.
const NAMES: &[&str] = &[
    "qwen3.5-0.8b",
    "fast",
    "smart",
    "kilo/anthropic/claude-sonnet-5",
    "kilo/openai/gpt-5-mini",
    "embed/qwen3-embedding",
    "decide/jev",
    "audio/kokoro",
    "image/z-image-turbo",
];

fn key(name: &str, mode: ScopeMode, patterns: &str) -> ApiKey {
    ApiKey {
        id: 1,
        name: name.into(),
        key_hash: "h".into(),
        enabled: true,
        policy: KeyPolicy {
            scope_mode: mode,
            scope_patterns: patterns.into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

fn admitted(snap: &Snapshot, key: Option<&str>) -> Vec<&'static str> {
    NAMES
        .iter()
        .copied()
        .filter(|n| in_scope(snap, key, n))
        .collect()
}

#[test]
fn listed_is_exactly_what_the_gate_admits() {
    let snap = Snapshot {
        api_keys: vec![
            key("all", ScopeMode::All, ""),
            key("kilo", ScopeMode::Allow, "kilo/*"),
            key("one", ScopeMode::Allow, "QWEN3.5-0.8B"),
            key("no-media", ScopeMode::Deny, "audio/*\nimage/*"),
            key("none", ScopeMode::Allow, ""),
        ],
        ..Default::default()
    };
    for k in [
        None,
        Some("all"),
        Some("kilo"),
        Some("one"),
        Some("no-media"),
        Some("none"),
    ] {
        for n in NAMES {
            assert_eq!(
                in_scope(&snap, k, n),
                check_scope(&snap, k, n).is_ok(),
                "{k:?} on {n}"
            );
        }
    }
    assert_eq!(admitted(&snap, None), NAMES, "no key: everything");
    assert_eq!(admitted(&snap, Some("all")), NAMES, "no scope: everything");
    assert_eq!(
        admitted(&snap, Some("kilo")),
        ["kilo/anthropic/claude-sonnet-5", "kilo/openai/gpt-5-mini"]
    );
    assert_eq!(
        admitted(&snap, Some("one")),
        ["qwen3.5-0.8b"],
        "matched case-insensitively, as the gate matches"
    );
    assert_eq!(
        admitted(&snap, Some("no-media")),
        &NAMES[..NAMES.len() - 2],
        "a deny list keeps everything it does not name"
    );
    assert!(
        admitted(&snap, Some("none")).is_empty(),
        "an empty allow list admits nothing"
    );
}

/// The dashboard's key pages filter the catalog with the shared crate's
/// `scope::admits` over the mode's wire spelling (the "Use it" picker, the
/// editor's preview): the same verdict as the gateway's, so the picker offers
/// what the key is listed.
#[test]
fn the_dashboards_matcher_agrees_with_the_gateways() {
    let lists = [
        "",
        "kilo/*",
        "QWEN3.5-0.8B",
        "audio/*\nimage/*",
        "*-mini\n  \nembed/*",
    ];
    for mode in [ScopeMode::All, ScopeMode::Allow, ScopeMode::Deny] {
        for patterns in lists {
            let policy = KeyPolicy {
                scope_mode: mode,
                scope_patterns: patterns.into(),
                ..Default::default()
            };
            for n in NAMES {
                assert_eq!(
                    lmgw_api_types::scope::admits(mode.as_str(), patterns, n),
                    policy.admits(n),
                    "{} {patterns:?} on {n}",
                    mode.as_str()
                );
            }
        }
    }
}
