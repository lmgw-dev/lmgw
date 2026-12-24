//! One principal, one gate, one vocabulary (principals design §3).
//!
//! A credential is an `api_keys` row; a request has exactly one [`Principal`],
//! resolved once from the headers; a route needs exactly one [`Cap`]. This
//! module is the vocabulary and the resolver; `server::principal_mw` resolves
//! once at the router root and `server::require` decides, per route, whether
//! the principal it found holds what the route declared.
//!
//! The resolver is deliberately a pure function of `(headers, snapshot)`: the
//! snapshot already holds every `api_keys` row, so a lookup costs one hash and
//! a scan and never a query, and a test can drive every branch without a
//! database.

use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use lmgw_api_types as dto;

use crate::config::{ApiKey, ApiKeyKind, Snapshot};

/// The session cookie's two names, one per scheme, and reading them out of
/// a request (headless server design §4.3, D43).
mod cookie;
use cookie::from_cookie;
pub use cookie::{
    any_session_cookie, known_cookie, known_cookie_name, session_cookie, session_cookie_name,
    KNOWN_COOKIE, KNOWN_COOKIE_HTTPS, SESSION_COOKIE, SESSION_COOKIE_HTTPS,
};

/// Who is making this request (§3.1).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Principal {
    /// No credential, or one that matched no row. Not an error by itself —
    /// what it means is the capability check's decision (§3.3). The default,
    /// so that a `RequestCtx` built before resolution claims nothing.
    #[default]
    Anonymous,
    Key {
        id: i64,
        name: String,
        kind: ApiKeyKind,
        /// `Some` for `kind = agent` only: the catalog row the token belongs
        /// to, which is what `Ledger` and `AgentSelf` scope themselves by.
        agent_id: Option<String>,
        /// The credential it was resolved with ([`ApiKey::fingerprint`]): a
        /// row rotated since holds another, and every per-call check that
        /// re-reads the row refuses then (client-apps design §1.6).
        fingerprint: String,
        /// The account it acts as (headless server design §5.1): set for
        /// owner rows and for session cookies, `None` for every other kind.
        account: Option<i64>,
        /// The session it came in with (§5.2): `Some` for a session cookie
        /// only.
        session: Option<i64>,
    },
}

/// What a route needs (§3.2). Seven words, and every route declares exactly
/// one of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cap {
    Public,
    Inference,
    /// The Chat API (client-apps design §1.2): threads, folders, the voice
    /// binding. Held by an owner and by a paired device, and by nobody else.
    Chat,
    /// Transfers between devices (device transfers design §10, I1):
    /// `/transfers/api`. Held by an owner and by a paired device, nobody
    /// else; one without it is refused 403 `transfer_device_only` (an
    /// anonymous request 401 `session_required`). Not `Inference`: no
    /// request slot, no rate window, and **Require API key** off admits
    /// nobody.
    Transfer,
    Ledger,
    AgentSelf,
    Admin,
}

impl Cap {
    /// How the capability names itself in a refusal.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Public => "public",
            Self::Inference => "inference",
            Self::Chat => "chat",
            Self::Transfer => "transfer",
            Self::Ledger => "ledger",
            Self::AgentSelf => "agent-self",
            Self::Admin => "admin",
        }
    }
}

impl Principal {
    /// The principal behind one resolved row.
    pub fn from_key(key: &ApiKey) -> Self {
        Self::Key {
            id: key.id,
            name: key.name.clone(),
            kind: key.kind,
            agent_id: key.agent_id.clone(),
            fingerprint: key.fingerprint(),
            account: (key.kind == ApiKeyKind::Owner)
                .then_some(key.account_id)
                .flatten(),
            session: None,
        }
    }

    /// The account this principal acts as (§5.1), if any.
    pub fn account(&self) -> Option<i64> {
        match self {
            Self::Key { account, .. } => *account,
            Self::Anonymous => None,
        }
    }

    /// The session it came in with (§5.2), if any.
    pub fn session(&self) -> Option<i64> {
        match self {
            Self::Key { session, .. } => *session,
            Self::Anonymous => None,
        }
    }

    /// Whether `key` is still the credential this principal was resolved
    /// with: the same row, not rotated since. `false` for `Anonymous`.
    pub fn presents(&self, key: &ApiKey) -> bool {
        matches!(self, Self::Key { id, fingerprint, .. }
            if *id == key.id && *fingerprint == key.fingerprint())
    }

    /// Whether it is a paired device's key.
    pub fn is_device_key(&self) -> bool {
        matches!(
            self,
            Self::Key {
                kind: ApiKeyKind::Device,
                ..
            }
        )
    }

    /// Whether it is an owner credential (principals §3.1).
    pub fn is_owner(&self) -> bool {
        matches!(
            self,
            Self::Key {
                kind: ApiKeyKind::Owner,
                ..
            }
        )
    }

    /// `api_keys.id`, for the handlers and the log line that carry it.
    pub fn key_id(&self) -> Option<i64> {
        match self {
            Self::Anonymous => None,
            Self::Key { id, .. } => Some(*id),
        }
    }

    /// The agent this principal *is*, if any — the id `Ledger` and
    /// `AgentSelf` compare their target against.
    pub fn agent_id(&self) -> Option<&str> {
        match self {
            Self::Key {
                kind: ApiKeyKind::Agent,
                agent_id,
                ..
            } => agent_id.as_deref(),
            _ => None,
        }
    }

    /// The §3.2 table, in code, with the client-apps design's `Chat` column
    /// (§1.2).
    ///
    /// **Every arm names what it grants** (client-apps review R16): a
    /// capability added later is held by nobody until an arm says so, rather
    /// than by whoever an arm wrote as "everything but …".
    ///
    /// The one conditional row is `Anonymous` × `Inference`: **Require API
    /// key** off is what makes an anonymous `/v1` call legal, and that is the
    /// whole of what the toggle has ever meant (§3.8). Anonymous never holds
    /// `Admin` or `Chat` in either state — the dashboard's own calls carry the
    /// cookie.
    pub fn holds(&self, cap: Cap, snap: &Snapshot) -> bool {
        match self {
            Self::Anonymous => match cap {
                Cap::Public => true,
                Cap::Inference => !snap.settings.auth_enabled,
                Cap::Chat | Cap::Transfer | Cap::Ledger | Cap::AgentSelf | Cap::Admin => false,
            },
            Self::Key { kind, .. } => match kind {
                // Every enabled owner row holds everything an owner holds, and
                // the rows differ only in which one leaked (§3.1) — but
                // `Ledger` is **deliberately agent-only** (§3.2): a run is
                // written by the agent that owns it, and an owner has nothing
                // to gain from forging events into one. The layer is what says
                // so, in the one sentence a refusal can be read from
                // (`403 forbidden`, naming the capability); before this the
                // handler's `run_not_owned` said it by accident, and only for
                // a run that happened to exist.
                ApiKeyKind::Owner => matches!(
                    cap,
                    Cap::Public
                        | Cap::Inference
                        | Cap::Chat
                        | Cap::Transfer
                        | Cap::AgentSelf
                        | Cap::Admin
                ),
                // Scoped and allow-listed as today on `Inference`; `Ledger`
                // and `AgentSelf` are narrowed to its own runs and its own id
                // by the handlers' existing ownership checks. Not `Chat`: an
                // agent reaches models through `/v1`, never the owner's
                // conversations.
                ApiKeyKind::Agent => {
                    matches!(
                        cap,
                        Cap::Public | Cap::Inference | Cap::Ledger | Cap::AgentSelf
                    )
                }
                ApiKeyKind::Key => matches!(cap, Cap::Public | Cap::Inference),
                // A paired client app (client-apps design §1.2): a client key
                // that also holds the Chat API and its transfers (device
                // transfers design §10), and nothing of the admin plane.
                ApiKeyKind::Device => matches!(
                    cap,
                    Cap::Public | Cap::Inference | Cap::Chat | Cap::Transfer
                ),
                // `internal` rows are attribution identities, not credentials.
                // [`resolve`] never produces one, so this arm is the second
                // backstop `policy::admit`'s refusal already is (§3.1).
                ApiKeyKind::Internal => matches!(cap, Cap::Public),
            },
        }
    }

    /// How the principal names itself in a refusal — the half of a `403` that
    /// says what *was* presented (§3.9).
    pub fn describe(&self) -> String {
        match self {
            Self::Anonymous => "no credential".into(),
            Self::Key {
                kind: ApiKeyKind::Owner,
                name,
                ..
            } => format!("an owner key ('{}')", owner_label(name)),
            Self::Key {
                kind: ApiKeyKind::Agent,
                agent_id,
                ..
            } => format!(
                "an agent key (agent '{}')",
                agent_id.as_deref().unwrap_or("?")
            ),
            Self::Key {
                kind: ApiKeyKind::Internal,
                name,
                ..
            } => format!("an internal identity ('{name}')"),
            Self::Key {
                kind: ApiKeyKind::Device,
                name,
                ..
            } => format!("a device key ('{}')", crate::devices::short_name(name)),
            Self::Key {
                kind: ApiKeyKind::Key,
                name,
                ..
            } => format!("a client API key ('{name}')"),
        }
    }
}

/// `owner:self-admin` reads as `self-admin` in a sentence that already says
/// "owner key".
fn owner_label(name: &str) -> &str {
    name.strip_prefix("owner:").unwrap_or(name)
}

/// A refusal in the one shape the dashboard's `decode` parses
/// ([`dto::ApiError`]), with the status the §3.9 table gives it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    pub status: StatusCode,
    pub code: &'static str,
    pub message: String,
    /// The request body's key the refusal is about ([`dto::ApiError::field`]).
    pub field: Option<String>,
}

impl Refusal {
    /// `400 invalid_input` about one input key: `field` is the request body's
    /// key as the request wrote it, `message` a whole sentence that also
    /// reads well without it.
    pub fn invalid(field: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            code: "invalid_input",
            message: message.into(),
            field: Some(field.into()),
        }
    }

    /// `400 name_taken`: the name in `field` is another row's already.
    pub fn taken(field: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            code: "name_taken",
            message: message.into(),
            field: Some(field.into()),
        }
    }

    /// `404 not_found` — an id the caller named has no row. Ops answer it as a
    /// `Refusal` (the way the agent and credential ops answer theirs), so the
    /// HTTP layer can tell it from the flat `400 op_failed`.
    pub fn not_found(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::NOT_FOUND,
            field: None,
            code: "not_found",
            message: message.into(),
        }
    }

    /// `401` — the route needs a principal and the request brought none.
    pub fn session_required() -> Self {
        Self {
            status: StatusCode::UNAUTHORIZED,
            field: None,
            code: "session_required",
            message: "open the login link printed in the process log, or use the lmgw window"
                .into(),
        }
    }

    /// `401` — the bearer matched an agent whose row is switched off. Disable
    /// is the kill switch, and it says so rather than reading as a typo.
    pub fn agent_disabled(agent_id: &str) -> Self {
        Self {
            status: StatusCode::UNAUTHORIZED,
            field: None,
            code: "agent_disabled",
            message: format!(
                "agent '{agent_id}' is disabled, so its token authenticates nothing — enable it \
                 on the agent's page"
            ),
        }
    }

    /// `401` — the credential matched an owner row that is switched off. For
    /// `owner:self-admin` this is exactly what "the self-admin plane is
    /// closed" means now (§3.7).
    pub fn owner_key_disabled(name: &str) -> Self {
        Self {
            status: StatusCode::UNAUTHORIZED,
            field: None,
            code: "owner_key_disabled",
            message: format!(
                "Owner key '{}' is disabled: enable it on Usage → Keys & budgets",
                owner_label(name)
            ),
        }
    }

    /// `401` — the credential matched a **client** row that is switched off.
    ///
    /// Same rule as the two above, and for the same reason (§3.3): a matched
    /// disabled row is never a fall-through. Without it a key the owner had
    /// switched off read as `missing or invalid client key` — the wording
    /// for a typo — and the one person who could fix it was told to check the
    /// string rather than the switch.
    pub fn key_disabled(name: &str) -> Self {
        Self {
            status: StatusCode::UNAUTHORIZED,
            field: None,
            code: "key_disabled",
            message: format!(
                "Client key '{name}' is disabled: enable it on Usage → Keys & budgets"
            ),
        }
    }

    /// `401` — the credential matched a **device** row that is switched off
    /// (client-apps design §1.6). Disable on the Devices card is how a lost
    /// phone is cut off, and the device is told which switch to look at.
    pub fn device_disabled(name: &str) -> Self {
        Self {
            status: StatusCode::UNAUTHORIZED,
            field: None,
            code: "device_disabled",
            message: format!(
                "Device '{}' is disabled: enable it on its page under Devices in Usage → Keys \
                 & budgets",
                crate::devices::short_name(name)
            ),
        }
    }

    /// `401` — a device's credential that opens no device row: a bearer
    /// that is a device key by its prefix (`devices::KEY_PREFIX`), which no
    /// device presents any more (device link design D12), or on the device
    /// listener a certificate whose key no row holds (re-paired, or the row
    /// deleted). Said as what the device does next, not as the dashboard's
    /// login hint `session_required` gives, and without saying which
    /// happened.
    pub fn device_key_unknown() -> Self {
        Self {
            status: StatusCode::UNAUTHORIZED,
            field: None,
            code: "device_key_unknown",
            message: "this device's key is no longer valid (re-paired or deleted) — pair the \
                      device again"
                .into(),
        }
    }

    /// `401 device_key_unknown` for the bearer of a device row paired with a
    /// link from before TLS (device link design §4.8, §12), naming it.
    pub fn device_paired_before_tls(name: &str) -> Self {
        Self {
            status: StatusCode::UNAUTHORIZED,
            field: None,
            code: "device_key_unknown",
            message: format!(
                "Device '{}' was paired with a link from before TLS, which this lmgw no longer \
                 accepts: pair it again with Pair a device… in lmgw under Connect → Apps & \
                 devices",
                crate::devices::short_name(name)
            ),
        }
    }

    /// `401` — a key past its `expires_at`, on a route the gate checks expiry
    /// on outside `/v1` (`Chat`, client-apps design L17). The same code and
    /// words `/v1` has always answered (`GatewayError::KeyExpired`), in the
    /// flat shape the Chat API speaks — a device named as every other device
    /// message names it, `device 'desktop'` (review W2-18).
    pub fn key_expired(key: &ApiKey, expired_at: &str) -> Self {
        let who = key.described();
        Self {
            status: StatusCode::UNAUTHORIZED,
            field: None,
            code: "key_expired",
            message: format!("{who} expired on {expired_at}"),
        }
    }

    /// `403` — a cookie-authenticated request that did not come from the
    /// gateway's own origin (§3.6).
    ///
    /// `what` is the header that gave it away, quoted, so the owner reading a
    /// refused dashboard call can see which page sent it.
    pub fn cross_origin_refused(what: &str) -> Self {
        Self {
            status: StatusCode::FORBIDDEN,
            field: None,
            code: "cross_origin_refused",
            message: format!(
                "the session cookie is only honoured from this gateway's own origin, and this \
                 request came from {what}"
            ),
        }
    }

    /// `403` — a principal that does not hold the capability. Names both
    /// halves, because "forbidden" alone leaves the owner guessing which
    /// credential the request actually carried. On `Transfer` it is the code
    /// the transfers API promises (device transfers design §9.4, I2):
    /// `transfer_device_only`.
    pub fn forbidden(cap: Cap, who: &Principal) -> Self {
        if cap == Cap::Transfer {
            return Self {
                status: StatusCode::FORBIDDEN,
                field: None,
                code: lmgw_api_types::transfer::code::TRANSFER_DEVICE_ONLY,
                message: format!(
                    "only paired devices send and receive transfers; the request presented {}",
                    who.describe()
                ),
            };
        }
        Self {
            status: StatusCode::FORBIDDEN,
            field: None,
            code: "forbidden",
            message: format!(
                "this route needs {}; the request presented {}",
                cap.as_str(),
                who.describe()
            ),
        }
    }
}

/// An op-level input error in the shape every `/api` op has: `400 op_failed`,
/// which is exactly what `api::ops_result` renders from a bare `Err(String)`.
///
/// Here so that an op that answers with [`Refusal`] — because *one* of its
/// refusals carries a code of its own — does not have to restate every other
/// error it already had. `?` on a `Result<_, String>` inside such a handler
/// lands here, and the body is the one it was before.
impl From<&str> for Refusal {
    fn from(message: &str) -> Self {
        message.to_string().into()
    }
}

impl From<String> for Refusal {
    fn from(message: String) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            field: None,
            code: "op_failed",
            message,
        }
    }
}

impl IntoResponse for Refusal {
    fn into_response(self) -> Response {
        (
            self.status,
            Json(dto::ApiError {
                code: self.code.into(),
                message: self.message,
                field: self.field,
                ..Default::default()
            }),
        )
            .into_response()
    }
}

/// The sentence alone, for the string-typed callers of an op that refuses
/// with a [`Refusal`] (the self-admin tools, which say the key in words).
impl Refusal {
    /// The refusal as one line of text: `field: message` when it is about one
    /// key, else the message alone — what a caller that has only text gets
    /// (the self-admin tools' answers, a plain-text op error), so the key it
    /// is about is still said.
    pub fn keyed(&self) -> String {
        match &self.field {
            Some(f) => format!("{f}: {}", self.message),
            None => self.message.clone(),
        }
    }
}

impl From<Refusal> for String {
    fn from(r: Refusal) -> Self {
        r.keyed()
    }
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

/// The row a presented credential matches, **skipping `internal` and
/// `device` by kind before any hash is compared** (§3.1).
///
/// That order is the invariant, not an optimisation: an `internal` row's
/// `key_hash` is `''` today, but a build that ever wrote a real hash into one
/// — or an owner who edited the database — must not thereby turn an
/// attribution identity into a credential. A device authenticates by its
/// client certificate on the device listener alone (device link design D12,
/// §4.8): its row's hash carries a prefix no bearer's has, and no bearer is
/// ever compared with it.
pub(crate) fn matching_row<'a>(snap: &'a Snapshot, presented: &str) -> Option<&'a ApiKey> {
    let hash = crate::config::hash_api_key(presented);
    snap.api_keys.iter().find(|k| {
        !matches!(k.kind, ApiKeyKind::Internal | ApiKeyKind::Device) && k.key_hash == hash
    })
}

/// The device row a bearer key from a pairing before TLS names: one marked
/// `v1:` with that key's hash (device link design §12).
fn v1_device<'a>(snap: &'a Snapshot, presented: &str) -> Option<&'a ApiKey> {
    let marked = format!(
        "{}{}",
        crate::config::DeviceLink::V1_PREFIX,
        crate::config::hash_api_key(presented)
    );
    snap.api_keys
        .iter()
        .find(|k| k.kind == ApiKeyKind::Device && k.key_hash == marked)
}

/// Resolve the credential on a request into its principal (§3.3).
///
/// **A bearer header wins over a cookie**, and a bearer that matched nothing
/// is `Anonymous` rather than a cookie fallback: presenting a key is a
/// deliberate act, and silently authenticating such a request as the browser's
/// owner session is how a page gets more authority than it asked for.
///
/// An unmatched credential costs one hash and a scan of the key table, is
/// logged at `debug` and is **not** throttled — `policy::admit` counts only
/// matched keys, and the keyspace is 256 bits. Said out loud so that nobody
/// reads a rate limit into this that is not there.
pub fn resolve(
    headers: &HeaderMap,
    snap: &Snapshot,
    scheme: crate::net::Scheme,
) -> Result<Principal, Refusal> {
    if let Some(bearer) = crate::agents::token::presented(headers) {
        return from_bearer(snap, bearer);
    }
    if let Some(cookie) = session_cookie(headers, scheme) {
        return from_cookie(snap, cookie);
    }
    Ok(Principal::Anonymous)
}

/// A bearer, in any of the spellings [`token::presented`] accepts.
///
/// [`token::presented`]: crate::agents::token::presented
pub fn from_bearer(snap: &Snapshot, bearer: &str) -> Result<Principal, Refusal> {
    let Some(key) = matching_row(snap, bearer) else {
        // A device key is known by its prefix even with no row behind it:
        // no bearer authenticates a device any more (device link design
        // D12), and the device is told to pair again rather than handed the
        // dashboard's login hint — naming itself when its row is one paired
        // before TLS. Like a disabled row, the refusal waits for the route's
        // gate (a `Public` route drops it).
        if bearer.starts_with(crate::devices::KEY_PREFIX) {
            tracing::debug!("a presented device key matched no key row");
            return Err(match v1_device(snap, bearer) {
                Some(row) => Refusal::device_paired_before_tls(&row.name),
                None => Refusal::device_key_unknown(),
            });
        }
        tracing::debug!("a presented bearer matched no key row");
        return Ok(Principal::Anonymous);
    };
    if key.enabled {
        // An owner row of a disabled account, or of a paused one on a
        // desktop with accounts off (headless server design §5.1, §5.11).
        if key.kind == ApiKeyKind::Owner {
            if let Some(block) = snap.owner_row_blocked(key.account_id) {
                return Err(block.refusal());
            }
        }
        return Ok(Principal::from_key(key));
    }
    // A credential the owner switched off must say so, whichever kind it is:
    // §3.3's rule is that a **matched** disabled row is never a fall-through.
    // `internal` cannot appear here at all — [`matching_row`] skips it by kind
    // before any hash is compared — so the arm exists only to keep the match
    // total.
    match key.kind {
        ApiKeyKind::Agent => Err(Refusal::agent_disabled(
            key.agent_id.as_deref().unwrap_or_default(),
        )),
        ApiKeyKind::Owner => Err(Refusal::owner_key_disabled(&key.name)),
        ApiKeyKind::Key => Err(Refusal::key_disabled(&key.name)),
        ApiKeyKind::Device => Err(Refusal::device_disabled(&key.name)),
        ApiKeyKind::Internal => Ok(Principal::Anonymous),
    }
}

/// The §3.6 same-origin rule, for a request whose principal came from the
/// **cookie**.
///
/// The cookie is the one credential a foreign page can make a browser attach
/// on its own, and `SameSite=Strict` covers every *cross-site* case. What it
/// does not cover is a page on the **same site but another port** —
/// `http://127.0.0.1:9999`, which any local process can serve — because a site
/// is a host, not a host and a port. This is that gap, and nothing else.
///
/// Checked against the request's **own `Host`** and its scheme (headless
/// server design §4.3; behind a trusted proxy both are the ones it
/// forwarded, §4.5, which the router's edge writes in), not a hardcoded
/// loopback list: a gateway bound to a LAN address, opened from that LAN
/// address, is the owner's own dashboard and must pass. An `Origin` is
/// `<scheme>://<Host>` exactly: `https://` on the TLS listener, `http://` on
/// the plain one, so a plain page on the same host and port number never
/// passes for the TLS one, nor the other way round.
///
/// A bearer-authenticated request never reaches here (see the caller): `curl`
/// sends no `Origin`, and a bearer is not something a foreign page holds.
pub fn same_origin(headers: &HeaderMap, scheme: crate::net::Scheme) -> Result<(), Refusal> {
    let header = |name: &str| {
        headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .filter(|v| !v.is_empty())
    };

    if let Some(origin) = header("origin") {
        let host = header("host").unwrap_or_default();
        return if origin == format!("{scheme}://{host}") {
            Ok(())
        } else {
            Err(Refusal::cross_origin_refused(&format!("'{origin}'")))
        };
    }
    // No `Origin`: the browser still says what kind of navigation this was.
    // `none` is the user typing the address or opening a bookmark; anything
    // but that and `same-origin` is another page's doing.
    match header("sec-fetch-site") {
        Some(site) if site != "same-origin" && site != "none" => Err(
            Refusal::cross_origin_refused(&format!("a '{site}' context (Sec-Fetch-Site)")),
        ),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{hash_api_key, Secret, Settings};
    use crate::net::Scheme;

    fn key(id: i64, name: &str, kind: ApiKeyKind, plaintext: &str, enabled: bool) -> ApiKey {
        ApiKey {
            id,
            name: name.into(),
            key_hash: hash_api_key(plaintext),
            enabled,
            kind,
            key_plain: matches!(kind, ApiKeyKind::Agent | ApiKeyKind::Owner)
                .then(|| Secret::new(plaintext)),
            agent_id: (kind == ApiKeyKind::Agent).then(|| "board".to_string()),
            ..Default::default()
        }
    }

    /// One gateway holding one of each kind, all enabled; the device paired
    /// before TLS, its row marked `v1:` (device link design §12).
    fn snap() -> Snapshot {
        let mut device = key(
            5,
            "device:phone",
            ApiKeyKind::Device,
            "lmgw-device-phone",
            true,
        );
        device.key_hash = format!("v1:{}", device.key_hash);
        Snapshot {
            api_keys: vec![
                key(1, "laptop", ApiKeyKind::Key, "lmgw-client", true),
                key(
                    2,
                    "agent:board",
                    ApiKeyKind::Agent,
                    "lmgw-agent-board",
                    true,
                ),
                key(
                    3,
                    "owner:dashboard",
                    ApiKeyKind::Owner,
                    "lmgw-owner-dash",
                    true,
                ),
                key(4, "internal:agents", ApiKeyKind::Internal, "", true),
                device,
            ],
            ..Default::default()
        }
    }

    fn with_bearer(value: &str) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert("authorization", format!("Bearer {value}").parse().unwrap());
        h
    }

    fn with_cookie(value: &str) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert(
            "cookie",
            format!("theme=dark; {SESSION_COOKIE}={value}; tz=CET")
                .parse()
                .unwrap(),
        );
        h
    }

    #[test]
    fn a_bearer_resolves_to_the_row_that_minted_it() {
        let s = snap();
        for (token, id, kind) in [
            ("lmgw-client", 1, ApiKeyKind::Key),
            ("lmgw-agent-board", 2, ApiKeyKind::Agent),
            ("lmgw-owner-dash", 3, ApiKeyKind::Owner),
        ] {
            let p = resolve(&with_bearer(token), &s, Scheme::Http).unwrap();
            assert_eq!(p.key_id(), Some(id), "{token}");
            assert!(
                matches!(p, Principal::Key { kind: k, .. } if k == kind),
                "{token}"
            );
        }
        // And in the `x-api-key` spelling `/v1` has always accepted.
        let mut h = HeaderMap::new();
        h.insert("x-api-key", "lmgw-client".parse().unwrap());
        assert_eq!(resolve(&h, &s, Scheme::Http).unwrap().key_id(), Some(1));
    }

    #[test]
    fn the_cookie_authenticates_an_owner_and_nothing_else() {
        let s = snap();
        assert_eq!(
            resolve(&with_cookie("lmgw-owner-dash"), &s, Scheme::Http)
                .unwrap()
                .key_id(),
            Some(3)
        );
        // Not an error, not a credential in that position (§3.3).
        for other in ["lmgw-client", "lmgw-agent-board", "lmgw-device-phone"] {
            assert_eq!(
                resolve(&with_cookie(other), &s, Scheme::Http).unwrap(),
                Principal::Anonymous,
                "{other}"
            );
        }
    }

    /// Headless server design §4.3: on `https` only `__Host-lmgw_session`
    /// is read, on `http` only `lmgw_session`.
    #[test]
    fn each_scheme_reads_its_own_cookie() {
        let s = snap();
        let mut h = HeaderMap::new();
        h.insert(
            "cookie",
            format!("{SESSION_COOKIE_HTTPS}=lmgw-owner-dash")
                .parse()
                .unwrap(),
        );
        assert_eq!(resolve(&h, &s, Scheme::Https).unwrap().key_id(), Some(3));
        assert_eq!(resolve(&h, &s, Scheme::Http).unwrap(), Principal::Anonymous);
        assert_eq!(
            resolve(&with_cookie("lmgw-owner-dash"), &s, Scheme::Https).unwrap(),
            Principal::Anonymous,
            "a plain cookie is sent to every port and scheme of the host"
        );
        assert!(any_session_cookie(&h).is_some());
        assert!(any_session_cookie(&with_cookie("x")).is_some());
    }

    #[test]
    fn a_credential_that_matches_nothing_is_anonymous() {
        let s = snap();
        assert_eq!(
            resolve(&with_bearer("sk-whatever"), &s, Scheme::Http).unwrap(),
            Principal::Anonymous
        );
        assert_eq!(
            resolve(&with_cookie("lmgw-owner-stale"), &s, Scheme::Http).unwrap(),
            Principal::Anonymous
        );
        assert_eq!(
            resolve(&HeaderMap::new(), &s, Scheme::Http).unwrap(),
            Principal::Anonymous
        );
    }

    #[test]
    fn a_bearer_wins_over_a_cookie() {
        let s = snap();
        let mut h = with_cookie("lmgw-owner-dash");
        h.insert("authorization", "Bearer lmgw-client".parse().unwrap());
        assert_eq!(resolve(&h, &s, Scheme::Http).unwrap().key_id(), Some(1));

        // Including when the bearer matches nothing: falling back to the
        // cookie would hand a deliberate bad-key request the owner session.
        let mut h = with_cookie("lmgw-owner-dash");
        h.insert("authorization", "Bearer sk-nope".parse().unwrap());
        assert_eq!(resolve(&h, &s, Scheme::Http).unwrap(), Principal::Anonymous);
    }

    #[test]
    fn an_internal_row_never_authenticates_however_its_hash_is_set() {
        let mut s = snap();
        // The empty hash `internal` rows really carry: an empty bearer is not
        // reachable through `presented`, so the real test is the next one.
        assert_eq!(
            resolve(&with_bearer(""), &s, Scheme::Http).unwrap(),
            Principal::Anonymous
        );

        // A build — or an owner with sqlite3 — that put a usable hash on an
        // internal row must not thereby have made it a credential.
        s.api_keys[3].key_hash = hash_api_key("lmgw-internal-somehow");
        assert_eq!(
            resolve(&with_bearer("lmgw-internal-somehow"), &s, Scheme::Http).unwrap(),
            Principal::Anonymous
        );
        assert_eq!(
            resolve(&with_cookie("lmgw-internal-somehow"), &s, Scheme::Http).unwrap(),
            Principal::Anonymous
        );
    }

    #[test]
    fn a_device_key_without_its_row_is_told_to_pair_again() {
        let s = snap();
        // Rotated or deleted: the prefix says it was a device's.
        let e = resolve(&with_bearer("lmgw-device-0123abcd"), &s, Scheme::Http).unwrap_err();
        assert_eq!(
            (e.status, e.code),
            (StatusCode::UNAUTHORIZED, "device_key_unknown")
        );
        assert!(e.message.contains("pair the device again"), "{}", e.message);
        assert!(
            !e.message.contains("login link"),
            "not the dashboard's hint"
        );
        // Device link D12: its row paired before TLS opens nothing any
        // more, and the refusal names it.
        let e = resolve(&with_bearer("lmgw-device-phone"), &s, Scheme::Http).unwrap_err();
        assert_eq!(
            (e.status, e.code),
            (StatusCode::UNAUTHORIZED, "device_key_unknown")
        );
        assert_eq!(
            e.message,
            "Device 'phone' was paired with a link from before TLS, which this lmgw no longer \
             accepts: pair it again with Pair a device… in lmgw under Connect → Apps & devices"
        );
        // A row whose hash were the bearer's own still opens nothing: no
        // bearer is compared with a device row.
        let mut bare = s.clone();
        bare.api_keys[4].key_hash = hash_api_key("lmgw-device-phone");
        assert_eq!(
            resolve(&with_bearer("lmgw-device-phone"), &bare, Scheme::Http)
                .unwrap_err()
                .code,
            "device_key_unknown"
        );
        // Any other unknown bearer, and a device key in the cookie, stay
        // anonymous.
        assert_eq!(
            resolve(&with_bearer("lmgw-zzz"), &s, Scheme::Http).unwrap(),
            Principal::Anonymous
        );
        assert_eq!(
            resolve(&with_cookie("lmgw-device-0123abcd"), &s, Scheme::Http).unwrap(),
            Principal::Anonymous
        );
    }

    #[test]
    fn a_disabled_row_names_itself_rather_than_reading_as_a_typo() {
        let mut s = snap();
        s.api_keys[1].enabled = false;
        s.api_keys[2].enabled = false;

        let e = resolve(&with_bearer("lmgw-agent-board"), &s, Scheme::Http).unwrap_err();
        assert_eq!(e.code, "agent_disabled");
        assert_eq!(e.status, StatusCode::UNAUTHORIZED);
        assert!(e.message.contains("board"), "{}", e.message);

        let e = resolve(&with_bearer("lmgw-owner-dash"), &s, Scheme::Http).unwrap_err();
        assert_eq!(e.code, "owner_key_disabled");
        assert!(e.message.contains("Owner key 'dashboard'"), "{}", e.message);

        // The cookie is the same credential by another door.
        let e = resolve(&with_cookie("lmgw-owner-dash"), &s, Scheme::Http).unwrap_err();
        assert_eq!(e.code, "owner_key_disabled");

        // A disabled *client* key too: §3.3's rule is that a matched disabled
        // row never falls through, whichever of the three kinds it is.
        s.api_keys[0].enabled = false;
        let e = resolve(&with_bearer("lmgw-client"), &s, Scheme::Http).unwrap_err();
        assert_eq!(e.code, "key_disabled");
        assert_eq!(e.status, StatusCode::UNAUTHORIZED);
        assert!(e.message.contains("Client key 'laptop'"), "{}", e.message);

        // A device says it is a device, by the name its card shows.
        assert_eq!(
            Refusal::device_disabled("device:phone").message,
            "Device 'phone' is disabled: enable it on its page under Devices in Usage → Keys & \
             budgets"
        );

        // A key that matches *nothing* still falls through, which is what
        // keeps `/v1`'s "any key value works" promise with the toggle off.
        assert_eq!(
            resolve(&with_bearer("lmgw-never-existed"), &s, Scheme::Http).unwrap(),
            Principal::Anonymous
        );
    }

    #[test]
    fn the_same_origin_rule_is_the_request_s_own_host() {
        fn headers(pairs: &[(&'static str, &str)]) -> HeaderMap {
            let mut h = HeaderMap::new();
            for (k, v) in pairs {
                h.insert(*k, v.parse().unwrap());
            }
            h
        }

        // The dashboard itself, on loopback and on a LAN bind alike.
        for (origin, host) in [
            ("http://127.0.0.1:8001", "127.0.0.1:8001"),
            ("http://198.51.100.10:8001", "198.51.100.10:8001"),
        ] {
            assert!(
                same_origin(
                    &headers(&[("origin", origin), ("host", host)]),
                    Scheme::Http
                )
                .is_ok(),
                "{origin}"
            );
        }

        // Another port on the same site is exactly the case `SameSite=Strict`
        // does not catch, and the one this rule exists for.
        for origin in [
            "http://127.0.0.1:9999",
            "http://evil.example",
            "https://127.0.0.1:8001",
        ] {
            let e = same_origin(
                &headers(&[("origin", origin), ("host", "127.0.0.1:8001")]),
                Scheme::Http,
            )
            .unwrap_err();
            assert_eq!(e.code, "cross_origin_refused", "{origin}");
            assert_eq!(e.status, StatusCode::FORBIDDEN, "{origin}");
            assert!(e.message.contains(origin), "{}", e.message);
        }

        // No `Origin`: the fetch metadata decides, and `none` (typed address,
        // bookmark) is the owner opening their own dashboard.
        for site in ["same-origin", "none"] {
            assert!(
                same_origin(
                    &headers(&[("sec-fetch-site", site), ("host", "127.0.0.1:8001")]),
                    Scheme::Http
                )
                .is_ok(),
                "{site}"
            );
        }
        for site in ["cross-site", "same-site"] {
            let e = same_origin(
                &headers(&[("sec-fetch-site", site), ("host", "127.0.0.1:8001")]),
                Scheme::Http,
            )
            .unwrap_err();
            assert_eq!(e.code, "cross_origin_refused", "{site}");
            assert!(e.message.contains(site), "{}", e.message);
        }

        // Neither header: curl, a container, the shell's own window.
        assert!(same_origin(&HeaderMap::new(), Scheme::Http).is_ok());

        // On the TLS listener (headless server design §4.3) the origin is
        // `https://<Host>`, and the plain scheme on the same host and port
        // number is another origin, in both directions.
        let tls = headers(&[
            ("origin", "https://lmgw.example:8443"),
            ("host", "lmgw.example:8443"),
        ]);
        assert!(same_origin(&tls, Scheme::Https).is_ok());
        assert_eq!(
            same_origin(&tls, Scheme::Http).unwrap_err().code,
            "cross_origin_refused"
        );
        let plain = headers(&[
            ("origin", "http://lmgw.example:8443"),
            ("host", "lmgw.example:8443"),
        ]);
        assert_eq!(
            same_origin(&plain, Scheme::Https).unwrap_err().code,
            "cross_origin_refused"
        );
    }

    #[test]
    fn the_capability_table_is_what_holds_says() {
        let open = Snapshot::default();
        let closed = Snapshot {
            settings: Settings {
                auth_enabled: true,
                ..Settings::default()
            },
            ..Default::default()
        };
        let all = [
            Cap::Public,
            Cap::Inference,
            Cap::Chat,
            Cap::Transfer,
            Cap::Ledger,
            Cap::AgentSelf,
            Cap::Admin,
        ];

        let anon = Principal::Anonymous;
        for cap in all {
            assert_eq!(
                anon.holds(cap, &open),
                matches!(cap, Cap::Public | Cap::Inference),
                "anonymous / {cap:?} with the toggle off"
            );
            assert_eq!(
                anon.holds(cap, &closed),
                cap == Cap::Public,
                "anonymous / {cap:?} with the toggle on"
            );
        }

        let client = Principal::from_key(&key(1, "laptop", ApiKeyKind::Key, "c", true));
        let agent = Principal::from_key(&key(2, "agent:board", ApiKeyKind::Agent, "a", true));
        let owner = Principal::from_key(&key(3, "owner:dashboard", ApiKeyKind::Owner, "o", true));
        let internal = Principal::from_key(&key(4, "internal:x", ApiKeyKind::Internal, "", true));
        let device = Principal::from_key(&key(5, "device:phone", ApiKeyKind::Device, "d", true));
        // The client-apps design's §1.2 table, row by row: every cell is
        // written here, so a capability added later fails this test until
        // each principal's answer for it is decided (R16).
        use Cap::*;
        let table: [(&str, &Principal, [bool; 7]); 5] = [
            //                Public Infer  Chat   Transf Ledger AgentS Admin
            ("owner", &owner, [true, true, true, true, false, true, true]),
            (
                "device",
                &device,
                [true, true, true, true, false, false, false],
            ),
            (
                "agent",
                &agent,
                [true, true, false, false, true, true, false],
            ),
            (
                "client",
                &client,
                [true, true, false, false, false, false, false],
            ),
            (
                "internal",
                &internal,
                [true, false, false, false, false, false, false],
            ),
        ];
        for (who, p, row) in table {
            for (cap, want) in [Public, Inference, Chat, Transfer, Ledger, AgentSelf, Admin]
                .into_iter()
                .zip(row)
            {
                // The toggle widens nothing for a key: it is about anonymous.
                assert_eq!(p.holds(cap, &closed), want, "{who} / {cap:?}");
                assert_eq!(p.holds(cap, &open), want, "{who} / {cap:?}, toggle off");
            }
        }
    }

    #[test]
    fn a_device_names_itself_without_its_prefix() {
        let device = Principal::from_key(&key(5, "device:phone", ApiKeyKind::Device, "d", true));
        assert_eq!(device.describe(), "a device key ('phone')");
        assert_eq!(
            Refusal::forbidden(Cap::Admin, &device).message,
            "this route needs admin; the request presented a device key ('phone')"
        );
        // The transfers API's own code (device transfers design §9.4).
        let client = Principal::from_key(&key(1, "laptop", ApiKeyKind::Key, "c", true));
        let r = Refusal::forbidden(Cap::Transfer, &client);
        assert_eq!((r.status.as_u16(), r.code), (403, "transfer_device_only"));
        assert!(
            r.message.ends_with("a client API key ('laptop')"),
            "{}",
            r.message
        );
    }

    #[test]
    fn a_refusal_names_the_capability_and_what_was_presented() {
        let agent = Principal::from_key(&key(2, "agent:board", ApiKeyKind::Agent, "a", true));
        let r = Refusal::forbidden(Cap::Admin, &agent);
        assert_eq!(r.status, StatusCode::FORBIDDEN);
        assert_eq!(
            r.message,
            "this route needs admin; the request presented an agent key (agent 'board')"
        );
        assert_eq!(
            Refusal::forbidden(Cap::Admin, &Principal::Anonymous).message,
            "this route needs admin; the request presented no credential"
        );
    }
}
