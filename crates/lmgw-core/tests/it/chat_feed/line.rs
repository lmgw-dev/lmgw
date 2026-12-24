//! `message.line` (client-apps design §2.2, since 2026-11-26): a regenerate
//! that sets an answer aside, and a switch back, move the thread's chosen
//! line other than at its end, and the feed says so with the line's ids. A
//! reader that keeps messages by id — offline during the writes, catching up
//! later — converges on the thread's read by applying the events alone:
//! `message.added`/`message.updated` by id, `message.deleted` out, and the
//! line event's ids as the list it shows.

use std::collections::BTreeMap;

use serde_json::{json, Value};

use super::{documented, Feed, Frame};
use crate::device_chat::{chat_thread, get, pair, sse};
use crate::realtime_chat_thread::{world, World};

/// What a client that applies the feed by id shows of thread `tid`: the
/// last `message.line`'s ids, kept up as messages are added at its end or
/// deleted (the messages it holds, in id order, before one came).
fn applied(frames: &[Frame], tid: i64) -> Vec<i64> {
    let mut held: BTreeMap<i64, Value> = BTreeMap::new();
    let mut line: Option<Vec<i64>> = None;
    for f in frames.iter().filter(|f| f.id.is_some()) {
        if f.data["thread_id"].as_i64() != Some(tid) {
            continue;
        }
        let ids = |key: &str| -> Vec<i64> {
            f.data[key]
                .as_array()
                .map(|a| a.iter().filter_map(Value::as_i64).collect())
                .unwrap_or_default()
        };
        match f.event.as_str() {
            "message.added" | "message.updated" => {
                for m in f.data["messages"].as_array().unwrap() {
                    held.insert(m["id"].as_i64().unwrap(), m.clone());
                }
                if let Some(l) = line.as_mut() {
                    // A message added at the end joins the line it holds.
                    for m in f.data["messages"].as_array().unwrap() {
                        let id = m["id"].as_i64().unwrap();
                        let after = m["parent_id"].as_i64();
                        if !l.contains(&id) && after == l.last().copied() {
                            l.push(id);
                        }
                    }
                }
            }
            "message.deleted" => {
                for id in ids("message_ids") {
                    held.remove(&id);
                    if let Some(l) = line.as_mut() {
                        l.retain(|m| *m != id);
                    }
                }
            }
            "message.line" => {
                let l = ids("message_ids");
                held.retain(|id, _| l.contains(id));
                line = Some(l);
            }
            _ => {}
        }
    }
    // What it lacks of the line it fetches (`GET /chat/api/threads/{id}`).
    line.unwrap_or_else(|| held.keys().copied().collect())
}

async fn turn(w: &World, client: &reqwest::Client, path: &str, body: Value) -> i64 {
    let (status, said) = sse(w, client, path, body).await;
    assert_eq!(status, 200, "{said:?}");
    said.iter().find(|(e, _)| e == "done").unwrap().1["message_id"]
        .as_i64()
        .unwrap()
}

async fn read(w: &World, client: &reqwest::Client, tid: i64) -> Vec<i64> {
    let (status, v) = get(w, client, &format!("/chat/api/threads/{tid}")).await;
    assert_eq!(status, 200, "{v}");
    v["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["id"].as_i64().unwrap())
        .collect()
}

#[tokio::test]
async fn a_reader_offline_during_a_regenerate_and_a_switch_converges_by_the_line() {
    let w = world(|_| {}).await;
    let d = pair(&w, "phone", json!({})).await;
    let owner = w.gw.client();
    let tid = chat_thread(&w, &owner, "chatty").await;
    let start = Feed::open(&w, &d.client, "", None).await.cursor();

    let send = format!("/chat/api/threads/{tid}/send");
    let first = turn(&w, &owner, &send, json!({ "content": "one" })).await;
    turn(&w, &owner, &send, json!({ "content": "two" })).await;
    // The first answer again: the second turn goes aside with it.
    let regen = format!("/chat/api/threads/{tid}/messages/{first}/regenerate");
    turn(&w, &owner, &regen, json!({})).await;
    let after_regenerate = read(&w, &owner, tid).await;
    assert_eq!(after_regenerate.len(), 2);

    // Caught up after the regenerate: what the reader applies is the read.
    let mut caught = Feed::open(&w, &d.client, &format!("?since={start}"), None).await;
    caught
        .until(|f| f.iter().any(|f| f.event == "message.line"))
        .await;
    caught
        .until(|f| f.iter().any(|f| f.event == "caught_up"))
        .await;
    assert_eq!(applied(&caught.frames, tid), after_regenerate);
    let line = caught.named("message.line");
    documented("message.line", &line[0].data);
    assert_eq!(line[0].data["by"], "the dashboard");
    let mid = caught.cursor();
    let caught_frames: Vec<Frame> = caught.frames.clone();
    drop(caught);

    // Offline again while the owner switches back to the first answer.
    let (status, v) = crate::device_chat::post(
        &w,
        &owner,
        &format!("/chat/api/threads/{tid}/variant"),
        json!({ "message_id": first }),
    )
    .await;
    assert_eq!(status, 200, "{v}");
    let switched = read(&w, &owner, tid).await;
    assert_eq!(switched.len(), 4, "the second turn is back");

    let held = caught_frames;
    let mut caught = Feed::open(&w, &d.client, &format!("?since={mid}"), None).await;
    caught
        .until(|f| f.iter().any(|f| f.event == "caught_up"))
        .await;
    assert!(
        !caught.named("message.line").is_empty(),
        "the switch says the line moved"
    );
    // What it held before, then what came since: the switch's line, the
    // turns that came back among it.
    let mut frames = held;
    frames.extend(caught.frames.iter().cloned());
    assert_eq!(applied(&frames, tid), switched);
}
