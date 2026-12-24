//! Where a regenerated answer hangs (chat-complete design §3, the tree's one
//! model): beside the answer it replaces, after the run of user messages and
//! task results its turn answered, so nothing the user wrote goes aside;
//! and an action on a message the read does not show is refused before any
//! model call.

use super::*;

/// The upstream's chat calls so far.
async fn calls(mock: &MockServer) -> usize {
    mock.received_requests()
        .await
        .unwrap_or_default()
        .iter()
        .filter(|r| r.method.as_str() == "POST")
        .count()
}

/// Two sends in a row, the first superseded before its answer came: `U → U
/// → R`. A regenerate of either user message, or of the reply, answers both
/// and hangs beside the reply; the second user message never goes aside.
#[tokio::test]
async fn two_user_messages_in_a_row_are_answered_together_and_neither_goes_aside() {
    let mock = MockServer::start().await;
    numbered(&mock, 1, Duration::from_secs(3)).await;
    let (state, gw) = gateway(&mock, UpstreamKind::Generic, Protocol::OpenaiCompatible).await;
    let tid = thread(&gw).await;
    let slow = {
        let gw = gw.clone();
        tokio::spawn(async move {
            post(
                &gw,
                &format!("/chat/api/threads/{tid}/send"),
                json!({"content": "a first"}),
            )
            .await
            .text()
            .await
            .unwrap()
        })
    };
    wait_for_calls(&mock, 1).await;
    let (u2, r) = send(&gw, tid, "b second").await;
    assert!(slow.await.unwrap().contains("superseded"));
    let msgs = read(&gw, tid).await;
    let u1 = msgs[0]["id"].as_i64().unwrap();
    assert_eq!(ids(&msgs), [u1, u2, r]);
    assert_eq!(last_prompt(&mock).await, ["a first\n\nb second"]);

    // The first user message again: both are read, the answer hangs
    // beside `r`, and `u2` stays on the line.
    let (user, r2) = regenerate(&gw, tid, u1).await;
    assert_eq!(user, Some(u1));
    assert_eq!(last_prompt(&mock).await, ["a first\n\nb second"]);
    let msgs = read(&gw, tid).await;
    assert_eq!(ids(&msgs), [u1, u2, r2]);
    assert_eq!(msgs[2]["parent_id"], u2);
    assert_eq!(msgs[2]["variants"]["ids"], json!([r, r2]));
    assert!(msgs[1].get("variants").is_none(), "{}", msgs[1]);

    // The second, and the reply: the same place.
    let (user, r3) = regenerate(&gw, tid, u2).await;
    assert_eq!(user, Some(u2));
    let (_, r4) = regenerate(&gw, tid, r3).await;
    let msgs = read(&gw, tid).await;
    assert_eq!(ids(&msgs), [u1, u2, r4]);
    assert_eq!(msgs[2]["variants"]["ids"], json!([r, r2, r3, r4]));
    let (status, v) = choose(&gw, tid, r).await;
    assert_eq!(status, 200, "{v}");
    assert_eq!(ids(v["messages"].as_array().unwrap()), [u1, u2, r]);
    assert_eq!(outside_the_tree(&state).await, vec![]);
    one_chosen_each(&state).await;
    all_reachable(&state, tid).await;
}

/// A turn that saved nothing (stopped before its first token) leaves its
/// user message last: a regenerate answers it there. One that failed is kept
/// as a marked reply: a regenerate is its sibling.
#[tokio::test]
async fn a_turn_that_saved_nothing_or_failed_is_answered_beside_it() {
    let mock = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(ResponseTemplate::new(500).set_body_string("down"))
        .up_to_n_times(1)
        .mount(&mock)
        .await;
    numbered(&mock, 0, Duration::ZERO).await;
    let (state, gw) = gateway(&mock, UpstreamKind::Generic, Protocol::OpenaiCompatible).await;
    let tid = thread(&gw).await;
    let (u1, failed) = send(&gw, tid, "one").await;
    assert!(failed > 0, "a failed turn keeps a marked reply");
    let (_, again) = regenerate(&gw, tid, u1).await;
    let msgs = read(&gw, tid).await;
    assert_eq!(ids(&msgs), [u1, again]);
    assert_eq!(msgs[1]["variants"]["ids"], json!([failed, again]));

    // A user message with nothing after it (as a stop before the first
    // token leaves it): answered at the line's end.
    let alone = store::append_chat_message(&state.db, tid, "user", "two", "", None, None, None)
        .await
        .unwrap();
    let (_, r) = regenerate(&gw, tid, alone).await;
    let msgs = read(&gw, tid).await;
    assert_eq!(ids(&msgs), [u1, again, alone, r]);
    assert!(msgs[3].get("variants").is_none(), "{}", msgs[3]);
    one_chosen_each(&state).await;
    all_reachable(&state, tid).await;
}

/// `U → R → U → R`: a regenerate of the first reply sets the later turn
/// aside with it; switching back brings it back whole.
#[tokio::test]
async fn a_switch_back_brings_the_later_turns_back() {
    let mock = MockServer::start().await;
    numbered(&mock, 0, Duration::ZERO).await;
    let (state, gw) = gateway(&mock, UpstreamKind::Generic, Protocol::OpenaiCompatible).await;
    let tid = thread(&gw).await;
    let (u1, a1) = send(&gw, tid, "one").await;
    let (u2, a2) = send(&gw, tid, "two").await;
    let (_, b1) = regenerate(&gw, tid, a1).await;
    assert_eq!(ids(&read(&gw, tid).await), [u1, b1]);
    let (status, v) = choose(&gw, tid, a1).await;
    assert_eq!(status, 200, "{v}");
    assert_eq!(ids(v["messages"].as_array().unwrap()), [u1, a1, u2, a2]);
    all_reachable(&state, tid).await;
}

/// Task results between: one after a user message is answered with it (the
/// answer hangs under the result), one after a reply goes aside with that
/// reply and comes back with it.
#[tokio::test]
async fn task_results_stay_with_the_turn_they_entered() {
    let mock = MockServer::start().await;
    numbered(&mock, 0, Duration::ZERO).await;
    let (state, gw) = gateway(&mock, UpstreamKind::Generic, Protocol::OpenaiCompatible).await;
    let tid = thread(&gw).await;
    let u1 = store::append_chat_message(&state.db, tid, "user", "build", "", None, None, None)
        .await
        .unwrap();
    let t1 = deliver(&state, tid, "t1").await;
    let (user, r1) = regenerate(&gw, tid, u1).await;
    assert_eq!(user, Some(u1));
    let msgs = read(&gw, tid).await;
    assert_eq!(ids(&msgs), [u1, t1, r1]);
    assert_eq!(msgs[2]["parent_id"], t1);
    let (_, r2) = regenerate(&gw, tid, u1).await;
    let msgs = read(&gw, tid).await;
    assert_eq!(ids(&msgs), [u1, t1, r2]);
    assert_eq!(msgs[2]["variants"]["ids"], json!([r1, r2]));

    // A result after the reply goes aside with it.
    let t2 = deliver(&state, tid, "t2").await;
    assert_eq!(ids(&read(&gw, tid).await), [u1, t1, r2, t2]);
    let (_, r3) = regenerate(&gw, tid, r2).await;
    assert_eq!(ids(&read(&gw, tid).await), [u1, t1, r3]);
    let (status, v) = choose(&gw, tid, r2).await;
    assert_eq!(status, 200, "{v}");
    assert_eq!(ids(v["messages"].as_array().unwrap()), [u1, t1, r2, t2]);
    one_chosen_each(&state).await;
    all_reachable(&state, tid).await;
}

/// A finished MCP task's result entering thread `tid` at its line's end;
/// its message id.
pub(super) async fn deliver(state: &SharedState, tid: i64, task: &str) -> i64 {
    let id = store::mcp_tasks::insert(
        &state.db,
        &store::mcp_tasks::NewMcpTask {
            server_id: 9,
            server_label: "desktop",
            task_id: task,
            thread_id: tid,
            tool: "desktop__build",
            call_id: task,
            started_by: None,
            status: "working",
            status_message: None,
            poll_interval_ms: None,
            ttl_ms: None,
        },
    )
    .await
    .unwrap();
    let ended = store::mcp_tasks::Ended {
        status: "completed",
        status_message: None,
        result: r#"[{"type":"text","text":"built"}]"#,
        ended_by: None,
    };
    assert!(store::mcp_tasks::end(&state.db, id, &ended).await.unwrap());
    assert_eq!(state.deliver_chat_tasks_for_tests(tid).await, 1);
    let nodes = store::chat_tree::nodes_of(&state.db, tid).await.unwrap();
    nodes.iter().map(|n| n.id).max().unwrap()
}

/// Regenerate, Edit and a switch on a message the read does not show (an
/// answer above it is set aside: a stale view) are `409 not_on_line`, with
/// no model call and nothing written; once the line is switched back they
/// work.
#[tokio::test]
async fn an_action_on_a_message_the_read_does_not_show_is_refused() {
    let mock = MockServer::start().await;
    numbered(&mock, 0, Duration::ZERO).await;
    let (state, gw) = gateway(&mock, UpstreamKind::Generic, Protocol::OpenaiCompatible).await;
    let tid = thread(&gw).await;
    let (u1, a1) = send(&gw, tid, "one").await;
    let (u2, a2) = send(&gw, tid, "two").await;
    let (_, c2) = regenerate(&gw, tid, a2).await;
    let (_, b1) = regenerate(&gw, tid, a1).await;
    assert_eq!(ids(&read(&gw, tid).await), [u1, b1]);
    let before = calls(&mock).await;
    let tree = store::chat_tree::nodes_of(&state.db, tid).await.unwrap();

    let refused = |r: reqwest::Response| async move {
        let status = r.status().as_u16();
        let v: Value = r.json().await.unwrap();
        assert_eq!(
            (status, v["code"].as_str()),
            (409, Some("not_on_line")),
            "{v}"
        );
    };
    for mid in [c2, u2] {
        refused(
            post(
                &gw,
                &format!("/chat/api/threads/{tid}/messages/{mid}/regenerate"),
                json!({}),
            )
            .await,
        )
        .await;
        refused(
            post(
                &gw,
                &format!("/chat/api/threads/{tid}/messages/{mid}/edit"),
                json!({"content": "changed"}),
            )
            .await,
        )
        .await;
    }
    let (status, v) = choose(&gw, tid, a2).await;
    assert_eq!(
        (status, v["code"].as_str()),
        (409, Some("not_on_line")),
        "{v}"
    );
    assert_eq!(calls(&mock).await, before, "no model was called");
    assert_eq!(
        store::chat_tree::nodes_of(&state.db, tid).await.unwrap(),
        tree,
        "nothing was written"
    );

    // Back on the line: the switch below works.
    let (status, _) = choose(&gw, tid, a1).await;
    assert_eq!(status, 200);
    let (status, v) = choose(&gw, tid, a2).await;
    assert_eq!(status, 200, "{v}");
    assert_eq!(ids(v["messages"].as_array().unwrap()), [u1, a1, u2, a2]);
}

/// The pure walk's answer point: past a run of user messages and task
/// results, to where their answers hang.
#[test]
fn the_answer_point_is_the_end_of_the_run_its_turn_answered() {
    use store::chat_tree::{answer_point, on_line, Node};
    let n = |id: i64, parent: Option<i64>, chosen: bool, reply: bool| Node {
        id,
        parent,
        chosen,
        reply,
        result: false,
    };
    // 1 user → 2 user → 3 reply → 4 user → 5 tool → 6 reply.
    let nodes = [
        n(1, None, true, false),
        n(2, Some(1), true, false),
        n(3, Some(2), true, true),
        n(4, Some(3), true, false),
        n(5, Some(4), true, false),
        n(6, Some(5), true, true),
    ];
    assert_eq!(answer_point(&nodes, 1), Some(2));
    assert_eq!(answer_point(&nodes, 2), Some(2));
    assert_eq!(answer_point(&nodes, 3), Some(2));
    assert_eq!(answer_point(&nodes, 4), Some(5));
    assert_eq!(answer_point(&nodes, 6), Some(5));
    assert_eq!(answer_point(&nodes, 9), None);
    // A run that ends the line without an answer: at its end.
    let open = [n(1, None, true, false), n(2, Some(1), true, false)];
    assert_eq!(answer_point(&open, 1), Some(2));
    // A fork, whatever its roles, is where the answers already hang, and
    // every child of it is a variant.
    let forked = [
        n(1, None, true, false),
        n(2, Some(1), false, false),
        n(3, Some(1), true, true),
    ];
    assert_eq!(answer_point(&forked, 1), Some(1));
    assert!(on_line(&forked, 3) && !on_line(&forked, 2));
    let v = store::chat_tree::all_variants(&forked);
    assert_eq!(v[&2].ids, [2, 3]);
    assert_eq!(v[&3].index, 2);
}
