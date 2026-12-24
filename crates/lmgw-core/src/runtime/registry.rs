//! The container runtime registry and the `acquire` primitive (design §3.2,
//! §3.5, §3.6).
//!
//! The failure this exists for: with one container per model, "is the model
//! up?" and "forward to it" are two different moments, and between them the
//! idle reaper, an eviction or an explicit `stop` can take the container
//! away. A request that lost that race gets a connection refused against a
//! port that was valid microseconds ago. So residency and the claim on it are
//! decided *together*, under one lock: an [`AcquireGuard`] is proof that the
//! container was up at the instant the claim was taken and that nothing may
//! stop it until the guard drops.
//!
//! **The map lock is never held across an await.** It guards a `HashMap` and
//! nothing else — every podman call, every `/health` probe and every sleep
//! happens with the lock released. That is not a micro-optimization: it is
//! what makes starts of *different* models overlap, which is the §4 fix for
//! the queueing the spike measured (§10.6). A start that held the lock would
//! reintroduce exactly the serialization the design set out to remove.
//!
//! **One start per model, many waiters.** The task that finds a model absent
//! claims it by inserting a `starting` entry and then does the work outside
//! the lock; everyone else who wants the same model finds that entry, clones
//! its `watch` channel and awaits the verdict. So N concurrent requests for
//! one cold model produce exactly one `podman run`, and N requests for N
//! models produce N concurrent `podman run`s.
//!
//! **A start outlives the request that asked for it.** The start sequence
//! runs as a task the registry spawns (`owned.rs`), and the acquiring future
//! only waits for its verdict: a client that hangs up mid-load drops the
//! wait, never the start, so the model ends `ready` and idle instead of as a
//! running container no entry names. Stops run the same way. The claim is
//! still an RAII token — if the start task itself is torn down, its `Drop`
//! unclaims the entry and wakes the waiters instead of leaving the model
//! wedged in `starting` until restart.
//!
//! **Boot reconciliation lives here too** (§3.4): [`Registry::reconcile`]
//! rebuilds this map from `podman ps` at startup, adopting containers that
//! still match what lmgw would render for them and removing everything else;
//! [`Registry::readopt`] asks the same of every running container the map
//! does not hold, for as long as lmgw runs.
//! The policy *around* it — which models to warm-start, when to reap, the
//! legacy sweep — is [`super::lifecycle`]'s; this module owns the map and
//! the decisions over it.
//!
//! **How a model's process comes and goes is not here** (Windows design
//! §4.1): every start, stop, exit check, log read, listing and PID read goes
//! through the registry's [`crate::runtime::launcher::Launcher`] — the
//! Podman launcher unless the registry was built with another
//! ([`Registry::with_launcher`]). Readiness stays here: it is the server's
//! own HTTP route, whatever started it.
//!
//! What is *not* here, on purpose: the scheduler's arbitration around
//! `acquire` (§4) is [`crate::vram`]'s. This module is the machinery it
//! drives.

use std::collections::HashMap;
use std::sync::atomic::AtomicUsize;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::sdcpp_caps::SdcppCaps;

mod climb;
mod ownership;

pub use admission_grant::{is_unheld_note, LlamaPlacement, Moved, PartialGrant, Staged};
use climb::ClimbMark;
pub use climb::{
    ClaimStatus, ClimbRun, ClimbStart, ClimbStatus, ClimbTicket, DrainEnd, Marked, PhaseWait,
    RungStatus, SendGuard, Settled,
};
pub use ownership::{Origin, OwnerDrain};

mod acquire;
mod admission_grant;
mod caps_seen;
mod changes;
mod command;
mod decision_route;
mod draft_type;
mod errors;
mod exit_watch;
mod failed_start_log;
mod for_tests;
mod freeable;
mod inputs;
mod lease;
mod llama_props;
mod owned;
mod podman_ops;
mod raii;
mod reconcile;
mod sdcpp;
mod start_of;
mod state;
mod stop;
mod unheld;

pub use crate::runtime::launcher::podman::HOST_PID_FORMAT;
pub use crate::runtime::launcher::{log_excerpt_of, Presence, LOG_TAIL};
pub(crate) use acquire::not_answered_message;
use acquire::Started;
pub(crate) use command::is_address_in_use;
pub use command::{
    ephemeral_port, llama_server_candidates, throwaway_args, without_gpus, CmdOutput,
    CommandRunner, ImageFacts, NoRuntime, PortAllocator, PortRetry, TokioRunner, HIDE_GPUS,
};
pub use decision_route::{DecisionRoute, RouteRefresh};
pub use errors::RuntimeError;
pub use freeable::Freeable;
pub use inputs::{AcquireSpec, StartSpec};
pub use llama_props::{unknown_until, LlamaEntry, Refresh};
pub(crate) use podman_ops::help_unread;
pub use raii::AcquireGuard;
pub use reconcile::{PsEntry, ReconcileReport};
use state::{next_generation, Entry, Key, Phase};
pub use state::{RuntimeState, RuntimeView};
pub use unheld::{PassLimits, PassWait, ReadoptReport, Unheld};

/// A generation for a container this registry does not hold — a benchmark
/// run's (benchmark design §3.4) — drawn from the entries' own counter, so
/// VRAM attribution's per-generation PID cache
/// ([`crate::vram::attribution`]) can key it beside the registry's entries
/// without ever mistaking one for the other.
pub fn outside_generation() -> u64 {
    next_generation()
}

/// How often a starting container's `/health` is probed.
///
/// A sampling rate, not a bound on anything — the poll runs until the
/// caller's `vram.load_timeout_seconds` is spent, this only says how often it
/// looks. Deliberately the same 250 ms `vram::POLL` uses for the same job;
/// that constant is private to `vram`, so it is restated here rather than
/// made public across the seam.
const HEALTH_POLL: Duration = Duration::from_millis(250);

/// How often a starting container's own state is read while its readiness
/// route stays silent.
///
/// Measured 2026-09-24: a model whose context did not fit aborted
/// llama-server five seconds into the load, the container exited with code 1,
/// and the start still waited out all of `vram.load_timeout_seconds` (600 s)
/// before answering 502, because a refused connection reads as "still
/// starting" (§10.3). The port cannot tell a slow load from a dead one; podman
/// can. Also a sampling rate, not a bound: a `podman inspect` costs a process
/// spawn, which the 250 ms health poll should not pay each time, and a crash
/// is then reported at most this late. One llama or audio readiness probe
/// may take this long and no longer, so a connection that hangs cannot hold
/// the next look back (`Registry::await_health`).
const CONTAINER_EXIT_POLL: Duration = Duration::from_secs(2);

/// What one live read of a running server's own facts (`GET /props`, a
/// decision row's `GET /v1/models`) may take outside a start, as the local
/// model test reads them: what one readiness probe may take
/// ([`CONTAINER_EXIT_POLL`]). Those routes answer at once from a server that
/// has just answered a request, and a read cut short replaces only a failed
/// one ([`Registry::refresh_llama_props`], [`Registry::refresh_decision_route`]).
pub const LIVE_FACT_READ: Duration = CONTAINER_EXIT_POLL;

/// `podman stop -t` grace, in seconds (§3.6).
///
/// Measured (§10.1): a direct-mode llama-server exits on SIGTERM in ~0.4s
/// even mid-generation, so this is a ceiling that is never normally reached —
/// the SIGTERM-deafness that made the full grace mandatory was router-mode
/// specific. Spelled out rather than left to podman's identical default so
/// that the value is visible in the argv a test (and `podman logs`) can read.
pub(crate) const STOP_GRACE_SECONDS: u64 = 10;

// ---------------------------------------------------------------------------
// Registry
// ---------------------------------------------------------------------------

/// In-memory map of what lmgw believes is running, one entry per model
/// (§3.2). Never persisted: it is rebuilt from the launcher's listing
/// (`podman ps`) at boot (§3.4).
pub struct Registry {
    /// How a model's process is started, stopped, watched and found
    /// ([`crate::runtime::launcher`]). Every verb about a model's container
    /// goes through it.
    launcher: Arc<dyn crate::runtime::launcher::Launcher>,
    /// `podman` for the verbs outside the launcher: the engine vocabulary
    /// probes, and the `ps` / `rm -f` lent to the agents, MCP and builds
    /// ([`Registry::runner`]).
    runner: Arc<dyn CommandRunner>,
    http: reqwest::Client,
    port: PortAllocator,
    map: Mutex<HashMap<Key, Entry>>,
    /// `llama-server --help` per **image ID** (§3.6, "probe / help").
    ///
    /// Per image, not global, because per-model image overrides (§3.1) mean
    /// there is no single flag vocabulary on the box any more: a model's args
    /// have to validate against the help of the image *that model* runs. Read
    /// through [`Registry::help_text`], which fills it lazily from a throwaway
    /// container.
    ///
    /// Keyed by the ID the reference resolves to *now*
    /// ([`Registry::image_facts`], asked on every lookup), never by the
    /// reference itself: `localhost/llama-server-cuda:official-latest` is a
    /// moving tag that `build.sh` retags under a running lmgw, and a
    /// string key kept validating against the old binary's flags until the
    /// next restart. A retag is a new ID and therefore a miss, with no
    /// invalidation step anyone has to remember; [`Registry::forget_help`]
    /// exists to drop an entry, not to keep one correct.
    help: Mutex<HashMap<String, String>>,
    /// Whether each image reference's llama-server lists `draft-simple`
    /// among `--spec-type`'s values, as its `--help` last read said
    /// ([`Registry::with_draft_type`]); refreshed by every [`Registry::help_text`]
    /// read, so a reference retagged under a running lmgw is right again at
    /// its next start. For the reads that cannot ask podman (the editor's
    /// command line).
    draft_simple: Mutex<HashMap<String, bool>>,
    /// `sd-server --help`, parsed, per **image ID** — the image class's twin
    /// of [`Self::help`], keyed the same way for the same reason, and cached
    /// for one more: the probe needs the GPU device attached (§12.7), so it is
    /// not merely slow to repeat, it can fail on a box whose card is busy. A
    /// parsed entry therefore outlives the condition that produced it, and a
    /// failed probe is not cached at all — the next start tries again.
    sdcpp_help: Mutex<HashMap<String, Arc<SdcppCaps>>>,
    /// Owner admissions waiting for room right now ([`OwnerDrain`],
    /// candidate-aliases design §4.5): while nonzero, every resident model
    /// is draining for the owner.
    owner_waits: AtomicUsize,
    /// A benchmark run's GPU lease, mirrored here from the snapshot
    /// ([`Registry::set_gpu_lease`], `lease.rs`). Only ever read or written
    /// with [`Self::map`] held.
    gpu_lease: Mutex<Option<Arc<crate::bench::lease::GpuLease>>>,
    /// The lmgw instance this registry starts containers for
    /// ([`Registry::set_owner`], `unheld.rs`).
    owner: std::sync::OnceLock<String>,
    /// What a settled start tells the rest of lmgw
    /// ([`Registry::set_on_started`], `owned.rs`).
    on_started: std::sync::OnceLock<OnStarted>,
    /// Whether a `ready` container's end is watched for
    /// ([`Registry::watch_exits`], `exit_watch.rs`).
    exit_watch: std::sync::atomic::AtomicBool,
    /// What a container that stopped by itself tells the rest of lmgw
    /// ([`Registry::set_on_exited`], `exit_watch.rs`).
    on_exited: std::sync::OnceLock<OnExited>,
    /// What a start that failed tells the rest of lmgw before its entry goes
    /// ([`Registry::set_on_start_failed`], `owned.rs`).
    on_start_failed: std::sync::OnceLock<OnStartFailed>,
    /// What a change of any model's runtime state tells the rest of lmgw
    /// ([`Registry::set_on_changed`], `changes.rs`).
    on_changed: std::sync::OnceLock<OnChanged>,
    /// The fingerprint of the map's states as the last release of its lock
    /// left them (`changes.rs`). Only ever written with [`Self::map`] held.
    seen: std::sync::atomic::AtomicU64,
    /// The reconciliation pass after boot: one at a time, and what it
    /// remembers from one to the next (`unheld.rs`).
    pass: tokio::sync::Mutex<unheld::PassMemory>,
    /// Each image row's last capabilities document, by model id
    /// (`caps_seen.rs`).
    image_caps_seen: Mutex<HashMap<String, crate::runtime::image::ImageCapabilities>>,
    /// lmgw's own CDI spec (machine-check design §3.6): made fresh before a
    /// GPU start or probe, and the `--cdi-spec-dir` every such podman call
    /// carries. The gateway's, set when it wires this registry
    /// ([`Registry::set_cdi`]); an unmanaged one until then. Shared with
    /// the Podman launcher this registry built for itself.
    cdi: Arc<arc_swap::ArcSwap<crate::runtime::cdi::OwnSpec>>,
    /// What VRAM admission gave a start — a partial grant, a note — until
    /// the entry it creates takes it (`admission_grant.rs`): by key, with
    /// the reservation that staged it.
    staged: Mutex<HashMap<Key, (u64, admission_grant::Staged)>>,
}

use changes::MapGuard;
pub use changes::OnChanged;
pub use exit_watch::OnExited;

/// [`Registry::set_on_started`]'s hook: the class, model id and generation
/// of the container that just became ready.
pub type OnStarted = Box<dyn Fn(crate::runtime::Class, &str, u64) + Send + Sync>;

/// [`Registry::set_on_start_failed`]'s hook: the class, model id and error
/// of a start that failed, before its entry is removed.
pub type OnStartFailed = Box<dyn Fn(crate::runtime::Class, &str, &RuntimeError) + Send + Sync>;
