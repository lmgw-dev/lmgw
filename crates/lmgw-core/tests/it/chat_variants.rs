//! Answers kept side by side (chat-complete design §3, migration 0122): a
//! regenerate adds an answer to a message and keeps the earlier one with
//! what followed it, the thread reads as its chosen line with `variants` on
//! the replies given more than once, `POST …/variant` switches, a delete
//! takes what follows the message, the exports carry the tree, and every
//! write leaves no message outside it.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use lmgw_core::config::{Protocol, UpstreamKind};
use lmgw_core::state::SharedState;
use lmgw_core::store;
use serde_json::{json, Value};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

use crate::chat_actions::{gateway, get_json, openai_sse, post, sse_events};
use crate::common::Gw;

/// Deletes take what follows; the delete's count is known before it.
mod deletes;
/// Random threads through the real write paths: nothing is lost.
mod property;
/// Where a regenerate hangs its answer, and what the read refuses to act on.
mod runs;

/// Answer every `/chat/completions` with "answer N", N counting from 1,
/// after `delay` for the first `slow` calls.
async fn numbered(mock: &MockServer, slow: usize, delay: Duration) {
    let n = Arc::new(AtomicUsize::new(0));
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(move |_: &Request| {
            let i = n.fetch_add(1, Ordering::SeqCst) + 1;
            let t = ResponseTemplate::new(200).set_body_raw(
                openai_sse(&format!("answer {i}"), 3, 2),
                "text/event-stream",
            );
            if i <= slow {
                t.set_delay(delay)
            } else {
                t
            }
        })
        .mount(mock)
        .await;
}

async fn thread(gw: &Gw) -> i64 {
    post(gw, "/chat/api/threads", json!({"model_alias": "m"}))
        .await
        .json::<Value>()
        .await
        .unwrap()["id"]
        .as_i64()
        .unwrap()
}

/// A streamed turn's `(turn's user message id, done's message id)`.
fn ids_of(body: &str) -> (Option<i64>, i64) {
    let events = sse_events(body);
    let user = events
        .iter()
        .find(|(e, _)| e == "turn")
        .and_then(|(_, d)| d["user_message_id"].as_i64());
    let done = events
        .iter()
        .find(|(e, _)| e == "done")
        .unwrap_or_else(|| panic!("no done frame: {body}"));
    (user, done.1["message_id"].as_i64().unwrap_or(0))
}

async fn send(gw: &Gw, tid: i64, text: &str) -> (i64, i64) {
    let body = post(
        gw,
        &format!("/chat/api/threads/{tid}/send"),
        json!({"content": text}),
    )
    .await
    .text()
    .await
    .unwrap();
    let (u, r) = ids_of(&body);
    (u.unwrap(), r)
}

async fn regenerate(gw: &Gw, tid: i64, mid: i64) -> (Option<i64>, i64) {
    let body = post(
        gw,
        &format!("/chat/api/threads/{tid}/messages/{mid}/regenerate"),
        json!({}),
    )
    .await
    .text()
    .await
    .unwrap();
    ids_of(&body)
}

async fn choose(gw: &Gw, tid: i64, mid: i64) -> (u16, Value) {
    let r = post(
        gw,
        &format!("/chat/api/threads/{tid}/variant"),
        json!({"message_id": mid}),
    )
    .await;
    (r.status().as_u16(), r.json().await.unwrap())
}

async fn read(gw: &Gw, tid: i64) -> Vec<Value> {
    get_json(gw, &format!("/chat/api/threads/{tid}")).await["messages"]
        .as_array()
        .unwrap()
        .clone()
}

fn ids(msgs: &[Value]) -> Vec<i64> {
    msgs.iter().map(|m| m["id"].as_i64().unwrap()).collect()
}

fn texts(msgs: &[Value]) -> Vec<String> {
    msgs.iter()
        .map(|m| m["content"].as_str().unwrap().to_string())
        .collect()
}

/// The user and assistant turns of the upstream's last chat request.
async fn last_prompt(mock: &MockServer) -> Vec<String> {
    let seen = mock.received_requests().await.unwrap();
    let last = seen
        .iter()
        .rev()
        .find(|r| r.method.as_str() == "POST")
        .unwrap();
    let body: Value = serde_json::from_slice(&last.body).unwrap();
    body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["role"] != "system")
        .map(|m| match &m["content"] {
            Value::String(s) => s.clone(),
            Value::Array(parts) => parts
                .iter()
                .filter_map(|p| p["text"].as_str())
                .collect::<Vec<_>>()
                .join("|"),
            other => other.to_string(),
        })
        .collect()
}

/// Every message of the database outside its thread's tree: a parent that
/// is not in the thread, or a second message without one.
pub(crate) async fn outside_the_tree(state: &SharedState) -> Vec<(i64, i64)> {
    sqlx::query_as(
        "SELECT m.thread_id, m.id FROM chat_messages m
         WHERE (m.parent_id IS NULL
                AND m.id <> (SELECT MIN(id) FROM chat_messages WHERE thread_id = m.thread_id))
            OR (m.parent_id IS NOT NULL
                AND NOT EXISTS (SELECT 1 FROM chat_messages p
                                WHERE p.id = m.parent_id AND p.thread_id = m.thread_id))
         ORDER BY m.id",
    )
    .fetch_all(&state.db)
    .await
    .unwrap()
}

/// Every message of thread `tid` is in the conversation or reachable by
/// switching: connected to its first message through parents, none outside.
async fn all_reachable(state: &SharedState, tid: i64) {
    let nodes = store::chat_tree::nodes_of(&state.db, tid).await.unwrap();
    let w = store::chat_tree::walk(&nodes);
    assert!(w.outside.is_empty(), "outside the tree: {:?}", w.outside);
    let loose: Vec<i64> = nodes
        .iter()
        .filter(|n| n.parent.is_none_or(|p| !nodes.iter().any(|m| m.id == p)))
        .map(|n| n.id)
        .collect();
    assert!(loose.len() <= 1, "more than one first message: {loose:?}");
    for n in &nodes {
        let path = store::chat_tree::path_to(&nodes, n.id).unwrap();
        assert_eq!(
            path.first().copied(),
            loose.first().copied(),
            "message {} does not lead back to the first: {path:?}",
            n.id
        );
    }
}

/// Among every message's answers, exactly one is chosen.
async fn one_chosen_each(state: &SharedState) {
    let bad: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT parent_id, SUM(chosen) FROM chat_messages WHERE parent_id IS NOT NULL
         GROUP BY parent_id HAVING SUM(chosen) <> 1",
    )
    .fetch_all(&state.db)
    .await
    .unwrap();
    assert!(
        bad.is_empty(),
        "parents without exactly one chosen child: {bad:?}"
    );
}

#[tokio::test]
async fn regenerating_the_middle_reply_keeps_it_with_its_later_turns() {
    let mock = MockServer::start().await;
    numbered(&mock, 0, Duration::ZERO).await;
    let (state, gw) = gateway(&mock, UpstreamKind::Generic, Protocol::OpenaiCompatible).await;
    let tid = thread(&gw).await;
    let (u1, a1) = send(&gw, tid, "one").await;
    let (u2, a2) = send(&gw, tid, "two").await;
    let (u3, a3) = send(&gw, tid, "three").await;
    assert_eq!(ids(&read(&gw, tid).await), [u1, a1, u2, a2, u3, a3]);

    // The middle reply again: the conversation up to its message is what
    // the model reads, and the new answer is chosen without the later turns.
    let (user, b2) = regenerate(&gw, tid, a2).await;
    assert_eq!(user, None, "no user message was written");
    assert_eq!(last_prompt(&mock).await, ["one", "answer 1", "two"]);
    let msgs = read(&gw, tid).await;
    assert_eq!(ids(&msgs), [u1, a1, u2, b2]);
    assert_eq!(msgs[3]["content"], "answer 4");
    assert_eq!(msgs[3]["parent_id"], u2);
    assert_eq!(
        msgs[3]["variants"],
        json!({"index": 2, "count": 2, "ids": [a2, b2]})
    );
    assert!(msgs[1].get("variants").is_none(), "{}", msgs[1]);
    assert!(msgs[0].get("parent_id").is_none(), "{}", msgs[0]);

    // Back: the first answer with what followed it, and forth again.
    let (status, v) = choose(&gw, tid, a2).await;
    assert_eq!(status, 200, "{v}");
    let back = v["messages"].as_array().unwrap();
    assert_eq!(ids(back), [u1, a1, u2, a2, u3, a3]);
    assert_eq!(back[3]["variants"]["index"], 1);
    assert_eq!(ids(&read(&gw, tid).await), [u1, a1, u2, a2, u3, a3]);
    let (status, v) = choose(&gw, tid, b2).await;
    assert_eq!(status, 200, "{v}");
    assert_eq!(ids(v["messages"].as_array().unwrap()), [u1, a1, u2, b2]);

    // The next turn goes on from the chosen answer and reads only its line.
    let (u4, a4) = send(&gw, tid, "four").await;
    assert_eq!(
        last_prompt(&mock).await,
        ["one", "answer 1", "two", "answer 4", "four"]
    );
    assert_eq!(ids(&read(&gw, tid).await), [u1, a1, u2, b2, u4, a4]);

    // Deleting the chosen answer takes its two later messages and chooses
    // the answer written before it.
    let r = post(
        &gw,
        &format!("/chat/api/threads/{tid}/messages/{b2}/delete"),
        json!({}),
    )
    .await;
    assert_eq!(r.status(), 200);
    let v: Value = r.json().await.unwrap();
    assert_eq!(
        v,
        json!({"ok": true, "deleted": 3, "ids": [b2, u4, a4], "chosen": a2})
    );
    let msgs = read(&gw, tid).await;
    assert_eq!(ids(&msgs), [u1, a1, u2, a2, u3, a3]);
    assert!(msgs[3].get("variants").is_none(), "one answer is left");
    assert_eq!(outside_the_tree(&state).await, vec![]);
    one_chosen_each(&state).await;
}

#[tokio::test]
async fn a_regenerated_user_message_keeps_its_earlier_answer_and_a_delete_reports_what_went() {
    let mock = MockServer::start().await;
    numbered(&mock, 0, Duration::ZERO).await;
    let (state, gw) = gateway(&mock, UpstreamKind::Generic, Protocol::OpenaiCompatible).await;
    let tid = thread(&gw).await;
    let (u1, a1) = send(&gw, tid, "one").await;
    let (u2, a2) = send(&gw, tid, "two").await;
    let (user, b1) = regenerate(&gw, tid, u1).await;
    assert_eq!(user, Some(u1), "the stream names the message it answers");
    let msgs = read(&gw, tid).await;
    assert_eq!(ids(&msgs), [u1, b1]);
    assert_eq!(msgs[1]["variants"]["ids"], json!([a1, b1]));

    // A delete of the last message: it alone, nothing chosen in its place
    // when it was the only answer… and here it has a sibling.
    let r = post(
        &gw,
        &format!("/chat/api/threads/{tid}/messages/{b1}/delete"),
        json!({}),
    )
    .await;
    let v: Value = r.json().await.unwrap();
    assert_eq!(
        v,
        json!({"ok": true, "deleted": 1, "ids": [b1], "chosen": a1})
    );
    assert_eq!(ids(&read(&gw, tid).await), [u1, a1, u2, a2]);

    // Deleting a user message takes what follows it.
    let r = post(
        &gw,
        &format!("/chat/api/threads/{tid}/messages/{u2}/delete"),
        json!({}),
    )
    .await;
    let v: Value = r.json().await.unwrap();
    assert_eq!(v, json!({"ok": true, "deleted": 2, "ids": [u2, a2]}));
    assert_eq!(ids(&read(&gw, tid).await), [u1, a1]);
    assert_eq!(outside_the_tree(&state).await, vec![]);
    one_chosen_each(&state).await;
}

#[tokio::test]
async fn the_variant_route_refuses_what_is_no_reply_or_not_the_thread_s() {
    let mock = MockServer::start().await;
    numbered(&mock, 0, Duration::ZERO).await;
    let (state, gw) = gateway(&mock, UpstreamKind::Generic, Protocol::OpenaiCompatible).await;
    let tid = thread(&gw).await;
    let (u1, a1) = send(&gw, tid, "one").await;
    let other = thread(&gw).await;

    let (status, v) = choose(&gw, tid, u1).await;
    assert_eq!(status, 400, "{v}");
    assert_eq!(
        (v["code"].as_str(), v["field"].as_str()),
        (Some("invalid_input"), Some("message_id"))
    );
    let (status, v) = choose(&gw, other, a1).await;
    assert_eq!(
        (status, v["code"].as_str()),
        (404, Some("not_found")),
        "{v}"
    );
    let (status, v) = choose(&gw, 987_654, a1).await;
    assert_eq!(
        (status, v["code"].as_str()),
        (404, Some("not_found")),
        "{v}"
    );
    // The chosen one already: nothing changes, the thread is the answer.
    let (status, v) = choose(&gw, tid, a1).await;
    assert_eq!(status, 200, "{v}");
    assert_eq!(ids(v["messages"].as_array().unwrap()), [u1, a1]);

    // While a reply is being written, a switch would throw it away: refused,
    // and nothing changed.
    let (_, b1) = regenerate(&gw, tid, a1).await;
    let held = state.chat_turn_held_for_tests(tid).await;
    let (status, v) = choose(&gw, tid, a1).await;
    assert_eq!(
        (status, v["code"].as_str()),
        (409, Some("turn_running")),
        "{v}"
    );
    drop(held);
    assert_eq!(ids(&read(&gw, tid).await), [u1, b1]);
    let (status, _) = choose(&gw, tid, a1).await;
    assert_eq!(status, 200);
}

#[tokio::test]
async fn a_regenerate_while_a_reply_streams_or_twice_at_once_leaves_one_answer_chosen() {
    let mock = MockServer::start().await;
    // The second and third calls are slow: the send's and the first
    // regenerate's, which the next write supersedes.
    let n = Arc::new(AtomicUsize::new(0));
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(move |_: &Request| {
            let i = n.fetch_add(1, Ordering::SeqCst) + 1;
            let t = ResponseTemplate::new(200).set_body_raw(
                openai_sse(&format!("answer {i}"), 3, 2),
                "text/event-stream",
            );
            if i == 2 || i == 3 {
                t.set_delay(Duration::from_secs(3))
            } else {
                t
            }
        })
        .mount(&mock)
        .await;
    let (state, gw) = gateway(&mock, UpstreamKind::Generic, Protocol::OpenaiCompatible).await;
    let tid = thread(&gw).await;
    let (u1, a1) = send(&gw, tid, "one").await;

    // A send whose reply is still on its way, and a regenerate of the first
    // reply meanwhile: the send's turn is cancelled and saves nothing.
    let slow = {
        let gw = gw.clone();
        tokio::spawn(async move {
            post(
                &gw,
                &format!("/chat/api/threads/{tid}/send"),
                json!({"content": "two"}),
            )
            .await
            .text()
            .await
            .unwrap()
        })
    };
    wait_for_calls(&mock, 2).await;
    let first = {
        let gw = gw.clone();
        tokio::spawn(async move { regenerate(&gw, tid, a1).await })
    };
    wait_for_calls(&mock, 3).await;
    // A second regenerate while the first one runs: the first is cancelled.
    let (_, b1) = regenerate(&gw, tid, a1).await;
    let (_, superseded) = first.await.unwrap();
    assert_eq!(superseded, 0, "the first regenerate saved nothing");
    let send_body = slow.await.unwrap();
    assert!(send_body.contains("superseded"), "{send_body}");

    let msgs = read(&gw, tid).await;
    assert_eq!(ids(&msgs), [u1, b1], "{msgs:?}");
    assert_eq!(msgs[1]["variants"]["count"], 2);
    // The send's user message stays with the answer it followed.
    let (status, v) = choose(&gw, tid, a1).await;
    assert_eq!(status, 200, "{v}");
    assert_eq!(
        texts(v["messages"].as_array().unwrap()),
        ["one", "answer 1", "two"]
    );
    assert_eq!(outside_the_tree(&state).await, vec![]);
    one_chosen_each(&state).await;
}

async fn wait_for_calls(mock: &MockServer, n: usize) {
    for _ in 0..500 {
        let seen = mock.received_requests().await.unwrap_or_default();
        if seen.iter().filter(|r| r.method.as_str() == "POST").count() >= n {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the upstream never got call {n}");
}

#[tokio::test]
async fn the_exports_write_the_line_and_the_tree() {
    let mock = MockServer::start().await;
    numbered(&mock, 0, Duration::ZERO).await;
    let (_state, gw) = gateway(&mock, UpstreamKind::Generic, Protocol::OpenaiCompatible).await;
    let tid = thread(&gw).await;
    let (u1, a1) = send(&gw, tid, "one").await;
    let (u2, a2) = send(&gw, tid, "two").await;
    let (_, b1) = regenerate(&gw, tid, a1).await;

    let md = gw
        .client()
        .get(format!("{gw}/chat/api/threads/{tid}/export?format=md"))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(md.contains("answer 3"), "{md}");
    assert!(!md.contains("answer 1") && !md.contains("two"), "{md}");

    let file: Value = gw
        .client()
        .get(format!("{gw}/chat/api/threads/{tid}/export?format=json"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let typed: lmgw_api_types::chat_export::ChatExport =
        serde_json::from_value(file.clone()).unwrap();
    let tree: Vec<(i64, Option<i64>, bool)> = typed
        .messages
        .iter()
        .map(|m| (m.id, m.parent_id, m.chosen))
        .collect();
    assert_eq!(
        tree,
        [
            (u1, None, true),
            (a1, Some(u1), false),
            (u2, Some(a1), true),
            (a2, Some(u2), true),
            (b1, Some(u1), true),
        ]
    );
    // The chosen line read back from the file is the thread's.
    let mut line = vec![u1];
    while let Some(next) = tree
        .iter()
        .find(|(_, p, c)| *p == line.last().copied() && *c)
    {
        line.push(next.0);
    }
    assert_eq!(line, ids(&read(&gw, tid).await));
}

#[tokio::test]
async fn a_message_outside_the_tree_is_shown_after_the_line_and_appends_go_after_it() {
    let mock = MockServer::start().await;
    numbered(&mock, 0, Duration::ZERO).await;
    let (state, gw) = gateway(&mock, UpstreamKind::Generic, Protocol::OpenaiCompatible).await;
    let tid = thread(&gw).await;
    let (u1, a1) = send(&gw, tid, "one").await;
    // A write that names no parent (none of the gateway's do).
    let stray: i64 = sqlx::query_scalar(
        "INSERT INTO chat_messages (thread_id, role, content, reasoning)
         VALUES (?1, 'user', 'stray', '') RETURNING id",
    )
    .bind(tid)
    .fetch_one(&state.db)
    .await
    .unwrap();
    assert_eq!(outside_the_tree(&state).await, vec![(tid, stray)]);
    assert_eq!(ids(&read(&gw, tid).await), [u1, a1, stray]);
    let (u2, a2) = send(&gw, tid, "two").await;
    assert_eq!(ids(&read(&gw, tid).await), [u1, a1, stray, u2, a2]);
    // Two user turns in a row go as one.
    assert_eq!(
        last_prompt(&mock).await,
        ["one", "answer 1", "stray\n\ntwo"]
    );
}

#[tokio::test]
async fn a_temporary_thread_keeps_its_answers_and_keep_stores_the_tree() {
    let mock = MockServer::start().await;
    numbered(&mock, 0, Duration::ZERO).await;
    let (state, gw) = gateway(&mock, UpstreamKind::Generic, Protocol::OpenaiCompatible).await;
    let tid = post(
        &gw,
        "/chat/api/threads",
        json!({"model_alias": "m", "temporary": true}),
    )
    .await
    .json::<Value>()
    .await
    .unwrap()["id"]
        .as_i64()
        .unwrap();
    assert!(tid < 0);
    let (u1, a1) = send(&gw, tid, "one").await;
    let (_u2, _a2) = send(&gw, tid, "two").await;
    let (_, b1) = regenerate(&gw, tid, a1).await;
    let msgs = read(&gw, tid).await;
    assert_eq!(ids(&msgs), [u1, b1]);
    assert_eq!(msgs[1]["variants"]["ids"], json!([a1, b1]));
    let (status, v) = choose(&gw, tid, a1).await;
    assert_eq!(status, 200, "{v}");
    assert_eq!(
        texts(v["messages"].as_array().unwrap()),
        ["one", "answer 1", "two", "answer 2"]
    );

    let kept = post(&gw, &format!("/chat/api/threads/{tid}/persist"), json!({}))
        .await
        .json::<Value>()
        .await
        .unwrap()["id"]
        .as_i64()
        .unwrap();
    let msgs = read(&gw, kept).await;
    assert_eq!(texts(&msgs), ["one", "answer 1", "two", "answer 2"]);
    assert_eq!(msgs[1]["variants"]["count"], 2);
    let other = msgs[1]["variants"]["ids"][1].as_i64().unwrap();
    let (status, v) = choose(&gw, kept, other).await;
    assert_eq!(status, 200, "{v}");
    assert_eq!(
        texts(v["messages"].as_array().unwrap()),
        ["one", "answer 3"]
    );
    assert_eq!(outside_the_tree(&state).await, vec![]);
    one_chosen_each(&state).await;
}

#[tokio::test]
async fn a_task_result_and_a_resend_stay_in_the_tree() {
    let mock = MockServer::start().await;
    numbered(&mock, 0, Duration::ZERO).await;
    let (state, gw) = gateway(&mock, UpstreamKind::Generic, Protocol::OpenaiCompatible).await;
    let tid = thread(&gw).await;
    let (u1, a1) = send(&gw, tid, "one").await;
    // A late task result entering the thread lands at the end of the line.
    let id = store::mcp_tasks::insert(
        &state.db,
        &store::mcp_tasks::NewMcpTask {
            server_id: 9,
            server_label: "desktop",
            task_id: "t1",
            thread_id: tid,
            tool: "desktop__build",
            call_id: "call_1",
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
    let msgs = read(&gw, tid).await;
    assert_eq!(msgs.len(), 3, "{msgs:?}");
    let result = msgs[2]["id"].as_i64().unwrap();
    assert_eq!(msgs[2]["parent_id"], a1);

    // A resend of the first message deletes its answers and keeps the
    // result after it, answered again.
    let body = post(
        &gw,
        &format!("/chat/api/threads/{tid}/messages/{u1}/edit"),
        json!({"content": "one again"}),
    )
    .await
    .text()
    .await
    .unwrap();
    let (_, r) = ids_of(&body);
    let msgs = read(&gw, tid).await;
    assert_eq!(ids(&msgs), [u1, result, r]);
    assert_eq!(msgs[1]["parent_id"], u1);
    assert_eq!(outside_the_tree(&state).await, vec![]);
    one_chosen_each(&state).await;
}

/// The pure walk: the chosen line, what a delete takes and who is chosen
/// after it, and a message outside the tree after the line.
#[test]
fn the_walk_reads_the_chosen_line_and_shows_what_lies_outside() {
    use store::chat_tree::{heir, path_to, subtree, walk, Node};
    let n = |id: i64, parent: Option<i64>, chosen: bool| Node {
        id,
        parent,
        chosen,
        reply: id % 2 == 0,
        result: false,
    };
    // 1 → 2 → 3 → 4, and 2's sibling 6 (chosen) → 7; 9 has no parent.
    let nodes = [
        n(1, None, true),
        n(2, Some(1), false),
        n(3, Some(2), true),
        n(4, Some(3), true),
        n(6, Some(1), true),
        n(7, Some(6), true),
        n(9, None, true),
    ];
    let w = walk(&nodes);
    let line: Vec<i64> = w.line.iter().map(|&i| nodes[i].id).collect();
    assert_eq!(line, [1, 6, 7, 9]);
    assert_eq!(w.outside, [9]);
    assert_eq!(subtree(&nodes, 2), [2, 3, 4]);
    assert_eq!(path_to(&nodes, 4), Some(vec![1, 2, 3, 4]));
    assert_eq!(heir(&nodes, 6), Some(2));
    assert_eq!(heir(&nodes, 2), Some(6));
    assert_eq!(heir(&nodes, 3), None);
}
