//! A spoken reply nobody heard, finalized by the journal itself: deleted
//! when it may go alone, and cut to what was heard of it (nothing) when it
//! is one of several answers with messages under it, so the model never
//! reads a reply the user did not hear as if it were heard.

use std::time::Duration;

use tokio::sync::{mpsc, oneshot};

use super::{Ended, In, Journal};
use crate::realtime::protocol::ServerEvent;
use crate::realtime::thread::reply::Heard;
use crate::state::AppState;
use crate::store;

/// Response 1 of a fresh journal on `tid`, a continuation (no new words),
/// saved as `reply` at `generation` and heard by nobody; the journal's
/// events once it drained.
async fn heard_by_nobody(
    state: &crate::state::SharedState,
    tid: i64,
    reply: i64,
    generation: u64,
) -> Vec<ServerEvent> {
    let (tx, mut events) = mpsc::unbounded_channel();
    let mut journal = Journal::spawn(
        state.clone(),
        tid,
        "realtime test".into(),
        tx,
        None,
        Default::default(),
    );
    let (answer, user) = oneshot::channel();
    journal.send(In::Response {
        gen: 1,
        response_id: "resp_1".into(),
        turns: Vec::new(),
        reply: answer,
        row: None,
    });
    let wrote = tokio::time::timeout(Duration::from_secs(5), user)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(wrote.is_none(), "no new words: no user message");
    journal.send(In::Saved {
        gen: 1,
        message_id: Some(reply),
        generation: Some(generation),
        chat: None,
    });
    journal.send(In::Cut {
        gen: 1,
        heard: Heard::nothing(),
        ended: Some(Box::new(Ended::default())),
    });
    journal.drain().await;
    let mut out = Vec::new();
    while let Ok(e) = events.try_recv() {
        out.push(e);
    }
    out
}

fn replies(events: &[ServerEvent]) -> Vec<lmgw_api_types::chat_voice::ChatReply> {
    events
        .iter()
        .filter_map(|e| match e {
            ServerEvent::LmgwChatReply(r) => Some((**r).clone()),
            _ => None,
        })
        .collect()
}

async fn append(state: &crate::state::SharedState, tid: i64, role: &str, text: &str) -> i64 {
    store::append_chat_message(&state.db, tid, role, text, "", None, None, None)
        .await
        .unwrap()
}

#[tokio::test]
async fn a_reply_nobody_heard_goes_or_is_cut_to_nothing_where_it_may_not_go() {
    let state = AppState::init_for_tests().await.unwrap();

    // Alone: it goes.
    let tid = store::create_chat_thread(&state.db, "m", "chat")
        .await
        .unwrap();
    let user = append(&state, tid, "user", "build it").await;
    let reply = append(&state, tid, "assistant", "Building.").await;
    let turn = state.chat_live.begin(tid).await;
    let events = heard_by_nobody(&state, tid, reply, turn.generation()).await;
    drop(turn);
    let rows = store::list_chat_messages(&state.db, tid).await.unwrap();
    assert_eq!(rows.iter().map(|m| m.id).collect::<Vec<_>>(), vec![user]);
    let said = replies(&events);
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].removed);

    // One of two answers, with a task result under it: it stays, cut.
    let tid = store::create_chat_thread(&state.db, "m", "chat")
        .await
        .unwrap();
    let user = append(&state, tid, "user", "build it").await;
    let first = append(&state, tid, "assistant", "Building.").await;
    let second = store::append_chat_reply(
        &state.db,
        tid,
        &store::ChatReply {
            content: "Building now, this takes a minute.".into(),
            under: Some(user),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let result = append(&state, tid, "tool", "built").await;
    let turn = state.chat_live.begin(tid).await;
    let events = heard_by_nobody(&state, tid, second, turn.generation()).await;
    drop(turn);
    let line = store::list_chat_messages(&state.db, tid).await.unwrap();
    assert_eq!(
        line.iter().map(|m| m.id).collect::<Vec<_>>(),
        vec![user, second, result],
        "the reply keeps its place and what follows it"
    );
    assert_eq!(line[1].content, "", "nothing of it was heard");
    let voice = line[1].voice.as_ref().expect("it carries its voice record");
    assert_eq!(voice.via, store::VIA_REALTIME);
    assert_eq!(
        voice.unheard.as_deref(),
        Some("Building now, this takes a minute.")
    );
    assert!(
        voice.timing.is_some(),
        "with its timing, as any spoken reply"
    );
    let said = replies(&events);
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(!said[0].removed);
    assert_eq!(said[0].content.as_deref(), Some(""));
    assert_eq!(
        said[0].unheard.as_deref(),
        Some("Building now, this takes a minute.")
    );
    let aside = store::get_chat_message(&state.db, tid, first)
        .await
        .unwrap();
    assert_eq!(
        aside.map(|m| m.content).as_deref(),
        Some("Building."),
        "the earlier answer is untouched"
    );
}
