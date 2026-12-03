//! Edge auth — `/auth/exchange`, `/auth/orgs`, `/auth/refresh`
//! (edge/src/auth-routes.ts), plus the per-client bearer provider.
//!
//! Two live modes, mirroring the engine:
//! - WorkOS: paste-code exchange → access/refresh pair; a refresh scoped to an
//!   organization adds the `org_id` claim the registry room requires.
//! - Dev (`AUTH_MODE=dev` edge): the bearer IS `userId@orgId`.
//!
//! WorkOS refresh tokens are single-use: [`TokenProvider`] single-flights every
//! refresh (a cold launch's N room dials used to race N refreshes with the
//! same token — one won, the rest dialed with a dead token and sat in
//! backoff), and reports the rotated pair to the platform.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use zeron_sync::scaffold_auth::AccessToken;

use crate::config::AuthTokens;
use crate::error::{ClientError, Result};
use crate::events::{ClientEvent, EventPump};
use crate::lock;

/// Refresh this long before `exp` (legacy AppConfig: 60s early margin).
pub const EARLY_REFRESH_SECS: i64 = 60;

/// Production endpoints (edge/wrangler.jsonc). Mobile always talks to prod —
/// a stale override once broke sign-in in the worst ghost way.
pub const PRODUCTION_EDGE_URL: &str = "https://edge.zeron.sh";
pub const WORKOS_CLIENT_ID: &str = "client_01KWD0EAKZKD50YCQJNYSRE4BY";
pub const WORKOS_API_BASE: &str = "https://api.workos.com";
/// OAuth redirect: `zeron://callback?code=…&state=…`.
pub const CALLBACK_SCHEME: &str = "zeron";

fn percent_encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            // Bytes, not `&str` slicing: `%` before a multi-byte char would
            // split it (and panic).
            b'%' if i + 3 <= bytes.len() => match std::str::from_utf8(&bytes[i + 1..i + 3])
                .ok()
                .and_then(|hex| u8::from_str_radix(hex, 16).ok())
            {
                Some(b) => {
                    out.push(b);
                    i += 3;
                    continue;
                }
                None => out.push(b'%'),
            },
            b'+' => out.push(b' '),
            b => out.push(b),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// WorkOS AuthKit authorization-code URL (the ASWebAuthenticationSession
/// start URL). `state` is the caller's CSRF nonce.
pub fn workos_authorize_url(state: &str) -> String {
    format!(
        "{WORKOS_API_BASE}/user_management/authorize?response_type=code&client_id={}&redirect_uri={}&provider=authkit&state={}",
        percent_encode(WORKOS_CLIENT_ID),
        percent_encode(&format!("{CALLBACK_SCHEME}://callback")),
        percent_encode(state),
    )
}

/// The `code` + `state` of an OAuth callback URL, or the provider's error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthCallback {
    Code {
        code: String,
        state: Option<String>,
    },
    Error {
        error: String,
        description: Option<String>,
    },
}

pub fn parse_auth_callback(url: &str) -> Option<AuthCallback> {
    let query = url.split_once('?')?.1;
    let query = query.split('#').next().unwrap_or(query);
    let mut params = std::collections::HashMap::new();
    for pair in query.split('&') {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        params.insert(percent_decode(key), percent_decode(value));
    }
    if let Some(error) = params.remove("error") {
        return Some(AuthCallback::Error {
            error,
            description: params.remove("error_description"),
        });
    }
    let code = params.remove("code").filter(|c| !c.is_empty())?;
    Some(AuthCallback::Code {
        code,
        state: params.remove("state"),
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthUser {
    pub id: String,
    #[serde(default)]
    pub email: Option<String>,
    #[serde(default)]
    pub first_name: Option<String>,
    #[serde(default)]
    pub last_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthOrg {
    pub id: String,
    pub organization_id: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthExchange {
    pub user: AuthUser,
    pub tokens: AuthTokens,
}

pub(crate) fn http() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            // Redirects can replay refresh tokens and exchange codes in POST bodies.
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(30))
            .build()
            .expect("reqwest client")
    })
}

fn endpoint(edge_url: &str, path: &str) -> String {
    format!("{}/{path}", edge_url.trim_end_matches('/'))
}

async fn check(response: reqwest::Response) -> Result<reqwest::Response> {
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }
    let body = response.text().await.unwrap_or_default();
    // Timeouts and rate limits are transient, not a rejected credential
    // (an Auth error signs the user out).
    let transient = matches!(
        status,
        reqwest::StatusCode::REQUEST_TIMEOUT | reqwest::StatusCode::TOO_MANY_REQUESTS
    );
    if status.is_client_error() && !transient {
        Err(ClientError::Auth(format!("{status}: {body}")))
    } else {
        Err(ClientError::Network(format!("{status}: {body}")))
    }
}

fn net(err: reqwest::Error) -> ClientError {
    ClientError::Network(err.to_string())
}

/// WorkOS paste-code exchange.
pub async fn exchange_code(edge_url: &str, code: &str) -> Result<AuthExchange> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Reply {
        user: AuthUser,
        access_token: String,
        refresh_token: String,
    }
    let url = endpoint(edge_url, "auth/exchange");
    let code = code.trim().to_owned();
    crate::runtime::run(async move {
        let response = http()
            .post(url)
            .json(&serde_json::json!({ "code": code }))
            .send()
            .await
            .map_err(net)?;
        let reply: Reply = check(response).await?.json().await.map_err(net)?;
        Ok(AuthExchange {
            user: reply.user,
            tokens: AuthTokens {
                access_token: reply.access_token,
                refresh_token: reply.refresh_token,
            },
        })
    })
    .await
}

/// Organizations the (unscoped) access token's user belongs to.
pub async fn list_orgs(edge_url: &str, access_token: &str) -> Result<Vec<AuthOrg>> {
    #[derive(Deserialize)]
    struct Reply {
        orgs: Vec<AuthOrg>,
    }
    let url = endpoint(edge_url, "auth/orgs");
    let token = access_token.to_owned();
    crate::runtime::run(async move {
        let response = http()
            .get(url)
            .bearer_auth(token)
            .send()
            .await
            .map_err(net)?;
        let reply: Reply = check(response).await?.json().await.map_err(net)?;
        Ok(reply.orgs)
    })
    .await
}

/// Rotate the pair; `organization_id` re-scopes the access token to an org
/// (the org picker's "select" step).
pub async fn refresh(
    edge_url: &str,
    refresh_token: &str,
    organization_id: Option<&str>,
) -> Result<AuthTokens> {
    let url = endpoint(edge_url, "auth/refresh");
    let mut body = serde_json::json!({ "refreshToken": refresh_token });
    if let Some(org) = organization_id {
        body["organizationId"] = serde_json::Value::String(org.to_owned());
    }
    crate::runtime::run(async move {
        let response = http().post(url).json(&body).send().await.map_err(net)?;
        check(response).await?.json().await.map_err(net)
    })
    .await
}

/// Decode a JWT's `exp` claim (seconds). `None` for anything unparseable.
pub fn jwt_expiry(jwt: &str) -> Option<i64> {
    let mut segments = jwt.split('.');
    let (_, payload, _) = (segments.next()?, segments.next()?, segments.next()?);
    let bytes = base64url_decode(payload)?;
    let claims: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    claims.get("exp")?.as_f64().map(|exp| exp as i64)
}

/// Expired (or inside the early-refresh margin). Unparseable tokens read as
/// NOT expired — the server is the arbiter.
pub fn jwt_expired(jwt: &str, now_secs: i64) -> bool {
    jwt_expiry(jwt).is_some_and(|exp| now_secs > exp - EARLY_REFRESH_SECS)
}

fn base64url_decode(input: &str) -> Option<Vec<u8>> {
    fn value(c: u8) -> Option<u32> {
        Some(match c {
            b'A'..=b'Z' => (c - b'A') as u32,
            b'a'..=b'z' => (c - b'a' + 26) as u32,
            b'0'..=b'9' => (c - b'0' + 52) as u32,
            b'-' | b'+' => 62,
            b'_' | b'/' => 63,
            _ => return None,
        })
    }
    let mut out = Vec::with_capacity(input.len() * 3 / 4);
    let mut buffer = 0u32;
    let mut bits = 0u32;
    for &c in input.as_bytes() {
        if c == b'=' {
            break;
        }
        buffer = (buffer << 6) | value(c)?;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buffer >> bits) as u8);
            buffer &= (1 << bits) - 1;
        }
    }
    Some(out)
}

enum Mode {
    Demo,
    Scaffold {
        auth: zeron_sync::scaffold_auth::ScaffoldAuth,
        session: zeron_sync::scaffold_auth::ScaffoldSession,
    },
    Dev {
        bearer: String,
    },
    WorkOs {
        edge_url: String,
        org_id: String,
        tokens: Arc<Mutex<WorkOsTokens>>,
        refresh_gate: Arc<tokio::sync::Mutex<()>>,
    },
}

struct WorkOsTokens {
    pair: AuthTokens,
    generation: u64,
    invalidated: bool,
}

impl WorkOsTokens {
    fn lease(&self) -> AccessToken {
        AccessToken {
            value: self.pair.access_token.clone(),
            generation: self.generation,
        }
    }

    fn replace(&mut self, pair: AuthTokens) {
        self.pair = pair;
        self.generation += 1;
        self.invalidated = false;
    }
}

/// Per-client bearer source: dev bearer, or a WorkOS access token refreshed
/// (single-flight) when inside the early-refresh margin.
pub(crate) struct TokenProvider {
    mode: Mode,
    events: Arc<EventPump>,
    expired: Arc<AtomicBool>,
}

impl TokenProvider {
    pub(crate) fn new(
        credentials: &crate::config::Credentials,
        edge_url: &str,
        events: Arc<EventPump>,
    ) -> Result<Self> {
        use crate::config::Credentials;
        let mode = match credentials {
            Credentials::Demo(_) => Mode::Demo,
            Credentials::Scaffold {
                user_id,
                org_id,
                control_origin,
                session_json,
            } => {
                use zeron_sync::scaffold_auth::{
                    ScaffoldAuth, ScaffoldConfig, ScaffoldSession, normalized_origin,
                };
                let session: ScaffoldSession = serde_json::from_str(session_json)
                    .map_err(|_| ClientError::Auth("Invalid Crew credential".into()))?;
                if session.device.is_some()
                    || session.identity.user_id != *user_id
                    || session.identity.project_scope != *org_id
                    || session.identity.deployment_id.is_none()
                    || session.edge_origin
                        != normalized_origin(edge_url).map_err(scaffold_error)?
                    || session.resource
                        != normalized_origin(control_origin).map_err(scaffold_error)?
                {
                    return Err(ClientError::Auth(
                        "Crew credential scope does not match this profile".into(),
                    ));
                }
                let mut config = ScaffoldConfig::new(
                    control_origin.clone(),
                    edge_url.to_owned(),
                    org_id.clone(),
                );
                config.deployment_id = session.identity.deployment_id.clone();
                let auth = ScaffoldAuth::new(config).map_err(scaffold_error)?;
                Mode::Scaffold { auth, session }
            }
            Credentials::Dev { user_id, org_id } => Mode::Dev {
                bearer: if org_id.is_empty() {
                    user_id.clone()
                } else {
                    format!("{user_id}@{org_id}")
                },
            },
            Credentials::WorkOs { org_id, tokens, .. } => Mode::WorkOs {
                edge_url: edge_url.to_owned(),
                org_id: org_id.clone(),
                tokens: Arc::new(Mutex::new(WorkOsTokens {
                    pair: tokens.clone(),
                    generation: 0,
                    invalidated: false,
                })),
                refresh_gate: Arc::new(tokio::sync::Mutex::new(())),
            },
        };
        Ok(Self {
            mode,
            events,
            expired: Arc::new(AtomicBool::new(false)),
        })
    }

    /// Replace the pair (the platform re-signed-in or restored newer tokens).
    pub(crate) fn update_tokens(&self, next: AuthTokens) {
        if let Mode::WorkOs { tokens, .. } = &self.mode {
            lock(tokens).replace(next);
            self.expired.store(false, Ordering::Release);
        }
    }

    pub(crate) fn invalidate(&self, generation: u64) {
        match &self.mode {
            Mode::Scaffold { auth, .. } => auth.invalidate(generation),
            Mode::WorkOs { tokens, .. } => {
                let mut tokens = lock(tokens);
                if tokens.generation == generation {
                    tokens.invalidated = true;
                }
            }
            Mode::Dev { .. } | Mode::Demo => {}
        }
    }

    pub(crate) async fn bearer(&self) -> Result<String> {
        Ok(self.access_token().await?.value)
    }

    /// Current bearer, refreshing first when the access token is (nearly)
    /// expired. Network failures fall back to the stale token — the server
    /// rejects and the caller's backoff retries through here.
    pub(crate) async fn access_token(&self) -> Result<AccessToken> {
        match &self.mode {
            Mode::Demo => Err(ClientError::Auth(
                "demo mode has no edge credentials".into(),
            )),
            Mode::Dev { bearer } => Ok(AccessToken {
                value: bearer.clone(),
                generation: 0,
            }),
            Mode::Scaffold { auth, session } => {
                match auth.verify_credential(session).await.map_err(scaffold_error) {
                    Ok(verified) => {
                        self.expired.store(false, Ordering::Release);
                        Ok(verified)
                    }
                    Err(ClientError::Auth(reason)) => {
                        if !self.expired.swap(true, Ordering::AcqRel) {
                            self.events.ordered(ClientEvent::AuthExpired {
                                reason: reason.clone(),
                            });
                        }
                        Err(ClientError::Auth(reason))
                    }
                    Err(error) => Err(error),
                }
            }
            Mode::WorkOs {
                edge_url,
                org_id,
                tokens,
                refresh_gate,
            } => {
                {
                    let current = lock(tokens);
                    if self.expired.load(Ordering::Acquire) {
                        return Err(ClientError::Auth("session expired".into()));
                    }
                    if !current.invalidated
                        && !jwt_expired(&current.pair.access_token, chrono::Utc::now().timestamp())
                    {
                        return Ok(current.lease());
                    }
                }
                // The refresh runs as its own task that stores the rotated
                // pair itself: callers wrap this in timeouts, and dropping a
                // refresh mid-flight (after the server rotated the refresh
                // token) would strand us on a spent one — then sign-out.
                let task = refresh_task(
                    edge_url.clone(),
                    org_id.clone(),
                    tokens.clone(),
                    refresh_gate.clone(),
                    self.events.clone(),
                    self.expired.clone(),
                );
                match crate::runtime::shared().spawn(task).await {
                    Ok(result) => result,
                    Err(err) => Err(ClientError::Auth(format!("token refresh aborted: {err}"))),
                }
            }
        }
    }
}

/// Single-flight refresh (the gate is held for the whole exchange) that
/// persists its own result.
async fn refresh_task(
    edge_url: String,
    org_id: String,
    tokens: Arc<Mutex<WorkOsTokens>>,
    gate: Arc<tokio::sync::Mutex<()>>,
    events: Arc<EventPump>,
    expired: Arc<AtomicBool>,
) -> Result<AccessToken> {
    let _gate = gate.lock_owned().await;
    // Joined an in-flight refresh: it already rotated the pair.
    let (current, generation) = {
        let current = lock(&tokens);
        if expired.load(Ordering::Acquire) {
            return Err(ClientError::Auth("session expired".into()));
        }
        if !current.invalidated
            && !jwt_expired(&current.pair.access_token, chrono::Utc::now().timestamp())
        {
            return Ok(current.lease());
        }
        (current.pair.clone(), current.generation)
    };
    let result = refresh(&edge_url, &current.refresh_token, Some(&org_id)).await;
    let mut tokens = lock(&tokens);
    // A platform replacement wins over any old refresh result or rejection.
    if tokens.generation != generation {
        if expired.load(Ordering::Acquire) {
            return Err(ClientError::Auth("session expired".into()));
        }
        return Ok(tokens.lease());
    }
    match result {
        Ok(next) => {
            tokens.replace(next);
            events.ordered(ClientEvent::AuthRefreshed(tokens.pair.clone()));
            Ok(tokens.lease())
        }
        Err(ClientError::Auth(reason)) => {
            if !expired.swap(true, Ordering::AcqRel) {
                events.ordered(ClientEvent::AuthExpired {
                    reason: reason.clone(),
                });
            }
            Err(ClientError::Auth(reason))
        }
        Err(err) => {
            tracing::warn!(error = %err, "token refresh failed; using the stale access token");
            Ok(tokens.lease())
        }
    }
}

pub fn scaffold_error(error: zeron_sync::scaffold_auth::AuthError) -> ClientError {
    use zeron_sync::scaffold_auth::AuthError;
    match error {
        AuthError::Unavailable { message, .. } => ClientError::Network(message),
        other => ClientError::Auth(other.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn crew_bearers_coalesce_and_transient_failures_do_not_expire_credentials() {
        use std::sync::atomic::{AtomicU16, AtomicUsize};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use zeron_sync::scaffold_auth::{ScaffoldIdentity, ScaffoldSession, DEFAULT_OAUTH_SCOPES};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let resource = origin.clone();
        let status = Arc::new(AtomicU16::new(200));
        let calls = Arc::new(AtomicUsize::new(0));
        let (server_status, server_calls) = (status.clone(), calls.clone());
        let server = tokio::spawn(async move {
            loop {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut request = vec![0; 8192];
                let size = socket.read(&mut request).await.unwrap();
                let request = String::from_utf8_lossy(&request[..size]);
                assert!(request.to_ascii_lowercase().contains("authorization: bearer sc_rc_secret"));
                server_calls.fetch_add(1, Ordering::SeqCst);
                let body = if request.starts_with("GET /auth/session ") {
                    serde_json::json!({"userId":"owner", "email":"owner@example.com", "projectScope":"project", "deploymentId":"deployment", "credential":"scaffold", "capabilities":[]})
                } else {
                    assert!(request.starts_with("GET /api/code-sandboxes/auth/session "));
                    serde_json::json!({"ok":true, "resource":resource, "actor":{"sub":"owner", "auth":"iap"}, "scopes":DEFAULT_OAUTH_SCOPES.split_whitespace().collect::<Vec<_>>()})
                }.to_string();
                socket.write_all(format!("HTTP/1.1 {} Test\r\nContent-Type: application/json\r\nContent-Length: {}\r\nRetry-After: 120\r\nConnection: close\r\n\r\n{body}", server_status.load(Ordering::SeqCst), body.len()).as_bytes()).await.unwrap();
            }
        });
        let session = ScaffoldSession {
            access_token: "sc_rc_secret".into(),
            resource: origin.clone(),
            edge_origin: origin.clone(),
            identity: ScaffoldIdentity {
                user_id: "owner".into(),
                email: "owner@example.com".into(),
                name: None,
                project_scope: "project".into(),
                deployment_id: Some("deployment".into()),
                capabilities: vec![],
            },
            device: None,
        };
        let credentials = crate::config::Credentials::Scaffold {
            user_id: "owner".into(),
            org_id: "project".into(),
            control_origin: origin.clone(),
            session_json: serde_json::to_string(&session).unwrap(),
        };
        let events = EventPump::new(Arc::new(crate::events::NullListener));
        let tokens = TokenProvider::new(&credentials, &origin, events).unwrap();
        let results = futures::future::join_all((0..16).map(|_| tokens.access_token())).await;
        assert!(results.iter().all(|result| result.as_ref().is_ok_and(|token| token.value == "sc_rc_secret")));
        let first = tokens.access_token().await.unwrap();
        assert_eq!(first.value, "sc_rc_secret");
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        status.store(429, Ordering::SeqCst);
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(24 * 60 * 60)).await;
        tokio::time::resume();
        assert_eq!(tokens.access_token().await.unwrap().generation, first.generation);
        assert_eq!(calls.load(Ordering::SeqCst), 2, "warm verification never time-expires");
        tokens.invalidate(first.generation);
        tokens.invalidate(first.generation);
        let results = futures::future::join_all((0..16).map(|_| tokens.access_token())).await;
        assert!(results.iter().all(|result| matches!(result, Err(ClientError::Network(_)))));
        assert!(!tokens.expired.load(Ordering::Acquire));
        assert_eq!(calls.load(Ordering::SeqCst), 3);
        status.store(200, Ordering::SeqCst);
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(120)).await;
        tokio::time::resume();
        let renewed = tokens.access_token().await.unwrap();
        assert_eq!(renewed.value, "sc_rc_secret");
        assert_ne!(renewed.generation, first.generation);
        tokens.invalidate(first.generation);
        assert_eq!(tokens.access_token().await.unwrap().generation, renewed.generation);
        assert_eq!(calls.load(Ordering::SeqCst), 5);
        status.store(403, Ordering::SeqCst);
        tokens.invalidate(renewed.generation);
        assert!(matches!(tokens.access_token().await, Err(ClientError::Auth(_))));
        assert!(tokens.expired.load(Ordering::Acquire));
        assert!(matches!(tokens.access_token().await, Err(ClientError::Auth(_))));
        assert_eq!(calls.load(Ordering::SeqCst), 6);
        server.abort();
    }

    #[test]
    fn percent_decode_handles_edges() {
        assert_eq!(percent_decode("a%20b"), "a b");
        assert_eq!(percent_decode("end%41"), "endA");
        assert_eq!(percent_decode("%aé"), "%aé");
        assert_eq!(percent_decode("%"), "%");
    }

    #[test]
    fn authorize_url_and_callback_round_trip() {
        let url = workos_authorize_url("s t&1");
        assert!(
            url.starts_with("https://api.workos.com/user_management/authorize?response_type=code")
        );
        assert!(url.contains("redirect_uri=zeron%3A%2F%2Fcallback"));
        assert!(url.contains("state=s%20t%261"));
        assert_eq!(
            parse_auth_callback("zeron://callback?code=abc&state=s%20t%261"),
            Some(AuthCallback::Code {
                code: "abc".into(),
                state: Some("s t&1".into())
            })
        );
        assert!(matches!(
            parse_auth_callback("zeron://callback?error=access_denied"),
            Some(AuthCallback::Error { .. })
        ));
        assert_eq!(parse_auth_callback("zeron://callback"), None);
    }

    /// A raw HTTP/1.1 responder: counts requests, answers each with `reply`.
    async fn serve_http(
        status: u16,
        body: &'static str,
    ) -> (String, Arc<std::sync::atomic::AtomicUsize>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = hits.clone();
        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    return;
                };
                let counter = counter.clone();
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 8192];
                    let _ = socket.read(&mut buf).await;
                    counter.fetch_add(1, Ordering::SeqCst);
                    // Slow enough that concurrent callers overlap.
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    let response = format!(
                        "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = socket.write_all(response.as_bytes()).await;
                });
            }
        });
        (url, hits)
    }

    struct Collect(Mutex<Vec<ClientEvent>>);

    impl crate::events::ClientListener for Collect {
        fn on_event(&self, event: ClientEvent) {
            lock(&self.0).push(event);
        }
    }

    fn expired_jwt() -> String {
        // {"alg":"none"}.{"exp":1000}.sig — long expired.
        "eyJhbGciOiJub25lIn0.eyJleHAiOjEwMDB9.c2ln".to_owned()
    }

    fn provider(edge: &str) -> (TokenProvider, Arc<Collect>) {
        let collect = Arc::new(Collect(Mutex::new(Vec::new())));
        let events = EventPump::new(collect.clone());
        events.start(tokio_util::sync::CancellationToken::new());
        let credentials = crate::config::Credentials::WorkOs {
            user_id: "u".into(),
            org_id: "org_1".into(),
            tokens: AuthTokens {
                access_token: expired_jwt(),
                refresh_token: "r1".into(),
            },
        };
        (TokenProvider::new(&credentials, edge, events).unwrap(), collect)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn refresh_credentials_never_follow_cross_origin_redirects() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        async fn request(socket: &mut tokio::net::TcpStream) -> String {
            let mut bytes = Vec::new();
            loop {
                let mut chunk = [0u8; 1024];
                let count = socket.read(&mut chunk).await.unwrap();
                assert_ne!(count, 0, "request ended before its body");
                bytes.extend_from_slice(&chunk[..count]);
                if let Some(end) = bytes.windows(4).position(|part| part == b"\r\n\r\n") {
                    let headers = String::from_utf8_lossy(&bytes[..end]);
                    let length: usize = headers
                        .lines()
                        .find_map(|line| {
                            let (name, value) = line.split_once(':')?;
                            name.eq_ignore_ascii_case("content-length")
                                .then(|| value.trim().parse().unwrap())
                        })
                        .unwrap();
                    if bytes.len() >= end + 4 + length {
                        return String::from_utf8(bytes).unwrap();
                    }
                }
            }
        }

        for status in [307, 308] {
            let origin = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let destination = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let edge = format!("http://{}", origin.local_addr().unwrap());
            let location = format!("http://{}/capture", destination.local_addr().unwrap());
            let source = tokio::spawn(async move {
                let (mut socket, _) = origin.accept().await.unwrap();
                let received = request(&mut socket).await;
                assert!(received.starts_with("POST /auth/refresh HTTP/1.1\r\n"));
                assert!(received.contains(r#""refreshToken":"r1""#));
                socket.write_all(format!(
                    "HTTP/1.1 {status} Redirect\r\nLocation: {location}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                ).as_bytes()).await.unwrap();
            });
            let captured = Arc::new(Mutex::new(None));
            let capture = captured.clone();
            let sink = tokio::spawn(async move {
                let (mut socket, _) = destination.accept().await.unwrap();
                *lock(&capture) = Some(request(&mut socket).await);
                socket.write_all(b"HTTP/1.1 503 Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await.unwrap();
            });
            let (tokens, _) = provider(&edge);
            let result = tokens.access_token().await;
            source.await.unwrap();
            sink.abort();
            assert!(lock(&captured).is_none(), "HTTP {status} forwarded refresh credentials to another origin");
            assert_eq!(result.unwrap().value, expired_jwt());
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn refresh_is_single_flight_and_reported() {
        let (edge, hits) =
            serve_http(200, r#"{"accessToken":"fresh-access","refreshToken":"r2"}"#).await;
        let (tokens, events) = provider(&edge);
        let tokens = Arc::new(tokens);
        let calls = (0..8).map(|_| {
            let tokens = tokens.clone();
            tokio::spawn(async move { tokens.access_token().await })
        });
        for call in futures::future::join_all(calls).await {
            assert_eq!(call.unwrap().unwrap().value, "fresh-access");
        }
        // The fresh token has no parseable exp → treated valid: one refresh.
        assert_eq!(hits.load(Ordering::SeqCst), 1, "single-flight refresh");
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(lock(&events.0).iter().any(|e| matches!(
            e,
            ClientEvent::AuthRefreshed(t) if t.refresh_token == "r2"
        )));
        let first = tokens.access_token().await.unwrap();
        tokens.invalidate(first.generation);
        let renewed = tokens.access_token().await.unwrap();
        assert_ne!(renewed.generation, first.generation);
        assert_eq!(hits.load(Ordering::SeqCst), 2, "rejection forces refresh without JWT expiry");
        tokens.invalidate(first.generation);
        assert_eq!(tokens.access_token().await.unwrap().generation, renewed.generation);
        assert_eq!(hits.load(Ordering::SeqCst), 2, "stale rejection cannot refresh newer tokens");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn platform_replacement_fences_pending_refresh_results() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        for status in [200, 401] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let edge = format!("http://{}", listener.local_addr().unwrap());
            let (requested, request_seen) = tokio::sync::oneshot::channel();
            let (release, released) = tokio::sync::oneshot::channel();
            let server = tokio::spawn(async move {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut request = [0; 8192];
                socket.read(&mut request).await.unwrap();
                requested.send(()).unwrap();
                released.await.unwrap();
                let body = r#"{"accessToken":"old-refresh","refreshToken":"r2"}"#;
                socket.write_all(format!(
                    "HTTP/1.1 {status} Test\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()
                ).as_bytes()).await.unwrap();
            });
            let (tokens, events) = provider(&edge);
            let tokens = Arc::new(tokens);
            let pending = {
                let tokens = tokens.clone();
                tokio::spawn(async move { tokens.access_token().await })
            };
            tokio::time::timeout(Duration::from_secs(5), request_seen).await.unwrap().unwrap();
            tokens.update_tokens(AuthTokens {
                access_token: "replacement".into(),
                refresh_token: "replacement-refresh".into(),
            });
            let replacement = tokens.access_token().await.unwrap();
            release.send(()).unwrap();
            let completed = pending.await.unwrap().unwrap();
            assert_eq!(completed.value, replacement.value);
            assert_eq!(completed.generation, replacement.generation);
            assert!(!tokens.expired.load(Ordering::Acquire));
            server.await.unwrap();
            tokio::time::sleep(Duration::from_millis(100)).await;
            assert!(!lock(&events.0).iter().any(|event| matches!(
                event, ClientEvent::AuthExpired { .. } | ClientEvent::AuthRefreshed(_)
            )));
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn rejected_refresh_expires_the_session_once() {
        let (edge, _hits) = serve_http(401, r#"{"error":"invalid_grant"}"#).await;
        let (tokens, events) = provider(&edge);
        assert!(matches!(tokens.access_token().await, Err(ClientError::Auth(_))));
        assert!(matches!(tokens.access_token().await, Err(ClientError::Auth(_))));
        tokio::time::sleep(Duration::from_millis(100)).await;
        let expired = lock(&events.0)
            .iter()
            .filter(|e| matches!(e, ClientEvent::AuthExpired { .. }))
            .count();
        assert_eq!(expired, 1);
        // New tokens from the platform revive it.
        tokens.update_tokens(AuthTokens {
            access_token: "x.y.z".into(),
            refresh_token: "r9".into(),
        });
        assert_eq!(tokens.access_token().await.unwrap().value, "x.y.z");
    }

    #[tokio::test]
    async fn dev_bearer_is_user_at_org() {
        let events = EventPump::new(Arc::new(crate::events::NullListener));
        let credentials = crate::config::Credentials::Dev {
            user_id: "wing".into(),
            org_id: "acme".into(),
        };
        let tokens = TokenProvider::new(&credentials, "http://unused", events).unwrap();
        assert_eq!(tokens.access_token().await.unwrap().value, "wing@acme");
    }

    #[test]
    fn crew_credentials_cannot_retarget_an_open_profile() {
        use zeron_sync::scaffold_auth::{ScaffoldIdentity, ScaffoldSession};
        let session = ScaffoldSession {
            access_token: "opaque-user-bearer".into(),
            identity: ScaffoldIdentity {
                user_id: "owner".into(),
                email: "owner@example.com".into(),
                name: None,
                project_scope: "project".into(),
                deployment_id: Some("staging".into()),
                capabilities: vec![],
            },
            resource: "https://control.example".into(),
            edge_origin: "https://canary.example".into(),
            device: None,
        };
        let credentials = crate::config::Credentials::Scaffold {
            user_id: "another-user".into(),
            org_id: "project".into(),
            control_origin: session.resource.clone(),
            session_json: serde_json::to_string(&session).unwrap(),
        };
        let events = EventPump::new(Arc::new(crate::events::NullListener));
        assert!(matches!(TokenProvider::new(&credentials, &session.edge_origin, events), Err(ClientError::Auth(_))));
        assert!(!format!("{credentials:?}").contains("opaque-user-bearer"));
    }

    #[test]
    fn jwt_expiry_reads_the_exp_claim() {
        // {"alg":"none"}.{"exp":1000}.sig
        let jwt = "eyJhbGciOiJub25lIn0.eyJleHAiOjEwMDB9.c2ln";
        assert_eq!(jwt_expiry(jwt), Some(1000));
        assert!(jwt_expired(jwt, 1000 - EARLY_REFRESH_SECS + 1));
        assert!(!jwt_expired(jwt, 900));
        assert!(!jwt_expired("not-a-jwt", i64::MAX));
    }
}
