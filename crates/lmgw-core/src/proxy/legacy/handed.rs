//! A legacy completion handed on at the send (openai egress design §14.4):
//! the route serves the hand-over itself, as it serves a climb's reroute,
//! with `hand_on::before` (a hop remembered out of quota skipped to its
//! fallback) and `hand_on::after` (a cloud hop not reached, or out of quota,
//! handed on), and the rows of a request refused before anything was sent.

use std::time::Instant;

use axum::response::Response;

use crate::config::Route;
use crate::error::{FormatParam, GatewayError};
use crate::gate::{GateHeaders, Opened, Sent};
use crate::ingress::ClientProto;
use crate::ir::Usage;
use crate::proxy::hand_on::{self, Ask};
use crate::proxy::unanswered::Unanswered;
use crate::proxy::{record, LogParams, RequestCtx};
use crate::state::SharedState;
use crate::telemetry::RequestClass;

use super::legacy_error_response;

/// What every row of one legacy request carries besides its outcome.
pub(super) struct Req<'a> {
    pub(super) state: &'a SharedState,
    pub(super) ctx: &'a RequestCtx,
    pub(super) alias: &'a str,
    pub(super) started: Instant,
    pub(super) streamed: bool,
    /// The field the client sent its output format in.
    pub(super) format: FormatParam,
}

impl Req<'_> {
    /// The row of a request refused with `e` before anything was sent, on
    /// `route` (the hop that refused) and under `headers`, and its answer.
    pub(super) async fn refused(
        &self,
        unanswered: &mut Unanswered,
        route: Option<&Route>,
        headers: &GateHeaders,
        e: &GatewayError,
    ) -> Response {
        let proto = ClientProto::OpenaiChat;
        let out = legacy_error_response(proto, e, self.format);
        unanswered.logging();
        record(
            LogParams {
                state: self.state,
                proto,
                ctx: self.ctx,
                alias: self.alias.to_string(),
                route,
                started: self.started,
                streamed: self.streamed,
                class: RequestClass::Chat,
                timings: None,
                max_tokens_clamped: None,
                fallback: headers.fallback_reason(),
                rung: None,
                degraded: None,
                quantities: Default::default(),
                service_tier: Default::default(),
            },
            e.http_status().as_u16(),
            None,
            Usage::default(),
            Some((e.kind(), e.log_text())),
        )
        .await;
        headers.stamp(out)
    }

    /// `opened`, or the fallback's admission when its hop is remembered out
    /// of quota and has one ([`hand_on::before`]); a refusal is answered
    /// here, its row written.
    pub(super) async fn before(
        &self,
        handing: &Ask<'_>,
        opened: Opened,
        unanswered: &mut Unanswered,
    ) -> Result<Opened, Response> {
        match hand_on::before(self.state, handing, opened).await {
            Ok(o) => Ok(o),
            Err((route, headers, e)) => Err(self
                .refused(unanswered, route.as_deref(), &headers, &e)
                .await),
        }
    }
}

/// A send's outcome on `route`, with a cloud hop's exhausted quota read from
/// its `429` ([`hand_on::quota_of`]) and that or an unreachable upstream
/// handed on: the fallback's admission, served again by the caller with the
/// body as the client sent it (nothing ran on this hop); or the hop's own
/// error — or a later hop's, whose route and headers replace `route` and
/// `headers`.
pub(super) async fn after_send(
    state: &SharedState,
    handing: &Ask<'_>,
    (route, headers): (&mut Route, &mut GateHeaders),
    sent: Result<Sent, GatewayError>,
) -> Result<Sent, GatewayError> {
    let sent = match sent {
        Ok(Sent::Upstream(r)) => hand_on::quota_of(route, r).await.map(Sent::Upstream),
        other => other,
    };
    let Err(e) = sent else {
        return sent;
    };
    let failed = (Some(Box::new(route.clone())), headers.clone(), e);
    match hand_on::after(state, handing, failed).await {
        Ok(opened) => Ok(Sent::Rerouted(Ok(opened))),
        Err((r, h, e)) => {
            *headers = h;
            if let Some(r) = r {
                *route = *r;
            }
            Err(e)
        }
    }
}
