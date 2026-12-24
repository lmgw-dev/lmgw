//! The redirects the HTTP MCP client follows (MCP gateway design §13).
//!
//! rmcp's streamable-HTTP transport sets a server's own headers on every
//! request it builds and leaves redirects to the `reqwest` client under it.
//! reqwest's default policy follows up to ten of any kind to any host and
//! drops only `Authorization`, `Cookie` and their kin on the way, so a server
//! row's API-key header would reach whatever host a redirect names. The
//! client follows a redirect only where the request arrives intact, on the
//! server's own origin: a 307 or 308 (the ones that keep the POST's method and
//! body), to the scheme, host and port of the URL the row names, for as many
//! hops as reqwest's default allows ([`crate::redirect::Rules::MCP`]). Any
//! other redirect fails the request with a [`crate::redirect::Refused`] that says where it
//! pointed and why it was not followed.

use std::error::Error as StdError;

use reqwest::redirect::Policy;
use rmcp::service::{ClientInitializeError, ServiceError};
use rmcp::transport::streamable_http_client::StreamableHttpError;

use crate::redirect::{refused_in, Rules};

/// The redirect policy of an MCP server's HTTP client.
pub(super) fn policy() -> Policy {
    crate::redirect::policy(Rules::MCP)
}

/// `e`'s own words and, when a refused redirect is what ended it, the
/// refusal's: rmcp's error types hold the reqwest error by value without
/// naming it as their source, so the refusal is looked for by type through
/// the ones that carry it.
pub(crate) fn describe(e: &(dyn StdError + 'static)) -> String {
    match refused_in(e, inner) {
        Some(refused) => format!("{e}: {refused}"),
        None => e.to_string(),
    }
}

/// The error inside `e`: its source, or for the rmcp errors that carry one
/// without saying so, the one they carry.
fn inner<'a>(e: &'a (dyn StdError + 'static)) -> Option<&'a (dyn StdError + 'static)> {
    if let Some(ClientInitializeError::TransportError { error, .. }) = e.downcast_ref() {
        return Some(error);
    }
    if let Some(ServiceError::TransportSend(error)) = e.downcast_ref() {
        return Some(error);
    }
    if let Some(StreamableHttpError::Client(error)) =
        e.downcast_ref::<StreamableHttpError<reqwest::Error>>()
    {
        return Some(error);
    }
    e.source()
}
