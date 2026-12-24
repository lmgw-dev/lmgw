//! **A hop handed on at the send** (openai egress design §14.4, decision
//! 28), for every request class: a cloud hop whose upstream could not be
//! reached (the connect failed, or it answered a redirect the upstream
//! client does not follow) or answered an exhausted quota ran nothing
//! there and sent nothing to the client, so its configured fallback answers
//! instead, as if the client had named it ([`crate::gate::chain`]). A hop
//! remembered out of quota is handed on before anything is sent
//! ([`crate::upstream_quota`]).
//!
//! The chat send ([`super::reasoning_fit::send_chat`]) decides this in its
//! own `quota` module and answers with [`crate::gate::Sent::Rerouted`]; the
//! other request classes — embeddings, rerank, System One, legacy
//! completions, the audio and image routes and their in-process callers —
//! send through [`along`], which serves the fallback with the site's own
//! send. Both write the sent attempt's own row ("…; handed to fallback 'B'
//! (unreachable)", §14.7) with what this module holds, and both walk the
//! chain with [`walk`].
//!
//! Nothing that may have run is handed on: a timeout, a reset after the
//! request went out, a body cut mid-way and any answer once its headers
//! were relayed stay the hop's own error.

use std::future::Future;
use std::time::{Duration, Instant};

use crate::config::{HopKey, Route};
use crate::error::{GatewayError, UpstreamLimit};
use crate::gate::chain::{self, BeforeLocal, Chain, Next, Walk};
use crate::gate::{FallbackReason, OpenFailed, Opened, RouteCheck};
use crate::ingress::ClientProto;
use crate::runtime::registry::Origin;
use crate::state::SharedState;
use crate::telemetry::RequestClass;

use super::reasoning_fit::{record_refused, RowAs};
use super::{canceled, stopped, Failed, KeyRef, RequestCtx, StopSignal};

mod left;
pub(crate) use left::AttemptGuard;

/// A sent attempt's row (§14.7), written once the hand-over is made.
#[derive(Debug)]
pub(crate) struct Attempt {
    pub(crate) route: Route,
    pub(crate) started: Instant,
    pub(crate) stream: bool,
    pub(crate) class: RequestClass,
}

/// The hop a send on `route` is for: the fallback it is, or `asked`, the
/// name the request asked for — and its identity, when it has one that can
/// carry a fallback.
pub(crate) fn hop<'a>(
    state: &SharedState,
    route: &'a Route,
    asked: &'a str,
) -> (&'a str, Option<HopKey>) {
    let name = route.fallback.as_deref().unwrap_or(asked);
    (name, state.snapshot().hop_key(name))
}

/// The fallback the hop `key` names: where its request is being handed.
pub(crate) fn configured(state: &SharedState, key: &HopKey) -> String {
    state
        .snapshot()
        .fallback_of(key)
        .unwrap_or_default()
        .to_string()
}

/// The re-check interval: the upstream's `Retry-After`, else the setting.
pub(crate) fn interval(state: &SharedState, retry_after: Option<Duration>) -> Duration {
    retry_after
        .unwrap_or_else(|| Duration::from_secs(state.snapshot().settings.quota_recheck_seconds))
}

/// The quota error an upstream remembered out of quota answers (§14.6).
pub(crate) fn remembered_error(e: crate::upstream_quota::Exhausted) -> GatewayError {
    GatewayError::UpstreamLimited {
        limit: UpstreamLimit::Quota,
        code: e.code.map(Into::into),
        error_type: Some("insufficient_quota".into()),
        message: e.message,
        hints: Default::default(),
        note: None,
    }
}

/// The attempt's own row (§14.7): lmgw's status for it, the provider's
/// words and where it went. No usage, no cost: nothing was charged.
/// `left`: its client left while the request was handed on
/// ([`AttemptGuard`]).
pub(crate) async fn attempt_row(
    state: &SharedState,
    rows: &RowAs<'_>,
    a: &Attempt,
    error: &GatewayError,
    reason: FallbackReason,
    to: Option<String>,
    left: bool,
) {
    let shown = match rows.anthropic() {
        true => error.anthropic_status(),
        false => error.http_status(),
    };
    let to = to.unwrap_or_default();
    record_refused(
        state,
        rows.again(),
        (&a.route, a.class),
        a.started,
        a.stream,
        shown.as_u16(),
        (
            error.kind(),
            format!(
                "{}; handed to fallback '{to}' ({}){}",
                error.log_text(),
                reason.as_str(),
                if left {
                    "; the client left before it answered"
                } else {
                    ""
                }
            ),
        ),
    )
    .await;
}

/// The error a hop without a fallback answers for `reason`: a quota names
/// where a fallback would be set (§14.8) — nothing about privacy, a model
/// without one is how privacy is chosen; both name the chain.
pub(crate) fn no_fallback(
    error: GatewayError,
    name: &str,
    reason: FallbackReason,
    tried: &str,
) -> GatewayError {
    match reason {
        FallbackReason::Quota => {
            error.with_clause(&format!("'{name}' has no fallback configured{tried}"))
        }
        _ => error.with_clause(tried),
    }
}

/// Walk on from the hop `name` (`key`), which cannot answer for `reason`,
/// along `chain` (the hops the request was handed to so far): the next
/// hop's admission — or a later hop's own error — and the name of the hop
/// it went to first; or `error` with the clause that says why the fallback
/// could not take it.
pub(crate) async fn walk(
    state: &SharedState,
    w: Walk<'_>,
    chain: &Chain,
    (name, key): (&str, HopKey),
    reason: FallbackReason,
    error: GatewayError,
) -> Result<(Result<Opened, OpenFailed>, Option<String>), GatewayError> {
    let next = state.snapshot().next_hop(&key);
    let mut tried = chain.clone();
    tried.leave(name, key.clone());
    let first = |c: &Chain| c.hops().get(chain.hops().len()).map(|(n, _)| n.clone());
    match chain::fall_back(state, w, chain.clone(), (name, key), next, reason).await {
        Next::Opened(o) => {
            let to = first(o.headers.chain());
            Ok((Ok(o), to))
        }
        Next::Failed(f) => {
            let to = first(f.headers.chain());
            Ok((Err(f), to))
        }
        Next::Ended(clause) => Err(error.with_clause(&format!("{clause}{}", tried.tried()))),
    }
}

/// For a site that relays an upstream's refusal as it came (System One,
/// legacy completions): a cloud hop's `429` is read whole, and an exhausted
/// quota becomes the error [`along`] hands on — with the upstream's
/// rate-limit headers, which the answer relays and the quota memory reads
/// `Retry-After` from, as the chat routes' own reading of an error does
/// (`egress::chat_error`); any other answer goes back as it came.
pub(crate) async fn quota_of(
    route: &Route,
    resp: reqwest::Response,
) -> Result<reqwest::Response, GatewayError> {
    if resp.status().as_u16() != 429 || crate::vram::classify(route).is_some() {
        return Ok(resp);
    }
    let (status, version, headers) = (resp.status(), resp.version(), resp.headers().clone());
    let bytes = resp.bytes().await.map_err(GatewayError::from)?;
    let e = crate::egress::for_protocol(route.upstream.protocol)
        .map_error(429, &bytes)
        .with_rate_hints(&headers);
    let e = crate::gate::attribute(e, route);
    match e {
        GatewayError::UpstreamLimited {
            limit: UpstreamLimit::Quota,
            ..
        } => Err(e),
        _ => Ok(crate::gate::rebuild(status, version, headers, bytes)),
    }
}

/// What a send's request carries to be handed on at the send ([`along`]).
pub(crate) struct Ask<'a> {
    /// The site's route check, judged on each fallback as if the client
    /// had named it.
    pub(crate) check: RouteCheck,
    /// Whose traffic it is: a guest's fallback is admitted as a guest.
    pub(crate) origin: Origin,
    /// Whom a sent attempt's own row is written as, and the name the
    /// request asked for.
    pub(crate) rows: RowAs<'a>,
    /// The class that row is logged under.
    pub(crate) class: RequestClass,
    /// When the request started: its attempts' rows count from it.
    pub(crate) started: Instant,
    /// An in-process caller's stop: it ends a walk that admits or starts a
    /// local fallback, as it ends the gate and the send.
    pub(crate) stop: Option<&'a StopSignal>,
    /// A caller pinned to the model it named (`gate::open_pinned`: a
    /// corpus's embedder, whose vectors only that model's fit): never
    /// handed on.
    pub(crate) pinned: bool,
    /// What the caller does before a local fallback is admitted, as before
    /// the route its own resolve picked (an image tool call's claim hook).
    pub(crate) before_local: Option<&'a dyn BeforeLocal>,
}

impl<'a> Ask<'a> {
    /// A client's request on `ctx` for `alias`, its rows labelled as the
    /// OpenAI-shaped routes' are, with no stop.
    pub(crate) fn public(
        ctx: &'a RequestCtx,
        alias: &'a str,
        check: RouteCheck,
        class: RequestClass,
        started: Instant,
    ) -> Self {
        Self {
            check,
            origin: ctx.origin(),
            rows: RowAs::Public {
                proto: ClientProto::OpenaiChat,
                ctx,
                alias,
                fallback: None,
            },
            class,
            started,
            stop: None,
            pinned: false,
            before_local: None,
        }
    }

    /// An in-process encoder call (an embedding, a rerank) for `alias`, its
    /// rows `key`'s, labelled `ingress_proto` and of class `aux`, as the
    /// owner's traffic.
    pub(crate) fn in_process(
        key: &KeyRef,
        ingress_proto: &'a str,
        alias: &'a str,
        check: RouteCheck,
        started: Instant,
    ) -> Self {
        Self {
            check,
            origin: Origin::Owner,
            rows: RowAs::InProcess {
                key: key.clone(),
                ingress_proto,
                alias,
                fallback: None,
            },
            class: RequestClass::Aux,
            started,
            stop: None,
            pinned: false,
            before_local: None,
        }
    }

    /// Pinned to the model it names (never handed on), as `origin`'s
    /// traffic.
    pub(crate) fn pinned(mut self, origin: Origin) -> Self {
        self.pinned = true;
        self.origin = origin;
        self
    }

    /// Its rows labelled `proto` (an in-process caller's label: `chat`,
    /// `realtime`, `documents-asr`…).
    pub(crate) fn labelled(mut self, proto: ClientProto) -> Self {
        if let RowAs::Public { proto: p, .. } = &mut self.rows {
            *p = proto;
        }
        self
    }

    /// Ended by `stop` (an in-process caller's).
    pub(crate) fn stopped_by(mut self, stop: Option<&'a StopSignal>) -> Self {
        self.stop = stop;
        self
    }

    /// With `before` taken before a local fallback's admission.
    pub(crate) fn before_local(mut self, before: &'a dyn BeforeLocal) -> Self {
        self.before_local = Some(before);
        self
    }

    /// The walk a hand-over on this request takes.
    fn walk(&self) -> Walk<'a> {
        Walk {
            check: self.check,
            origin: self.origin,
            before_local: self.before_local,
        }
    }
}

/// **Send on `opened`, and on each fallback a hop hands the request to**
/// (module doc). `send` is the site's own send on an admission — the
/// request rebuilt for that route, from what the caller holds (a buffered
/// upload is encoded again; nothing is sent twice to a hop): it answers
/// with what the site answers, or the [`Failed`] the site would answer
/// with. A failure that is a reason (`unreachable`, `quota`) on a cloud hop
/// with a fallback is handed on, its attempt's row written; any other, and
/// one without a fallback (with the clause that names the chain), is the
/// answer.
pub(crate) async fn along<T, F, Fut>(
    state: &SharedState,
    ask: &Ask<'_>,
    opened: Opened,
    mut send: F,
) -> Result<T, Failed>
where
    F: FnMut(Opened) -> Fut,
    Fut: Future<Output = Result<T, Failed>>,
{
    let mut opened = before(state, ask, opened).await?;
    loop {
        let failed = match send(opened).await {
            Ok(t) => return Ok(t),
            Err(f) => f,
        };
        opened = before(state, ask, after(state, ask, failed).await?).await?;
    }
}

/// **Before a send** on `opened`: the fallback's admission when the hop's
/// upstream is remembered out of quota and the hop has a fallback to skip
/// to — on and on along the chain — else `opened` as it came. For a site
/// that serves a hand-over itself ([`after`]) rather than through
/// [`along`].
pub(crate) async fn before(
    state: &SharedState,
    ask: &Ask<'_>,
    opened: Opened,
) -> Result<Opened, Failed> {
    let mut opened = opened;
    while let Some(skipped) = remembered(state, ask, &opened) {
        opened = skip(state, ask, opened, skipped).await?;
    }
    Ok(opened)
}

/// Whether a failed send on `route` could be handed on: a cloud hop with a
/// fallback, for a caller that is not pinned — what a site that rewrites
/// its body for the send keeps the client's body for.
pub(crate) fn may_hand_on(state: &SharedState, ask: &Ask<'_>, route: &Route) -> bool {
    !ask.pinned
        && crate::vram::classify(route).is_none()
        && hop(state, route, ask.rows.alias())
            .1
            .is_some_and(|k| state.snapshot().fallback_of(&k).is_some())
}

/// Whether a send on a cloud route may be handed on for `reason`.
fn eligible(ask: &Ask<'_>, reason: FallbackReason) -> bool {
    !ask.pinned && (reason != FallbackReason::Quota || ask.check.quota_falls_back())
}

/// The reason a cloud hop's failed send `error` is, if it is one: an
/// upstream not reached, or an exhausted quota — which is remembered here,
/// whether or not a fallback takes the request (§14.6).
fn reason_of(state: &SharedState, route: &Route, error: &GatewayError) -> Option<FallbackReason> {
    match error {
        GatewayError::Unreachable(_) => Some(FallbackReason::Unreachable),
        GatewayError::UpstreamLimited {
            limit: UpstreamLimit::Quota,
            code,
            message,
            hints,
            ..
        } => {
            let up = &route.upstream;
            state.upstream_quota.set(
                up.id,
                &up.name,
                code.as_deref(),
                message,
                interval(state, hints.retry_after()),
            );
            Some(FallbackReason::Quota)
        }
        _ => None,
    }
}

/// **After a send** that failed (`failed`): the fallback's admission when
/// the failure is a reason on a cloud hop and the hop has one, the
/// attempt's row written; else the answer, a quota's or an unreachable
/// upstream's with the clause that names the chain. For a site that serves
/// a hand-over itself rather than through [`along`].
pub(crate) async fn after(
    state: &SharedState,
    ask: &Ask<'_>,
    failed: Failed,
) -> Result<Opened, Failed> {
    let (route, headers, error) = failed;
    let Some(r) = route
        .as_deref()
        .filter(|r| crate::vram::classify(r).is_none())
    else {
        return Err((route, headers, error));
    };
    let Some(reason) = reason_of(state, r, &error) else {
        return Err((route, headers, error));
    };
    let (name, key) = hop(state, r, ask.rows.alias());
    let name = name.to_string();
    let key = key
        .filter(|_| eligible(ask, reason))
        .filter(|k| state.snapshot().fallback_of(k).is_some());
    let Some(key) = key else {
        let tried = headers.chain().tried();
        let error = match ask.pinned {
            true => error,
            false => no_fallback(error, &name, reason, &tried),
        };
        return Err((route, headers, error));
    };
    let attempt = Attempt {
        route: r.clone(),
        started: ask.started,
        stream: false,
        class: ask.class,
    };
    let rows = ask.rows.on(headers.fallback_reason());
    let guard = AttemptGuard::arm(
        state,
        &rows,
        attempt,
        &error,
        reason,
        configured(state, &key),
    );
    let w = ask.walk();
    let walked = tokio::select! {
        biased;
        () = stopped(ask.stop) => None,
        w = walk(state, w, headers.chain(), (&name, key), reason, error.clone()) => Some(w),
    };
    let Some(walked) = walked else {
        // The guard writes the attempt's row, saying its caller left.
        drop(guard);
        let e = canceled("stopped by the caller while the request was handed to its fallback");
        return Err((route, headers, e));
    };
    let attempt = guard.disarm();
    match walked {
        Ok((next, to)) => {
            attempt_row(state, &rows, &attempt, &error, reason, to, false).await;
            next.map_err(|f| (f.route, f.headers, f.error))
        }
        // The walk ended: the hop's error, with the clause, is the one row.
        Err(e) => Err((route, headers, e)),
    }
}

/// A hop the send is about to make whose upstream is remembered out of
/// quota, and that has a fallback to skip to (§14.6): its name, identity
/// and the error it would answer. A re-check that is due is this send's
/// to take ([`crate::upstream_quota::QuotaMemory::skips`]).
fn remembered(
    state: &SharedState,
    ask: &Ask<'_>,
    opened: &Opened,
) -> Option<(String, HopKey, GatewayError)> {
    let route = &opened.route;
    if !eligible(ask, FallbackReason::Quota)
        || opened.hold.is_some()
        || crate::vram::classify(route).is_some()
    {
        return None;
    }
    let (name, key) = hop(state, route, ask.rows.alias());
    let key = key?;
    state.snapshot().fallback_of(&key)?;
    let id = route.upstream.id;
    if !state.upstream_quota.skips(id, interval(state, None)) {
        return None;
    }
    let e = state.upstream_quota.get(id)?;
    Some((name.to_string(), key, remembered_error(e)))
}

/// Skip the hop `opened` is on to its fallback (`skipped`, [`remembered`]):
/// nothing was sent, so there is no row.
async fn skip(
    state: &SharedState,
    ask: &Ask<'_>,
    opened: Opened,
    (name, key, error): (String, HopKey, GatewayError),
) -> Result<Opened, Failed> {
    let Opened { route, headers, .. } = opened;
    let w = ask.walk();
    let walked = tokio::select! {
        biased;
        () = stopped(ask.stop) => None,
        w = walk(state, w, headers.chain(), (&name, key), FallbackReason::Quota, error) => Some(w),
    };
    match walked {
        None => {
            let e = canceled("stopped by the caller while the request was handed to its fallback");
            Err((Some(Box::new(route)), headers, e))
        }
        Some(Ok((next, _))) => next.map_err(|f| (f.route, f.headers, f.error)),
        Some(Err(e)) => Err((Some(Box::new(route)), headers, e)),
    }
}
