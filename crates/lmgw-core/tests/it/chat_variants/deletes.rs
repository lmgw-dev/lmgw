//! A delete takes the message and everything under it (the owner's rule,
//! chat-complete design §3), and the read says how many that is before it
//! (`following`): the count a client asks about is the one that goes.

use super::*;

async fn delete(gw: &Gw, tid: i64, mid: i64) -> (u16, Value) {
    let r = post(
        gw,
        &format!("/chat/api/threads/{tid}/messages/{mid}/delete"),
        json!({}),
    )
    .await;
    (r.status().as_u16(), r.json().await.unwrap())
}

/// `following` of message `mid` as the thread's read gives it (0 when
/// absent).
fn following(msgs: &[Value], mid: i64) -> u64 {
    msgs.iter()
        .find(|m| m["id"] == mid)
        .and_then(|m| m["following"].as_u64())
        .unwrap_or(0)
}

#[tokio::test]
async fn a_middle_message_goes_with_everything_after_it_as_its_count_said() {
    let mock = MockServer::start().await;
    numbered(&mock, 0, Duration::ZERO).await;
    let (state, gw) = gateway(&mock, UpstreamKind::Generic, Protocol::OpenaiCompatible).await;
    let tid = thread(&gw).await;
    let (u1, a1) = send(&gw, tid, "one").await;
    let (u2, a2) = send(&gw, tid, "two").await;
    let (u3, a3) = send(&gw, tid, "three").await;
    let msgs = read(&gw, tid).await;
    assert_eq!(following(&msgs, u2), 3);
    assert_eq!(following(&msgs, a3), 0, "the last message has none");
    assert!(msgs[5].get("following").is_none(), "absent at 0");

    // The middle reply: it and the three after it.
    let (status, v) = delete(&gw, tid, a2).await;
    assert_eq!(status, 200, "{v}");
    assert_eq!(v, json!({"ok": true, "deleted": 3, "ids": [a2, u3, a3]}));
    assert_eq!(ids(&read(&gw, tid).await), [u1, a1, u2]);

    // The last message: it alone.
    let (_, v) = delete(&gw, tid, u2).await;
    assert_eq!(v, json!({"ok": true, "deleted": 1, "ids": [u2]}));
    assert_eq!(ids(&read(&gw, tid).await), [u1, a1]);

    // A middle user message.
    let (u4, a4) = send(&gw, tid, "four").await;
    let (u5, a5) = send(&gw, tid, "five").await;
    let msgs = read(&gw, tid).await;
    let (_, v) = delete(&gw, tid, u4).await;
    assert_eq!(v["deleted"], following(&msgs, u4) + 1);
    assert_eq!(v["ids"], json!([u4, a4, u5, a5]));
    assert_eq!(ids(&read(&gw, tid).await), [u1, a1]);
    assert_eq!(outside_the_tree(&state).await, vec![]);
}

/// A chosen answer with later turns goes with them; its sibling becomes
/// the chosen one and its own later turns show. The count the read gave
/// includes nothing of the sibling's, and an aside answer under a message
/// is counted with it.
#[tokio::test]
async fn a_variant_goes_with_its_turns_and_its_sibling_comes_back_with_its_own() {
    let mock = MockServer::start().await;
    numbered(&mock, 0, Duration::ZERO).await;
    let (state, gw) = gateway(&mock, UpstreamKind::Generic, Protocol::OpenaiCompatible).await;
    let tid = thread(&gw).await;
    let (u1, a1) = send(&gw, tid, "one").await;
    let (u2, a2) = send(&gw, tid, "two").await;
    let (_, b1) = regenerate(&gw, tid, a1).await;
    let (u3, a3) = send(&gw, tid, "three").await;
    let msgs = read(&gw, tid).await;
    assert_eq!(ids(&msgs), [u1, b1, u3, a3]);
    // u1 holds both answers and all they lead to.
    assert_eq!(following(&msgs, u1), 6);
    assert_eq!(following(&msgs, b1), 2);

    let (status, v) = delete(&gw, tid, b1).await;
    assert_eq!(status, 200, "{v}");
    assert_eq!(
        v,
        json!({"ok": true, "deleted": 3, "ids": [b1, u3, a3], "chosen": a1})
    );
    assert_eq!(ids(&read(&gw, tid).await), [u1, a1, u2, a2]);
    one_chosen_each(&state).await;
    all_reachable(&state, tid).await;

    let (status, v) = delete(&gw, 987_654, a1).await;
    assert_eq!((status, v["code"].as_str()), (404, Some("not_found")));
    let other = thread(&gw).await;
    let (status, v) = delete(&gw, other, a1).await;
    assert_eq!((status, v["code"].as_str()), (404, Some("not_found")));
    assert_eq!(ids(&read(&gw, tid).await), [u1, a1, u2, a2]);
}

/// A delete while a reply streams stops that turn: its reply is not saved,
/// and the delete takes what it reported.
#[tokio::test]
async fn a_delete_during_a_turn_stops_it_and_takes_what_it_says() {
    let mock = MockServer::start().await;
    numbered(&mock, 2, Duration::from_secs(3)).await;
    let (state, gw) = gateway(&mock, UpstreamKind::Generic, Protocol::OpenaiCompatible).await;
    let tid = thread(&gw).await;
    // The first call is slow too: let it come back before going on.
    let (u1, a1) = send(&gw, tid, "one").await;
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
    let msgs = read(&gw, tid).await;
    let u2 = msgs[2]["id"].as_i64().unwrap();
    let (status, v) = delete(&gw, tid, a1).await;
    assert_eq!(status, 200, "{v}");
    assert_eq!(v, json!({"ok": true, "deleted": 2, "ids": [a1, u2]}));
    let body = slow.await.unwrap();
    let saved = sse_events(&body)
        .iter()
        .find(|(e, _)| e == "done")
        .and_then(|(_, d)| d["message_id"].as_i64())
        .unwrap_or(0);
    assert_eq!(saved, 0, "the stopped turn saved nothing: {body}");
    assert_eq!(ids(&read(&gw, tid).await), [u1]);
    assert_eq!(outside_the_tree(&state).await, vec![]);
}

/// An edit and resend deletes as many messages as the read's
/// `resend_deletes` said: the answer kept aside by a regenerate too, but
/// not a late task result, which stays after the message.
#[tokio::test]
async fn a_resend_deletes_as_many_as_the_read_said_and_keeps_the_task_result() {
    let mock = MockServer::start().await;
    numbered(&mock, 0, Duration::ZERO).await;
    let (state, gw) = gateway(&mock, UpstreamKind::Generic, Protocol::OpenaiCompatible).await;
    let tid = thread(&gw).await;
    let (u1, a1) = send(&gw, tid, "one").await;
    let (_, b1) = regenerate(&gw, tid, a1).await;
    let result = super::runs::deliver(&state, tid, "t1").await;
    let (u2, a2) = send(&gw, tid, "two").await;
    let msgs = read(&gw, tid).await;
    assert_eq!(ids(&msgs), [u1, b1, result, u2, a2]);
    let resend = |mid: i64| {
        msgs.iter()
            .find(|m| m["id"] == mid)
            .and_then(|m| m["resend_deletes"].as_u64())
            .unwrap_or(0)
    };
    // a1 (aside), b1, u2, a2 go; the result stays.
    assert_eq!(following(&msgs, u1), 5);
    assert_eq!(resend(u1), 4, "four shown after it but the result, plus a1");
    assert_eq!(resend(u2), 1);
    assert_eq!(resend(a2), 0, "absent on the last message");
    assert!(msgs[1].get("resend_deletes").is_none(), "a reply has none");

    let before = stored_count(&state, tid).await;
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
    assert!(r > 0, "{body}");
    // The new reply came, and exactly what the read said went.
    assert_eq!(
        before + 1 - stored_count(&state, tid).await,
        resend(u1) as i64
    );
    assert_eq!(ids(&read(&gw, tid).await), [u1, result, r]);
    assert_eq!(outside_the_tree(&state).await, vec![]);
}

/// How many messages thread `tid` stores, aside ones included.
async fn stored_count(state: &SharedState, tid: i64) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM chat_messages WHERE thread_id = ?1")
        .bind(tid)
        .fetch_one(&state.db)
        .await
        .unwrap()
}

/// A delete that says how many messages the user was told go along
/// (`expect`) deletes nothing when another number is under the message by
/// then (another device wrote a turn between the read and the delete): a
/// 409 following_changed with the number now, which a second delete
/// confirms. Without `expect`, and without any body, it takes what is
/// there, as before.
#[tokio::test]
async fn a_delete_told_another_count_deletes_nothing_and_names_the_count_now() {
    let mock = MockServer::start().await;
    numbered(&mock, 0, Duration::ZERO).await;
    let (state, gw) = gateway(&mock, UpstreamKind::Generic, Protocol::OpenaiCompatible).await;
    let tid = thread(&gw).await;
    let (u1, a1) = send(&gw, tid, "one").await;
    let (u2, a2) = send(&gw, tid, "two").await;
    let told = following(&read(&gw, tid).await, a1);
    assert_eq!(told, 2);
    // Another device's turn lands meanwhile.
    let (u3, a3) = send(&gw, tid, "three").await;
    let url = format!("/chat/api/threads/{tid}/messages/{a1}/delete");
    let r = post(&gw, &url, json!({"expect": told})).await;
    assert_eq!(r.status(), 409);
    let v: Value = r.json().await.unwrap();
    assert_eq!(v["code"], "following_changed", "{v}");
    assert_eq!(v["field"], "expect");
    assert_eq!(v["following"], 4, "{v}");
    assert!(
        v["message"].as_str().unwrap().contains("4 messages follow"),
        "{v}"
    );
    assert_eq!(ids(&read(&gw, tid).await), [u1, a1, u2, a2, u3, a3]);

    // Asked again with the number now: it goes with all four.
    let r = post(&gw, &url, json!({"expect": 4})).await;
    assert_eq!(r.status(), 200);
    let v: Value = r.json().await.unwrap();
    assert_eq!(v["ids"], json!([a1, u2, a2, u3, a3]));
    assert_eq!(ids(&read(&gw, tid).await), [u1]);

    // No expect, and no body at all: whatever is under it goes.
    let (_, b) = send(&gw, tid, "four").await;
    let (_, c) = send(&gw, tid, "five").await;
    let (_, v) = delete(&gw, tid, c).await;
    assert_eq!(v["deleted"], 1);
    let r = gw
        .client()
        .post(format!("{gw}/chat/api/threads/{tid}/messages/{b}/delete"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let v: Value = r.json().await.unwrap();
    assert_eq!(v["deleted"], 2, "b and the user message after it: {v}");
    assert_eq!(outside_the_tree(&state).await, vec![]);
}

/// A delete of an answer kept aside takes nothing the running turn reads:
/// the turn goes on, and its reply is saved after it. (A delete of what it
/// reads stops it: `a_delete_during_a_turn_stops_it_and_takes_what_it_says`.)
#[tokio::test]
async fn a_delete_of_an_aside_answer_leaves_the_running_turn_alone() {
    let mock = MockServer::start().await;
    // The first three calls are slow; the third is the one deleted around.
    numbered(&mock, 3, Duration::from_millis(1500)).await;
    let (state, gw) = gateway(&mock, UpstreamKind::Generic, Protocol::OpenaiCompatible).await;
    let tid = thread(&gw).await;
    let (u1, a1) = send(&gw, tid, "one").await;
    let (_, b1) = regenerate(&gw, tid, a1).await;
    assert_eq!(ids(&read(&gw, tid).await), [u1, b1], "a1 is aside");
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
    wait_for_calls(&mock, 3).await;
    let (status, v) = delete(&gw, tid, a1).await;
    assert_eq!(status, 200, "{v}");
    assert_eq!(v, json!({"ok": true, "deleted": 1, "ids": [a1]}));
    let body = slow.await.unwrap();
    let (u2, r2) = ids_of(&body);
    assert!(r2 > 0, "the turn went on and saved its reply: {body}");
    assert!(!body.contains("superseded"), "{body}");
    assert_eq!(ids(&read(&gw, tid).await), [u1, b1, u2.unwrap(), r2]);
    assert_eq!(outside_the_tree(&state).await, vec![]);
}
