//! Random conversations built through the real write paths — a send, a
//! user message alone (two sends in a row), a late MCP task result, a
//! regenerate of any message on the line, a switch between variants, an
//! edit and resend, a delete — and turns that fail (the upstream answers
//! 500) or are stopped before their first token (the reader hangs up),
//! checked after every step: no message is gone but what a delete reported
//! (and that is exactly the subtree, as many as the read's `following`
//! said), a turn adds only what its fate allows, every message is on the
//! line or reachable by switching, exactly one answer of each message is
//! chosen, the line before a regenerate's answer point stays, and the read
//! is the walk of what is stored. At the end every message is switched onto
//! the line through the API.
//!
//! The size is `LMGW_TREE_PROPERTY_OPS` steps (default 120) for each seed of
//! `LMGW_TREE_PROPERTY_SEEDS` (comma-separated, default `1,2,g3`). A seed
//! written `gN` runs the growth mix: deletes and edits rare and small (a
//! delete of a message with at most three under it, an edit of the line's
//! newest third), sends and regenerates frequent and a third of the
//! regenerates of the older half of the line, so forks pile up deep in the
//! tree rather than being cut away. The seeds, the steps and
//! each thread's size at the end are printed, so a failure names how to
//! repeat it.

use std::collections::BTreeSet;
use std::sync::atomic::AtomicU8;

use super::runs::deliver;
use super::*;

/// xorshift64*: the same steps for the same seed.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

fn env_or<T: std::str::FromStr>(key: &str, default: T) -> T {
    std::env::var(key)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

/// How the stand-in upstream answers the next call.
const ANSWER: u8 = 0;
const FAIL: u8 = 1;
const HANG: u8 = 2;

/// Answer every `/chat/completions` as `mode` says: "answer N" (N counting
/// from 1), a 500, or nothing for a minute (a turn its reader stops).
async fn steered(mock: &MockServer, mode: Arc<AtomicU8>) {
    let n = Arc::new(AtomicUsize::new(0));
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(move |_: &Request| match mode.load(Ordering::SeqCst) {
            FAIL => ResponseTemplate::new(500).set_body_string("the stand-in fails this call"),
            HANG => ResponseTemplate::new(200)
                .set_body_raw(openai_sse("never read", 3, 2), "text/event-stream")
                .set_delay(Duration::from_secs(60)),
            _ => {
                let i = n.fetch_add(1, Ordering::SeqCst) + 1;
                ResponseTemplate::new(200).set_body_raw(
                    openai_sse(&format!("answer {i}"), 3, 2),
                    "text/event-stream",
                )
            }
        })
        .mount(mock)
        .await;
}

/// The steps a mix draws from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Op {
    Send,
    Alone,
    Task,
    Regenerate,
    Switch,
    Edit,
    Delete,
}

/// `what` (0..100) as a step: the default mix, or the growth mix.
fn op(grow: bool, what: usize) -> Op {
    let bounds: [(usize, Op); 7] = if grow {
        [
            (40, Op::Send),
            (46, Op::Alone),
            (52, Op::Task),
            (80, Op::Regenerate),
            (96, Op::Switch),
            (98, Op::Edit),
            (100, Op::Delete),
        ]
    } else {
        [
            (28, Op::Send),
            (38, Op::Alone),
            (45, Op::Task),
            (70, Op::Regenerate),
            (84, Op::Switch),
            (91, Op::Edit),
            (100, Op::Delete),
        ]
    };
    bounds
        .iter()
        .find(|(below, _)| what < *below)
        .map_or(Op::Delete, |(_, op)| *op)
}

/// How a step's turn ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fate {
    Answered,
    /// The upstream answered 500: a failed reply may be saved.
    Failed,
    /// The reader hung up before the first token: no reply is saved.
    Stopped,
}

fn fate(rng: &mut Rng) -> Fate {
    match rng.below(100) {
        0..=7 => Fate::Failed,
        8..=15 => Fate::Stopped,
        _ => Fate::Answered,
    }
}

async fn stored(state: &SharedState, tid: i64) -> Vec<store::chat_tree::Node> {
    store::chat_tree::nodes_of(&state.db, tid).await.unwrap()
}

fn id_set(nodes: &[store::chat_tree::Node]) -> BTreeSet<i64> {
    nodes.iter().map(|n| n.id).collect()
}

/// The turn's saved message id from a streamed answer; `None` when the
/// route answered JSON (a refusal) or saved nothing.
async fn streamed(r: reqwest::Response) -> (u16, Option<i64>, String) {
    let status = r.status().as_u16();
    let body = r.text().await.unwrap();
    let done = sse_events(&body)
        .iter()
        .find(|(e, _)| e == "done")
        .and_then(|(_, d)| d["message_id"].as_i64())
        .filter(|id| *id > 0);
    (status, done, body)
}

/// POST `route` for a turn whose fate is `fate`; the stand-in answers as
/// that says. A stopped turn's reader hangs up once the call reached the
/// upstream, and this returns once the thread runs no turn any more.
async fn turn(
    gw: &Gw,
    state: &SharedState,
    mock: &MockServer,
    mode: &AtomicU8,
    (tid, route, body): (i64, String, Value),
    fate: Fate,
) -> (u16, Option<i64>, String) {
    mode.store(
        match fate {
            Fate::Answered => ANSWER,
            Fate::Failed => FAIL,
            Fate::Stopped => HANG,
        },
        Ordering::SeqCst,
    );
    let calls = mock.received_requests().await.unwrap_or_default().len();
    let r = post(gw, &route, body).await;
    let out = if fate == Fate::Stopped && r.status() == 200 {
        // Hung up once the request is out (a refusal answers JSON at once).
        for _ in 0..500 {
            if mock.received_requests().await.unwrap_or_default().len() > calls {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        drop(r);
        for _ in 0..500 {
            if !state.chat_turn_running_for_tests(tid) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(
            !state.chat_turn_running_for_tests(tid),
            "a stopped turn of thread {tid} never ended"
        );
        (200, None, String::new())
    } else {
        streamed(r).await
    };
    mode.store(ANSWER, Ordering::SeqCst);
    out
}

/// The messages `after` holds that `before` did not, with their role and
/// how their turn ended.
async fn added(
    state: &SharedState,
    before: &BTreeSet<i64>,
    after: &[store::chat_tree::Node],
) -> Vec<(i64, String, Option<String>)> {
    let new: Vec<i64> = after
        .iter()
        .map(|n| n.id)
        .filter(|id| !before.contains(id))
        .collect();
    let list = serde_json::to_string(&new).unwrap();
    sqlx::query_as(
        "SELECT id, role, turn_end FROM chat_messages
         WHERE id IN (SELECT value FROM json_each(?1)) ORDER BY id",
    )
    .bind(list)
    .fetch_all(&state.db)
    .await
    .unwrap()
}

/// A thread's size: messages, the line, forks, the deepest message's depth
/// and the most answers one message has.
fn size(nodes: &[store::chat_tree::Node]) -> String {
    let mut kids: std::collections::HashMap<i64, usize> = Default::default();
    for n in nodes {
        if let Some(p) = n.parent {
            *kids.entry(p).or_default() += 1;
        }
    }
    let forks = kids.values().filter(|&&k| k > 1).count();
    let widest = kids.values().copied().max().unwrap_or(0);
    let deepest = nodes
        .iter()
        .filter_map(|n| store::chat_tree::path_to(nodes, n.id).map(|p| p.len()))
        .max()
        .unwrap_or(0);
    format!(
        "{} messages, {} on the line, {forks} forks, depth {deepest}, at most {widest} answers \
         to one message",
        nodes.len(),
        store::chat_tree::line_ids(nodes).len()
    )
}

#[tokio::test]
async fn random_threads_lose_no_message_and_keep_every_one_reachable() {
    let ops: usize = env_or("LMGW_TREE_PROPERTY_OPS", 120);
    let seeds: String = env_or("LMGW_TREE_PROPERTY_SEEDS", "1,2,g3".to_string());
    let mock = MockServer::start().await;
    let mode = Arc::new(AtomicU8::new(ANSWER));
    steered(&mock, mode.clone()).await;
    let (state, gw) = gateway(&mock, UpstreamKind::Generic, Protocol::OpenaiCompatible).await;
    let started = std::time::Instant::now();
    let mut steps = 0usize;
    for spec in seeds.split(',').map(str::trim) {
        let (grow, seed) = match spec.strip_prefix('g') {
            Some(n) => (true, n),
            None => (false, spec),
        };
        let Ok(seed) = seed.parse::<u64>() else {
            continue;
        };
        let mix = if grow { "growth" } else { "default" };
        eprintln!("tree property: seed {spec} ({mix} mix), {ops} steps");
        let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
        let tid = thread(&gw).await;
        let mut task = 0usize;
        for step in 0..ops {
            steps += 1;
            let at = format!("seed {spec} step {step}");
            let before = stored(&state, tid).await;
            let was = id_set(&before);
            let mut expect = was.clone();
            let msgs = read(&gw, tid).await;
            let line = ids(&msgs);
            assert_eq!(
                line,
                store::chat_tree::line_ids(&before),
                "{at}: the read is the walk"
            );
            let pick = |rng: &mut Rng| (!line.is_empty()).then(|| line[rng.below(line.len())]);
            let role = |id: i64| {
                msgs.iter()
                    .find(|m| m["id"] == id)
                    .and_then(|m| m["role"].as_str())
                    .unwrap_or("")
                    .to_string()
            };
            let what = rng.below(100);
            let step_op = op(grow, what);
            let mut kept_prefix: Option<Vec<i64>> = None;
            // A turn that failed or was stopped: what it may add.
            let mut ended: Option<(Fate, &str)> = None;
            match step_op {
                // A send: its user message and its answer (a failed one, or
                // none when it was stopped).
                Op::Send => {
                    let f = fate(&mut rng);
                    let route = format!("/chat/api/threads/{tid}/send");
                    let body = json!({"content": format!("say {step}")});
                    let (status, done, body) =
                        turn(&gw, &state, &mock, &mode, (tid, route, body), f).await;
                    assert_eq!(status, 200, "{at}: send: {body}");
                    if f == Fate::Answered {
                        let (u, r) = ids_of(&body);
                        expect.extend([u.unwrap(), r]);
                        assert_eq!(done, Some(r));
                    } else {
                        ended = Some((f, "send"));
                    }
                }
                // A user message no answer followed.
                Op::Alone => {
                    let u = store::append_chat_message(
                        &state.db,
                        tid,
                        "user",
                        &format!("alone {step}"),
                        "",
                        None,
                        None,
                        None,
                    )
                    .await
                    .unwrap();
                    expect.insert(u);
                }
                // A late task result.
                Op::Task => {
                    task += 1;
                    expect.insert(deliver(&state, tid, &format!("s{spec}t{task}")).await);
                }
                // A regenerate of a message on the line; in the growth mix
                // a third of them of the older half of the line.
                Op::Regenerate => {
                    let mid = if grow && rng.below(3) == 0 && !line.is_empty() {
                        line[rng.below(line.len().div_ceil(2))]
                    } else {
                        let Some(mid) = pick(&mut rng) else { continue };
                        mid
                    };
                    if role(mid) == "tool" {
                        continue;
                    }
                    let point = store::chat_tree::answer_point(&before, mid).unwrap_or(mid);
                    let f = fate(&mut rng);
                    let route = format!("/chat/api/threads/{tid}/messages/{mid}/regenerate");
                    let (status, done, body) =
                        turn(&gw, &state, &mock, &mode, (tid, route, json!({})), f).await;
                    match (status, done, f) {
                        (200, Some(id), Fate::Answered) => {
                            expect.insert(id);
                            let upto = line.iter().position(|m| *m == point).unwrap();
                            kept_prefix = Some(line[..=upto].to_vec());
                        }
                        (200, _, Fate::Failed | Fate::Stopped) => {
                            ended = Some((f, "regenerate"));
                            let upto = line.iter().position(|m| *m == point).unwrap();
                            kept_prefix = Some(line[..=upto].to_vec());
                        }
                        // A reply that answers a reply: nothing to answer.
                        (409, _, _) => assert!(body.contains("nothing_to_answer"), "{at}: {body}"),
                        other => panic!("{at}: regenerate {mid}: {other:?} {body}"),
                    }
                }
                // A switch to another variant of a message on the line.
                Op::Switch => {
                    let forks: Vec<&Value> = msgs
                        .iter()
                        .filter(|m| m.get("variants").is_some())
                        .collect();
                    if forks.is_empty() {
                        continue;
                    }
                    let v = forks[rng.below(forks.len())]["variants"]["ids"]
                        .as_array()
                        .unwrap()
                        .clone();
                    let to = v[rng.below(v.len())].as_i64().unwrap();
                    let (status, body) = choose(&gw, tid, to).await;
                    assert_eq!(status, 200, "{at}: switch to {to}: {body}");
                    assert!(ids(body["messages"].as_array().unwrap()).contains(&to));
                }
                // An edit and resend of a user message on the line; in the
                // growth mix of its newest third, so it cuts little.
                Op::Edit => {
                    let mid = if grow && !line.is_empty() {
                        let from = line.len() - line.len().div_ceil(3);
                        line[from + rng.below(line.len() - from)]
                    } else {
                        let Some(mid) = pick(&mut rng) else { continue };
                        mid
                    };
                    if role(mid) != "user" {
                        continue;
                    }
                    // What the cut takes: everything under it but task
                    // results, as many as the read's resend_deletes said.
                    let under: Vec<i64> = store::chat_tree::subtree(&before, mid)
                        .into_iter()
                        .skip(1)
                        .collect();
                    let tools: BTreeSet<i64> = sqlx::query_scalar(
                        "SELECT id FROM chat_messages WHERE thread_id = ?1 AND role = 'tool'",
                    )
                    .bind(tid)
                    .fetch_all(&state.db)
                    .await
                    .unwrap()
                    .into_iter()
                    .collect();
                    let cut = under.iter().filter(|m| !tools.contains(m)).count();
                    let said = msgs
                        .iter()
                        .find(|m| m["id"] == mid)
                        .and_then(|m| m["resend_deletes"].as_u64())
                        .unwrap_or(0);
                    assert_eq!(said as usize, cut, "{at}: the resend's count said before");
                    let r = post(
                        &gw,
                        &format!("/chat/api/threads/{tid}/messages/{mid}/edit"),
                        json!({"content": format!("edited {step}")}),
                    )
                    .await;
                    let (status, done, body) = streamed(r).await;
                    assert_eq!(status, 200, "{at}: edit {mid}: {body}");
                    for m in under.iter().filter(|m| !tools.contains(m)) {
                        expect.remove(m);
                    }
                    expect.extend(done);
                }
                // A delete: of a message on the line, or now and then of
                // one kept aside, with the count the read gave; in the
                // growth mix of any message with at most three under it.
                Op::Delete => {
                    let small: Vec<i64> = before
                        .iter()
                        .map(|n| n.id)
                        .filter(|&id| store::chat_tree::subtree(&before, id).len() <= 4)
                        .collect();
                    let mid = if grow {
                        let Some(&mid) = small.get(rng.below(small.len().max(1))) else {
                            continue;
                        };
                        mid
                    } else if rng.below(4) == 0 && !before.is_empty() {
                        before[rng.below(before.len())].id
                    } else {
                        let Some(mid) = pick(&mut rng) else { continue };
                        mid
                    };
                    let subtree = store::chat_tree::subtree(&before, mid);
                    let told = msgs
                        .iter()
                        .find(|m| m["id"] == mid)
                        .map(|m| m["following"].as_u64().unwrap_or(0));
                    let r = post(
                        &gw,
                        &format!("/chat/api/threads/{tid}/messages/{mid}/delete"),
                        json!({"expect": told}),
                    )
                    .await;
                    assert_eq!(r.status(), 200, "{at}: delete {mid}");
                    let v: Value = r.json().await.unwrap();
                    let gone: Vec<i64> = v["ids"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|i| i.as_i64().unwrap())
                        .collect();
                    assert_eq!(gone, subtree, "{at}: a delete takes the subtree");
                    assert_eq!(v["deleted"].as_u64().unwrap() as usize, gone.len());
                    if let Some(following) = told {
                        assert_eq!(
                            following as usize + 1,
                            gone.len(),
                            "{at}: the count said before"
                        );
                    }
                    for g in &gone {
                        expect.remove(g);
                    }
                }
            }
            let after = stored(&state, tid).await;
            if let Some((f, what)) = ended {
                // A failed turn may save its failed reply; a stopped one
                // saves none. A send keeps its user message either way.
                let new = added(&state, &was, &after).await;
                let users = new.iter().filter(|(_, r, _)| r == "user").count();
                let replies: Vec<_> = new.iter().filter(|(_, r, _)| r == "assistant").collect();
                assert_eq!(
                    users,
                    usize::from(what == "send"),
                    "{at}: {what} {f:?} added {new:?}"
                );
                assert_eq!(users + replies.len(), new.len(), "{at}: {new:?}");
                match f {
                    Fate::Stopped => assert!(replies.is_empty(), "{at}: stopped saved {new:?}"),
                    _ => assert!(
                        replies.len() <= 1
                            && replies
                                .iter()
                                .all(|(_, _, e)| e.as_deref() == Some("failed")),
                        "{at}: failed saved {new:?}"
                    ),
                }
                expect.extend(new.iter().map(|(id, _, _)| *id));
            }
            assert_eq!(
                id_set(&after),
                expect,
                "{at}: {step_op:?} ({what}): messages lost or gained"
            );
            if let Some(prefix) = kept_prefix {
                let now = store::chat_tree::line_ids(&after);
                assert_eq!(
                    &now[..prefix.len().min(now.len())],
                    &prefix[..],
                    "{at}: a regenerate kept the line up to its answer point"
                );
            }
            all_reachable(&state, tid).await;
            one_chosen_each(&state).await;
        }
        assert_eq!(outside_the_tree(&state).await, vec![]);
        let nodes = stored(&state, tid).await;
        eprintln!("tree property: seed {spec} ends with {}", size(&nodes));

        // Every message onto the line through the API, one at a time.
        for n in &nodes {
            let path = store::chat_tree::path_to(&nodes, n.id).unwrap();
            let now = stored(&state, tid).await;
            for (k, &step) in path.iter().enumerate().skip(1) {
                let siblings = now.iter().filter(|m| m.parent == Some(path[k - 1])).count();
                if siblings > 1 {
                    let (status, body) = choose(&gw, tid, step).await;
                    assert_eq!(status, 200, "seed {spec}: switching to {step}: {body}");
                }
            }
            assert!(
                ids(&read(&gw, tid).await).contains(&n.id),
                "seed {spec}: message {} could not be brought onto the line",
                n.id
            );
        }
    }
    eprintln!(
        "tree property: {steps} steps in {:.1} s",
        started.elapsed().as_secs_f64()
    );
}
