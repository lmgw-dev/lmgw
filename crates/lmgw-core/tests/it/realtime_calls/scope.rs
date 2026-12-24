//! A call's `?model=` and a key's model scope (usage-analytics design
//! §4.2): a name outside the scope is refused alike whether it exists or
//! not, as the WebSocket's handshake refuses it.

use serde_json::json;

use super::{calls_world, key_client, post_sdp, Phone};

#[tokio::test]
async fn a_call_s_model_outside_the_scope_is_refused_alike_whether_it_exists_or_not() {
    let w = calls_world(|_| {}).await;
    let (_, http) = key_client(
        &w,
        "client",
        "narrow",
        json!({"scope_mode": "allow", "scope_patterns": "chatty\nhear\nspeak"}),
    )
    .await;
    let (_c, sdp) = Phone::offer().await;
    let unknown = post_sdp(&w, &http, "model=no-such-model", &sdp).await;
    assert_eq!((unknown.status, unknown.code()), (403, "key_scope".into()));
    let other = post_sdp(&w, &http, "model=other", &sdp).await;
    assert_eq!(other.status, 403, "{}", other.body);
    assert_eq!(
        other.body.replace("other", "<name>"),
        unknown.body.replace("no-such-model", "<name>")
    );
}
