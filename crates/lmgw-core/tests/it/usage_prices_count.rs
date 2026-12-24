//! `GET /api/usage/prices?count=1`: the two counts a Usage tab shows (the
//! price rows, and the models in traffic with no price), without the list;
//! the plain form still answers the whole list, and the document names the
//! argument and both answers.

use lmgw_core::openapi::admin_doc;
use lmgw_core::state::AppState;
use serde_json::{json, Value};

use crate::common;

#[tokio::test]
async fn the_count_form_answers_only_the_counts() {
    let state = AppState::init_for_tests().await.unwrap();
    let gw = common::serve(state).await;
    let get = |q: &'static str| {
        let gw = &gw;
        async move {
            let r = gw
                .client()
                .get(format!("{gw}/api/usage/prices{q}"))
                .send()
                .await
                .unwrap();
            assert_eq!(r.status(), 200);
            r.json::<Value>().await.unwrap()
        }
    };
    let list = get("").await;
    let count = get("?count=1").await;
    assert_eq!(
        count,
        json!({
            "count": list["prices"].as_array().unwrap().len(),
            "unpriced": list["unpriced_models"].as_array().unwrap().len(),
        })
    );
    assert!(list.get("prices").is_some() && list.get("count").is_none());

    let doc = admin_doc();
    let op = &doc["paths"]["/api/usage/prices"]["get"];
    let params = op["parameters"].to_string();
    assert!(params.contains("\"count\""), "{params}");
    let answer = op["responses"]["200"].to_string();
    assert!(
        answer.contains("PricesAnswer") || answer.contains("PricesCount"),
        "{answer}"
    );
}
