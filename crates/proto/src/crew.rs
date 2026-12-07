//! Shared Crew / Scaffold collaboration and control-plane wire types.
//!
//! Ported from Crew 0.2's `crates/proto/src/collaboration.rs` and aligned with
//! `crates/engine/src/crew_scaffold.rs` so desktop, engine, mobile client, and
//! Edge speak the same JSON shapes without modifying `zeron_proto::Chat`.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::HarnessId;

pub const COLLABORATION_SCHEMA_VERSION: u32 = 2;
pub const CAPABILITY_SESSION_READ: &str = "session.read";
pub const CAPABILITY_SESSION_SYNC_WRITE: &str = "session.sync.write";
pub const CAPABILITY_SESSION_CHAT: &str = "session.chat";
pub const CAPABILITY_SESSION_CONTROL: &str = "session.control";
pub const CAPABILITY_SESSION_ANNOTATE: &str = "session.annotate";
pub const CAPABILITY_SESSION_INVITE: &str = "session.invite";
pub const CAPABILITY_SESSION_FILES: &str = "session.files";
pub const CAPABILITY_SESSION_ENVIRONMENT: &str = "session.environment";

pub type UnknownFields = BTreeMap<String, Value>;

/// Control-plane session metadata and directory endpoints require canonical lowercase UUIDs.
pub fn is_cloud_session_id(chat_id: &str) -> bool {
    chat_id.len() == 36
        && !chat_id.bytes().any(|byte| byte.is_ascii_uppercase())
        && uuid::Uuid::parse_str(chat_id).is_ok()
}

/// Scaffold's id pattern (`^[A-Za-z0-9][A-Za-z0-9._:-]{0,127}$`).
pub fn is_scaffold_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id.bytes().enumerate().all(|(index, byte)| {
            byte.is_ascii_alphanumeric() || (index > 0 && matches!(byte, b'.' | b'_' | b':' | b'-'))
        })
}

/// Parse the immutable Scaffold device identity `comet-scaffold-{sandbox_id}-e{lifecycle_epoch}`.
pub fn parse_scaffold_device_id(device_id: &str) -> Option<(&str, u64)> {
    let target = device_id.strip_prefix("comet-scaffold-")?;
    let (sandbox_id, epoch) = target.rsplit_once("-e")?;
    let epoch = epoch.parse::<u64>().ok().filter(|value| *value >= 1)?;
    (is_scaffold_id(sandbox_id) && device_id == format!("comet-scaffold-{sandbox_id}-e{epoch}"))
        .then_some((sandbox_id, epoch))
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CollaborationScope {
    pub project_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deployment_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(flatten, default)]
    pub unknown: UnknownFields,
}

impl CollaborationScope {
    pub fn new(
        project_id: impl Into<String>,
        deployment_id: Option<String>,
        session_id: Option<String>,
    ) -> Self {
        Self {
            project_id: project_id.into(),
            deployment_id,
            session_id,
            unknown: UnknownFields::new(),
        }
    }
}

/// Immutable provenance for an extinct imported execution epoch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OriginalEpochHistory {
    pub sandbox_id: String,
    pub lifecycle_epoch: u64,
    pub coordinator_lifecycle_epoch: u64,
    pub source_device_id: String,
    pub original_status: String,
    pub native_session_id: Option<String>,
    pub source_evidence_sha256: String,
}

/// Index metadata written beside `chats` rows (`crew` field), never proof of authority.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CrewChatMetadata {
    pub owner_subject: String,
    pub scope: CollaborationScope,
    pub session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub environment: Option<SessionEnvironment>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_route: Option<AgentRoute>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original_epoch_history: Option<OriginalEpochHistory>,
}

impl CrewChatMetadata {
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.owner_subject.trim().is_empty()
            || self.owner_subject.len() > 512
            || self.scope.project_id.trim().is_empty()
            || self.session_id.trim().is_empty()
            || self.session_id.len() > 256
            || self.scope.session_id.as_deref() != Some(self.session_id.as_str())
        {
            return Err("Crew identity requires an owner and exact session scope");
        }
        if let Some(environment) = &self.environment
            && (environment.owner_principal != self.owner_subject || environment.scope != self.scope)
        {
            return Err("Crew environment identity differs from chat identity");
        }
        if let Some(route) = &self.agent_route {
            route.validate()?;
        }
        if let Some(history) = &self.original_epoch_history
            && (history.sandbox_id.is_empty()
                || history.source_device_id.is_empty()
                || history.lifecycle_epoch == 0
                || history.coordinator_lifecycle_epoch < history.lifecycle_epoch
                || !matches!(history.original_status.as_str(), "stopped" | "failed")
                || history
                    .native_session_id
                    .as_deref()
                    .is_some_and(str::is_empty)
                || history.source_evidence_sha256.len() != 64
                || !history
                    .source_evidence_sha256
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)))
        {
            return Err("Original epoch history requires its exact inventoried source evidence");
        }
        Ok(())
    }
}

/// Directory route only; opening still uses authenticated session-room access.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CrewSessionLink {
    pub project_id: String,
    pub session_id: String,
    pub deployment_id: Option<String>,
}

impl CrewSessionLink {
    pub fn parse_deep_link(value: &str, scheme: &str) -> Option<Self> {
        let path = value.strip_prefix(scheme)?.strip_prefix("://session/")?;
        if path.contains('#') {
            return None;
        }
        let (path, deployment_id) = match path.split_once('?') {
            Some((path, query)) => {
                let encoded = query.strip_prefix("deploymentId=")?;
                if encoded.contains('&') || encoded.contains('?') {
                    return None;
                }
                (path, Some(Self::decode_identifier(encoded)?))
            }
            None => (path, None),
        };
        let (project_id, session_id) = path.split_once('/')?;
        if session_id.contains('/') {
            return None;
        }
        Some(Self {
            project_id: Self::decode_identifier(project_id)?,
            session_id: uuid::Uuid::parse_str(session_id).ok()?.to_string(),
            deployment_id,
        })
    }

    fn decode_identifier(encoded: &str) -> Option<String> {
        let decoded = percent_decode_utf8(encoded)?;
        (!decoded.trim().is_empty() && decoded.len() <= 256 && !decoded.contains('\0'))
            .then_some(decoded)
    }
}

fn percent_decode_utf8(encoded: &str) -> Option<String> {
    let bytes = encoded.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hi = hex_nibble(*bytes.get(i + 1)?)?;
            let lo = hex_nibble(*bytes.get(i + 2)?)?;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// Route hints only: the installed client must authenticate and attach before
/// accepting the room or its authority. No grant or credential travels in a URL.
#[derive(Debug, Clone, PartialEq)]
pub struct ScaffoldSessionLink {
    pub scope: CollaborationScope,
    pub sandbox_id: String,
}

impl ScaffoldSessionLink {
    pub fn parse_deep_link(value: &str, scheme: &str) -> Option<Self> {
        let path = value.strip_prefix(scheme)?.strip_prefix("://scaffold/")?;
        let mut parts = path.split('/');
        let segments = [parts.next()?, parts.next()?, parts.next()?, parts.next()?];
        if parts.next().is_some()
            || !segments.iter().all(|value| {
                !value.is_empty()
                    && value.len() <= 256
                    && value
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
            })
        {
            return None;
        }
        Some(Self {
            scope: CollaborationScope {
                project_id: segments[0].into(),
                deployment_id: Some(segments[1].into()),
                session_id: Some(segments[2].into()),
                unknown: UnknownFields::new(),
            },
            sandbox_id: segments[3].into(),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AgentProvider {
    OpenAi,
    Anthropic,
    Antigravity,
}

impl AgentProvider {
    /// The provider prefix of this build's OMP model ids.
    pub fn omp_prefix(self) -> &'static str {
        match self {
            Self::OpenAi => "openai",
            Self::Anthropic => "anthropic",
            Self::Antigravity => "google-antigravity",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AgentRoutingMode {
    Automatic,
    Pinned,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentRouteFallback {
    Disabled,
}

/// Credential-free inference intent (`account_id` is an opaque Agent Auth account key).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentRoute {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harness: Option<HarnessId>,
    pub provider: AgentProvider,
    pub model: String,
    pub fallback: AgentRouteFallback,
    pub routing_mode: AgentRoutingMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<String>,
}

impl AgentRoute {
    pub fn automatic(provider: AgentProvider, model: impl Into<String>) -> Self {
        Self {
            harness: None,
            provider,
            model: model.into(),
            fallback: AgentRouteFallback::Disabled,
            routing_mode: AgentRoutingMode::Automatic,
            account_id: None,
        }
    }

    pub fn pinned(
        provider: AgentProvider,
        model: impl Into<String>,
        account_id: impl Into<String>,
    ) -> Self {
        Self {
            harness: None,
            provider,
            model: model.into(),
            fallback: AgentRouteFallback::Disabled,
            routing_mode: AgentRoutingMode::Pinned,
            account_id: Some(account_id.into()),
        }
    }

    /// Resolve an OMP provider-qualified model (`anthropic/…`, `openai/…`,
    /// `openai-codex/…`, `google-antigravity/…`).
    pub fn from_omp_model(selected: &str) -> Option<Self> {
        let selected = selected.trim();
        let (prefix, model) = selected.split_once('/')?;
        if model.is_empty() || model.contains('/') {
            return None;
        }
        let provider = match prefix.to_ascii_lowercase().as_str() {
            "anthropic" => AgentProvider::Anthropic,
            "openai" | "openai-codex" => AgentProvider::OpenAi,
            "google-antigravity" => AgentProvider::Antigravity,
            _ => return None,
        };
        let mut route = Self::automatic(provider, model);
        if provider == AgentProvider::Antigravity {
            route.harness = Some(HarnessId::Omp);
        }
        Some(route)
    }

    pub fn omp_model(&self) -> String {
        format!("{}/{}", self.provider.omp_prefix(), self.model)
    }

    pub fn harness(&self) -> HarnessId {
        self.harness.clone().unwrap_or(if self.provider == AgentProvider::Antigravity {
            HarnessId::Antigravity
        } else {
            HarnessId::Omp
        })
    }

    pub fn execution_model(&self) -> String {
        if matches!(
            self.harness(),
            HarnessId::Antigravity | HarnessId::ClaudeCode | HarnessId::Codex
        ) {
            self.model.clone()
        } else {
            self.omp_model()
        }
    }

    pub fn from_harness_model(harness: &HarnessId, model: &str) -> Option<Self> {
        let model = model.trim();
        match harness {
            HarnessId::Antigravity => {
                let model = model.strip_prefix("antigravity/").unwrap_or(model).trim();
                (!model.is_empty() && !model.contains('/'))
                    .then(|| Self::automatic(AgentProvider::Antigravity, model))
            }
            HarnessId::ClaudeCode => {
                (!model.is_empty()
                    && !model.contains('/')
                    && model.to_ascii_lowercase().starts_with("claude-"))
                .then(|| Self {
                    harness: Some(HarnessId::ClaudeCode),
                    ..Self::automatic(AgentProvider::Anthropic, model)
                })
            }
            HarnessId::Codex => {
                (!model.is_empty()
                    && !model.contains('/')
                    && model.to_ascii_lowercase().starts_with("gpt-"))
                .then(|| Self {
                    harness: Some(HarnessId::Codex),
                    ..Self::automatic(AgentProvider::OpenAi, model)
                })
            }
            HarnessId::Omp => Self::from_omp_model(model),
            _ => None,
        }
    }

    /// The route for a Cloud or sandbox chat (Claude Code, Codex, Antigravity, and non-Google OMP).
    pub fn for_chat(harness: &HarnessId, model: &str, account: Option<&str>) -> Option<Self> {
        let mut route = Self::from_harness_model(harness, model)?;
        if matches!(harness, HarnessId::Omp) && route.provider == AgentProvider::Antigravity {
            return None;
        }
        if let Some(account) = account
            .map(str::trim)
            .filter(|account| !account.is_empty() && !account.eq_ignore_ascii_case("auto"))
        {
            route.routing_mode = AgentRoutingMode::Pinned;
            route.account_id = Some(account.to_owned());
        }
        route.validate().ok()?;
        Some(route)
    }

    pub fn validate(&self) -> Result<(), &'static str> {
        let valid_harness = matches!(
            (&self.harness, self.provider),
            (None, _)
                | (Some(HarnessId::Omp), AgentProvider::Antigravity)
                | (Some(HarnessId::Antigravity), AgentProvider::Antigravity)
                | (Some(HarnessId::ClaudeCode), AgentProvider::Anthropic)
                | (Some(HarnessId::Codex), AgentProvider::OpenAi)
        );
        if !valid_harness {
            return Err("agent route harness does not match provider");
        }
        if self.model.trim().is_empty() {
            return Err("agent route model is required");
        }
        if self.harness() != HarnessId::Omp && self.model.contains('/') {
            return Err("native agent route model must not be provider-qualified");
        }
        match (self.routing_mode, self.account_id.as_deref()) {
            (AgentRoutingMode::Automatic, None) => Ok(()),
            (AgentRoutingMode::Automatic, Some(_)) => {
                Err("automatic agent route cannot select an account")
            }
            (AgentRoutingMode::Pinned, Some(account_id)) if !account_id.trim().is_empty() => Ok(()),
            (AgentRoutingMode::Pinned, _) => Err("pinned agent route requires an account id"),
        }
    }
}

/// Lifecycle reported by Scaffold's code-sandbox API.
/// Intentionally has no catch-all variant so unknown statuses fail decoding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScaffoldLifecycle {
    Creating,
    RestoringSnapshot,
    Starting,
    Ready,
    AgentRunning,
    Paused,
    Resuming,
    Stopped,
    Failed,
}

impl ScaffoldLifecycle {
    pub fn attachable(self) -> bool {
        matches!(
            self,
            Self::Creating
                | Self::RestoringSnapshot
                | Self::Starting
                | Self::Resuming
                | Self::Ready
                | Self::AgentRunning
        )
    }

    pub fn terminal(self) -> bool {
        matches!(self, Self::Stopped | Self::Failed)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScaffoldDatabaseEnvironment {
    #[default]
    Local,
    StagingSnapshot,
    ProductionSnapshot,
}

impl ScaffoldDatabaseEnvironment {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::StagingSnapshot => "staging_snapshot",
            Self::ProductionSnapshot => "production_snapshot",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ScaffoldEnvironmentLinks {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub web: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opencode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tilt: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub health: Option<String>,
    #[serde(flatten, default)]
    pub unknown: UnknownFields,
}

/// Inner fields of `Scaffold` intentionally keep Crew's snake_case names
/// (`sandbox_id`, `lifecycle`, `lifecycle_epoch`) because `edge/src/crew/registry-scope.ts`
/// validates them verbatim.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum SessionEnvironmentSource {
    Local,
    Scaffold {
        sandbox_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        region: Option<String>,
        lifecycle: ScaffoldLifecycle,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        lifecycle_epoch: Option<u64>,
        #[serde(default)]
        links: Box<ScaffoldEnvironmentLinks>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionEnvironment {
    pub source: SessionEnvironmentSource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Control-plane verified owner email on API responses; verified subject when published in registry rows.
    pub owner_principal: String,
    pub scope: CollaborationScope,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_activity_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub database_environment: Option<ScaffoldDatabaseEnvironment>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_route: Option<AgentRoute>,
    #[serde(flatten, default)]
    pub unknown: UnknownFields,
    /// What its chat says of its last failed start or resume (`lifecycleError`):
    /// why, and the way on. Shown locally only.
    #[serde(skip)]
    pub failure: Option<String>,
}

impl SessionEnvironment {
    pub fn sandbox(&self) -> Result<(&str, ScaffoldLifecycle, Option<u64>), &'static str> {
        match &self.source {
            SessionEnvironmentSource::Scaffold {
                sandbox_id,
                lifecycle,
                lifecycle_epoch,
                ..
            } => Ok((sandbox_id, *lifecycle, *lifecycle_epoch)),
            SessionEnvironmentSource::Local => Err("a local environment has no sandbox"),
        }
    }

    pub fn region(&self) -> Option<&str> {
        match &self.source {
            SessionEnvironmentSource::Scaffold { region, .. } => region.as_deref(),
            SessionEnvironmentSource::Local => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScaffoldEnvironmentSnapshot {
    #[serde(default)]
    pub environments: Vec<SessionEnvironment>,
    pub refreshed_at: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "operation", rename_all = "camelCase")]
pub enum ScaffoldEnvironmentControl {
    Inspect {
        sandbox_id: String,
        scope: CollaborationScope,
    },
    Create {
        scope: CollaborationScope,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source_ref: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        region: Option<String>,
        #[serde(default)]
        database_environment: ScaffoldDatabaseEnvironment,
        #[serde(rename = "agentRoute")]
        agent_route: AgentRoute,
    },
    Pause {
        sandbox_id: String,
        scope: CollaborationScope,
    },
    Resume {
        sandbox_id: String,
        scope: CollaborationScope,
    },
    Start {
        sandbox_id: String,
        scope: CollaborationScope,
        #[serde(rename = "expectedLifecycleEpoch")]
        expected_lifecycle_epoch: u64,
    },
    Stop {
        sandbox_id: String,
        scope: CollaborationScope,
    },
    Attach {
        sandbox_id: String,
        scope: CollaborationScope,
    },
    UpdateAgentRoute {
        #[serde(rename = "sandboxId")]
        sandbox_id: String,
        scope: CollaborationScope,
        #[serde(rename = "agentRoute")]
        agent_route: AgentRoute,
    },
    HandoffOmpSession {
        #[serde(rename = "sandboxId")]
        sandbox_id: String,
        scope: CollaborationScope,
        #[serde(rename = "nativeSessionId")]
        native_session_id: String,
        cwd: String,
        #[serde(default, rename = "sessionOnly")]
        session_only: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionRoomProjection {
    pub project_id: String,
    pub deployment_id: String,
    pub session_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScaffoldControlGrant {
    pub id: String,
    pub expires_at: i64,
    pub capabilities: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScaffoldEnvironmentControlResult {
    pub environment: SessionEnvironment,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preparation_generation: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attached_device_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub room_projection: Option<SessionRoomProjection>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub control_grant: Option<ScaffoldControlGrant>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handoff_native_session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handoff_cwd: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_session_and_scaffold_deep_links_strictly() {
        let id = "8b3ca06e-1fe0-4b72-bbe3-7bc7ec760baf";
        for scheme in ["crew-zgx-canary", "comet-staging", "comet"] {
            let link = CrewSessionLink::parse_deep_link(
                &format!("{scheme}://session/ashler%2Dstaging/{id}?deploymentId=ashler-staging"),
                scheme,
            )
            .unwrap();
            assert_eq!(link.project_id, "ashler-staging");
            assert_eq!(link.session_id, id);
            assert_eq!(link.deployment_id.as_deref(), Some("ashler-staging"));

            let sbx = ScaffoldSessionLink::parse_deep_link(
                &format!("{scheme}://scaffold/ashler-staging/ashler-staging/{id}/sbx-1"),
                scheme,
            )
            .unwrap();
            assert_eq!(sbx.scope.project_id, "ashler-staging");
            assert_eq!(sbx.scope.deployment_id.as_deref(), Some("ashler-staging"));
            assert_eq!(sbx.scope.session_id.as_deref(), Some(id));
            assert_eq!(sbx.sandbox_id, "sbx-1");

            assert!(CrewSessionLink::parse_deep_link(
                &format!("{scheme}://session/project/{id}?token=secret"),
                scheme,
            )
            .is_none());
            assert!(CrewSessionLink::parse_deep_link(
                &format!("{scheme}://session/project/{id}#frag"),
                scheme,
            )
            .is_none());
        }
    }

    #[test]
    fn serializes_scaffold_source_and_controls_with_exact_wire_keys() {
        let env = SessionEnvironment {
            source: SessionEnvironmentSource::Scaffold {
                sandbox_id: "sbx-1".into(),
                region: Some("harness".into()),
                lifecycle: ScaffoldLifecycle::Ready,
                lifecycle_epoch: Some(2),
                links: Default::default(),
            },
            name: Some("Box".into()),
            owner_principal: "owner".into(),
            scope: CollaborationScope::new("proj", Some("dep".into()), Some("sess".into())),
            source_ref: None,
            last_activity_at: None,
            database_environment: Some(ScaffoldDatabaseEnvironment::StagingSnapshot),
            agent_route: None,
            unknown: UnknownFields::new(),
            failure: Some("ignored".into()),
        };
        let encoded = serde_json::to_value(&env).unwrap();
        assert_eq!(encoded["source"]["kind"], "scaffold");
        assert_eq!(encoded["source"]["sandbox_id"], "sbx-1");
        assert_eq!(encoded["source"]["lifecycle_epoch"], 2);
        assert_eq!(encoded["databaseEnvironment"], "staging_snapshot");
        assert!(encoded.get("failure").is_none());

        let control: ScaffoldEnvironmentControl = serde_json::from_value(json!({
            "operation": "create",
            "scope": { "projectId": "p", "deploymentId": "d", "sessionId": "s" },
            "database_environment": "staging_snapshot",
            "agentRoute": { "provider": "anthropic", "model": "claude-opus-5", "fallback": "disabled", "routingMode": "automatic" }
        }))
        .unwrap();
        assert!(matches!(
            control,
            ScaffoldEnvironmentControl::Create {
                database_environment: ScaffoldDatabaseEnvironment::StagingSnapshot,
                ..
            }
        ));

        let start: ScaffoldEnvironmentControl = serde_json::from_value(json!({
            "operation": "start",
            "sandbox_id": "sbx-1",
            "scope": { "projectId": "p", "deploymentId": "d", "sessionId": "s" },
            "expectedLifecycleEpoch": 7
        }))
        .unwrap();
        assert!(matches!(
            start,
            ScaffoldEnvironmentControl::Start {
                expected_lifecycle_epoch: 7,
                ..
            }
        ));
    }

    #[test]
    fn agent_route_validates_harnesses_and_models() {
        let antigravity = AgentRoute::from_harness_model(&HarnessId::Antigravity, "gemini-3-pro").unwrap();
        assert_eq!(antigravity.harness(), HarnessId::Antigravity);
        assert_eq!(antigravity.execution_model(), "gemini-3-pro");

        let omp_codex = AgentRoute::from_harness_model(&HarnessId::Omp, "openai-codex/gpt-6.2-sol").unwrap();
        assert_eq!(omp_codex.harness(), HarnessId::Omp);
        assert_eq!(omp_codex.execution_model(), "openai/gpt-6.2-sol");

        let antigravity_chat = AgentRoute::for_chat(&HarnessId::Antigravity, "gemini-pro-orchestrator-neon", None).unwrap();
        assert_eq!(antigravity_chat.harness(), HarnessId::Antigravity);
        assert_eq!(antigravity_chat.execution_model(), "gemini-pro-orchestrator-neon");
        assert!(AgentRoute::for_chat(&HarnessId::Omp, "google-antigravity/gemini-3-pro", None).is_none());
        assert!(AgentRoute::from_harness_model(&HarnessId::Cursor, "claude-opus-5").is_none());

        for auto in ["auto", " AUTO ", "", "   "] {
            let route = AgentRoute::for_chat(&HarnessId::Codex, "gpt-6.2-sol", Some(auto)).unwrap();
            assert_eq!(route.routing_mode, AgentRoutingMode::Automatic, "value {auto:?}");
            assert_eq!(route.account_id, None, "value {auto:?}");
        }
    }
}
