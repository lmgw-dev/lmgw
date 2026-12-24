//! SQLite persistence via sqlx (§9). All config reads on the hot path go
//! through the in-memory [`Snapshot`](crate::config::Snapshot); this module is the cold path.

use std::future::Future;
use std::panic::Location;
use std::path::Path;
use std::str::FromStr;
use std::time::Duration;

use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions};
/// The pool type every store function takes, for crates that call them.
pub use sqlx::SqlitePool;

use crate::error::GatewayError;

pub type DbResult<T> = Result<T, GatewayError>;

/// Open an existing database read-only, without migrations or repairs:
/// what `lmgw-server`'s command line reads while a gateway holds the data
/// dir (headless server design §5.7) — the door key and where the plain
/// listener is.
pub async fn open_read_only(path: &Path) -> anyhow::Result<SqlitePool> {
    let opts = SqliteConnectOptions::from_str(&format!("sqlite://{}", path.display()))?
        .read_only(true)
        .busy_timeout(BUSY_TIMEOUT);
    Ok(SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(opts)
        .await?)
}

/// Open (creating if needed) the SQLite DB, run migrations, enforce 0600:
/// the desktop's start, and every open that makes no copy before it
/// migrates ([`open_for_start`] with `None`).
pub async fn open(path: &Path) -> anyhow::Result<SqlitePool> {
    open_for_start(path, None).await
}

/// [`open`] for a start: with `backups` (container mode, headless server
/// design ruling 14) the refusals that only read come first, then a
/// database with a pending migration is copied into that dir (or the copy
/// that still matches it reused, D113) before anything writes to it, and
/// the copy's and the migrations' time are logged ([`migration_copy`]).
pub async fn open_for_start(path: &Path, backups: Option<&Path>) -> anyhow::Result<SqlitePool> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let opts = SqliteConnectOptions::from_str(&format!("sqlite://{}", path.display()))?
        .create_if_missing(true)
        .journal_mode(SqliteJournalMode::Wal)
        .foreign_keys(true)
        .busy_timeout(BUSY_TIMEOUT);
    let pool = SqlitePoolOptions::new()
        .max_connections(8)
        .connect_with(opts)
        .await?;
    // Secrets are plaintext in this file (§13): clamp permissions. **Before**
    // the migrator as well as after it — a migration rewrites whole tables
    // (0032 rebuilds `api_keys`, key material and all) and the WAL it writes
    // through holds those pages in the clear, so a first-boot window in which
    // the sidecars are world-readable is a window in which the secrets are.
    clamp_0600(path)?;
    let Some(dir) = backups else {
        run_migrations(&pool).await?;
        clamp_0600(path)?;
        return Ok(pool);
    };
    // The copy comes before the repairs, which write too; the refusals that
    // only read come before the copy.
    let prepared = migration_copy::before_migrating(&pool, path, dir).await?;
    let migrating = std::time::Instant::now();
    if let Err(e) = migrate(&pool, Some(&prepared)).await {
        // What this start changed is its own: the copy still matches the
        // database as it leaves it, for the next start's reuse (D113).
        if let Some(c) = &prepared.copied {
            c.leaving(&pool).await;
        }
        return Err(e);
    }
    if let Some(c) = &prepared.copied {
        c.log_migrated(migrating.elapsed());
    }
    clamp_0600(path)?;
    Ok(pool)
}

/// Open an existing database for writing **without migrating it** (the
/// command line's offline path, headless server design §5.7): `Ok(None)`,
/// the pool closed, while this build holds a migration the database has not
/// applied. Migrating is the gateway start's step, with its repairs and its
/// checks around it; a command that wrote rows into an older schema would
/// leave them to a migration it never ran. A database a newer build
/// migrated is refused as a start refuses it, the newest copy in `backups`
/// named (D108).
pub async fn open_current(
    path: &Path,
    backups: Option<&Path>,
) -> anyhow::Result<Option<SqlitePool>> {
    let opts = SqliteConnectOptions::from_str(&format!("sqlite://{}", path.display()))?
        .create_if_missing(false)
        .journal_mode(SqliteJournalMode::Wal)
        .foreign_keys(true)
        .busy_timeout(BUSY_TIMEOUT);
    let pool = SqlitePoolOptions::new()
        .max_connections(2)
        .connect_with(opts)
        .await?;
    clamp_0600(path)?;
    if let Err(e) = migration_copy::refuse_newer(&pool, &migration_copy::MAIN, backups).await {
        pool.close().await;
        return Err(e);
    }
    if pending(&pool, &sqlx::migrate!("./migrations")).await? {
        pool.close().await;
        return Ok(None);
    }
    Ok(Some(pool))
}

/// `0600` on the database **and both WAL sidecars**.
///
/// `-wal` and `-shm` are not incidental: in WAL mode a committed page lives in
/// `lmgw.sqlite-wal` until the next checkpoint, so every secret this file holds
/// is readable there too, and SQLite creates them with the process umask rather
/// than inheriting the main file's mode. Clamping one path and calling it done
/// was the hole.
///
/// A sidecar that is not there yet is skipped rather than created: they appear
/// with the first write, and the second call (after the migrator) is what
/// catches them.
#[cfg(unix)]
pub(crate) fn clamp_0600(path: &Path) -> anyhow::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let stem = path.as_os_str().to_owned();
    for suffix in ["", "-wal", "-shm"] {
        let mut name = stem.clone();
        name.push(suffix);
        let p = std::path::PathBuf::from(name);
        if p.exists() {
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600))?;
        }
    }
    Ok(())
}

#[cfg(not(unix))]
pub(crate) fn clamp_0600(_path: &Path) -> anyhow::Result<()> {
    Ok(())
}

/// How long a connection waits for a lock another connection holds before
/// it gives up with "database is locked" (`SQLITE_BUSY`): sqlx's default,
/// named so that a wait can be measured against it ([`begin_write`] warns
/// past half of it). Every pool on the gateway's database files opens with
/// it: this store's, the knowledge store's, and the tests'.
pub const BUSY_TIMEOUT: Duration = Duration::from_secs(5);

/// A write transaction: it holds the write lock from its first statement
/// (`BEGIN IMMEDIATE`). A deferred transaction that reads before it writes
/// fails at once with `SQLITE_BUSY_SNAPSHOT` ("database is locked") when
/// another connection committed in between, and the busy timeout does not
/// apply to that; this one waits for the lock up front instead (reviews
/// W4-10, F-6). Every transaction that writes begins here (clippy.toml
/// refuses the calls that begin a deferred one). One that only reads, for a
/// consistent snapshot, stays deferred and says so.
///
/// The lock is held from here to the commit, and every other writer waits
/// for it, up to [`BUSY_TIMEOUT`]. So nothing slow goes inside: no network
/// or model call, no container work, no wait on another lock, a channel or
/// a task. The wait for a connection and the lock is traced at debug with
/// the caller's place in the source, and a wait past half the busy timeout
/// opens a contention episode with one warning ([`write_lock`]).
#[track_caller]
pub(crate) fn begin_write(
    pool: &SqlitePool,
) -> impl Future<Output = Result<sqlx::Transaction<'static, sqlx::Sqlite>, sqlx::Error>> + '_ {
    let at = Location::caller();
    async move {
        let db = pool.connect_options().get_filename().to_path_buf();
        let waiting = write_lock::Waiting::start(db, at);
        let tx = pool.begin_with("BEGIN IMMEDIATE").await;
        waiting.end(if tx.is_ok() {
            write_lock::Outcome::GotIt
        } else {
            write_lock::Outcome::GaveUp
        });
        tx
    }
}

mod write_lock;

/// In-memory DB for tests.
pub async fn open_in_memory() -> anyhow::Result<SqlitePool> {
    let pool = anchored_memory_pool(1).await?;
    run_migrations(&pool).await?;
    Ok(pool)
}

/// A pool of at most `max` connections on a fresh in-memory database that
/// lives as long as the pool does: for tests (this store's, the knowledge
/// store's).
///
/// `:memory:` is a named shared-cache database (`file:sqlx-in-memory-<n>`,
/// named when the options are parsed), and it goes with its last
/// connection. sqlx closes a pooled connection whose query was cancelled
/// mid-way — a request dropped because its client went away, such as a
/// test's feed read to its first event — and the pool's next connection
/// then opened an empty database: "no such table". An anchor connection
/// that never queries keeps it, and holds no lock. It is held by the pool's
/// own `after_connect` hook, so it goes when the pool does (review F-11): a
/// suite run in one process does not keep every test's database.
pub(crate) async fn anchored_memory_pool(max: u32) -> anyhow::Result<SqlitePool> {
    use sqlx::ConnectOptions;
    let opts = SqliteConnectOptions::from_str("sqlite::memory:")?
        .foreign_keys(true)
        .busy_timeout(BUSY_TIMEOUT);
    let anchor = std::sync::Arc::new(std::sync::Mutex::new(opts.connect().await?));
    let pool = SqlitePoolOptions::new()
        .max_connections(max)
        .after_connect(move |_, _| {
            // Held, never used: the hook lives as long as the pool.
            let _ = &anchor;
            Box::pin(async { Ok(()) })
        })
        .connect_with(opts)
        .await?;
    Ok(pool)
}

/// Bring an open pool's schema up to date: repairs first, then the migrator.
///
/// Public because it is also the seam a test upgrades a hand-built old database
/// through — there is no other honest way to prove that an install stuck at an
/// earlier version can still start.
pub async fn run_migrations(pool: &SqlitePool) -> anyhow::Result<()> {
    // A newer build's database, before the repairs write to it: sqlx would
    // refuse it only at the migrator (`VersionMissing`).
    migration_copy::refuse_newer(pool, &migration_copy::MAIN, None).await?;
    migrate(pool, None).await
}

/// [`run_migrations`] from the repairs on. `prepared`: a container start's
/// copy step ran, which refused a newer database and asked the refusals
/// that only read ([`refuse_before_copy`]) already, and whose copy records
/// the database as this start leaves it just before the migrator (D113).
async fn migrate(
    pool: &SqlitePool,
    prepared: Option<&migration_copy::Prepared>,
) -> anyhow::Result<()> {
    let early = prepared.map(|p| p.checked);
    repair_before_migrations(pool).await?;
    if !early.is_some_and(|c| c.aliases) {
        refuse_if_aliases_pin_the_managed_upstreams(pool).await?;
    }
    if early.is_none() {
        refuse_unmappable_price_rows(pool).await?;
    }
    empty_run_args_notice(pool).await?;
    llama_cpp_notice(pool).await?;
    openai_compatible_notice(pool).await?;
    device_rows_notice(pool).await?;
    one_fallback_notice(pool).await?;
    let migrator = sqlx::migrate!("./migrations");
    // A table rebuild runs with foreign keys off (0058, 0090), and that is the only
    // way a reference can come to point at a row that is gone: every pool
    // connection has them on. So a start that applies a migration marks the
    // database, and a marked one is checked on every start until it is clean.
    let applied_before = mark_before_migrations(pool, &migrator).await?;
    // The last write ahead of the migrator. A migration that runs in a
    // transaction and is killed leaves the database as recorded here (one
    // that commits moves `<from>` on); one without a transaction commits
    // statement by statement, so the record also says the migrator was
    // entered, and the next start with the same step reuses the copy
    // (D118). A failure records the database again on the way out.
    if let Some(c) = prepared.and_then(|p| p.copied.as_ref()) {
        c.entering(pool).await;
    }
    migrator.run(pool).await?;
    check_after_migrations(pool, applied_before).await?;
    Ok(())
}

mod migration_guards;
use migration_guards::*;

/// The copy before a container start migrates (headless server design
/// ruling 14, §6.4).
pub mod migration_copy;
pub use migration_copy::{backups_dir, migration_copies, CopyList};

mod rows;
use rows::*;

mod snapshot;
pub use snapshot::*;

mod upstreams;
pub use upstreams::*;

mod aliases;
pub use aliases::*;

mod fallbacks;
pub use fallbacks::*;

mod candidate_aliases;
pub use candidate_aliases::*;

mod local_models;
pub use local_models::*;

mod aux_models;
pub use aux_models::*;

mod audio_models;
pub use audio_models::*;

mod image_models;
pub use image_models::*;
mod gpu_pin;
pub use gpu_pin::*;
mod vram_engine;
pub use vram_engine::*;
mod llama_template_said;
pub use llama_template_said::*;
mod vram_outside;
pub use vram_outside::*;

mod run_overrides;
pub use run_overrides::*;

mod downloads;
pub use downloads::*;

mod jobs_table;
pub use jobs_table::*;

// Get it's rows and the fit notes (find-a-model design §6.2, D26).
mod model_gets;
pub use model_gets::*;

mod builds;
pub use builds::*;

mod bench;
pub use bench::*;

mod keys;
pub use keys::*;

mod accounts;
pub use accounts::*;

mod audit;
pub use audit::*;

mod mcp_servers;
pub use mcp_servers::*;

mod device_servers;
pub use device_servers::*;

mod device_tokens;
pub use device_tokens::*;

mod mcp_known_tools;
pub use mcp_known_tools::*;

/// MCP Tasks (MCP Tasks design §2.1): addressed as `store::mcp_tasks::…`.
pub mod mcp_tasks;

mod request_logs;
pub use request_logs::*;

// Async document-conversion jobs and what conversion callers send
// (document-conversion design §7.3, §7.8).
mod convert_calls;
pub use convert_calls::*;
/// Addressed as `store::convert_jobs::…`: its names (`get_job`,
/// `finish_job`, `JobRow`) are the background jobs' too.
pub mod convert_jobs;

mod agent_catalog;
pub use agent_catalog::*;

// The lab store (labs-store design §1.2): groups, runs and the rows that name
// the artifact files (`crate::labs`).
mod lab_groups;
pub use lab_groups::*;

mod lab_runs;
pub use lab_runs::*;

mod lab_artifacts;
pub use lab_artifacts::*;

// Slice 2 (labs-store design §3.1): presets, and set runs whose items are
// groups.
mod lab_presets;
pub use lab_presets::*;

mod lab_batches;
pub use lab_batches::*;

/// The SQL that says a thread's stored `voice` holds a seed: a `u32`,
/// anything else is none — one predicate for the settings write that keeps
/// it and the draw that fills it (WP11 server review n7). `IFNULL`: with no
/// seed `json_type` is NULL, and NOT NULL would match no row. The JSON
/// functions run only on valid JSON — `AND` does not keep a malformed
/// `voice` from them, a `CASE` does (WP4 review m8: they raise on it).
macro_rules! seed_held {
    () => {
        "IFNULL(CASE WHEN json_valid(voice) THEN json_type(voice, '$.seed') = 'integer' \
         AND json_extract(voice, '$.seed') BETWEEN 0 AND 4294967295 END, 0)"
    };
}

/// How far into the self-admin plane a thread reaches, as SQL — the level a
/// reader must see to read it (client-apps design L3; review W3-1; the
/// per-device switch of 2026-10-07):
///
/// - `2`: an Admin Chat thread, which no device ever sees;
/// - `1`: a thread with the self-admin toolset (`lmgw`) among its
///   `mcp_tools`, which a device sees only when it may use lmgw's admin
///   tools (`api_keys.self_admin`);
/// - `0`: every other thread.
///
/// A reader sees a level below its reach (`AdminThreads::reach`): the owner
/// all three, a device with the switch `0` and `1`, any other device `0`.
/// So `NOT self_admin_thread!(…)` is still "no device is kept from it", and
/// a filter is `self_admin_thread!(…) < ?n`. `$t` qualifies the columns
/// (`"t."` or `""`). The JSON functions run only on valid JSON and on
/// objects — `AND` does not keep a malformed value from them, a `CASE`
/// does — and `IFNULL` reads "no tools" as no. [`ChatThread::reach_level`]
/// is the same rule in Rust.
macro_rules! self_admin_thread {
    ($t:literal) => {
        concat!(
            "(CASE WHEN ",
            $t,
            "kind = 'admin' THEN 2 WHEN IFNULL(CASE WHEN json_valid(",
            $t,
            "mcp_tools) THEN EXISTS (SELECT 1 FROM json_each(",
            $t,
            "mcp_tools) WHERE CASE WHEN type = 'object' THEN \
             trim(json_extract(value, '$.server_label')) = 'lmgw' ELSE 0 END) END, 0) \
             THEN 1 ELSE 0 END)"
        )
    };
}

/// The same levels for a folder:
///
/// - `2`: one a device deleted while it held threads out of the device's
///   reach, which stays for them (`devices_hidden`, review W6-1) — out of
///   every device's reach until the owner shows it to devices again;
/// - `1`: one whose defaults attach the self-admin toolset — every new
///   thread in it would (review W3-1);
/// - `0`: every other folder.
///
/// `$f` qualifies the columns. [`ChatFolder::reach_level`] is the rule in
/// Rust.
macro_rules! self_admin_folder {
    ($f:literal) => {
        concat!(
            "(CASE WHEN ",
            $f,
            "devices_hidden != 0 THEN 2 WHEN IFNULL(CASE WHEN json_valid(",
            $f,
            "defaults) THEN EXISTS (SELECT 1 FROM json_each(",
            $f,
            "defaults, '$.mcp_tools') WHERE CASE WHEN type = 'object' THEN \
             trim(json_extract(value, '$.server_label')) = 'lmgw' ELSE 0 END) END, 0) \
             THEN 1 ELSE 0 END)"
        )
    };
}

/// The days the sweep applies to thread `t` for `$col` (`archive_days` or
/// `purge_days`): its folder's own (client-apps design §11 Q2), else the
/// global setting, bound as `?1`. A thread in no folder, or in one without
/// its own, takes the global setting.
macro_rules! folder_days {
    ($col:literal) => {
        concat!(
            "COALESCE((SELECT f.",
            $col,
            " FROM chat_folders f WHERE f.id = t.folder_id), ?1)"
        )
    };
}

mod chat;
pub use chat::*;

mod chat_ongoing;
pub use chat_ongoing::*;

mod chat_attachments;
pub use chat_attachments::*;

mod chat_attachment_extra;
pub use chat_attachment_extra::*;

mod chat_tool_files;
pub use chat_tool_files::*;

mod chat_folders;
pub use chat_folders::*;

mod chat_approval_floor;

mod chat_seals;
pub use chat_seals::ReplySeal;

mod chat_notices;
pub use chat_notices::merged as merged_notices;

mod seal_key;
pub use seal_key::{seal_key, SEAL_KEY};

mod chat_keep;
pub use chat_keep::*;

mod chat_knowledge;
pub use chat_knowledge::*;

mod chat_search;
pub use chat_search::*;

mod chat_messages;
pub use chat_messages::*;

/// A thread's messages as a tree and its chosen line (migration 0122):
/// addressed as `store::chat_tree::…`, since its names (`walk`, `line`,
/// `subtree`) only make sense under it.
pub mod chat_tree;

mod chat_approvals;
pub use chat_approvals::{
    claim_approvals, close_record, close_unrun, declined, mint_id as mint_approval_id, record_open,
    request_of as approval_request_of, resume_chat_reply, unrun_record, wire_name, Claimed,
    Decider, Decision, PendingApprovals, Refusal as ApprovalRefusal, Verdict, APPROVED_UNSAVED,
    UNRUN,
};

mod chat_voice;
pub use chat_voice::*;

/// The Chat change feed's table (client-apps design §2.3): addressed as
/// `store::feed::…`, not re-exported, since its names (`record`, `page`,
/// `kind`) only make sense under it.
pub mod feed;

/// Device-to-device transfers (device transfers design §3, §9): addressed
/// as `store::transfers::…`, like [`feed`], since its names (`insert`,
/// `end`, `list`) only make sense under it.
pub mod transfers;

/// Personality profiles (personality-profiles design §1.2): addressed as
/// `store::chat_profiles::…`, like [`feed`], since its write forms
/// (`create_in`, `delete_in`) only make sense under it.
pub mod chat_profiles;

mod responses;
pub use responses::*;

mod prices;
pub use prices::*;

mod hosted_traffic;
pub use hosted_traffic::*;
mod tier_traffic;
pub use tier_traffic::*;

mod usage;
pub use usage::*;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod usage_tests;
