//! Registry::acquire and the start sequence.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::sync::watch;

use crate::gate::facts::GateFacts;

use super::raii::StartClaim;
use super::start_of::{EntryWatch, StartOf};
use super::*;
use crate::runtime::argv::{render_image_args, EngineArgs};
use crate::runtime::container_name;
use crate::runtime::descriptor::ModelRuntime;
use crate::runtime::image::ImageCapabilities;
use crate::runtime::launcher::{Launch, Launcher, Podman, Prepare};

impl Registry {
    pub fn new(runner: Arc<dyn CommandRunner>, http: reqwest::Client) -> Self {
        Self::with_ports(runner, http, Arc::new(ephemeral_port))
    }

    /// As [`new`](Self::new), with an explicit port source — see
    /// [`PortAllocator`].
    pub fn with_ports(
        runner: Arc<dyn CommandRunner>,
        http: reqwest::Client,
        port: PortAllocator,
    ) -> Self {
        let cdi = Arc::new(arc_swap::ArcSwap::from_pointee(
            crate::runtime::cdi::OwnSpec::unmanaged("this registry is not wired to a gateway"),
        ));
        let launcher = Arc::new(Podman::new(Arc::clone(&runner), Arc::clone(&cdi)));
        Self::assemble(launcher, runner, http, port, cdi)
    }

    /// A registry whose models' processes go through `launcher`
    /// ([`crate::runtime::launcher`]) instead of the Podman launcher over
    /// `runner`. `runner` still serves the verbs outside the launcher (the
    /// engine vocabulary probes, the `ps` / `rm -f` lent to the agents, MCP
    /// and builds).
    pub fn with_launcher(
        launcher: Arc<dyn Launcher>,
        runner: Arc<dyn CommandRunner>,
        http: reqwest::Client,
        port: PortAllocator,
    ) -> Self {
        let cdi = Arc::new(arc_swap::ArcSwap::from_pointee(
            crate::runtime::cdi::OwnSpec::unmanaged("this registry is not wired to a gateway"),
        ));
        Self::assemble(launcher, runner, http, port, cdi)
    }

    fn assemble(
        launcher: Arc<dyn Launcher>,
        runner: Arc<dyn CommandRunner>,
        http: reqwest::Client,
        port: PortAllocator,
        cdi: Arc<arc_swap::ArcSwap<crate::runtime::cdi::OwnSpec>>,
    ) -> Self {
        Self {
            launcher,
            runner,
            http,
            port,
            map: Mutex::new(HashMap::new()),
            help: Mutex::new(HashMap::new()),
            draft_simple: Mutex::new(HashMap::new()),
            sdcpp_help: Mutex::new(HashMap::new()),
            owner_waits: AtomicUsize::new(0),
            gpu_lease: Mutex::new(None),
            owner: std::sync::OnceLock::new(),
            on_started: std::sync::OnceLock::new(),
            exit_watch: std::sync::atomic::AtomicBool::new(false),
            on_exited: std::sync::OnceLock::new(),
            on_start_failed: std::sync::OnceLock::new(),
            on_changed: std::sync::OnceLock::new(),
            seen: std::sync::atomic::AtomicU64::new(0),
            pass: tokio::sync::Mutex::new(Default::default()),
            image_caps_seen: Mutex::new(HashMap::new()),
            cdi,
            staged: Mutex::new(HashMap::new()),
        }
    }

    /// The gateway's own CDI spec ([`crate::runtime::cdi`]), which every GPU
    /// start and probe of this registry makes fresh and passes to Podman.
    pub fn set_cdi(&self, cdi: Arc<crate::runtime::cdi::OwnSpec>) {
        self.cdi.store(cdi);
    }

    pub fn cdi(&self) -> Arc<crate::runtime::cdi::OwnSpec> {
        self.cdi.load_full()
    }

    /// The runner every verb of this registry goes through. Container builds
    /// (container-builds §5) shell `podman` verbs that are not the model
    /// lifecycle's — `tag`, `rmi`, `images`, `system df`, the build's leftover
    /// sweep — and take them through this same seam, so one fake stands in for
    /// podman in a test and [`AppState::init_for_tests`]'s refusing runner
    /// covers them too.
    ///
    /// [`AppState::init_for_tests`]: crate::state::AppState::init_for_tests
    pub fn runner(&self) -> Arc<dyn CommandRunner> {
        self.runner.clone()
    }

    /// The launcher every model's process goes through
    /// ([`crate::runtime::launcher`]).
    pub fn launcher(&self) -> Arc<dyn Launcher> {
        self.launcher.clone()
    }

    /// The map lock. Poisoning is recovered from rather than propagated: the
    /// only code that panics while holding it would be a panicking `Drop`,
    /// and letting that wedge every model on the box until restart is a far
    /// worse failure than continuing with a map that is structurally intact.
    ///
    /// Its release is where a change of a model's runtime state is noticed
    /// (`changes.rs`): the only way to the map, so no transition goes untold.
    pub(super) fn map(&self) -> MapGuard<'_> {
        MapGuard::new(self, self.map.lock().unwrap_or_else(|e| e.into_inner()))
    }

    /// Residency + claim, atomically (§3.2).
    ///
    /// Ready → the in-flight count goes up under the same lock that answered
    /// "it is up", so no reaper or eviction can slip between the two.
    /// Starting → park on the claiming task's channel and re-decide when it
    /// lands. Absent → claim it, spawn the start sequence as the registry's
    /// own task (`owned.rs`), and wait for the claim it hands back.
    ///
    /// The owner's claim ([`Origin::Owner`]) — every caller but a background
    /// candidate alias's start, which is [`Self::acquire_as`].
    pub async fn acquire(
        self: &Arc<Self>,
        spec: &AcquireSpec<'_>,
    ) -> Result<AcquireGuard, RuntimeError> {
        self.acquire_as(spec, Origin::Owner).await
    }

    /// [`Self::acquire`] for a claim of `origin` (candidate-aliases design
    /// §4.4): an entry this call creates records it as its owner, and an
    /// owner's claim — the hit, or the park on a start or climb in flight —
    /// makes an existing entry the owner's ([`ownership`]).
    pub async fn acquire_as(
        self: &Arc<Self>,
        spec: &AcquireSpec<'_>,
        origin: Origin,
    ) -> Result<AcquireGuard, RuntimeError> {
        let class = spec.runtime.class;
        let key: Key = (class, spec.runtime.model_id.clone());
        loop {
            // Decide under the lock, act outside it. Everything this block
            // yields is owned, so the guard is gone before the first await.
            let decision = {
                let mut map = self.map();
                match map.get_mut(&key) {
                    Some(e) if e.state == RuntimeState::Ready && e.climb.is_none() => {
                        e.in_flight += 1;
                        e.claims += 1;
                        e.last_used = Instant::now();
                        // Used: a moved model may be moved again
                        // (device-ledger design §6.2, D21).
                        e.moved = false;
                        ownership::claimed_by(e, origin);
                        Decision::Hit {
                            port: e.host_port,
                            phase: e.phase.clone(),
                            gate: e.gate.clone(),
                            generation: e.generation,
                        }
                    }
                    // A climb is replacing the container (ladder design
                    // §3.1): park on it like on a start — the claim belongs
                    // on the rung it is bringing up, not on the one it is
                    // draining. Parked as on `starting`, so a stop that wins
                    // against the climb fails the waiter instead of letting
                    // it start the model again (§12 races). Not once a stop
                    // has taken the entry: an arrival after that wants the
                    // key free, like after any other stop (§12 entry 48).
                    Some(e) if e.climb.is_some() && e.state != RuntimeState::Stopping => {
                        ownership::claimed_by(e, origin);
                        Decision::Wait(RuntimeState::Starting, e.phase.subscribe())
                    }
                    // `starting`: somebody else is already doing the work.
                    // `stopping`: the container is on its way out and its
                    // name is still taken, so a start now would race
                    // `podman stop` — wait for the entry to go, then start
                    // fresh on the next turn of the loop.
                    Some(e) => {
                        ownership::claimed_by(e, origin);
                        Decision::Wait(e.state, e.phase.subscribe())
                    }
                    None => {
                        // A benchmark holds the card: nothing new starts on
                        // it. Asked here, under the map lock, so a start
                        // decided before the lease was taken is either in
                        // the map when the run's drain looks, or refused
                        // (`lease.rs`).
                        if let Some(lease) = self.leased_under(&map) {
                            return Err(RuntimeError::GpuBenchmark {
                                class,
                                model_id: key.1.clone(),
                                run_id: lease.run_id,
                                holder: lease.model_id.clone(),
                            });
                        }
                        let (tx, _rx) = watch::channel(Phase::Starting);
                        let phase = Arc::new(tx);
                        let name =
                            container_name(spec.container_prefix, class, &spec.runtime.model_id);
                        let now = Instant::now();
                        let generation = next_generation();
                        let staged = self.take_staged(&key);
                        // A model moved to another card keeps its age
                        // (device-ledger design §6.2, D21), and its
                        // warnings say where it came from.
                        let last_used = staged.moved.as_ref().map_or(now, |m| m.last_used);
                        // A start no decision stood behind is handed its
                        // pin's cards (device-ledger design §5.7), and says
                        // where a row's own split is not passed (§7.2).
                        let (pinned, pinned_note) = match &staged.charge {
                            Some(_) => (None, None),
                            None => match self.pinned_cards(spec.runtime) {
                                Some((c, n)) => (Some(c), n),
                                None => (None, None),
                            },
                        };
                        let admission_note = match (&staged.moved, staged.note) {
                            (Some(m), Some(n)) => Some(format!("{}. {n}", m.note)),
                            (Some(m), None) => Some(m.note.clone()),
                            (None, n) => n,
                        };
                        let admission_note = match (admission_note, pinned_note) {
                            (Some(a), Some(b)) => Some(format!("{a}. {b}")),
                            (a, b) => a.or(b),
                        };
                        map.insert(
                            key.clone(),
                            Entry {
                                generation,
                                container_name: name.clone(),
                                host_port: 0,
                                state: RuntimeState::Starting,
                                started_at: now,
                                in_flight: 0,
                                claims: 0,
                                last_used,
                                stop_timeout: spec.stop_timeout,
                                phase: phase.clone(),
                                warnings: Vec::new(),
                                capabilities: None,
                                llama: None,
                                gate: None,
                                charge: spec.runtime.rung_charge(),
                                resident_key: spec.runtime.resident_key(),
                                placement: spec.runtime.placement(),
                                sends: watch::channel(0).0,
                                climb: None,
                                owner: origin,
                                grant: staged.grant,
                                admission_note,
                                served: false,
                                adopted: false,
                                engine_key: None,
                                card_charge: staged.charge.or(pinned),
                                moved: staged.moved.is_some(),
                            },
                        );
                        Decision::Start(StartClaim {
                            reg: Arc::clone(self),
                            key: key.clone(),
                            container_name: name,
                            phase,
                            generation,
                            settled: false,
                        })
                    }
                }
            };

            match decision {
                Decision::Hit {
                    port,
                    phase,
                    gate,
                    generation,
                } => {
                    return Ok(AcquireGuard {
                        reg: Arc::clone(self),
                        key,
                        port,
                        phase,
                        generation,
                        failed: AtomicBool::new(false),
                        sent: AtomicBool::new(false),
                        gate,
                    })
                }
                Decision::Wait(parked_on, rx) => self.await_phase(&key, parked_on, rx).await?,
                // The start runs as the registry's task, not inside this
                // future (`owned.rs`): a caller dropped here — the client hung
                // up mid-load — leaves the start to finish, the model `ready`
                // and idle, instead of a container nothing holds.
                Decision::Start(claim) => {
                    return self.spawn_start(claim, StartSpec::of(spec)).outcome().await
                }
            }
        }
    }

    /// Park until the entry we found reaches a verdict. `Ok(())` means
    /// "look again" — the caller re-decides under the lock, because whatever
    /// we were told may already be stale by the time we get there.
    ///
    /// `parked_on` is what the entry was when we subscribed, and it is what
    /// makes a `Gone(Some(_))` verdict readable. Waiting on a **starting**
    /// entry means we wanted that start: its failure is ours, and quietly
    /// launching a second attempt would turn one broken model into an endless
    /// series of doomed containers. Waiting on a **stopping** entry means we
    /// only wanted the key to become free: how the previous occupant ended is
    /// none of our business, and a fresh start is exactly what we came for.
    pub(super) async fn await_phase(
        &self,
        key: &Key,
        parked_on: RuntimeState,
        mut rx: watch::Receiver<Phase>,
    ) -> Result<(), RuntimeError> {
        loop {
            // Read the current value *before* awaiting a change: the verdict
            // may have landed between `subscribe()` and here, and a `watch`
            // receiver is created already-seen.
            let phase = rx.borrow_and_update().clone();
            match phase {
                Phase::Starting | Phase::Climbing => {}
                Phase::Ready | Phase::Gone(None) => return Ok(()),
                Phase::ClimbFailed { rung, cause } => {
                    return Err(RuntimeError::ClimbFailed {
                        class: key.0,
                        model_id: key.1.clone(),
                        message: match rung {
                            Some(r) => {
                                format!("climbing to rung {}/{} failed: {cause}", r.index + 1, r.of)
                            }
                            None => format!("its climb failed: {cause}"),
                        },
                    })
                }
                Phase::Gone(Some(_)) if parked_on == RuntimeState::Stopping => return Ok(()),
                Phase::Gone(Some(message)) => {
                    // Re-wrapped rather than forwarded: `message` is already
                    // the claiming task's rendered error, log excerpt and
                    // all, so it is carried as the message and the structured
                    // fields a waiter cannot know (which container, which log
                    // lines) are left empty instead of guessed at.
                    return Err(RuntimeError::Start {
                        class: key.0,
                        model_id: key.1.clone(),
                        container_name: String::new(),
                        message,
                        logs: Vec::new(),
                    });
                }
            }
            if rx.changed().await.is_err() {
                // Every sender is gone without a verdict — the claiming task
                // was dropped between unclaiming and sending. Its `Drop`
                // already removed the entry, so looping is what takes over.
                return Ok(());
            }
        }
    }

    /// The start sequence (§3.5, §3.6, §10.4) for the entry `of` names.
    /// Never runs under the map lock. An entry a stop took meanwhile ends it
    /// `Aborted`, before a launch and right after one (`start_of.rs`).
    pub(super) async fn start_container(
        &self,
        spec: &AcquireSpec<'_>,
        name: &str,
        of: StartOf<'_>,
    ) -> Result<Started, RuntimeError> {
        let class = spec.runtime.class;
        let model_id = spec.runtime.model_id.clone();
        let fail = |message: String, logs: Vec<String>| RuntimeError::Start {
            class,
            model_id: model_id.clone(),
            container_name: name.to_string(),
            message,
            logs,
        };

        if spec.models_dir.trim().is_empty() {
            return Err(fail(
                format!(
                    "the {} models directory is not set ({})",
                    class.as_str(),
                    crate::hf::models_dir_location(class.as_str())
                ),
                Vec::new(),
            ));
        }

        // The flag vocabulary this model's argv is spelled against
        // (image-generation §2.6), read once per start rather than per
        // attempt. Never fatal: a failed probe falls back to the vocabulary
        // lmgw shipped with and says so on the entry, because "the GPU is
        // busy, so we could not read --help" must not be a reason a model
        // cannot start.
        let (runtime, mut warnings) = self.with_sdcpp_caps(spec).await;
        // A drafter without a speculative type is started with `draft-simple`
        // where the image has it (ruling 18); a chat-only step, so never
        // alongside the image vocabulary above.
        let drafted = self
            .with_draft_type(spec.container_prefix, spec.runtime)
            .await;
        let runtime: &ModelRuntime = runtime
            .as_ref()
            .or(drafted.as_ref())
            .unwrap_or(spec.runtime);
        // What admission gave a start that fits only partially: sd-server's
        // `--max-vram` in every launch of this entry (`admission_grant.rs`).
        let grant = self.grant_of(of);
        // What admission charged it on the cards, recorded on the container
        // so boot adopts it with that charge (device-ledger design §3.3).
        let card_charge = self.card_charge_of(of);
        // An audio engine handed its cards numbers them from 0: the class's
        // device index, which numbers the cards of the whole machine, is not
        // passed to it (device-ledger design §8.1).
        let renumbered = match card_charge.as_ref().and_then(|c| c.handed_cards()) {
            Some(_) => crate::runtime::audio::on_handed_cards(runtime),
            None => None,
        };
        let runtime: &ModelRuntime = renumbered.as_ref().unwrap_or(runtime);
        // What the launcher readies for this start (Podman: lmgw's own CDI
        // spec, made true of this machine before a GPU start, machine-check
        // design §3.6.2). Once per start (again after a fallback to the
        // engine's next build, below), before a port is taken, within the
        // start's load timeout: a machine that cannot be readied (a restart
        // pending, a spec generation that hangs) is the start's answer. A
        // prepare that fails because a stop took the entry is that stop's.
        let watch = EntryWatch { reg: self, of };
        let prepare = Prepare {
            container_prefix: spec.container_prefix,
            class,
            run_args: &runtime.extra_run_args,
            placement: runtime.placement(),
            budget: spec.load_timeout,
            watch: &watch,
        };
        let aborted = || RuntimeError::Aborted {
            class,
            model_id: model_id.clone(),
        };
        let mut prepared = match self.launcher.prepare(prepare).await {
            Ok(p) => p,
            Err(_) if !self.still_starting(of) => return Err(aborted()),
            Err(e) => return Err(fail(e, Vec::new())),
        };
        // The gate's facts come from the descriptor this start renders its
        // argv from — the same value, so the ledger's pool is the pool this
        // container really has (second review, finding 1). Once per start,
        // not per port attempt.
        let gate = GateFacts::of_start(runtime, spec.models_dir).await;
        // The row's projector advisory goes on the entry beside what the
        // server says about itself (llama egress design §8.2): the start
        // row's, read from the same descriptor, once per start.
        let advisory = llama_props::ubatch_advisory(runtime, spec.models_dir).await;
        // And the key its `/props` answer about the chat template belongs
        // to, from the template as it is now, read ahead of the container
        // (model-capabilities design §3.7): an edit while it runs is not
        // its configuration.
        let mut template_key = llama_props::started_template_key(runtime, spec.models_dir);
        // A start on the CPU says so once: no VRAM figure will ever show for
        // it, and the thread count is the one setting that matters there.
        if let (Some(m), Some(engine)) = (&runtime.audio, &runtime.audio_settings) {
            if !runtime.placement().is_gpu() {
                tracing::info!(
                    "{}",
                    crate::runtime::audio::cpu_start_line(m, engine, crate::host::cpu())
                );
            }
        }

        // At most two attempts for a port conflict: this is not a general
        // retry loop, it is the §10.4 window between releasing the probe
        // listener and podman binding the port. And at most one fallback to
        // the engine's next build (a native CUDA build without a kernel for
        // the card, Windows design §4.2), which prepares the start again —
        // its download outside the load timeout — and gets a fresh budget
        // and its own port retry.
        let mut retry = PortRetry::default();
        let mut fell_back: Option<String> = None;
        loop {
            let port = (self.port)().map_err(|e| {
                fail(
                    after_fallback(
                        format!("no free host port could be allocated: {e}"),
                        &fell_back,
                    ),
                    vec![],
                )
            })?;
            let render = match spec.may_write_models_dir {
                true => {
                    runtime.render_spec(spec.container_prefix, port, spec.models_dir, spec.data_dir)
                }
                false => runtime.render_spec_sparing_models_dir(
                    spec.container_prefix,
                    port,
                    spec.models_dir,
                    spec.data_dir,
                ),
            };
            let mut render = render.map_err(|e| {
                fail(
                    after_fallback(
                        format!("rendering the container spec failed: {e}"),
                        &fell_back,
                    ),
                    Vec::new(),
                )
            })?;
            render.charge = card_charge.clone();
            // A llama-server start lmgw fitted in `--fit`'s place: its
            // placement over the row's, with `--fit off`, recorded on the
            // container so boot adopts it (`argv::llama_fit`).
            if let (
                Some(PartialGrant {
                    bytes,
                    llama: Some(p),
                    ..
                }),
                EngineArgs::Llama(crate::runtime::argv::LlamaArgs::Chat { .. }),
            ) = (&grant, &render.engine)
            {
                if !p.is_whole() {
                    render.fitted = Some(crate::runtime::argv::Fitted {
                        bytes: *bytes,
                        placement: *p,
                    });
                }
            }
            if let (Some(g), EngineArgs::Image(img)) = (&grant, &mut render.engine) {
                img.held = Some(crate::runtime::argv::HeldTo {
                    granted: g.bytes,
                    max_vram: g.max_vram_bytes,
                });
                if let Some(note) = super::admission_grant::unheld_note(img, g) {
                    if !warnings.contains(&note) {
                        warnings.push(note);
                    }
                }
            }
            // The image renderer is the one that can refuse (a row naming
            // neither `model` nor `diffusion_model`, a key this image has no
            // flag for). Asked here, before the launch, so the answer is the
            // reason rather than a process that exits with a usage dump.
            if matches!(render.engine, EngineArgs::Image(_)) {
                if let Err(e) = render_image_args(&render) {
                    return Err(fail(
                        after_fallback(format!("this row cannot be rendered: {e}"), &fell_back),
                        Vec::new(),
                    ));
                }
            }
            // A stop that took the entry while this start prepared (a
            // fallback's download included) gets nothing launched.
            if !self.still_starting(of) {
                return Err(aborted());
            }

            let launched = self
                .launcher
                .launch(Launch {
                    render: &render,
                    prepared: &prepared,
                    owner: self.owner(),
                    placement: runtime.placement(),
                })
                .await;
            // And one that took it during the launch, after asking the
            // launcher to stop what was not there yet (`start_of.rs`).
            if !self.still_starting(of) {
                return Err(self.abort_launched(of, name).await);
            }
            let failure = match launched {
                Ok(launched) => {
                    for note in launched.warnings {
                        if !warnings.contains(&note) {
                            warnings.push(note);
                        }
                    }
                    // Launched; the model is still loading.
                    match self
                        .await_ready(name, &render, port, spec.load_timeout)
                        .await
                    {
                        Ok(ready) => {
                            warnings.extend(ready.warnings);
                            if let Some(caps) = &ready.capabilities {
                                if let Some(row) = &runtime.image_model {
                                    warnings.extend(caps.warnings(row));
                                }
                            }
                            let decision_route = ready.decision_route;
                            let template_key = match template_key.take() {
                                Some(read) => read.await.ok().flatten(),
                                None => None,
                            };
                            let llama = ready.props.map(|props| LlamaEntry {
                                props,
                                ubatch_advisory: advisory.clone(),
                                decision_route,
                                template_key,
                            });
                            let unread = llama.as_ref().and_then(|l| l.props.as_ref().err());
                            let no_route = llama
                                .as_ref()
                                .and_then(|l| l.decision_route.as_ref())
                                .and_then(super::DecisionRoute::warning);
                            for w in warnings.iter().chain(unread).chain(no_route) {
                                tracing::warn!(
                                    container = %name,
                                    "{class} model '{model_id}' started with a warning: {w}"
                                );
                            }
                            return Ok(Started {
                                port,
                                warnings,
                                capabilities: ready.capabilities,
                                llama,
                                gate,
                                engine_key: runtime.engine_key(prepared.build()),
                            });
                        }
                        // The process ended because its port was taken: a
                        // native engine binds the port itself and reports the
                        // §10.4 window only by exiting. The same one retry as
                        // for a launch that says so, after collecting what
                        // ended.
                        Err(not_ready) if retry.again_when(not_ready.port_in_use) => {
                            let _ = self.launcher.remove(name).await;
                            continue;
                        }
                        // The launcher marked the build that ran and has the
                        // engine's next one: prepared again (installing it if
                        // need be), then launched on a fresh port with the
                        // whole load budget. Once.
                        Err(NotReady {
                            message,
                            fallback: Some(why),
                            ..
                        }) if fell_back.is_none() => {
                            let note = format!("{message}: {why}");
                            tracing::warn!(container = %name, "{class} model '{model_id}': {note}");
                            // The ended attempt's log stays readable until
                            // the next launch replaces it.
                            self.launcher.stop_quietly(name).await;
                            prepared = match self.launcher.prepare(prepare).await {
                                Ok(p) => p,
                                Err(_) if !self.still_starting(of) => return Err(aborted()),
                                Err(e) => {
                                    return Err(fail(
                                        format!("{note}; preparing the next build failed: {e}"),
                                        self.launcher.log_excerpt(name).await,
                                    ))
                                }
                            };
                            warnings.push(note.clone());
                            fell_back = Some(note);
                            retry = PortRetry::default();
                            continue;
                        }
                        Err(not_ready) => {
                            // The process is still running — a stuck load, a
                            // model that will never answer — and no entry will
                            // ever refer to it, so nothing else would stop it:
                            // it would hold VRAM until the next boot
                            // reconciliation. Stopped, not removed, because
                            // the whole value of this failure is in its logs,
                            // which the next start under the name collects
                            // (`--replace`, §3.6).
                            self.launcher.stop_quietly(name).await;
                            return Err(fail(
                                after_fallback(not_ready.message, &fell_back),
                                self.launcher.log_excerpt(name).await,
                            ));
                        }
                    }
                }
                Err(failure) => failure,
            };

            if retry.again_when(failure.port_in_use) {
                // Measured (§10.4): the run fails synchronously but leaves
                // the container object behind in `created`. Collect the husk
                // before rerunning — `--replace` would too, but only if the
                // retry gets that far, and leaving `created` husks around is
                // exactly what makes reconciliation (§3.4) ambiguous later.
                let _ = self.launcher.remove(name).await;
                continue;
            }
            // A launch that failed started nothing of this start, so the
            // name's log, if there is one, is an earlier container's: the
            // failure is the launcher's own message (Podman's text).
            return Err(fail(
                after_fallback(failure.message, &fell_back),
                Vec::new(),
            ));
        }
    }

    /// Poll `GET <path>` until it answers 200, or the caller's
    /// `vram.load_timeout_seconds` is spent. `path` is
    /// [`RenderSpec::health_path`] — `/health` for llama, `/v1/models` for
    /// audio (audio.cpp has no `/health` route, §3.6).
    ///
    /// Measured (§10.3): the llama image has **no 503-loading phase**. The
    /// port is unreachable until the model is up and then answers 200
    /// directly, and because nginx fronts llama-server an early probe can see
    /// a recv error rather than a refused connection. So every non-200
    /// outcome — refused, reset, timed out, 404, 502 — means the same thing
    /// here: still starting. Nothing is retried differently and nothing is
    /// treated as fatal by the port; the one earlier verdict comes from the
    /// launcher, when the process itself has exited ([`Launcher::exited`], every
    /// [`CONTAINER_EXIT_POLL`]). Applied unchanged to the audio probe: a
    /// `GET /v1/models` that 200s is exactly as meaningful a readiness signal
    /// as `/health` is for llama.
    async fn await_health(
        &self,
        name: &str,
        port: u16,
        path: &str,
        load_timeout: Duration,
    ) -> Result<(), NotReady> {
        let url = format!("http://127.0.0.1:{port}{path}");
        let deadline = Instant::now() + load_timeout;
        let mut next_state_check = Instant::now() + CONTAINER_EXIT_POLL;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(NotReady::not_answered(load_timeout));
            }
            // One probe may take until the next look at the container's own
            // state is due — [`CONTAINER_EXIT_POLL`], the interval this poll
            // already keeps — and never past the load budget. With the whole
            // remaining budget as its timeout, one connection that hung
            // (accepted, never answered) stalled the poll and the exit check
            // behind it until `vram.load_timeout_seconds` ran out. These
            // routes answer at once when the model is up; a probe cut short
            // is "still starting", the next one goes out a `HEALTH_POLL`
            // later.
            let probe = CONTAINER_EXIT_POLL.min(left);
            if let Ok(resp) = self.http.get(&url).timeout(probe).send().await {
                if resp.status().as_u16() == 200 {
                    return Ok(());
                }
            }
            if let Some(dead) = self.exited_since(name, &mut next_state_check).await {
                return Err(NotReady::exited(dead));
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(NotReady::not_answered(load_timeout));
            }
            tokio::time::sleep(HEALTH_POLL.min(left)).await;
        }
    }

    /// The readiness poll, per engine (§3.6, image-generation §3).
    ///
    /// llama and audio keep [`Self::await_health`] byte for byte: poll until a
    /// 200, and every other outcome means "still starting" until the deadline.
    /// sd-server needs its own rule, for a measured reason (§12.2): its
    /// readiness route is `GET /sdcpp/v1/capabilities`, and that route *throws*
    /// — 500 with an `EXCEPTION_WHAT` header — when the LoRA/upscaler scan
    /// trips over a directory it cannot walk, while generation works perfectly.
    /// Treating that as "not ready" would burn the whole load timeout and then
    /// stop a container that was answering all along.
    async fn await_ready(
        &self,
        name: &str,
        render: &crate::runtime::argv::RenderSpec,
        port: u16,
        load_timeout: Duration,
    ) -> Result<Ready, NotReady> {
        if !matches!(render.engine, EngineArgs::Image(_)) {
            let deadline = Instant::now() + load_timeout;
            self.await_health(name, port, render.health_path, load_timeout)
                .await?;
            // llama-server says what it is once it is up (llama egress design
            // §4.2), as sd-server does below: once per start and climb, in
            // what is left of the same budget. A read that fails is a warning
            // on the entry, never a failed start.
            let props = match render.engine {
                EngineArgs::Llama(_) => Some(self.read_llama_props_by(port, deadline).await),
                _ => None,
            };
            // A decision row's route, after `/props` and in the same budget
            // (decision-models design §3.6).
            let decision_route = self
                .decision_route_of(render, port, deadline, props.as_ref())
                .await;
            return Ok(Ready {
                props,
                decision_route,
                ..Ready::default()
            });
        }
        let url = format!("http://127.0.0.1:{port}{}", render.health_path);
        // What this poll is waiting for, said in full: for this engine a 5xx
        // is an answer too, so "no HTTP 200" would name the wrong condition.
        let timed_out = || NotReady::not_answered(load_timeout);
        let deadline = Instant::now() + load_timeout;
        let mut next_state_check = Instant::now() + CONTAINER_EXIT_POLL;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(timed_out());
            }
            // The remaining budget, not `await_health`'s per-probe bound: this
            // route is the capabilities document, read from a LoRA and
            // upscaler scan that can take its time on a large directory, and
            // cutting it short would turn a slow answer into no answer.
            if let Ok(resp) = self.http.get(&url).timeout(left).send().await {
                let status = resp.status().as_u16();
                // The server sets this header on the 500 it throws, and it is
                // the only description of what went wrong that exists — the
                // body is a generic `server_error`.
                let what = resp
                    .headers()
                    .get("EXCEPTION_WHAT")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or_default()
                    .to_string();
                if status == 200 {
                    // One request, two answers: the body that proves it is up
                    // is also the capabilities document (§3's probe).
                    return Ok(match resp.text().await {
                        Ok(body) => match ImageCapabilities::parse(&body) {
                            Ok(caps) => Ready {
                                capabilities: Some(caps),
                                ..Ready::default()
                            },
                            Err(e) => Ready {
                                warnings: vec![format!(
                                    "the capabilities body could not be read ({e}) — this \
                                     model's samplers, limits and supported modes are unknown"
                                )],
                                ..Ready::default()
                            },
                        },
                        Err(e) => Ready {
                            warnings: vec![format!("the capabilities body could not be read: {e}")],
                            ..Ready::default()
                        },
                    });
                }
                if (500..600).contains(&status) {
                    return Ok(Ready {
                        warnings: vec![format!(
                            "{} answered HTTP {status}: {} — the model generates, but its \
                             capabilities (samplers, limits, supported modes) could not be read",
                            render.health_path,
                            if what.is_empty() {
                                "no EXCEPTION_WHAT header"
                            } else {
                                &what
                            }
                        )],
                        ..Ready::default()
                    });
                }
                // Anything else (a connection reset for the first ~0.6 s, a
                // 404 from something else on the port) is "not yet".
            }
            if let Some(dead) = self.exited_since(name, &mut next_state_check).await {
                return Err(NotReady::exited(dead));
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(timed_out());
            }
            tokio::time::sleep(HEALTH_POLL.min(left)).await;
        }
    }
}

/// What a successful start produced (image-generation design §3): the port,
/// plus the two things that used to have nowhere to go — the warnings a start
/// can carry without failing, and the capabilities an image container
/// reported.
pub(super) struct Started {
    pub(super) port: u16,
    pub(super) warnings: Vec<String>,
    pub(super) capabilities: Option<ImageCapabilities>,
    /// What a llama-server said about itself, and its start row's projector
    /// advisory ([`LlamaEntry`]). `None` for every other engine.
    pub(super) llama: Option<LlamaEntry>,
    pub(super) gate: Option<Arc<GateFacts>>,
    /// [`Entry::engine_key`]: the engine this start ran, its native build
    /// included (after a fallback, the build it fell back to).
    pub(super) engine_key: Option<String>,
}

/// Why a launched process never became ready: the sentence for the start's
/// error, and whether it ended on a taken port ([`Exited::port_in_use`]),
/// which the start retries once on a fresh port.
///
/// [`Exited::port_in_use`]: crate::runtime::launcher::Exited::port_in_use
struct NotReady {
    message: String,
    port_in_use: bool,
    /// The launcher's [`Exited::fallback`]: the start goes on with the
    /// engine's next build, once.
    ///
    /// [`Exited::fallback`]: crate::runtime::launcher::Exited::fallback
    fallback: Option<String>,
}

impl NotReady {
    /// The readiness route never answered as ready within `load_timeout`:
    /// said for a person, as [`Self::exited`] is.
    fn not_answered(load_timeout: Duration) -> Self {
        Self::plain(not_answered_message(load_timeout))
    }

    fn plain(message: String) -> Self {
        Self {
            message,
            port_in_use: false,
            fallback: None,
        }
    }

    /// The launcher's exit report ("the container exited with code 137
    /// while the model was loading"): a sentence a person reads as the
    /// start's error where the engine printed no error line
    /// (`ops::failed_starts::cause_line`), so it names no address or port.
    fn exited(dead: crate::runtime::launcher::Exited) -> Self {
        Self {
            message: dead.message,
            port_in_use: dead.port_in_use,
            fallback: dead.fallback,
        }
    }
}

/// [`NotReady::not_answered`]'s sentence.
pub(crate) fn not_answered_message(load_timeout: Duration) -> String {
    format!(
        "the model did not answer within the load timeout ({} s, {})",
        load_timeout.as_secs(),
        crate::config::LOAD_TIMEOUT_LABEL
    )
}

/// A start's error after a fallback names the fallback too: what the
/// first build said, then what the second one did.
fn after_fallback(message: String, fell_back: &Option<String>) -> String {
    match fell_back {
        Some(first) => {
            format!("{message} (after the fallback to the engine's next build: {first})")
        }
        None => message,
    }
}

/// The readiness poll's verdict, for a probe that can succeed *with* something
/// to say.
#[derive(Default)]
struct Ready {
    capabilities: Option<ImageCapabilities>,
    /// llama-server's `GET /props`, read once it answered `/health`: the
    /// facts or why there are none. `None` for every other engine.
    props: Option<Result<Arc<crate::egress::llama_cpp::props::LlamaFacts>, String>>,
    /// A decision row's route check, read after `/props`; `None` for every
    /// other row.
    decision_route: Option<super::DecisionRoute>,
    warnings: Vec<String>,
}

enum Decision {
    /// Already `ready`: the port to forward to, and the identity of the entry
    /// the claim was taken on (see [`AcquireGuard::phase`]) and of its
    /// container. The entry's gate facts travel with the claim (see
    /// [`Entry::gate`]).
    Hit {
        port: u16,
        phase: Arc<watch::Sender<Phase>>,
        gate: Option<Arc<GateFacts>>,
        generation: u64,
    },
    /// Park on somebody else's entry. The state we found it in is carried
    /// along because it decides what a failure verdict *means* to us — see
    /// [`Registry::await_phase`].
    Wait(RuntimeState, watch::Receiver<Phase>),
    Start(StartClaim),
}
