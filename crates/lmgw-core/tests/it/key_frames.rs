//! The `keys` frame of `/api/events` for a key's create and save: the pages
//! that list or count keys (the Keys page, Apps & devices, the Overview's
//! setup list) read them again on it, in every open window, rather than at
//! their next visit.

use lmgw_core::ops::{self, KeyPatch};
use lmgw_core::state::AppState;
use serde_json::{json, Value};

use crate::common::{serve, Gw};
use crate::support::device_pair::keys_said;

async fn op(gw: &Gw, name: &str, body: Value) -> (u16, Value) {
    let resp = gw
        .client()
        .post(format!("{gw}/api/op/{name}"))
        .json(&body)
        .send()
        .await
        .unwrap();
    let status = resp.status().as_u16();
    (status, resp.json().await.unwrap_or(Value::Null))
}

/// A client key's create and an owner key's create each say `created` for
/// the new row; a refused create says nothing.
#[tokio::test]
async fn a_created_key_is_said_on_the_keys_frame() {
    let st = AppState::init_for_tests().await.unwrap();
    let gw = serve(st.clone()).await;
    let mut rx = st.telemetry.subscribe();

    let (status, v) = op(&gw, "key_create", json!({ "name": "phone app" })).await;
    assert_eq!(status, 200, "{v}");
    let id = v["id"].as_i64().unwrap();
    assert_eq!(keys_said(&mut rx, id), ["created"]);

    let (status, v) = op(
        &gw,
        "key_create",
        json!({ "name": "script", "kind": "owner" }),
    )
    .await;
    assert_eq!(status, 200, "{v}");
    let owner = v["id"].as_i64().unwrap();
    assert_eq!(keys_said(&mut rx, owner), ["created"]);

    let (status, v) = op(&gw, "key_create", json!({ "name": "phone app" })).await;
    assert_eq!(status, 400, "{v}");
    while let Ok(e) = rx.try_recv() {
        assert!(
            !matches!(e, lmgw_core::telemetry::Event::Keys(_)),
            "a refused create said {e:?}"
        );
    }
}

/// A save that changes a key says `changed`; one that switches it off says
/// `disabled` (its revocation's word) and not `changed` as well; a save that
/// changes nothing says nothing.
#[tokio::test]
async fn a_saved_key_is_said_on_the_keys_frame() {
    let st = AppState::init_for_tests().await.unwrap();
    let gw = serve(st.clone()).await;
    let (status, v) = op(&gw, "key_create", json!({ "name": "laptop" })).await;
    assert_eq!(status, 200, "{v}");
    let id = v["id"].as_i64().unwrap();
    let mut rx = st.telemetry.subscribe();

    let save = |patch: KeyPatch| {
        let st = st.clone();
        async move { ops::key_set(&st, patch).await.unwrap() }
    };
    save(KeyPatch {
        id,
        note: Some("the work laptop".into()),
        ..Default::default()
    })
    .await;
    assert_eq!(keys_said(&mut rx, id), ["changed"]);

    save(KeyPatch {
        id,
        enabled: Some(false),
        ..Default::default()
    })
    .await;
    assert_eq!(keys_said(&mut rx, id), ["disabled"]);

    save(KeyPatch {
        id,
        enabled: Some(true),
        ..Default::default()
    })
    .await;
    assert_eq!(keys_said(&mut rx, id), ["changed"]);

    save(KeyPatch {
        id,
        enabled: Some(true),
        ..Default::default()
    })
    .await;
    assert_eq!(keys_said(&mut rx, id), Vec::<String>::new());
}
