//! A knowledge base's name, refused over its key: an empty name is
//! `invalid_input` and a name another base has is `name_taken`, each with
//! `field: "name"`, for the create and the rename alike, so the dialog puts
//! the sentence on its Name row.

use serde_json::{json, Value};
use wiremock::MockServer;

use crate::common::serve;
use crate::knowledge::{cleanup, create, mount, post, setup};

#[tokio::test]
async fn a_base_s_name_is_refused_on_its_key() {
    let mock = MockServer::start().await;
    mount(&mock).await;
    let state = setup(&mock).await;
    let gw = serve(state.clone()).await;
    let base = |name: &str| json!({"name": name, "embed_alias": "embed-model"});
    create(&gw, base("Taxes")).await;
    let other = create(&gw, base("Letters")).await;

    let refusal =
        |code: &str, message: &str| json!({"code": code, "message": message, "field": "name"});
    let taken = refusal(
        "name_taken",
        "A knowledge base named 'Taxes' exists already: pick another name",
    );
    let empty = refusal("invalid_input", "A knowledge base needs a name");
    let rename = format!("/api/knowledge/bases/{other}/settings");
    let cases: [(&str, Value, &Value); 4] = [
        ("/api/knowledge/bases", base(" Taxes "), &taken),
        ("/api/knowledge/bases", base(" "), &empty),
        (rename.as_str(), json!({"name": "Taxes"}), &taken),
        (rename.as_str(), json!({"name": ""}), &empty),
    ];
    for (route, body, want) in cases {
        let (status, v) = post(&gw, route, body.clone()).await;
        assert_eq!(status, 400, "{route} {body}: {v}");
        assert_eq!(&v, want, "{route} {body}");
    }

    // Its own name is no clash.
    let (status, v) = post(&gw, &rename, json!({"name": "Letters"})).await;
    assert_eq!(status, 200, "{v}");
    cleanup(&state);
}
