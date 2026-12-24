//! The registry's change hook (`registry/changes.rs`) against what happens
//! around it: a claim or a release on a ready model calls it not at all,
//! and a start that failed is told to its hook (`owned.rs`) before the
//! call for the entry's going, which a page reads its list again on.

use std::sync::{Arc, Mutex};

use lmgw_core::runtime::launcher::LaunchFailure;
use lmgw_core::runtime::registry::Registry;

use super::{dead_port, healthy, registry, runtime, spec, Fake};

/// Each call of the change hook: how many entries the registry held then,
/// and what `told` counted by then.
type Seen = Arc<Mutex<Vec<(usize, usize)>>>;

pub(super) fn watching(
    reg: &Arc<Registry>,
    told: impl Fn() -> usize + Send + Sync + 'static,
) -> Seen {
    let seen: Seen = Arc::default();
    let s = seen.clone();
    let weak = Arc::downgrade(reg);
    reg.set_on_changed(Box::new(move || {
        // Called after the lock is let go, so reading the list here is safe;
        // the list's own release leaves the states as they are and calls
        // nothing.
        let entries = weak.upgrade().map_or(0, |r| r.list().len());
        s.lock().unwrap().push((entries, told()));
    }));
    seen
}

#[tokio::test]
async fn claims_and_releases_on_a_ready_model_call_nothing() {
    let health = healthy().await;
    let fake = Arc::new(Fake::default());
    let reg = registry(fake.clone(), vec![health.address().port()]);
    let seen = watching(&reg, || 0);
    let rt = runtime("held");
    drop(reg.acquire(&spec(&rt, 5_000)).await.unwrap());
    let started = seen.lock().unwrap().clone();
    assert!(started.len() >= 2, "its claim and its ready: {started:?}");

    let a = reg.acquire(&spec(&rt, 5_000)).await.unwrap();
    let b = reg.acquire(&spec(&rt, 5_000)).await.unwrap();
    drop(a);
    drop(b);
    drop(reg.acquire(&spec(&rt, 5_000)).await.unwrap());
    assert_eq!(
        *seen.lock().unwrap(),
        started,
        "no claim or release called it"
    );
    assert_eq!(fake.launches.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn a_failed_start_is_told_before_its_entry_goes() {
    let fake = Arc::new(Fake::default());
    fake.launch_replies
        .lock()
        .unwrap()
        .push_back(Err(LaunchFailure {
            message: "image not known".into(),
            port_in_use: false,
        }));
    let reg = registry(fake.clone(), vec![dead_port()]);
    let failed = Arc::new(Mutex::new(Vec::<String>::new()));
    let f = failed.clone();
    reg.set_on_start_failed(Box::new(move |_class, model_id, err| {
        f.lock().unwrap().push(format!("{model_id}: {err}"));
    }));
    let f = failed.clone();
    let seen = watching(&reg, move || f.lock().unwrap().len());

    let rt = runtime("broken");
    let Err(err) = reg.acquire(&spec(&rt, 5_000)).await else {
        panic!("the start fails")
    };
    let told = failed.lock().unwrap().clone();
    assert_eq!(told.len(), 1, "{told:?}");
    assert!(
        told[0].starts_with("broken: ") && told[0].contains("image not known"),
        "{told:?}"
    );
    assert!(err.to_string().contains("image not known"), "{err}");
    let seen = seen.lock().unwrap().clone();
    assert_eq!(
        seen.last(),
        Some(&(0, 1)),
        "the entry's going came after the failure was told: {seen:?}"
    );
    assert!(
        seen.iter()
            .all(|&(entries, told)| (entries, told) == (1, 0) || entries == 0),
        "the failure was not told while the entry was still starting: {seen:?}"
    );
}
