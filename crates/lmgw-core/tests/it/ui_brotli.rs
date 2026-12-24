//! The bundle's brotli copies go out only in place of their file: a request
//! for a `.br` file by its own name is a 404, and a bundle without them (a
//! debug build's) answers a browser that takes `br` exactly as before.

use lmgw_core::state::AppState;

use crate::common;

#[tokio::test]
async fn a_brotli_copy_is_never_served_by_its_own_name() {
    let state = AppState::init_for_tests().await.unwrap();
    let gw = common::serve(state).await;
    for path in ["/index.html.br", "/vendor/x.js.br", "/settings.br"] {
        let r = gw.client().get(format!("{gw}{path}")).send().await.unwrap();
        assert_eq!(r.status().as_u16(), 404, "{path}");
    }
    let r = gw
        .client()
        .get(format!("{gw}/"))
        .header("accept-encoding", "gzip, br")
        .send()
        .await
        .unwrap();
    assert!(r.headers().get("content-encoding").is_none(), "{r:?}");
    assert!(
        !r.headers()
            .get_all("vary")
            .iter()
            .any(|v| v.to_str().unwrap().contains("accept-encoding")),
        "{r:?}"
    );
}
