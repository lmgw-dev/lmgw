//! The redirects lmgw's clients that carry a secret follow: the upstream
//! client (an upstream's key and its `extra_headers`), an HTTP MCP server's
//! client (the row's headers, MCP gateway design §13) and the forge client
//! (a forge token).
//!
//! reqwest's default policy follows up to ten redirects of any kind to any
//! host and, when the host changes, drops only `Authorization`, `Cookie`,
//! `Proxy-Authorization` and `WWW-Authenticate`. Every other header goes on
//! to whatever host the `Location` names: Anthropic's `x-api-key`, Gemini's
//! `x-goog-api-key`, an upstream's or an MCP server's own key headers.
//! [`policy`] follows a redirect only where those headers go already: to the
//! origin (scheme, host and port) of the URL the request was sent to, and,
//! where the [`Rules`] allow it, from `http` to `https` on the same host with
//! the default ports, which shows the headers to no other party. A redirect
//! it does not follow fails the request with a [`Refused`] that says where
//! the redirect pointed, why it was not followed and what to set instead, or,
//! for a client that reads a 3xx itself, is handed back as the answer.

use std::error::Error as StdError;
use std::fmt;

use reqwest::redirect::Policy;
use reqwest::{StatusCode, Url};

/// The hops of one request that are followed: reqwest's own default.
pub(crate) const MAX_HOPS: usize = 10;

/// What one client follows, and what it does with a redirect it does not.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Rules {
    whose: Whose,
    /// Whether a 301, 302 or 303 is followed as well as a 307 or 308.
    any_status: bool,
    /// Whether `http` to `https` on the same host, both on their default
    /// ports, is followed.
    https_upgrade: bool,
    refusal: Refusal,
}

impl Rules {
    /// The upstream client: on the request's origin any redirect, as reqwest
    /// followed them before (a 301, 302 or 303 turns a POST into a GET
    /// without its body, as reqwest does), and the upgrade to `https` on the
    /// same host; anything else fails the request.
    pub(crate) const UPSTREAM: Self = Self {
        whose: Whose::Upstream,
        any_status: true,
        https_upgrade: true,
        refusal: Refusal::Fail,
    };

    /// An HTTP MCP server's client: a 307 or 308 (the ones that keep the
    /// POST's method and body) on the row's origin; anything else fails the
    /// request.
    pub(crate) const MCP: Self = Self {
        whose: Whose::McpServer,
        any_status: false,
        https_upgrade: false,
        refusal: Refusal::Fail,
    };

    /// The forge client: any redirect on the request's origin (GitHub's
    /// renamed-repository redirects stay on api.github.com); a redirect off
    /// it is the answer, which the forge's own error reads, and one hop too
    /// many fails the request.
    pub(crate) const FORGE: Self = Self {
        whose: Whose::Forge,
        any_status: true,
        https_upgrade: false,
        refusal: Refusal::Answer,
    };
}

/// Whose headers a client carries, for the words of its refusal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Whose {
    Upstream,
    McpServer,
    Forge,
}

/// What a client does with a redirect it does not follow.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Refusal {
    /// The request fails with the [`Refused`].
    Fail,
    /// The 3xx is the answer (one hop too many still fails).
    Answer,
}

/// The redirect policy of a client that follows `rules`.
pub(crate) fn policy(rules: Rules) -> Policy {
    Policy::custom(move |attempt| {
        match refusal(rules, attempt.status(), attempt.url(), attempt.previous()) {
            None => attempt.follow(),
            Some(refused) if rules.refusal == Refusal::Answer && refused.why != Why::Hops => {
                attempt.stop()
            }
            Some(refused) => attempt.error(refused),
        }
    })
}

/// Why the redirect from the last of `previous` (the first being the URL the
/// request was sent to) to `next` with `status` is not followed under
/// `rules`, or `None` when it is.
fn refusal(rules: Rules, status: StatusCode, next: &Url, previous: &[Url]) -> Option<Refused> {
    let (Some(first), Some(from)) = (previous.first(), previous.last()) else {
        // reqwest always names the URL that answered; without one there is
        // no origin to keep to.
        return Some(Refused::new(rules.whose, status, next, next, Why::Origin));
    };
    let kept = next.origin() == first.origin() || (rules.https_upgrade && upgrade(first, next));
    let why = if !rules.any_status
        && !matches!(
            status,
            StatusCode::TEMPORARY_REDIRECT | StatusCode::PERMANENT_REDIRECT
        ) {
        Why::Method
    } else if !kept {
        Why::Origin
    } else if previous.len() > MAX_HOPS {
        Why::Hops
    } else {
        return None;
    };
    Some(Refused::new(rules.whose, status, from, next, why))
}

/// Whether `next` is `first` moved from `http` to `https` on the same host,
/// both on their scheme's default port (`url` drops a default port written
/// out, so `port()` is `None` for both).
fn upgrade(first: &Url, next: &Url) -> bool {
    first.scheme() == "http"
        && next.scheme() == "https"
        && first.port().is_none()
        && next.port().is_none()
        && first.host().is_some()
        && first.host() == next.host()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Why {
    /// Another scheme, host or port than the request's URL.
    Origin,
    /// A 301, 302 or 303, which turn the POST into a GET without its body.
    Method,
    /// More hops than [`MAX_HOPS`].
    Hops,
    /// A request whose body is a stream (a multipart upload), which cannot
    /// be sent again: tower-http hands such a 307 or 308 back as the answer
    /// without asking the policy ([`handed_back`]).
    Streamed,
}

/// A redirect a client did not follow.
#[derive(Debug)]
pub(crate) struct Refused {
    whose: Whose,
    status: StatusCode,
    from: Url,
    to: Url,
    why: Why,
}

impl Refused {
    fn new(whose: Whose, status: StatusCode, from: &Url, to: &Url, why: Why) -> Self {
        Self {
            whose,
            status,
            from: from.clone(),
            to: to.clone(),
            why,
        }
    }

    /// What an upstream's base URL becomes if the upstream lives where the
    /// redirect pointed: the origin swapped where only the origin changed,
    /// otherwise its address there, which only the owner knows.
    fn base_url_fix(&self) -> String {
        let (from, to) = (&self.from, &self.to);
        if from.path() == to.path() && from.query() == to.query() {
            format!(
                "set its base URL to the one it has with {} in place of {}",
                to.origin().ascii_serialization(),
                from.origin().ascii_serialization()
            )
        } else {
            format!(
                "set its base URL to its address on {}",
                to.origin().ascii_serialization()
            )
        }
    }
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self {
            status, from, to, ..
        } = self;
        write!(f, "{from} redirected ({status}) to {to}, ")?;
        match (self.why, self.whose) {
            (Why::Origin, Whose::Upstream) => write!(
                f,
                "another scheme, host or port: not followed, as the upstream's key and headers \
                 would go there too; if the upstream lives there, {}",
                self.base_url_fix()
            ),
            (Why::Origin, Whose::McpServer) => write!(
                f,
                "another scheme, host or port: not followed, as the server's headers would go \
                 there too; if the server lives there, set its URL to {to}"
            ),
            (Why::Origin, Whose::Forge) => write!(
                f,
                "another scheme, host or port: not followed, as the token would go there too"
            ),
            (Why::Method, _) => write!(
                f,
                "a redirect that turns the request into a GET without its body: not followed \
                 (only 307 and 308 are); if the server lives there, set its URL to {to}"
            ),
            (Why::Hops, _) => write!(f, "after {MAX_HOPS} redirects already: not followed"),
            (Why::Streamed, _) => write!(
                f,
                "and the request's body is a file upload, which is not sent twice: not followed; \
                 if the upstream lives there, {}",
                self.base_url_fix()
            ),
        }
    }
}

impl StdError for Refused {}

/// The refusal that ended `e`, looked for by type through `e` and what
/// `inner` finds in it: its source, or for an error that carries one without
/// naming it as its source, the one it carries.
pub(crate) fn refused_in<'a>(
    e: &'a (dyn StdError + 'static),
    inner: impl Fn(&'a (dyn StdError + 'static)) -> Option<&'a (dyn StdError + 'static)>,
) -> Option<&'a Refused> {
    let mut at = Some(e);
    while let Some(e) = at {
        if let Some(refused) = e.downcast_ref::<Refused>() {
            return Some(refused);
        }
        at = inner(e);
    }
    None
}

/// The redirect `resp` is, when the upstream client handed it back as the
/// answer without judging it: under [`Rules::UPSTREAM`] every redirect is
/// followed or fails the request, except one whose request body is a stream
/// (a multipart upload), which tower-http cannot send again and so returns
/// as it came. `None` for any other answer, and for a redirect without a
/// `Location` that resolves against the URL that answered.
pub(crate) fn handed_back(resp: &reqwest::Response) -> Option<Refused> {
    let status = resp.status();
    if !matches!(
        status,
        StatusCode::MOVED_PERMANENTLY
            | StatusCode::FOUND
            | StatusCode::SEE_OTHER
            | StatusCode::TEMPORARY_REDIRECT
            | StatusCode::PERMANENT_REDIRECT
    ) {
        return None;
    }
    let location = resp
        .headers()
        .get(reqwest::header::LOCATION)?
        .to_str()
        .ok()?;
    let to = resp.url().join(location).ok()?;
    Some(Refused::new(
        Whose::Upstream,
        status,
        resp.url(),
        &to,
        Why::Streamed,
    ))
}

/// A request's failure in words: the refusal's when a redirect was not
/// followed (reqwest's own text names only the URL that redirected), else
/// reqwest's.
pub(crate) fn describe(e: &reqwest::Error) -> String {
    match refused_in(e, |e| e.source()) {
        Some(refused) => refused.to_string(),
        None => e.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(s: &str) -> Url {
        Url::parse(s).unwrap()
    }

    const TEMPORARY: StatusCode = StatusCode::TEMPORARY_REDIRECT;

    #[test]
    fn a_307_or_308_on_the_same_origin_is_followed_everywhere() {
        for rules in [Rules::UPSTREAM, Rules::MCP, Rules::FORGE] {
            for status in [TEMPORARY, StatusCode::PERMANENT_REDIRECT] {
                let previous = [url("https://mcp.example/old")];
                let next = url("https://mcp.example/mcp");
                assert!(
                    refusal(rules, status, &next, &previous).is_none(),
                    "{rules:?}"
                );
            }
        }
    }

    #[test]
    fn another_scheme_host_or_port_is_refused() {
        let previous = [url("https://mcp.example/mcp")];
        for rules in [Rules::UPSTREAM, Rules::MCP, Rules::FORGE] {
            for next in [
                "http://mcp.example/mcp",
                "https://other.example/mcp",
                "https://mcp.example:8443/mcp",
                "https://sub.mcp.example/mcp",
            ] {
                let refused = refusal(rules, TEMPORARY, &url(next), &previous)
                    .unwrap_or_else(|| panic!("{next} is followed under {rules:?}"));
                assert_eq!(refused.why, Why::Origin, "{next}");
                assert!(refused.to_string().contains(next), "{refused}");
            }
            // The default port written out is the same origin.
            let explicit = url("https://mcp.example:443/mcp");
            assert!(refusal(rules, TEMPORARY, &explicit, &previous).is_none());
        }
    }

    #[test]
    fn the_origin_is_the_first_urls_not_the_last_hops() {
        let previous = [url("https://mcp.example/a"), url("https://mcp.example/b")];
        let back = refusal(
            Rules::MCP,
            TEMPORARY,
            &url("https://mcp.example/c"),
            &previous,
        );
        assert!(back.is_none());
        let away = refusal(
            Rules::MCP,
            TEMPORARY,
            &url("https://x.example/c"),
            &previous,
        )
        .unwrap();
        assert!(
            away.to_string()
                .starts_with("https://mcp.example/b redirected"),
            "{away}"
        );
    }

    #[test]
    fn a_redirect_that_drops_the_body_is_refused_by_mcp_only() {
        let previous = [url("https://mcp.example/old")];
        for status in [
            StatusCode::MOVED_PERMANENTLY,
            StatusCode::FOUND,
            StatusCode::SEE_OTHER,
        ] {
            let next = url("https://mcp.example/mcp");
            let refused = refusal(Rules::MCP, status, &next, &previous).unwrap();
            assert_eq!(refused.why, Why::Method, "{status}");
            assert!(refused.to_string().contains(status.as_str()), "{refused}");
            // The upstream and the forge follow them on the origin, as
            // reqwest did.
            assert!(refusal(Rules::UPSTREAM, status, &next, &previous).is_none());
            assert!(refusal(Rules::FORGE, status, &next, &previous).is_none());
        }
    }

    #[test]
    fn the_eleventh_hop_is_refused() {
        let hops: Vec<Url> = (0..=MAX_HOPS)
            .map(|i| url(&format!("https://mcp.example/{i}")))
            .collect();
        let next = url("https://mcp.example/last");
        for rules in [Rules::UPSTREAM, Rules::MCP, Rules::FORGE] {
            assert!(refusal(rules, TEMPORARY, &next, &hops[..MAX_HOPS]).is_none());
            let refused = refusal(rules, TEMPORARY, &next, &hops).unwrap();
            assert_eq!(refused.why, Why::Hops);
        }
    }

    /// The upstream follows `http` to `https` on the same host with the
    /// default ports, and then stays there; no other scheme change, and no
    /// other client.
    #[test]
    fn the_upstream_follows_the_upgrade_to_https_on_its_own_host_only() {
        let first = url("http://api.example/v1/chat/completions");
        let upgraded = url("https://api.example/v1/chat/completions");
        for status in [
            StatusCode::MOVED_PERMANENTLY,
            StatusCode::FOUND,
            TEMPORARY,
            StatusCode::PERMANENT_REDIRECT,
        ] {
            assert!(
                refusal(
                    Rules::UPSTREAM,
                    status,
                    &upgraded,
                    std::slice::from_ref(&first)
                )
                .is_none(),
                "{status}"
            );
        }
        // A further hop on the upgraded origin is followed too.
        let on = url("https://api.example/v2/chat/completions");
        assert!(refusal(
            Rules::UPSTREAM,
            TEMPORARY,
            &on,
            &[first.clone(), upgraded.clone()]
        )
        .is_none());
        // The default port written out is still the default port.
        let written = url("https://api.example:443/v1");
        assert!(refusal(
            Rules::UPSTREAM,
            TEMPORARY,
            &written,
            std::slice::from_ref(&first)
        )
        .is_none());
        for next in [
            "https://other.example/v1/chat/completions",
            "https://api.example:8443/v1/chat/completions",
        ] {
            let refused = refusal(
                Rules::UPSTREAM,
                TEMPORARY,
                &url(next),
                std::slice::from_ref(&first),
            )
            .unwrap();
            assert_eq!(refused.why, Why::Origin, "{next}");
        }
        // From a port of its own, or down to http, it is another origin.
        let own_port = url("http://api.example:8080/v1");
        assert!(refusal(Rules::UPSTREAM, TEMPORARY, &upgraded, &[own_port]).is_some());
        let down = url("http://api.example/v1/chat/completions");
        assert!(refusal(
            Rules::UPSTREAM,
            TEMPORARY,
            &down,
            std::slice::from_ref(&upgraded)
        )
        .is_some());
        // The MCP client and the forge keep to the exact origin.
        assert!(refusal(
            Rules::MCP,
            TEMPORARY,
            &upgraded,
            std::slice::from_ref(&first)
        )
        .is_some());
        assert!(refusal(Rules::FORGE, TEMPORARY, &upgraded, &[first]).is_some());
    }

    #[test]
    fn an_upstreams_refusal_says_what_its_base_url_becomes() {
        let from = url("https://api.example/v1/messages");
        let moved = url("https://new.example/v1/messages");
        let refused = refusal(
            Rules::UPSTREAM,
            TEMPORARY,
            &moved,
            std::slice::from_ref(&from),
        )
        .unwrap();
        let text = refused.to_string();
        assert!(text.contains("the upstream's key and headers"), "{text}");
        assert!(
            text.contains(
                "set its base URL to the one it has with https://new.example in place of \
                 https://api.example"
            ),
            "{text}"
        );
        let elsewhere = url("https://new.example/api/messages");
        let refused = refusal(Rules::UPSTREAM, TEMPORARY, &elsewhere, &[from]).unwrap();
        assert!(
            refused
                .to_string()
                .ends_with("set its base URL to its address on https://new.example"),
            "{refused}"
        );
    }
}
