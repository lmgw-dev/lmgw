//! **A clause handed on** (openai egress design §14.4): a clause whose cloud
//! upstream could not be reached or is out of quota went out nowhere, so the
//! route's fallback speaks it ([`crate::proxy::hand_on`]), the attempt's own
//! row saying so, and the rest of the response too. Nothing is spoken twice:
//! the clauses already spoken stay the first route's — a realtime listener
//! has heard them — and the route goes on from the clause that failed.
//!
//! - **Who spoke**: [`Synthesis::fallback`], [`Synthesis::answering_route`]
//!   and [`Synthesis::speech`] name the route the last clause was spoken on,
//!   so a caller that reads them after a clause names the model that spoke
//!   it; a first clause handed on makes the whole response the fallback's.
//! - **What each route is charged**: the first route's answered clauses
//!   and their characters are its own row, written at the hand-over (a
//!   `200`, its first clause's time to first byte); the response's one row
//!   ([`Synthesis::finish`]) carries the fallback's from then on. Without a
//!   clause answered before the hand-over there is no such row.

use crate::error::GatewayError;
use crate::gate::{Opened, RouteCheck};
use crate::ir::Usage;
use crate::proxy::hand_on::{self, Ask};
use crate::proxy::{record, Failed, LogParams, StopSignal};
use crate::telemetry::RequestClass;

use super::tally::Tally;
use super::{local_speech, log, ClauseSpeech, Spoken, Synthesis};

impl Synthesis {
    /// Speak one clause on the route this response holds
    /// ([`Self::speak_on`]), or — when it went out nowhere — on the route's
    /// fallback, which then holds the response (module doc).
    pub async fn speak(
        &mut self,
        clause: &ClauseSpeech<'_>,
        stop: Option<&StopSignal>,
    ) -> Result<Spoken, GatewayError> {
        loop {
            let e = match self.speak_on(clause, stop).await {
                Ok(spoken) => return Ok(spoken),
                Err(e) => e,
            };
            let (ctx, alias) = (self.ctx.clone(), self.alias.clone());
            let ask = Ask::public(
                &ctx,
                &alias,
                RouteCheck::Audio,
                RequestClass::Audio,
                self.started,
            )
            .labelled(self.proto)
            .stopped_by(stop);
            let failed = (Some(Box::new(self.route.clone())), self.headers.clone(), e);
            let state = self.state.clone();
            let opened = match hand_on::after(&state, &ask, failed).await {
                Ok(opened) => hand_on::before(&state, &ask, opened).await,
                Err(f) => Err(f),
            };
            match opened {
                Ok(o) => self.hand_over(o).await,
                Err(f) => return Err(self.failed_on(f)),
            }
        }
    }

    /// The error a clause ends with, its row on the route and headers that
    /// gave it (a later hop's, when the request was handed on).
    fn failed_on(&mut self, (route, headers, e): Failed) -> GatewayError {
        if let Some(route) = route {
            self.route = *route;
        }
        self.headers = headers;
        e
    }

    /// The response goes on on `opened`: the route it leaves gets its own
    /// row for the clauses it answered (module doc), and the fallback's
    /// tally starts at none.
    async fn hand_over(&mut self, opened: Opened) {
        let share = std::mem::replace(&mut self.tally, Tally::new());
        let ttfb = self.ttfb_ms.take();
        // A clause handed on was refused for certain, and a caller ends the
        // response after any other failed clause: nothing is in doubt here.
        if share.clauses() > 0 {
            self.state.telemetry.request_started();
            let params = LogParams {
                quantities: share.quantities(),
                ..log(
                    &self.state,
                    &self.ctx,
                    self.proto,
                    &self.alias,
                    self.started,
                    Some(&self.route),
                    &self.headers,
                )
            };
            record(params, 200, ttfb, Usage::default(), None).await;
        }
        self.speech = local_speech(&self.state, &opened.route).await;
        self.route = opened.route;
        self.hold = opened.hold;
        self.headers = opened.headers;
    }
}
