//! Migration 0122: every stored message gets the message before it in its
//! thread by id order as its parent, all of them chosen, so a thread of a
//! thousand messages (interleaved with another's) reads in the order it
//! did, and the next message goes after its last.

use lmgw_core::store;

use super::db_at_version;

#[tokio::test]
async fn migration_0122_gives_every_message_the_one_before_it() {
    let pool = db_at_version(121).await;
    let mut threads = Vec::new();
    for t in ["a", "b"] {
        let id: i64 = sqlx::query_scalar(
            "INSERT INTO chat_threads (title, model_alias) VALUES (?1, 'm') RETURNING id",
        )
        .bind(t)
        .fetch_one(&pool)
        .await
        .unwrap();
        threads.push(id);
    }
    let mut written: Vec<Vec<i64>> = vec![Vec::new(), Vec::new()];
    for i in 0..1000 {
        // Mostly the first thread, every third message the second.
        let which = usize::from(i % 3 == 2);
        let role = if i % 2 == 0 { "user" } else { "assistant" };
        let id: i64 = sqlx::query_scalar(
            "INSERT INTO chat_messages (thread_id, role, content, reasoning)
             VALUES (?1, ?2, ?3, '') RETURNING id",
        )
        .bind(threads[which])
        .bind(role)
        .bind(format!("message {i}"))
        .fetch_one(&pool)
        .await
        .unwrap();
        written[which].push(id);
    }

    store::run_migrations(&pool).await.unwrap();

    for (t, ids) in threads.iter().zip(&written) {
        let rows = store::list_chat_messages(&pool, *t).await.unwrap();
        let read: Vec<i64> = rows.iter().map(|m| m.id).collect();
        assert_eq!(&read, ids, "thread {t} reads in the order it was written");
        assert_eq!(rows[0].parent_id, None);
        for w in rows.windows(2) {
            assert_eq!(w[1].parent_id, Some(w[0].id));
        }
        assert!(rows.iter().all(|m| m.chosen));
    }
    let id = store::append_chat_message(&pool, threads[1], "user", "next", "", None, None, None)
        .await
        .unwrap();
    let next = store::get_chat_message(&pool, threads[1], id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(next.parent_id, written[1].last().copied());
}
