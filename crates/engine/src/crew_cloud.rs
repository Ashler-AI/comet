//! Crew: Scaffold sandboxes behind upstream's Cloud RPCs
//! (docs/crew/zgx-thin-port.md, "Scaffold sandboxes", piece 3), so zgx's own
//! Cloud row ("Work in") creates and attaches Crew's sandboxes with no new
//! Luau. A signed-in Scaffold desktop's engine answers:
//!
//! - `CloudStatus`: `{state: ready, available, deviceId: "cloud"}`, available
//!   only with a sandbox region (`crew-runtime.json` `sandboxRegion`): the
//!   Cloud row's agents and models are then OMP's own (`rpc.rs`
//!   `answer_for_cloud`);
//! - `ListGithubRepos`: Ashler-AI/ashler-platform alone; `ListCloudBranches`:
//!   the deployment's default;
//! - `CloudSessions`: this region's sandboxes as Platform lists them now;
//! - a Cloud chat (`cloud_chat_host`): its sandbox created in that region
//!   for the chat (its session id is the chat id), the chat's row published on
//!   the sandbox's host (`comet-scaffold-{sandbox}-e{epoch}`, no project,
//!   `/workspace/ashler-platform`, OMP), and the host attached in the
//!   background;
//! - wake, sleep, delete, sizes, reach and billing: refused, with a sentence.
//!
//! Create and Attach are durable commands ([`ledger`]): claimed before they
//! are sent, settled once. One whose outcome never came is reconciled by
//! observation only: a lost Create is looked for by its session id and never
//! sent again; a lost Attach is probed, never minted or launched again. A
//! 4xx is a rejection; anything else leaves the outcome unknown.
//!
//! A sandbox's chat row carries Crew's `crew` metadata, the binding the Edge
//! admits the host by (`edge/src/crew/registry-scope.ts`): the row's device
//! is the host and `crew.environment` names its sandbox and epoch. It's
//! written with no project: the host can't see this device's projects, and
//! the Edge refuses a host whose chat names another device's.
//!
//! [`guard_scaffold_target`] keeps a forwarded call from reaching a sandbox
//! host unless the Edge lets it through (one refused relay frame ends the
//! whole device link): Crew's `guard_scaffold_target`, on the Edge's list as
//! this branch has it.

#[path = "crew_controller.rs"]
mod controller;
#[path = "crew_ledger.rs"]
mod ledger;
#[path = "crew_scaffold.rs"]
pub(crate) mod scaffold;

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use zeron_harness::CancellationToken;
use zeron_proto::{ChatConfig, CloudSession, CloudSessions, CloudState, CloudStatus, Device, GithubRepo, HarnessId, RepoRef};
use zeron_rpc::{RpcError, RpcReply, TokenSource, methods};

use crate::auth::{Auth, ScaffoldScope};
use crate::workspace_host::WorkspaceHost;
use ledger::{Ledger, LedgerError};
use scaffold::{
    AgentRoute, Attachment, CreateOptions, EdgeDeviceJoinGrantClient, Lifecycle, SandboxHosts, ScaffoldClient,
    ScaffoldError, SessionEnvironment, device_id_for, parse_device_id,
};

/// The agents a sandbox's chat runs: Claude Code, Codex, Antigravity, and OMP.
/// Each runs on Agent Auth, through the host's device token
/// (crew_sandbox::inference_allowed).
pub(crate) const HARNESSES: &[HarnessId] = &[
    HarnessId::ClaudeCode,
    HarnessId::Codex,
    HarnessId::Omp,
    HarnessId::Antigravity,
];
/// The Cloud device the Cloud row is picked as (`CloudStatus.deviceId`).
const CLOUD_DEVICE: &str = zeron_proto::CLOUD_ACCOUNTS_DEVICE;
/// The deployment's default branch: what every sandbox starts from.
const DEFAULT_BRANCH: &str = "master";
const RECONCILE_INTERVAL: Duration = Duration::from_secs(30);
const RECONCILE_STEP: Duration = Duration::from_secs(30);
/// An attach waits for its sandbox's runtime as long as Platform says it's
/// starting; this bounds it all the same.
const ATTACH_DEADLINE: Duration = Duration::from_secs(10 * 60);
/// How often sends may wake one sandbox: its offline host answers every
/// nudge 404 while its resume and enrollment run.
const WAKE_GAP: Duration = Duration::from_secs(30);

pub(crate) fn controller_status_reply(
    principal_id: &str,
    project_id: &str,
    deployment_id: Option<&str>,
    role: &str,
) -> Result<RpcReply, RpcError> {
    controller::status_reply(principal_id, project_id, deployment_id, role)
}

fn refused(sentence: impl Into<String>) -> RpcError {
    RpcError::Failed(sentence.into())
}

fn failed(error: impl std::fmt::Display) -> RpcError {
    RpcError::Failed(error.to_string())
}

/// A sandbox host's device (`comet-scaffold-{sandbox}-e{epoch}`).
pub(crate) fn is_sandbox_host(device_id: &str) -> bool {
    parse_device_id(device_id).is_some()
}

/// Whether `host` is the sandbox host `chat`'s published environment names,
/// and that sandbox failed or stopped. Crew can't restart one (this port
/// sends no Start), so the host never claims its device again: a wake for
/// it is settled, not retried (`doc_host_delivery`'s seam), where every
/// nudge would answer 404 for as long as its message waits.
pub(crate) fn sandbox_retired(workspace: &WorkspaceHost, chat: &str, host: &str) -> bool {
    if !is_sandbox_host(host) {
        return false;
    }
    let Some(metadata) = workspace.crew_chat_metadata(chat) else { return false };
    let Some(environment) = serde_json::from_value::<Metadata>(metadata).ok().and_then(|metadata| metadata.environment) else {
        return false;
    };
    match environment.sandbox() {
        Ok((sandbox, lifecycle, Some(epoch))) => lifecycle.terminal() && device_id_for(sandbox, epoch) == host,
        _ => false,
    }
}

/// Crew's chat metadata (`zeron_proto::CrewChatMetadata`), the row's `crew`
/// field.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Metadata {
    owner_subject: String,
    scope: ScaffoldScope,
    session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    environment: Option<SessionEnvironment>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    agent_route: Option<AgentRoute>,
}

/// A command's settled outcome in the ledger.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Outcome {
    /// `confirmed` or `rejected`.
    status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    environment: Option<SessionEnvironment>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    attachment: Option<Attachment>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

/// Who controls: the verified subject and email, in the verified project and
/// deployment.
#[derive(Debug, Clone)]
struct Controller {
    subject: String,
    email: String,
    project: String,
    deployment: String,
}

impl Controller {
    fn scope(&self, session: &str) -> ScaffoldScope {
        ScaffoldScope {
            project_id: self.project.clone(),
            deployment_id: Some(self.deployment.clone()),
            session_id: Some(session.to_owned()),
        }
    }
}

/// The Crew adapter behind the Cloud RPCs: a signed-in Scaffold desktop's.
pub struct CrewCloud {
    inner: Arc<Inner>,
}

/// Where the controller comes from: the engine's verified sign-in.
enum Identity {
    Auth(Auth),
    #[cfg(test)]
    Fixed(Controller),
}

struct Inner {
    identity: Identity,
    workspace: WorkspaceHost,
    hosts: SandboxHosts,
    /// `crew-runtime.json`'s `sandboxRegion`: the region this engine creates
    /// in, whose Edge is its own. A sandbox Platform says syncs through this
    /// Edge is this engine's whatever its region (`on_this_edge`). None:
    /// nothing is created or listed.
    region: Option<String>,
    /// `crew-runtime.json`'s `deploymentId`, when it names one.
    deployment: Option<String>,
    ledger: Ledger,
    /// Claims are serialized (Crew's control gate).
    gate: tokio::sync::Mutex<()>,
    /// Attaches running in this process, by command id.
    attaching: Mutex<HashSet<String>>,
    /// When a send last woke each sandbox, by sandbox id (`WAKE_GAP`).
    waking: Mutex<HashMap<String, std::time::Instant>>,
    /// Managed inference coordinator for validating `crewAccountId` against target provider.
    crew_inference: OnceLock<Arc<crate::crew_inference::CrewInference>>,
    stop: CancellationToken,
}

impl Drop for Inner {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}

impl CrewCloud {
    /// The adapter for a desktop on a Scaffold authority's synced profile;
    /// none for a sandbox host or without an authority.
    pub fn install(
        config: &crate::EngineConfig,
        auth: &Auth,
        tokens: Arc<dyn TokenSource>,
        workspace: WorkspaceHost,
        store_root: &Path,
    ) -> Option<Arc<Self>> {
        let scaffold = config.scaffold.as_ref()?;
        if auth.device_mode() || config.device.is_some() {
            return None;
        }
        let built = (|| -> Result<Self, String> {
            let client = ScaffoldClient::new(&scaffold.control_origin, &scaffold.project_scope, tokens.clone())
                .map_err(|error| error.to_string())?;
            let grants = EdgeDeviceJoinGrantClient::new(&config.edge_url, tokens).map_err(|error| error.to_string())?;
            let hosts = SandboxHosts::new(client, &config.edge_url, Arc::new(grants)).map_err(|error| error.to_string())?;
            let ledger = Ledger::open(store_root).map_err(|error| error.to_string())?;
            Ok(Self::from_parts(
                Identity::Auth(auth.clone()),
                workspace,
                hosts,
                scaffold.sandbox_region.clone(),
                scaffold.deployment_id.clone(),
                ledger,
            ))
        })();
        match built {
            Ok(cloud) => Some(Arc::new(cloud)),
            Err(error) => {
                tracing::warn!(%error, "crew: Scaffold sandboxes unavailable");
                None
            }
        }
    }

    fn from_parts(
        identity: Identity,
        workspace: WorkspaceHost,
        hosts: SandboxHosts,
        region: Option<String>,
        deployment: Option<String>,
        ledger: Ledger,
    ) -> Self {
        Self {
            inner: Arc::new(Inner {
                identity,
                workspace,
                hosts,
                region,
                deployment,
                ledger,
                gate: tokio::sync::Mutex::new(()),
                attaching: Mutex::new(HashSet::new()),
                waking: Mutex::new(HashMap::new()),
                crew_inference: OnceLock::new(),
                stop: CancellationToken::new(),
            }),
        }
    }

    pub(crate) fn set_crew_inference(&self, crew: Arc<crate::crew_inference::CrewInference>) {
        let _ = self.inner.crew_inference.set(crew);
    }

    /// Reconcile and refresh in the background, every 30 s once the registry
    /// has synced: observations only (no create, attach or prompt).
    pub fn start(self: &Arc<Self>) {
        let weak = Arc::downgrade(&self.inner);
        let stop = self.inner.stop.clone();
        tokio::spawn(async move {
            loop {
                let Some(inner) = weak.upgrade() else { return };
                let mut synced = inner.workspace.watch_registry_synced();
                drop(inner);
                tokio::select! {
                    _ = stop.cancelled() => return,
                    ready = synced.wait_for(|synced| *synced) => if ready.is_err() { return },
                }
                let Some(inner) = weak.upgrade() else { return };
                let cloud = Self { inner };
                if let Err(error) = cloud.reconcile_all().await {
                    tracing::debug!(%error, "crew: sandbox observation retained for later");
                }
                drop(cloud);
                tokio::select! {
                    _ = stop.cancelled() => return,
                    _ = tokio::time::sleep(RECONCILE_INTERVAL) => {}
                }
            }
        });
    }

    pub fn shutdown(&self) {
        self.inner.stop.cancel();
    }

    fn controller(&self) -> Result<Controller, RpcError> {
        let auth = match &self.inner.identity {
            Identity::Auth(auth) => auth,
            #[cfg(test)]
            Identity::Fixed(controller) => return Ok(controller.clone()),
        };
        if auth.device_mode() {
            return Err(refused("A sandbox host doesn't control sandboxes."));
        }
        let session = auth
            .verified_scaffold_session()
            .ok_or_else(|| refused("Sign in to Crew to use its sandboxes."))?;
        let scope = auth.verified_scope().ok_or_else(|| refused("Sign in to Crew to use its sandboxes."))?;
        let deployment = scope
            .deployment_id
            .clone()
            .or_else(|| self.inner.deployment.clone())
            .ok_or_else(|| refused("Crew's sandboxes need a deployment (crew-runtime.json's deploymentId)."))?;
        if self.inner.deployment.as_ref().is_some_and(|configured| *configured != deployment) {
            return Err(refused("This Crew sign-in is for another deployment than crew-runtime.json names."));
        }
        Ok(Controller {
            subject: session.identity.user_id,
            email: session.identity.email,
            project: scope.project_id,
            deployment,
        })
    }

    fn status(&self) -> CloudStatus {
        CloudStatus {
            state: CloudState::Ready,
            device_id: Some(CLOUD_DEVICE.into()),
            available: self.inner.region.is_some() && self.controller().is_ok(),
            ..CloudStatus::default()
        }
    }

    fn repo() -> GithubRepo {
        GithubRepo {
            full_name: scaffold::HOST_REPO.into(),
            clone_url: format!("https://github.com/{}.git", scaffold::HOST_REPO),
            default_branch: DEFAULT_BRANCH.into(),
            private: true,
            ..GithubRepo::default()
        }
    }

    /// The Cloud RPCs a Crew engine answers itself; `None` for the rest
    /// (upstream's, unavailable with a Scaffold authority).
    pub(crate) async fn cloud_rpc(&self, method: &str, params: &Value) -> Option<Result<RpcReply, RpcError>> {
        let refusal = match method {
            methods::CLOUD_STATUS | methods::CLOUD_ENABLE => return Some(RpcReply::value(&self.status())),
            methods::CLOUD_SESSIONS => {
                return Some(match self.sessions().await {
                    Ok(sessions) => RpcReply::value(&sessions),
                    Err(error) => Err(error),
                });
            }
            methods::LIST_GITHUB_REPOS => return Some(RpcReply::value(&json!({ "repos": [Self::repo()] }))),
            methods::LIST_CLOUD_BRANCHES => {
                let repo = params.get("repo").and_then(Value::as_str).unwrap_or_default();
                if !repo.eq_ignore_ascii_case(scaffold::HOST_REPO) {
                    return Some(Err(refused(format!("Crew's sandboxes clone {} only.", scaffold::HOST_REPO))));
                }
                let default = RepoRef { name: DEFAULT_BRANCH.into(), current: true, worktree_path: None };
                return Some(RpcReply::value(&[default]));
            }
            // Cloud's Wake (a sleeping machine's line, a wake that failed): the
            // chat's sandbox resumed and its host attached, as a send does.
            methods::CLOUD_SESSION_WAKE => {
                let chat = params.get("chatId").and_then(Value::as_str).unwrap_or_default();
                let woken = self.wake(chat).await.and_then(|environment| {
                    cloud_session(&environment).ok_or_else(|| failed("The woken sandbox has no session."))
                });
                return Some(woken.and_then(|session| RpcReply::value(&session)));
            }
            // (A failed sandbox's alert offers it: the way on, said again.)
            methods::CLOUD_SESSION_RETRY => "Crew's sandboxes can't be restarted from here yet. Start a new chat to try again.",
            methods::CLOUD_SESSION_SLEEP => "Crew's sandboxes can't be put to sleep from here yet.",
            methods::CLOUD_SESSION_DELETE | methods::CLOUD_DELETE => "Crew's sandboxes can't be deleted from here yet.",
            methods::CLOUD_SET_MACHINE => "Crew's sandboxes have one size.",
            methods::CLOUD_SET_REACH | methods::CLOUD_SESSION_SET_REACH => "Crew's sandboxes reach only their own session.",
            methods::CLOUD_USAGE | methods::BILLING_STATUS | methods::BILLING_CHECKOUT | methods::BILLING_PORTAL => {
                "Crew's sandboxes have no credits or billing."
            }
            _ => return None,
        };
        Some(Err(refused(refusal)))
    }

    /// The sandboxes whose hosts sync through this Crew's Edge (`on_this_edge`),
    /// as Platform lists them now, their chat rows refreshed (rows only).
    /// A Crew that creates in no region lists none.
    async fn refresh(&self, controller: &Controller) -> Result<Vec<SessionEnvironment>, RpcError> {
        if self.inner.region.is_none() {
            return Ok(Vec::new());
        }
        let scope = ScaffoldScope {
            project_id: controller.project.clone(),
            deployment_id: Some(controller.deployment.clone()),
            session_id: None,
        };
        let listed = self
            .inner
            .hosts
            .client()
            .list(&scope, &self.inner.stop.child_token())
            .await
            .map_err(|error| refused(words(&error, "Crew couldn't list its sandboxes")))?;
        let ours: Vec<_> = listed
            .into_iter()
            .filter(|environment| self.verify(controller, environment).is_ok())
            .collect();
        for environment in &ours {
            if let Err(error) = self.publish(controller, environment, None, None) {
                tracing::debug!(%error, "crew: a sandbox's chat row wasn't refreshed");
            }
        }
        Ok(ours)
    }

    async fn sessions(&self) -> Result<CloudSessions, RpcError> {
        let controller = self.controller()?;
        let environments = self.refresh(&controller).await?;
        let sessions = environments.iter().filter_map(cloud_session).collect();
        Ok(CloudSessions { sessions, available: true })
    }

    /// This adapter as an owned handle (its state is shared).
    fn handle(&self) -> Arc<Self> {
        Arc::new(Self { inner: self.inner.clone() })
    }

    /// The sandbox `chat`'s row publishes (its Crew metadata), if it is one.
    fn published_environment(&self, chat: &str) -> Option<SessionEnvironment> {
        let metadata = self.inner.workspace.crew_chat_metadata(chat)?;
        serde_json::from_value::<Metadata>(metadata).ok()?.environment
    }

    /// A send to `chat` found its sandbox's host offline (a 404 nudge,
    /// `doc_host_delivery`'s seam): wake it in the background, as Crew main's
    /// send does (#237). A failed or stopped sandbox is left alone (its wake
    /// settles), and a sandbox is woken at most once every `WAKE_GAP`.
    pub(crate) fn wake_for_send(&self, chat: &str) {
        let Some(environment) = self.published_environment(chat) else { return };
        let Ok((sandbox, lifecycle, _)) = environment.sandbox() else { return };
        if lifecycle.terminal() || !self.wake_due(sandbox) {
            return;
        }
        let cloud = self.handle();
        let chat = chat.to_owned();
        tokio::spawn(async move {
            if let Err(error) = cloud.wake(&chat).await {
                tracing::warn!(%chat, %error, "crew: a send's sandbox wasn't woken");
            }
        });
    }

    /// Whether `sandbox` may be woken now (none in the last `WAKE_GAP`), and
    /// that it is.
    fn wake_due(&self, sandbox: &str) -> bool {
        let mut waking = self.inner.waking.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let now = std::time::Instant::now();
        if waking.get(sandbox).is_some_and(|at| now.duration_since(*at) < WAKE_GAP) {
            return false;
        }
        waking.insert(sandbox.to_owned(), now);
        true
    }

    /// Wake `chat`'s sandbox: a paused one is resumed (Crew main #237), its new
    /// epoch's row published so a waiting send goes to that epoch's host, and
    /// that host attached. Platform's harness enrolls a resumed session's Crew
    /// itself (Ashler-AI/ashler-platform#16475): the Attach finds it and reuses
    /// it. A running one is only attached; a failed or stopped one is refused
    /// in its alert's words.
    async fn wake(&self, chat: &str) -> Result<SessionEnvironment, RpcError> {
        let controller = self.controller()?;
        let published = self
            .published_environment(chat)
            .ok_or_else(|| refused("This chat isn't on a Crew sandbox."))?;
        let sandbox = published.sandbox().map_err(failed)?.0.to_owned();
        let cancellation = self.inner.stop.child_token();
        let client = self.inner.hosts.client();
        let current = client
            .inspect(&sandbox, &published.scope, &cancellation)
            .await
            .map_err(|error| refused(words(&error, "Crew couldn't read the sandbox")))?;
        self.verify(&controller, &current).map_err(failed)?;
        let (_, lifecycle, epoch) = current.sandbox().map_err(failed)?;
        if lifecycle.terminal() {
            // (Its row learns it, and its waiting send's wake settles.)
            let _ = self.publish(&controller, &current, None, None);
            return Err(refused(failed_words(current.failure.as_deref())));
        }
        let current = if lifecycle == Lifecycle::Paused {
            let resumed = client
                .resume(&sandbox, &published.scope, &cancellation)
                .await
                .map_err(|error| refused(words(&error, "Crew couldn't resume the sandbox")))?;
            self.verify(&controller, &resumed).map_err(failed)?;
            let (resumed_id, _, resumed_epoch) = resumed.sandbox().map_err(failed)?;
            if resumed_id != sandbox || resumed.owner_principal != current.owner_principal || resumed_epoch < epoch {
                return Err(failed("The sandbox answered as another while it resumed."));
            }
            tracing::info!(%chat, %sandbox, epoch = ?resumed_epoch, "crew: a paused sandbox was resumed");
            resumed
        } else {
            current
        };
        self.publish(&controller, &current, None, None)?;
        self.handle().spawn_attach(current.clone(), None);
        Ok(current)
    }

    /// `cloud_chat_host`, for a Cloud chat: its sandbox (created, or the one
    /// it already has), its row on the sandbox's host, and that host
    /// attached in the background. The host's device and the chat's folder.
    pub(crate) async fn chat_host(
        self: &Arc<Self>,
        chat_id: &str,
        branch: Option<&str>,
        config: Option<&ChatConfig>,
    ) -> Result<(String, String), RpcError> {
        if !zeron_rpc::caller().is_local() {
            return Err(refused("Only this computer's app starts Crew sandboxes."));
        }
        let controller = self.controller()?;
        let region = self
            .inner
            .region
            .clone()
            .ok_or_else(|| refused("No sandbox region is set for this Crew (crew-runtime.json's sandboxRegion)."))?;
        if branch.is_some_and(|branch| branch != DEFAULT_BRANCH) {
            return Err(refused(format!("Crew's sandboxes start from {DEFAULT_BRANCH}.")));
        }
        if uuid::Uuid::parse_str(chat_id).map(|id| id.hyphenated().to_string()).ok().as_deref() != Some(chat_id) {
            return Err(RpcError::BadParams("a sandbox's chat id is a lowercase UUID".into()));
        }
        if !self.inner.workspace.registry_synced() {
            return Err(refused("Crew is still syncing. Try again in a moment."));
        }
        if let Some(chat) = self.inner.workspace.chat(chat_id).map_err(failed)? {
            // Made already (a retried create): the same chat on the same host.
            if is_sandbox_host(&chat.device_id) {
                return Ok((chat.device_id, chat.cwd.unwrap_or_else(|| scaffold::HOST_CWD.into())));
            }
            return Err(refused("This chat already runs on another device."));
        }
        let route = match config {
            Some(config) => match config.model.as_deref() {
                Some(model) => {
                    let mut account = crate::crew_inference::account_choice(&config.model_options);
                    if account.is_some()
                        && let Some(crew) = self.inner.crew_inference.get()
                        && let Some(provider) =
                            zeron_harness::crew_inference::Provider::for_model(config.harness, model)
                    {
                        account = crew.resolve_account_for_provider(provider, account).await;
                    }
                    AgentRoute::for_chat(&config.harness, model, account.as_deref())
                }
                None => None,
            },
            None => None,
        }
        .ok_or_else(|| refused("Pick a Claude Code, Codex, OMP or Antigravity model for the sandbox."))?;
        let scope = controller.scope(chat_id);
        let environment = self.create(&controller, &scope, &region, &route).await?;
        let (sandbox, _, epoch) = environment.sandbox().map_err(failed)?;
        let device = device_id_for(sandbox, epoch.ok_or_else(|| failed("The sandbox has no lifecycle epoch."))?);
        self.publish(&controller, &environment, Some(&route), None)?;
        self.spawn_attach(environment, Some(route));
        Ok((device, scaffold::HOST_CWD.into()))
    }

    /// Create `scope`'s sandbox, durably: claimed first; sent once; an
    /// unknown outcome observed (listed by its session), never sent again.
    async fn create(
        &self,
        controller: &Controller,
        scope: &ScaffoldScope,
        region: &str,
        route: &AgentRoute,
    ) -> Result<SessionEnvironment, RpcError> {
        let session = scope.session_id.as_deref().unwrap_or_default();
        let id = format!("create:{session}");
        let request = serde_json::to_vec(&json!({
            "principal": controller.subject, "scope": scope, "region": region, "agentRoute": route,
        }))
        .map_err(failed)?;
        let fresh = {
            let _gate = self.inner.gate.lock().await;
            self.inner.ledger.claim(&id, &request).map_err(|error| match error {
                LedgerError::Conflict(_) => refused("This chat's sandbox was asked for with another model or region."),
                error => failed(error),
            })?
        };
        if !fresh {
            return match self.settled(&id)? {
                Some(outcome) => outcome_result(outcome),
                None => match self.reconcile_create(&id, controller, scope).await? {
                    Some(environment) => Ok(environment),
                    None => Err(refused("This chat's sandbox isn't confirmed yet. Crew is looking for it and won't create another.")),
                },
            };
        }
        let options = CreateOptions { region: Some(region), ..CreateOptions::default() };
        let created = self
            .inner
            .hosts
            .client()
            .create(scope, options, route, &self.inner.stop.child_token())
            .await
            .and_then(|environment| self.verify(controller, &environment).map(|()| environment));
        match created {
            Ok(environment) => {
                self.finish(&id, Outcome::confirmed(Some(environment.clone()), None))?;
                Ok(environment)
            }
            Err(error) if error.is_rejection() => {
                let sentence = words(&error, "Crew couldn't start a sandbox");
                self.finish(&id, Outcome::rejected(&sentence))?;
                Err(refused(sentence))
            }
            Err(error) => {
                tracing::warn!(%error, command = %id, "crew: a sandbox create's outcome is unknown; it will be observed, never sent again");
                Err(refused("Crew couldn't confirm the sandbox. It will look for it and won't create another."))
            }
        }
    }

    /// A Create whose outcome never came: its session's sandbox, if Platform
    /// lists one on this Crew's Edge (settled then), else still unknown.
    async fn reconcile_create(&self, id: &str, controller: &Controller, scope: &ScaffoldScope) -> Result<Option<SessionEnvironment>, RpcError> {
        if self.inner.region.is_none() {
            return Err(refused("No sandbox region is set."));
        }
        let mut found = self
            .inner
            .hosts
            .client()
            .list(scope, &self.inner.stop.child_token())
            .await
            .map_err(failed)?
            .into_iter()
            .filter(|environment| environment.scope == *scope);
        let Some(environment) = found.next() else { return Ok(None) };
        if found.next().is_some() {
            return Err(refused("More than one sandbox claims this chat; nothing was changed."));
        }
        if !self.on_this_edge(&environment) {
            self.finish(id, Outcome::rejected("The sandbox syncs through another Edge than this Crew's."))?;
            return Err(refused("The sandbox syncs through another Edge than this Crew's."));
        }
        if let Err(error) = self.verify(controller, &environment) {
            let sentence = words(&error, "The sandbox didn't check out");
            self.finish(id, Outcome::rejected(&sentence))?;
            return Err(refused(sentence));
        }
        self.finish(id, Outcome::confirmed(Some(environment.clone()), None))?;
        Ok(Some(environment))
    }

    /// Platform's answer is this controller's sandbox, on this Crew's Edge.
    fn verify(&self, controller: &Controller, environment: &SessionEnvironment) -> Result<(), ScaffoldError> {
        let session = environment.scope.session_id.as_deref().unwrap_or_default();
        if environment.scope != controller.scope(session) || !environment.owner_principal.eq_ignore_ascii_case(&controller.email) {
            return Err(ScaffoldError::InvalidScope("the sandbox belongs to another owner or deployment".into()));
        }
        if !self.on_this_edge(environment) {
            return Err(ScaffoldError::InvalidScope("the sandbox syncs through another Edge than this Crew's".into()));
        }
        if environment.sandbox()?.2.is_none() {
            return Err(ScaffoldError::InvalidResponse("the sandbox has no lifecycle epoch".into()));
        }
        Ok(())
    }

    /// Whether `environment`'s host syncs through this Crew's Edge, the only one
    /// it can reach: the Edge Platform resolved for the session when it says
    /// (`crewEdgeOrigin`, whatever the region's name), else the region this
    /// Crew creates in, whose Edge is its own.
    fn on_this_edge(&self, environment: &SessionEnvironment) -> bool {
        match environment.crew_edge_origin.as_deref() {
            Some(origin) => self.inner.hosts.is_own_edge(origin),
            None => self.inner.region.is_some() && environment.region() == self.inner.region.as_deref(),
        }
    }

    fn settled(&self, id: &str) -> Result<Option<Outcome>, RpcError> {
        let Some((_, outcome)) = self.inner.ledger.get(id).map_err(failed)? else { return Ok(None) };
        outcome.map(|bytes| serde_json::from_slice(&bytes).map_err(failed)).transpose()
    }

    fn finish(&self, id: &str, outcome: Outcome) -> Result<(), RpcError> {
        let bytes = serde_json::to_vec(&outcome).map_err(failed)?;
        self.inner.ledger.finish(id, &bytes).map_err(failed)
    }

    /// Attach `environment`'s host as a durable command, in the background.
    fn spawn_attach(self: &Arc<Self>, environment: SessionEnvironment, route: Option<AgentRoute>) {
        let Ok((sandbox, _, Some(epoch))) = environment.sandbox() else { return };
        let id = format!("attach:{sandbox}:e{epoch}");
        if !self.inner.attaching.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(id.clone()) {
            return;
        }
        let cloud = self.clone();
        tokio::spawn(async move {
            if let Err(error) = cloud.attach(&id, &environment, route.as_ref()).await {
                tracing::warn!(%error, command = %id, "crew: the sandbox host wasn't attached");
            }
            cloud.inner.attaching.lock().unwrap_or_else(std::sync::PoisonError::into_inner).remove(&id);
        });
    }

    async fn attach(&self, id: &str, environment: &SessionEnvironment, route: Option<&AgentRoute>) -> Result<(), RpcError> {
        let controller = self.controller()?;
        let (sandbox, _, epoch) = environment.sandbox().map_err(failed)?;
        let request = serde_json::to_vec(&json!({
            "principal": controller.subject, "scope": environment.scope, "sandboxId": sandbox, "lifecycleEpoch": epoch,
        }))
        .map_err(failed)?;
        let fresh = {
            let _gate = self.inner.gate.lock().await;
            self.inner.ledger.claim(id, &request).map_err(failed)?
        };
        if !fresh {
            // Sent before (perhaps): only observed now.
            if self.settled(id)?.is_none() {
                self.reconcile_attach(id, &controller, environment).await?;
            }
            return Ok(());
        }
        let cancellation = self.inner.stop.child_token();
        let attached = tokio::time::timeout(ATTACH_DEADLINE, self.inner.hosts.attach(sandbox, &environment.scope, &cancellation)).await;
        match attached {
            Ok(Ok((current, attachment))) => {
                self.finish(id, Outcome::confirmed(Some(current.clone()), Some(attachment.clone())))?;
                tracing::info!(command = %id, device = %attachment.device_id, run = ?attachment.run_id, "crew: the sandbox host is attached");
                self.publish(&controller, &current, route, Some(&attachment)).map(drop)
            }
            Ok(Err(error)) if error.is_rejection() => self.finish(id, Outcome::rejected(&error.to_string())),
            Ok(Err(error)) => Err(failed(format!("unknown outcome, to be observed: {error}"))),
            Err(_) => Err(failed("unknown outcome, to be observed: the attach outlived its deadline")),
        }
    }

    /// An Attach whose outcome never came: settled only by what its host
    /// answers to the probe; a sandbox gone terminal retires it.
    async fn reconcile_attach(&self, id: &str, controller: &Controller, environment: &SessionEnvironment) -> Result<(), RpcError> {
        let (sandbox, _, epoch) = environment.sandbox().map_err(failed)?;
        let cancellation = self.inner.stop.child_token();
        let current = self
            .inner
            .hosts
            .client()
            .inspect(sandbox, &environment.scope, &cancellation)
            .await
            .map_err(failed)?;
        let (_, lifecycle, current_epoch) = current.sandbox().map_err(failed)?;
        if lifecycle.terminal() || current_epoch != epoch {
            return self.finish(id, Outcome::rejected("Retired: the sandbox stopped or moved to another epoch; nothing was sent again."));
        }
        if let Some(attachment) = self.inner.hosts.observe(&current, &cancellation).await.map_err(failed)? {
            self.finish(id, Outcome::confirmed(Some(current.clone()), Some(attachment.clone())))?;
            self.publish(controller, &current, None, Some(&attachment))?;
        }
        Ok(())
    }

    /// Every command still unknown, observed; then this region's sandboxes,
    /// refreshed.
    async fn reconcile_all(&self) -> Result<(), RpcError> {
        let controller = self.controller()?;
        let mut after = String::new();
        loop {
            let batch = self.inner.ledger.pending(&after, 64).map_err(failed)?;
            if batch.is_empty() {
                break;
            }
            for (id, request) in batch {
                after.clone_from(&id);
                if self.inner.attaching.lock().unwrap_or_else(std::sync::PoisonError::into_inner).contains(&id) {
                    continue;
                }
                match tokio::time::timeout(RECONCILE_STEP, self.reconcile(&id, &request, &controller)).await {
                    Ok(Ok(())) => {}
                    Ok(Err(error)) => tracing::debug!(command = %id, %error, "crew: still unconfirmed; nothing sent again"),
                    Err(_) => tracing::debug!(command = %id, "crew: observation timed out; nothing sent again"),
                }
            }
        }
        self.refresh(&controller).await.map(drop)
    }

    async fn reconcile(&self, id: &str, request: &[u8], controller: &Controller) -> Result<(), RpcError> {
        let request: Value = serde_json::from_slice(request).map_err(failed)?;
        if request["principal"].as_str() != Some(controller.subject.as_str()) {
            return Ok(());
        }
        let scope: ScaffoldScope = serde_json::from_value(request["scope"].clone()).map_err(failed)?;
        if id.starts_with("create:") {
            if let Some(environment) = self.reconcile_create(id, controller, &scope).await? {
                self.publish(controller, &environment, serde_json::from_value(request["agentRoute"].clone()).ok().as_ref(), None)?;
            }
            return Ok(());
        }
        let sandbox = request["sandboxId"].as_str().unwrap_or_default();
        let environment = self
            .inner
            .hosts
            .client()
            .inspect(sandbox, &scope, &self.inner.stop.child_token())
            .await
            .map_err(failed)?;
        if environment.sandbox().map_err(failed)?.2 != request["lifecycleEpoch"].as_u64() {
            return self.finish(id, Outcome::rejected("Retired: the sandbox moved to another epoch; nothing was sent again."));
        }
        self.reconcile_attach(id, controller, &environment).await
    }

    /// Publish `environment`'s chat with optional explicit-Start epoch advance
    /// and native-session tombstone reset.
    fn publish(
        &self,
        controller: &Controller,
        environment: &SessionEnvironment,
        route: Option<&AgentRoute>,
        attachment: Option<&Attachment>,
    ) -> Result<bool, RpcError> {
        self.publish_with_options(controller, environment, route, attachment, false, false)
    }

    fn publish_with_options(
        &self,
        controller: &Controller,
        environment: &SessionEnvironment,
        route: Option<&AgentRoute>,
        attachment: Option<&Attachment>,
        explicit_start: bool,
        reset_native: bool,
    ) -> Result<bool, RpcError> {
        let workspace = &self.inner.workspace;
        if !workspace.registry_synced() {
            return Err(refused("Sandbox outcome is durable; its session reference awaits registry synchronization"));
        }
        let session = environment
            .scope
            .session_id
            .clone()
            .ok_or_else(|| failed("The sandbox has no session."))?;
        self.verify(controller, environment).map_err(failed)?;
        let (sandbox, lifecycle, epoch) = environment.sandbox().map_err(failed)?;
        let epoch = epoch.ok_or_else(|| failed("The sandbox has no lifecycle epoch."))?;
        let host = device_id_for(sandbox, epoch);
        if attachment.is_some_and(|attachment| attachment.device_id != host) {
            return Err(failed("The attached host isn't the sandbox's."));
        }
        let scope = controller.scope(&session);
        let existing = workspace.chat(&session).map_err(failed)?;
        if existing.as_ref().is_some_and(|chat| chat.device_id != host && !is_sandbox_host(&chat.device_id)) {
            return Err(refused("This chat runs on another device."));
        }
        let previous_json = workspace.crew_chat_metadata(&session);
        let previous = previous_json
            .clone()
            .map(serde_json::from_value::<Metadata>)
            .transpose()
            .map_err(|_| failed("The chat's Crew metadata isn't Crew's."))?;
        if let Some(previous) = &previous {
            if previous.owner_subject != controller.subject || previous.scope != scope {
                return Err(refused("This chat belongs to another owner or deployment."));
            }
            if let Some(Ok((previous_sandbox, previous_lifecycle, previous_epoch))) = previous.environment.as_ref().map(SessionEnvironment::sandbox) {
                if previous_sandbox != sandbox {
                    return Err(refused("This chat is bound to another sandbox."));
                }
                if previous_epoch.is_some_and(|old| old > epoch)
                    || (!explicit_start && previous_lifecycle.terminal() && !lifecycle.terminal())
                {
                    return Ok(false);
                }
            }
        }
        let route = route
            .cloned()
            .or_else(|| environment.agent_route.clone())
            .or_else(|| previous.as_ref().and_then(|previous| previous.agent_route.clone()));
        let update_config = existing.as_ref().is_none_or(|chat| chat.config.is_none())
            || (!explicit_start && route.as_ref() != previous.as_ref().and_then(|previous| previous.agent_route.as_ref()));
        let mut published = environment.clone();
        // The index's owner is the verified subject (Platform's is an email);
        // activity changes by the minute and is no binding.
        published.owner_principal = controller.subject.clone();
        published.last_activity_at = None;
        let metadata = Metadata {
            owner_subject: controller.subject.clone(),
            scope,
            session_id: session.clone(),
            environment: Some(published),
            agent_route: route.clone(),
        };
        let crew = serde_json::to_value(&metadata).map_err(failed)?;
        let device_missing = !workspace.read_devices().map_err(failed)?.iter().any(|device| device.id == host);
        if !reset_native
            && !device_missing
            && !update_config
            && previous_json.as_ref() == Some(&crew)
            && existing
                .as_ref()
                .is_some_and(|chat| chat.device_id == host && chat.room_gen == Some(2) && chat.cwd.is_some())
        {
            return Ok(false);
        }
        let whole = existing.is_none();
        let mut chat = existing.unwrap_or_else(|| zeron_proto::Chat {
            id: session.clone(),
            device_id: host.clone(),
            title: environment.name.clone(),
            archived: false,
            cwd: Some(scaffold::HOST_CWD.into()),
            branch: None,
            checkout_id: None,
            source_context: None,
            config: None,
            last_message_preview: None,
            last_message_at: None,
            created_at: chrono::Utc::now(),
            harness_session_id: None,
            harness_session_cwd: None,
            harness_session_harness: None,
            space_id: None,
            last_seen_at: None,
            room_gen: Some(2),
            parent_chat_id: None,
            child_kind: None,
            sleep: None,
        });
        chat.device_id = host.clone();
        chat.room_gen = Some(2);
        chat.cwd.get_or_insert_with(|| scaffold::HOST_CWD.into());
        chat.config = match (&route, update_config) {
            (Some(route), true) => Some(chat_config(route, chat.config.take())),
            _ if whole => chat.config.take(),
            _ => None,
        };
        if reset_native {
            chat.harness_session_id = Some(String::new());
            chat.harness_session_cwd = None;
        }
        let device = device_missing.then(|| Device {
            id: host.clone(),
            name: environment.name.clone().unwrap_or_else(|| "Crew sandbox".into()),
            platform: "linux".into(),
            last_seen_at: None,
            created_at: None,
            version: None,
            cursor_sdk_version: None,
            capabilities: vec![zeron_proto::CLOUD_SESSION_CAPABILITY.into()],
        });
        workspace
            .crew_publish_chat_with_reset(&chat, &crew, whole, reset_native, device.as_ref())
            .map_err(failed)?;
        Ok(true)
    }
}

/// A route's chat config: its harness on its model as that harness names
/// it, the pinned account as the chat's `crewAccountId`, full access as
/// Crew's sandboxes run; the rest kept.
fn chat_config(route: &AgentRoute, previous: Option<ChatConfig>) -> ChatConfig {
    let mut config = previous.unwrap_or(ChatConfig {
        harness: route.harness(),
        model: None,
        reasoning: None,
        model_options: Default::default(),
        sandbox: zeron_proto::SandboxLevel::DangerFullAccess,
        access: Default::default(),
        plan: false,
    });
    config.harness = route.harness();
    config.model = Some(route.execution_model());
    config.sandbox = zeron_proto::SandboxLevel::DangerFullAccess;
    match &route.account_id {
        Some(account) => {
            config.model_options.insert("crewAccountId".into(), json!(account));
        }
        None => {
            config.model_options.remove("crewAccountId");
        }
    }
    config
}

impl Outcome {
    fn confirmed(environment: Option<SessionEnvironment>, attachment: Option<Attachment>) -> Self {
        Self { status: "confirmed".into(), environment, attachment, error: None }
    }

    fn rejected(why: &str) -> Self {
        Self { status: "rejected".into(), environment: None, attachment: None, error: Some(why.into()) }
    }
}

fn outcome_result(outcome: Outcome) -> Result<SessionEnvironment, RpcError> {
    match (outcome.status.as_str(), outcome.environment) {
        ("confirmed", Some(environment)) => Ok(environment),
        _ => Err(refused(outcome.error.unwrap_or_else(|| "Crew couldn't start a sandbox.".into()))),
    }
}

/// A sandbox as a Cloud session: its chat on its epoch's host. None for one
/// without a session or an epoch.
fn cloud_session(environment: &SessionEnvironment) -> Option<CloudSession> {
    let (sandbox, lifecycle, epoch) = environment.sandbox().ok()?;
    Some(CloudSession {
        chat_id: environment.scope.session_id.clone()?,
        device_id: device_id_for(sandbox, epoch?),
        space_id: String::new(),
        repo: Some(scaffold::HOST_REPO.into()),
        path: Some(scaffold::HOST_CWD.into()),
        state: cloud_state(lifecycle),
        error: (lifecycle == Lifecycle::Failed).then(|| failed_words(environment.failure.as_deref())),
        created_at: environment.last_activity_at.unwrap_or_default(),
        last_active_at: environment.last_activity_at,
        ..CloudSession::default()
    })
}

/// A sandbox's lifecycle as a Cloud session's state.
fn cloud_state(lifecycle: Lifecycle) -> CloudState {
    match lifecycle {
        Lifecycle::Creating | Lifecycle::RestoringSnapshot => CloudState::Provisioning,
        Lifecycle::Starting | Lifecycle::Resuming => CloudState::Starting,
        Lifecycle::Ready | Lifecycle::AgentRunning => CloudState::Ready,
        Lifecycle::Paused => CloudState::Sleeping,
        Lifecycle::Failed => CloudState::Error,
        Lifecycle::Stopped => CloudState::Off,
    }
}

/// A failed sandbox, as its chat says it (Cloud's alert: "Machine failed"):
/// why and the way on, when Platform recorded why (`lifecycle_failure`;
/// before #21114 it recorded nothing for a launch refused before its runtime
/// ran); otherwise only that it failed, and the way on.
fn failed_words(failure: Option<&str>) -> String {
    failure.map_or_else(|| format!("Its sandbox failed. {}", scaffold::START_ANEW), str::to_owned)
}

/// A refusal in a sentence: Platform's own words when it gave some (its
/// code otherwise), after what was being done.
fn words(error: &ScaffoldError, doing: &str) -> String {
    match error.api_error() {
        Some(api) => {
            let why = api.message.clone().unwrap_or_else(|| api.code.replace('_', " "));
            format!("{doing}: {why} ({}).", api.status)
        }
        None => format!("{doing}: {error}."),
    }
}

/// Crew's `guard_scaffold_target`: whether a call forwarded to `target`, a
/// sandbox host, is one the Edge relays to a session-scoped host
/// (`edge/src/crew/authority.ts` `scopedRpcAllowed`), so a refused frame
/// never ends the device link. Any other target passes.
pub(crate) fn guard_scaffold_target(workspace: &WorkspaceHost, target: &str, method: &str, params: &Value) -> Result<(), RpcError> {
    if !is_sandbox_host(target) {
        return Ok(());
    }
    let session = workspace
        .watch_chats()
        .borrow()
        .iter()
        .find(|chat| chat.device_id == target)
        .map(|chat| chat.id.clone());
    if session.is_some_and(|session| host_rpc_allowed(method, params, &session)) {
        // (What a sandbox host is sent, by name: an Edge refusal ends the link.)
        tracing::debug!(target, method, "crew: a call goes to a sandbox host");
        return Ok(());
    }
    tracing::debug!(target, method, "crew: a call to a sandbox host is refused here");
    Err(RpcError::Failed(format!("{method} is unavailable for this session-scoped Scaffold host")))
}

/// Crew main's `relay_admitted` (#231): whether the Edge relays a command
/// (`RelayCommand`) to `chat`'s host. A sandbox's host takes only its list,
/// which hasn't it: there a command's only road is the chat doc, as an Edge
/// refusal would end the device link with every stream forwarded over it.
/// Any other host keeps the relay.
pub(crate) fn relay_admitted(workspace: &WorkspaceHost, chat: &str) -> bool {
    match workspace.chat(chat) {
        Ok(Some(row)) if is_sandbox_host(&row.device_id) => {
            host_rpc_allowed(methods::RELAY_COMMAND, &json!({ "chatId": chat }), chat)
        }
        _ => true,
    }
}

/// The Edge's list for a host's own session (its `session.*` capabilities
/// being Crew's seven). Crew's own (`QueueCommand`'s typed kinds and the
/// transcript, uploads and annotations), plus what zgx's queue and stop
/// buttons send. Never `RelayCommand` (Crew main #231).
fn host_rpc_allowed(method: &str, params: &Value, session_id: &str) -> bool {
    if params.get("chatId").and_then(Value::as_str) != Some(session_id) {
        return false;
    }
    fn kind(command: Option<&Value>) -> Option<&str> {
        command?.get("kind")?.as_str()
    }
    let typed = |kind: Option<&str>| matches!(kind, Some("run" | "steer" | "interrupt" | "respondInput"));
    match method {
        methods::WATCH_DOC_MESSAGES
        | methods::WATCH_QUEUE
        | methods::FOCUS_CHAT
        | methods::UPLOAD_CHUNK
        | methods::UPLOAD_COMMIT
        | "ListCrewAnnotations"
        | "ApplyCrewAnnotation"
        // The queue: send while a turn runs, and its edits.
        | methods::QUEUE_MESSAGE
        | methods::UPDATE_QUEUED_MESSAGE
        | methods::BEGIN_QUEUED_MESSAGE_EDIT
        | methods::RENEW_QUEUED_MESSAGE_EDIT
        | methods::FINISH_QUEUED_MESSAGE_EDIT
        | methods::MOVE_QUEUED_MESSAGE
        | methods::REMOVE_QUEUED_MESSAGE
        | methods::SEND_QUEUED_MESSAGE_NOW
        | methods::STEER_QUEUED_MESSAGE_NOW
        | methods::STOP_WAITING
        | methods::STOP_BACKGROUND_TASK => true,
        methods::QUEUE_COMMAND => typed(kind(params.get("command"))),
        _ => false,
    }
}

#[cfg(test)]
#[path = "crew_cloud_tests.rs"]
mod tests;
