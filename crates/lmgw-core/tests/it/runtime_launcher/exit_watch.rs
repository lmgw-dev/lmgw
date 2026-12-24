//! A container that ends while its entry is `ready` (`registry/exit_watch`):
//! the registry learns it from the launcher's wait, drops the entry as a
//! stop does, keeps the sentence for the Models page and starts nothing. A
//! container lmgw stops itself is no death, a failed start is never
//! watched, and without `Registry::watch_exits` nothing is.

use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use lmgw_core::runtime::launcher::{Ended, Exited, Found, LaunchFailure, Listed};
use lmgw_core::runtime::registry::Registry;
use lmgw_core::runtime::{container_name, Class};
use lmgw_core::state::AppState;
use lmgw_core::telemetry::Event;

use super::{dead_port, healthy, registry, runtime, spec, Fake};
use crate::common::patience;

/// What the registry's exit hook was told, in order.
type Told = Arc<Mutex<Vec<(Class, String, String)>>>;

fn telling(reg: &Registry) -> Told {
    let told: Told = Arc::default();
    let t = told.clone();
    reg.set_on_exited(Box::new(move |class, model_id, sentence| {
        t.lock()
            .unwrap()
            .push((class, model_id.to_string(), sentence.to_string()));
    }));
    told
}

/// A fake whose engine printed an error line before it ended.
fn printing() -> Arc<Fake> {
    let fake = Arc::new(Fake::default());
    *fake.log.lock().unwrap() = Some(Ok("0.01.000.000 I srv  load_model: loaded\n\
         0.09.000.000 E ggml_cuda_error: CUDA error: an illegal memory access was encountered\n"
        .to_string()));
    fake
}

/// `name`'s process ends by itself, as `exited` then says.
fn dies(fake: &Fake, name: &str) {
    *fake.exited.lock().unwrap() = Some(Exited::plain("the engine exited with code 1"));
    fake.end(name);
}

async fn no_waiter_left(fake: &Fake) {
    patience::until("no wait is left", || {
        fake.waiting.load(Ordering::SeqCst) == 0
    })
    .await;
}

#[tokio::test]
async fn an_idle_container_that_dies_is_dropped_and_not_started_again() {
    let health = healthy().await;
    let fake = printing();
    let reg = registry(fake.clone(), vec![health.address().port()]);
    reg.watch_exits();
    let told = telling(&reg);
    let rt = runtime("crashy");
    let name = container_name("lmgw", Class::Chat, "crashy");
    drop(reg.acquire(&spec(&rt, 5_000)).await.unwrap());
    patience::until("the watch waits", || {
        fake.waiting.load(Ordering::SeqCst) == 1
    })
    .await;

    dies(&fake, &name);
    patience::until("the entry is gone", || reg.list().is_empty()).await;
    patience::until("the hook was told", || !told.lock().unwrap().is_empty()).await;
    assert_eq!(
        told.lock().unwrap().clone(),
        [(
            Class::Chat,
            "crashy".to_string(),
            "stopped by itself: CUDA error: an illegal memory access was encountered".to_string()
        )]
    );
    assert_eq!(fake.named("wait_ended"), std::slice::from_ref(&name));
    assert_eq!(fake.named("stop"), [name]);
    no_waiter_left(&fake).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        fake.launches.lock().unwrap().len(),
        1,
        "nothing started again"
    );
    assert_eq!(told.lock().unwrap().len(), 1, "told once");
}

#[tokio::test]
async fn a_kill_from_outside_is_named_by_how_it_ended() {
    let health = healthy().await;
    let fake = printing();
    *fake.ending.lock().unwrap() = Some(Ended::outside("the container was killed (exit code 137)"));
    let reg = registry(fake.clone(), vec![health.address().port()]);
    reg.watch_exits();
    let told = telling(&reg);
    let rt = runtime("killed");
    let name = container_name("lmgw", Class::Chat, "killed");
    drop(reg.acquire(&spec(&rt, 5_000)).await.unwrap());

    dies(&fake, &name);
    patience::until("the hook was told", || !told.lock().unwrap().is_empty()).await;
    assert_eq!(
        told.lock().unwrap()[0].2,
        "stopped by itself: the container was killed (exit code 137)",
        "what it printed before its kill says nothing about it"
    );
    assert!(fake.named("logs_tail").is_empty());
}

/// A client's error from long before is not why it died: an end its output
/// does not end on an error is named by its exit code.
#[tokio::test]
async fn an_earlier_client_error_is_never_named_as_the_cause() {
    let health = healthy().await;
    let fake = Arc::new(Fake::default());
    *fake.log.lock().unwrap() = Some(Ok("\
0.22.341.077 E srv    send_error: task id = 40, error: request (40001 tokens) exceeds the available context size (16384 tokens), try increasing it
0.22.341.080 I slot      release: id  0 | task 40 | stop processing: n_tokens = 25, truncated = 0
0.22.341.095 W srv          stop: cancel task, id_task = 40
"
    .to_string()));
    let reg = registry(fake.clone(), vec![health.address().port()]);
    reg.watch_exits();
    let told = telling(&reg);
    let rt = runtime("served");
    let name = container_name("lmgw", Class::Chat, "served");
    drop(reg.acquire(&spec(&rt, 5_000)).await.unwrap());

    dies(&fake, &name);
    patience::until("the hook was told", || !told.lock().unwrap().is_empty()).await;
    assert_eq!(
        told.lock().unwrap()[0].2,
        "stopped by itself: the engine exited with code 1"
    );
}

#[tokio::test]
async fn a_container_that_dies_mid_reply_is_dropped_though_it_was_serving() {
    let health = healthy().await;
    let fake = printing();
    let reg = registry(fake.clone(), vec![health.address().port()]);
    reg.watch_exits();
    let told = telling(&reg);
    let rt = runtime("busy");
    let name = container_name("lmgw", Class::Chat, "busy");
    let serving = reg.acquire(&spec(&rt, 5_000)).await.unwrap();
    assert_eq!(reg.list()[0].in_flight, 1);

    dies(&fake, &name);
    patience::until("the entry is gone", || reg.list().is_empty()).await;
    patience::until("the hook was told", || told.lock().unwrap().len() == 1).await;
    // The reply's own end is its stream's: the claim it holds counts nothing.
    drop(serving);
    assert!(reg.list().is_empty());
    assert_eq!(fake.launches.lock().unwrap().len(), 1);
}

/// A wait that could not wait (the container removed by hand) ends with the
/// entry stopped; one whose container still runs does not (it is waited on
/// again, `a_wait_that_ends_while_its_container_runs_…`), nor one Podman
/// could not answer about (`a_podman_that_cannot_answer_…`).
#[tokio::test]
async fn a_wait_that_fails_drops_the_entry_unless_the_container_still_runs() {
    // (`exists` says present, `exited` says ended, the entry is dropped)
    for (present, exited, dropped) in [
        (false, true, true),  // removed by hand: `exited` says so
        (false, false, true), // removed by hand: `exists` says absent
        (true, false, false), // its wait could not wait: it still runs
    ] {
        let health = healthy().await;
        let fake = Arc::new(Fake::default());
        *fake.log.lock().unwrap() = Some(Err("no such container".into()));
        *fake.ending.lock().unwrap() = Some(Ended::outside("the container was removed"));
        *fake.present.lock().unwrap() = present;
        let reg = registry(fake.clone(), vec![health.address().port()]);
        reg.watch_exits();
        let told = telling(&reg);
        let rt = runtime("gone");
        let name = container_name("lmgw", Class::Chat, "gone");
        drop(reg.acquire(&spec(&rt, 5_000)).await.unwrap());
        patience::until("the watch waits", || {
            fake.waiting.load(Ordering::SeqCst) == 1
        })
        .await;
        let looked_before = fake.named("exists").len();

        if exited {
            dies(&fake, &name);
        } else {
            fake.end(&name);
        }
        if dropped {
            patience::until("the entry is gone", || reg.list().is_empty()).await;
            patience::until("the hook was told", || told.lock().unwrap().len() == 1).await;
            assert_eq!(
                told.lock().unwrap()[0].2,
                "stopped by itself: the container was removed"
            );
        } else {
            patience::until("the watch asked whether it runs", || {
                fake.named("exists").len() > looked_before
            })
            .await;
            tokio::time::sleep(Duration::from_millis(200)).await;
            assert_eq!(reg.list().len(), 1, "it runs: still listed");
            assert!(told.lock().unwrap().is_empty());
        }
        no_waiter_left(&fake).await;
    }
}

/// lmgw's own stops are no deaths, and each stop ends its container's wait:
/// after twenty starts and stops no wait is left and nothing was told.
#[tokio::test]
async fn a_container_lmgw_stops_is_no_death_and_leaves_no_wait() {
    let health = healthy().await;
    let port = health.address().port();
    let fake = printing();
    let reg = registry(fake.clone(), vec![port; 20]);
    reg.watch_exits();
    let told = telling(&reg);
    let rt = runtime("stopped");
    for round in 0..20 {
        drop(reg.acquire(&spec(&rt, 5_000)).await.unwrap());
        patience::until("the watch waits", || {
            fake.waiting.load(Ordering::SeqCst) == 1
        })
        .await;
        // The process really ends with the stop, as `exited` then says.
        *fake.exited.lock().unwrap() = Some(Exited::plain("the engine exited with code 0"));
        let forced = round % 2 == 1;
        reg.stop(Class::Chat, "stopped", forced).await.unwrap();
        no_waiter_left(&fake).await;
        *fake.exited.lock().unwrap() = None;
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        told.lock().unwrap().is_empty(),
        "{:?}",
        told.lock().unwrap()
    );
    assert!(fake.named("logs_tail").is_empty(), "the watch read nothing");
    assert_eq!(fake.named("wait_ended").len(), 20, "one wait per container");
    assert_eq!(fake.waiting.load(Ordering::SeqCst), 0);
}

/// A start that fails is the failed-start path's: a launch refused, or a
/// process that ended while it loaded, never became `ready`.
#[tokio::test]
async fn a_start_that_fails_is_never_watched() {
    let fake = Arc::new(Fake::default());
    fake.launch_replies
        .lock()
        .unwrap()
        .push_back(Err(LaunchFailure {
            message: "podman run failed (exit 125): no such image".into(),
            port_in_use: false,
        }));
    let reg = registry(fake.clone(), vec![dead_port(), dead_port()]);
    reg.watch_exits();
    let told = telling(&reg);
    let rt = runtime("refused");
    assert!(reg.acquire(&spec(&rt, 5_000)).await.is_err());
    *fake.exited.lock().unwrap() = Some(Exited::plain("the engine exited with code 1"));
    assert!(reg.acquire(&spec(&rt, 5_000)).await.is_err());
    assert_eq!(fake.launches.lock().unwrap().len(), 2);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(fake.named("wait_ended").is_empty());
    assert!(told.lock().unwrap().is_empty());
}

#[tokio::test]
async fn without_watch_exits_a_death_waits_for_the_next_request() {
    let health = healthy().await;
    let fake = Arc::new(Fake::default());
    let reg = registry(fake.clone(), vec![health.address().port()]);
    let rt = runtime("unwatched");
    let name = container_name("lmgw", Class::Chat, "unwatched");
    drop(reg.acquire(&spec(&rt, 5_000)).await.unwrap());
    dies(&fake, &name);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(fake.named("wait_ended").is_empty());
    assert_eq!(reg.list().len(), 1, "still listed until a request finds it");
}

/// Through the gateway's state: the live stream hears of it at once, and
/// the sentence is kept for the Models page (`/api/models/full`'s
/// `stopped_by_itself`) until the model starts again.
#[tokio::test]
async fn the_gateway_tells_the_dashboard_and_keeps_the_sentence_until_the_next_start() {
    let state = AppState::init_for_tests().await.unwrap();
    let health = healthy().await;
    let port = health.address().port();
    let fake = printing();
    let reg = registry(fake.clone(), vec![port, port]);
    reg.watch_exits();
    state.set_runtime_for_tests(reg.clone());
    let rt = runtime("kept");
    let name = container_name("lmgw", Class::Chat, "kept");
    drop(reg.acquire(&spec(&rt, 5_000)).await.unwrap());

    let mut live = state.telemetry.subscribe();
    dies(&fake, &name);
    // The entry is marked stopping, then goes: the frame of its going is
    // what a page reads the models list again on, so the sentence is kept
    // by the time it is sent.
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Ok(Event::Runtime(views)) = live.recv().await {
                if views.is_empty() {
                    break;
                }
            }
        }
    })
    .await
    .expect("a runtime frame without the entry, with no status tick running");
    let kept = state.stopped_by_itself.list();
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].model_id, "kept");
    assert_eq!(kept[0].class, "chat");
    assert_eq!(
        kept[0].line,
        "stopped by itself: CUDA error: an illegal memory access was encountered"
    );

    *fake.exited.lock().unwrap() = None;
    drop(reg.acquire(&spec(&rt, 5_000)).await.unwrap());
    patience::until("a start clears it", || {
        state.stopped_by_itself.list().is_empty()
    })
    .await;
}

/// A wait that returns only after its container was stopped and the model
/// started again (a Restart, an Apply: the same name, a new generation)
/// takes nothing, even where the launcher, asked by name, says a process
/// of that name has ended: the new container stays.
#[tokio::test]
async fn an_old_wait_that_returns_after_a_restart_takes_nothing() {
    let health = healthy().await;
    let port = health.address().port();
    let fake = printing();
    fake.hold_waits();
    let reg = registry(fake.clone(), vec![port, port]);
    reg.watch_exits();
    let told = telling(&reg);
    let rt = runtime("restarted");
    drop(reg.acquire(&spec(&rt, 5_000)).await.unwrap());
    patience::until("the first watch waits", || fake.held() == 1).await;
    reg.stop(Class::Chat, "restarted", false).await.unwrap();
    drop(reg.acquire(&spec(&rt, 5_000)).await.unwrap());
    patience::until("the second watch waits", || fake.held() == 2).await;

    *fake.exited.lock().unwrap() = Some(Exited::plain("the engine exited with code 1"));
    fake.release(0);
    tokio::time::sleep(Duration::from_millis(300)).await;
    let view = reg.list();
    assert_eq!(view.len(), 1, "the new container stays");
    assert_eq!(
        view[0].state,
        lmgw_core::runtime::registry::RuntimeState::Ready
    );
    assert!(
        told.lock().unwrap().is_empty(),
        "{:?}",
        told.lock().unwrap()
    );
    assert_eq!(fake.named("stop").len(), 1, "only lmgw's own stop");
    assert_eq!(
        fake.named("logs_tail").len(),
        0,
        "nothing was judged a death"
    );
}

/// A container adopted at boot is watched like one lmgw started.
#[tokio::test]
async fn an_adopted_container_that_dies_is_dropped() {
    let health = healthy().await;
    let fake = printing();
    let name = container_name("lmgw", Class::Chat, "adopted");
    let labels = HashMap::from([
        ("lmgw.instance".to_string(), "lmgw".to_string()),
        ("lmgw.class".to_string(), "chat".to_string()),
        ("lmgw.model".to_string(), "adopted".to_string()),
    ]);
    *fake.listed.lock().unwrap() = vec![Listed {
        names: vec![name.clone()],
        labels: labels.clone(),
        state: "running".into(),
        created: 0,
    }];
    *fake.found.lock().unwrap() = Some(Found {
        running: Some(true),
        labels,
        cmd: vec![],
        host_port: Some(health.address().port()),
    });
    *fake.same.lock().unwrap() = true;
    let reg = registry(fake.clone(), vec![]);
    reg.watch_exits();
    let told = telling(&reg);
    let rt = runtime("adopted");
    let report = reg.reconcile("lmgw", &[spec(&rt, 5_000)]).await;
    assert_eq!(report.adopted, std::slice::from_ref(&name));
    patience::until("the watch waits", || {
        fake.waiting.load(Ordering::SeqCst) == 1
    })
    .await;

    dies(&fake, &name);
    patience::until("the entry is gone", || reg.list().is_empty()).await;
    patience::until("the hook was told", || told.lock().unwrap().len() == 1).await;
    assert_eq!(told.lock().unwrap()[0].1, "adopted");
    assert!(fake.launches.lock().unwrap().is_empty(), "nothing started");
}

/// A wait that ends while its container still runs (Podman could not be
/// asked) is armed again, so a death after it is still seen.
#[tokio::test]
async fn a_wait_that_ends_while_its_container_runs_is_armed_again() {
    let health = healthy().await;
    let fake = printing();
    fake.hold_waits();
    *fake.present.lock().unwrap() = true;
    let reg = registry(fake.clone(), vec![health.address().port()]);
    reg.watch_exits();
    let told = telling(&reg);
    let rt = runtime("rearmed");
    let name = container_name("lmgw", Class::Chat, "rearmed");
    drop(reg.acquire(&spec(&rt, 5_000)).await.unwrap());
    patience::until("the watch waits", || fake.held() == 1).await;

    fake.release(0);
    patience::until("it waits again", || fake.held() == 2).await;
    assert_eq!(reg.list().len(), 1, "it runs: still listed");
    assert!(told.lock().unwrap().is_empty());

    *fake.present.lock().unwrap() = false;
    dies(&fake, &name);
    fake.release(1);
    patience::until("the entry is gone", || reg.list().is_empty()).await;
    patience::until("the hook was told", || told.lock().unwrap().len() == 1).await;
    assert_eq!(fake.named("wait_ended"), [name.clone(), name]);
}

/// A Podman that cannot say whether the container runs ("database is
/// locked" from every `podman inspect` for a while) is no death: the entry
/// stays `ready`, nothing is stopped or told, the watch is armed again and
/// warns once, on the second time in a row, not on each; when Podman
/// answers again, a real end is one death.
#[tokio::test]
async fn a_podman_that_cannot_answer_stops_nothing_and_warns_once() {
    use lmgw_core::runtime::launcher::Presence;
    use lmgw_core::runtime::registry::RuntimeState;

    let (log, _guard) = crate::common::captured_log::capture_log();
    let health = healthy().await;
    let fake = printing();
    fake.hold_waits();
    *fake.ending.lock().unwrap() = Some(Ended::plain(
        "podman inspect failed (exit 125): Error: database is locked",
    ));
    let locked =
        || Presence::Unknown("podman inspect failed (exit 125): Error: database is locked".into());
    fake.presences.lock().unwrap().extend([locked(), locked()]);
    let reg = registry(fake.clone(), vec![health.address().port()]);
    reg.watch_exits();
    let told = telling(&reg);
    let rt = runtime("locked");
    let name = container_name("lmgw", Class::Chat, "locked");
    drop(reg.acquire(&spec(&rt, 5_000)).await.unwrap());

    for round in 0..2 {
        patience::until("the watch waits", || fake.held() == round + 1).await;
        fake.release(round);
        patience::until("the watch asked podman", || {
            fake.named("exists").len() == round + 1
        })
        .await;
    }
    patience::until("it waits again", || fake.held() == 3).await;
    let view = reg.list();
    assert_eq!(view.len(), 1, "still listed");
    assert_eq!(view[0].state, RuntimeState::Ready);
    assert!(
        told.lock().unwrap().is_empty(),
        "{:?}",
        told.lock().unwrap()
    );
    assert!(fake.named("stop").is_empty(), "nothing stopped");
    assert!(fake.named("logs_tail").is_empty(), "nothing judged a death");
    let warned = log.text();
    let warnings: Vec<&str> = warned
        .lines()
        .filter(|l| l.contains("WARN") && l.contains("could not learn whether"))
        .collect();
    assert_eq!(warnings.len(), 1, "{warned}");
    assert!(warnings[0].contains("database is locked"), "{warned}");

    // Podman answers again, and the container did end.
    dies(&fake, &name);
    *fake.ending.lock().unwrap() = None;
    fake.release(2);
    patience::until("the entry is gone", || reg.list().is_empty()).await;
    patience::until("the hook was told", || told.lock().unwrap().len() == 1).await;
    assert_eq!(fake.named("stop"), [name]);
}

/// A Podman that could not answer and then says there is no such
/// container: one death, on that answer.
#[tokio::test]
async fn an_unanswered_look_then_no_such_container_is_one_death() {
    use lmgw_core::runtime::launcher::Presence;

    let health = healthy().await;
    let fake = Arc::new(Fake::default());
    fake.hold_waits();
    *fake.ending.lock().unwrap() = Some(Ended::plain(
        "podman inspect failed (exit 125): Error: database is locked",
    ));
    fake.presences
        .lock()
        .unwrap()
        .push_back(Presence::Unknown("podman inspect failed (exit 125)".into()));
    let reg = registry(fake.clone(), vec![health.address().port()]);
    reg.watch_exits();
    let told = telling(&reg);
    let rt = runtime("vanished");
    drop(reg.acquire(&spec(&rt, 5_000)).await.unwrap());

    patience::until("the watch waits", || fake.held() == 1).await;
    fake.release(0);
    patience::until("it waits again", || fake.held() == 2).await;
    assert_eq!(reg.list().len(), 1, "an unanswered look is no death");
    assert!(told.lock().unwrap().is_empty());

    // `present` is false: `exists` now says absent.
    fake.release(1);
    patience::until("the entry is gone", || reg.list().is_empty()).await;
    patience::until("the hook was told", || told.lock().unwrap().len() == 1).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(told.lock().unwrap().len(), 1, "told once");
    assert_eq!(fake.named("exists").len(), 2);
}

/// A container that ends while a climb drains it is the climb's: it stays
/// listed (a climb that starts replaces it anyway), and a climb that gives
/// up without starting stops it as a death instead of putting it back to
/// serving.
#[tokio::test]
async fn a_death_during_a_climbs_drain_is_settled_when_the_climb_gives_up() {
    use lmgw_core::config::LlamaParams;
    use lmgw_core::runtime::argv::LlamaArgs;
    use lmgw_core::runtime::descriptor::RungPos;
    use lmgw_core::runtime::registry::Marked;

    let health = healthy().await;
    let fake = printing();
    let reg = registry(fake.clone(), vec![health.address().port()]);
    reg.watch_exits();
    let told = telling(&reg);
    let mut base = runtime("climber");
    base.llama = Some(LlamaArgs::Chat {
        gguf_path: "climber-base.gguf".into(),
        params: Box::new(LlamaParams {
            ctx_size: Some(64),
            parallel: Some(1),
            n_predict: Some(16),
            ..Default::default()
        }),
        args: vec![],
    });
    base.rung = Some(RungPos { index: 0, of: 2 });
    let claim = reg.acquire(&spec(&base, 5_000)).await.unwrap();
    let name = reg.list()[0].container_name.clone();
    patience::until("the watch waits", || {
        fake.waiting.load(Ordering::SeqCst) == 1
    })
    .await;
    let ticket = match reg.mark_climb(&claim, RungPos { index: 1, of: 2 }, "needs more") {
        Marked::Ticket(t) => t,
        other => panic!("expected the climb ticket, got {other:?}"),
    };

    dies(&fake, &name);
    patience::until("the watch looked", || !fake.named("logs_tail").is_empty()).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        reg.list().len(),
        1,
        "the climb owns the entry while it drains"
    );
    assert!(told.lock().unwrap().is_empty());

    drop(ticket);
    patience::until("the entry is gone", || reg.list().is_empty()).await;
    patience::until("the hook was told", || told.lock().unwrap().len() == 1).await;
    assert_eq!(
        told.lock().unwrap()[0].2,
        "stopped by itself: CUDA error: an illegal memory access was encountered"
    );
    assert_eq!(fake.named("stop"), [name]);
    drop(claim);
    assert_eq!(
        fake.launches.lock().unwrap().len(),
        1,
        "nothing started again"
    );
}

/// The sentence is kept before the entry goes: at the change hook's call for
/// the entry's going (the `runtime` frame a page reads its list again on),
/// the exit hook was told already.
#[tokio::test]
async fn the_sentence_is_told_before_the_entry_goes() {
    let health = healthy().await;
    let fake = printing();
    let reg = registry(fake.clone(), vec![health.address().port()]);
    reg.watch_exits();
    let told = telling(&reg);
    let t = told.clone();
    let seen = super::change_hooks::watching(&reg, move || t.lock().unwrap().len());
    let rt = runtime("ordered");
    let name = container_name("lmgw", Class::Chat, "ordered");
    drop(reg.acquire(&spec(&rt, 5_000)).await.unwrap());
    patience::until("the watch waits", || {
        fake.waiting.load(Ordering::SeqCst) == 1
    })
    .await;

    dies(&fake, &name);
    patience::until("the entry is gone", || reg.list().is_empty()).await;
    let seen = seen.lock().unwrap().clone();
    let gone = seen
        .iter()
        .position(|&(entries, _)| entries == 0)
        .expect("a call for the entry's going");
    assert_eq!(seen[gone].1, 1, "told before its entry went: {seen:?}");
}
