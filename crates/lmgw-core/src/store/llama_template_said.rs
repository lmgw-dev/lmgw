//! What each chat row's llama-server last said about its chat template
//! (migration 0116, `llama_facts::said`; model-capabilities design §3.7).

use sqlx::{Row, SqlitePool};

use super::DbResult;

/// Every remembered answer: (model id, key, the answer's JSON). Only rows
/// that exist have one: a line goes with its row (migration 0116's
/// triggers).
pub async fn list_llama_template_said(
    pool: &SqlitePool,
) -> DbResult<Vec<(String, String, String)>> {
    let rows = sqlx::query("SELECT model_id, key, said FROM llama_template_said ORDER BY model_id")
        .fetch_all(pool)
        .await?;
    Ok(rows
        .iter()
        .map(|r| (r.get("model_id"), r.get("key"), r.get("said")))
        .collect())
}

/// Keep `said` (JSON) as chat row `model_id`'s answer under `key`, in place
/// of what it said before.
pub async fn put_llama_template_said(
    pool: &SqlitePool,
    model_id: &str,
    key: &str,
    said: &str,
    said_at: i64,
) -> DbResult<()> {
    sqlx::query(
        "INSERT INTO llama_template_said (model_id, key, said, said_at) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT (model_id) DO UPDATE
            SET key = excluded.key, said = excluded.said, said_at = excluded.said_at",
    )
    .bind(model_id)
    .bind(key)
    .bind(said)
    .bind(said_at)
    .execute(pool)
    .await?;
    Ok(())
}
