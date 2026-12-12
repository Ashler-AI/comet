//! Crew: a managed run's launch contract (docs/crew/zgx-thin-port.md, slice 5),
//! ported from Crew's `crates/harness/src/run_context.rs` and the managed-route
//! launch overrides in its Claude and Codex drivers (Ashler-AI/comet).
//!
//! Crew runs Claude Code and Codex on Agent Auth's shared accounts. The engine's
//! Crew run environment (`zeron_engine::crew_inference`) puts a [`ManagedRoute`]
//! in [`zeron_proto::RunRequest::env`]: a loopback relay and an opaque token
//! for it. That map is host-resolved and never serialized, so only the engine
//! sets it. With a route in it, the drivers:
//!
//! - drop every provider credential the child would otherwise inherit
//!   ([`STRIPPED`]) before the run's own environment is applied
//!   ([`crate::apply_run_env`]);
//! - keep Claude Code off its own login: no `apiKeyHelper`, console login
//!   forced, and the relay as `ANTHROPIC_BASE_URL` with the token;
//! - point Codex at a `crew` model provider that reads the token from the
//!   environment and never uses the ChatGPT login, for new and resumed threads;
//! - never attach Codex's realtime voice, which would use the ChatGPT login.
//!
//! A route that doesn't fit its harness stops the launch. Without a route in
//! the map, nothing here changes a launch.
//!
//! A managed engine's model lists are each CLI's own, probed as a managed run
//! would be launched ([`set_managed_discovery`]): nothing here names a model.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::Value;
use zeron_proto::HarnessId;

use crate::HarnessError;
use crate::process::Command;

/// The provider a managed run's route serves (`anthropic` or `openai`). Its
/// presence alone makes a launch managed, valid or not.
pub const ROUTE_ENV: &str = "ZERON_CREW_INFERENCE";
/// The relay's loopback origin (`http://127.0.0.1:<port>`).
pub const URL_ENV: &str = "ZERON_CREW_INFERENCE_URL";
/// The opaque relay token: Codex's `crew` provider reads it (`env_key`).
/// Crew's name for it, kept so managed OMP can follow.
pub const TOKEN_ENV: &str = "COMET_INFERENCE_TOKEN";

/// Inherited variables a managed child never gets: other provider credentials,
/// endpoints and headers, and a nested Crew run's identity (Crew's list).
pub const STRIPPED: &[&str] = &[
    "COMET_SESSION_ID",
    "COMET_IPC_PORT",
    "COMET_SUPERVISION_TOKEN",
    "COMET_INFERENCE_TOKEN",
    "PRIME_AGENT_AUTH_GATEWAY_URL",
    "OMP_AUTH_GATEWAY_URL",
    "OMP_AUTH_GATEWAY_TOKEN",
    "OPENAI_API_KEY",
    "OPENAI_BASE_URL",
    "OPENAI_ORG_ID",
    "OPENAI_PROJECT_ID",
    "CODEX_API_KEY",
    "ANTHROPIC_API_KEY",
    "ANTHROPIC_AUTH_TOKEN",
    "ANTHROPIC_BASE_URL",
    "CLAUDE_CODE_OAUTH_TOKEN",
    "CLAUDE_CODE_API_KEY_HELPER_TTL_MS",
    "ANTHROPIC_CUSTOM_HEADERS",
    "OPENAI_CUSTOM_HEADERS",
    "OMP_AUTH_BROKER_URL",
    "OMP_AUTH_BROKER_TOKEN",
    "OMP_AUTH_BROKER_TOKEN_FILE",
    "GOOGLE_API_KEY",
    "GEMINI_API_KEY",
    "GOOGLE_APPLICATION_CREDENTIALS",
    "AZURE_OPENAI_API_KEY",
    "AZURE_OPENAI_ENDPOINT",
    "AWS_ACCESS_KEY_ID",
    "AWS_SECRET_ACCESS_KEY",
    "AWS_SESSION_TOKEN",
    "AWS_PROFILE",
    "AWS_BEARER_TOKEN_BEDROCK",
    "OPENROUTER_API_KEY",
    "GROQ_API_KEY",
    "MISTRAL_API_KEY",
    "XAI_API_KEY",
    "GOOGLE_GEMINI_BASE_URL",
    "GOOGLE_GENAI_USE_VERTEXAI",
    "AGY_ACP_CCPA_BASE_URL",
    "AGY_ACP_CCPA_PROJECT",
    "AGY_LLM_GATEWAY_URL",
    "AGY_LLM_GATEWAY_API_KEY",
    "AGY_LLM_GATEWAY_HEADERS",
    "AGY_LLM_GATEWAY_MODELS",
    "AGY_LLM_GATEWAY_PROXY_URL",
    "AGY_LLM_GATEWAY_CA_CERT",
    "AGY_ACP_ENABLE_GATEWAY_AUTH",
    "AGY_GATEWAY_URL",
    "AGY_GATEWAY_API_KEY",
    "AGY_GATEWAY_HEADERS",
    "AGY_CA_CERT",
    "GOOGLE_CLOUD_PROJECT",
    "GOOGLE_CLOUD_LOCATION",
    "OMP_GOOGLE_CREDENTIALS",
    "CLOUD_CODE_URL",
    "GEMINI_HOME",
];

/// Which wire a managed route speaks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Provider {
    /// Messages (`/v1/messages`): Claude Code.
    Anthropic,
    /// Responses (`/v1/responses`): Codex.
    Openai,
    /// Cloud Code Private API (`/v1internal:*`): Antigravity.
    Antigravity,
}

impl Provider {
    pub fn as_str(self) -> &'static str {
        match self {
            Provider::Anthropic => "anthropic",
            Provider::Openai => "openai",
            Provider::Antigravity => "antigravity",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        match value {
            "anthropic" => Some(Provider::Anthropic),
            "openai" => Some(Provider::Openai),
            "antigravity" => Some(Provider::Antigravity),
            _ => None,
        }
    }

    /// The one provider `harness` reaches through Agent Auth, if it has just
    /// one: Claude Code's, Codex's and Antigravity's. (OMP's is its model's:
    /// [`Self::for_model`].)
    pub fn for_harness(harness: HarnessId) -> Option<Self> {
        match harness {
            HarnessId::ClaudeCode => Some(Provider::Anthropic),
            HarnessId::Codex => Some(Provider::Openai),
            HarnessId::Antigravity => Some(Provider::Antigravity),
            _ => None,
        }
    }

    /// Whether a managed engine runs `harness` on Agent Auth: Claude Code and
    /// Codex on their providers, OMP on either, by its model.
    pub fn managed_harness(harness: HarnessId) -> bool {
        Self::for_harness(harness).is_some() || harness == HarnessId::Omp
    }

    /// Whether a managed engine runs `harness` on this device's own login,
    /// as upstream does, instead of Agent Auth: Antigravity alone. Google
    /// offers its Orchestrator models to a person's own Google login (the
    /// unified CLI's ACP since 1.5.22), and Crew main's gateway route for it
    /// isn't ported. Never in a Scaffold sandbox, which has no login of its own.
    pub fn own_login_harness(harness: HarnessId) -> bool {
        harness == HarnessId::Antigravity
    }

    /// The provider a managed run of `harness` on `model` reaches: Claude
    /// Code's and Codex's own, OMP's by its model's provider
    /// (`anthropic/…`, `openai/…` or `openai-codex/…`, as OMP lists them).
    pub fn for_model(harness: HarnessId, model: &str) -> Option<Self> {
        if let Some(provider) = Self::for_harness(harness) {
            return Some(provider);
        }
        if harness != HarnessId::Omp {
            return None;
        }
        let lower = model.trim().to_ascii_lowercase();
        match lower.split_once('/')?.0 {
            "anthropic" => Some(Provider::Anthropic),
            "openai" | "openai-codex" => Some(Provider::Openai),
            _ => None,
        }
    }
}

/// A managed run's route: the loopback relay and the token it accepts.
#[derive(Clone, PartialEq, Eq)]
pub struct ManagedRoute {
    pub provider: Provider,
    /// `http://127.0.0.1:<port>`, no path.
    pub base_url: String,
    pub token: String,
}

/// Never prints the token.
impl std::fmt::Debug for ManagedRoute {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ManagedRoute")
            .field("provider", &self.provider)
            .field("base_url", &self.base_url)
            .field("token", &"<redacted>")
            .finish()
    }
}

impl ManagedRoute {
    /// What a managed child's environment gets: the route, and the provider
    /// variables its CLI reads.
    pub fn env(&self) -> BTreeMap<String, String> {
        let base = self.base_url.trim_end_matches('/').to_owned();
        let mut env = BTreeMap::from([
            (ROUTE_ENV.to_owned(), self.provider.as_str().to_owned()),
            (URL_ENV.to_owned(), base.clone()),
            (TOKEN_ENV.to_owned(), self.token.clone()),
        ]);
        let mut set = |key: &str, value: String| {
            env.insert(key.to_owned(), value);
        };
        match self.provider {
            Provider::Anthropic => {
                set("ANTHROPIC_BASE_URL", base);
                set("ANTHROPIC_AUTH_TOKEN", self.token.clone());
                set("CLAUDE_CODE_USE_BEDROCK", "0".into());
                set("CLAUDE_CODE_USE_VERTEX", "0".into());
                set("CLAUDE_CODE_USE_FOUNDRY", "0".into());
                set("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1".into());
            }
            Provider::Openai => {
                set("OPENAI_BASE_URL", format!("{base}/v1"));
                set("OPENAI_API_KEY", self.token.clone());
            }
            Provider::Antigravity => {
                set("CLOUD_CODE_URL", base.clone());
                set("AGY_ACP_CCPA_BASE_URL", base);
                set("SSH_CONNECTION", "127.0.0.1 0 127.0.0.1 0".into());
                set("AGY_CLI_DISABLE_AUTO_UPDATE", "1".into());
            }
        }
        env
    }

    /// The route in a run's environment, if there is one and it's sound: a
    /// known provider, a plain loopback HTTP origin and a token with no
    /// whitespace or control characters.
    pub fn from_env(env: &BTreeMap<String, String>) -> Option<Self> {
        let provider = Provider::parse(env.get(ROUTE_ENV)?)?;
        let base_url = env.get(URL_ENV)?.trim_end_matches('/').to_owned();
        let token = env.get(TOKEN_ENV)?.clone();
        let loopback = reqwest::Url::parse(&base_url).ok().is_some_and(|url| {
            url.scheme() == "http"
                && matches!(url.host_str(), Some("127.0.0.1" | "[::1]" | "::1"))
                && url.port().is_some()
                && url.username().is_empty()
                && url.password().is_none()
                && matches!(url.path(), "" | "/")
                && url.query().is_none()
                && url.fragment().is_none()
        });
        let token_ok = !token.is_empty()
            && !token.chars().any(|c| c.is_control() || c.is_whitespace());
        (loopback && token_ok).then_some(Self {
            provider,
            base_url,
            token,
        })
    }
}

/// Whether a run's environment makes it a managed one (see [`ROUTE_ENV`]).
pub fn managed(env: &BTreeMap<String, String>) -> bool {
    env.contains_key(ROUTE_ENV)
}

/// A managed launch of `harness` needs a sound route for its own provider
/// (OMP: either, its model's, which the engine chose by); anything else must
/// not start. An unmanaged one passes.
pub fn validate(harness: HarnessId, env: &BTreeMap<String, String>) -> Result<(), HarnessError> {
    if !managed(env) {
        return Ok(());
    }
    let fits = ManagedRoute::from_env(env).is_some_and(|route| match Provider::for_harness(harness) {
        Some(provider) => route.provider == provider,
        None => Provider::managed_harness(harness),
    });
    if fits {
        Ok(())
    } else {
        Err(HarnessError::Protocol("This agent can't use the Crew Agent Auth route it was given".into()))
    }
}

/// [`crate::apply_run_env`]'s first step: a managed child inherits none of
/// [`STRIPPED`]. The run's own environment is applied after, so the route's
/// variables are the ones the child sees.
pub(crate) fn strip_inherited(cmd: &mut Command, env: &BTreeMap<String, String>) {
    if managed(env) {
        strip(cmd);
    }
}

fn strip(cmd: &mut Command) {
    for key in STRIPPED {
        cmd.env_remove(key);
    }
}

/// Claude Code's flag settings for a managed run: no API key helper, and the
/// console login method, so neither a helper nor the CLI's own claude.ai
/// login can take precedence over the route's token.
pub(crate) fn claude_settings(
    env: &BTreeMap<String, String>,
    settings: &mut serde_json::Map<String, Value>,
) {
    if managed(env) {
        settings.insert("apiKeyHelper".into(), Value::String(String::new()));
        settings.insert("forceLoginMethod".into(), Value::String("console".into()));
    }
}

/// `codex app-server`'s config overrides for a managed run: the `crew` model
/// provider on the relay, its token from [`TOKEN_ENV`], no OpenAI login.
/// Refused when the run is managed but its route isn't sound or isn't
/// OpenAI's.
pub(crate) fn codex_config_args(env: &BTreeMap<String, String>) -> Result<Vec<String>, HarnessError> {
    validate(HarnessId::Codex, env)?;
    let Some(route) = ManagedRoute::from_env(env) else {
        return Ok(Vec::new());
    };
    let base_url = serde_json::to_string(&format!("{}/v1", route.base_url.trim_end_matches('/')))
        .expect("a URL serializes");
    Ok([
        "model_provider=\"crew\"".to_owned(),
        "model_providers.crew.name=\"Crew Agent Auth\"".to_owned(),
        format!("model_providers.crew.base_url={base_url}"),
        format!("model_providers.crew.env_key=\"{TOKEN_ENV}\""),
        "model_providers.crew.wire_api=\"responses\"".to_owned(),
        "model_providers.crew.requires_openai_auth=false".to_owned(),
        "model_providers.crew.supports_websockets=false".to_owned(),
    ]
    .into_iter()
    .flat_map(|setting| ["-c".to_owned(), setting])
    .collect())
}

/// A managed run's `thread/start` and `thread/resume` parameters: resuming
/// must not restore the rollout's earlier provider (the user's own login).
pub(crate) fn codex_thread_params(
    env: &BTreeMap<String, String>,
    params: &mut serde_json::Map<String, Value>,
) {
    if managed(env) {
        params.insert("modelProvider".into(), "crew".into());
    }
}

/// Whether this process's model discovery is a managed engine's: set once by
/// the engine as its managed inference starts ([`set_managed_discovery`]).
/// Process-wide, as an engine is a Scaffold one or not for its whole life.
static MANAGED_DISCOVERY: AtomicBool = AtomicBool::new(false);

/// Where a managed probe's placeholder route points: a loopback port nothing
/// serves (discard). A probe lists models and runs no turn, so nothing is
/// ever sent there.
const DISCOVERY_ORIGIN: &str = "http://127.0.0.1:9";

/// A managed engine's model lists are its harnesses' own (each CLI's, as for
/// anyone, so a model a CLI release adds is offered without a change here),
/// probed as a managed run would be launched: the route's environment on a
/// placeholder route, no inherited credential, Codex on the `crew` provider.
/// So a CLI lists what it would run through Agent Auth, never consulting this
/// device's own login.
pub fn set_managed_discovery(on: bool) {
    MANAGED_DISCOVERY.store(on, Ordering::Relaxed);
}

/// A model probe of `harness` (Claude Code's `initialize`, Codex's
/// `model/list`, OMP's `models`), dressed as a managed run when this engine's
/// discovery is managed; untouched otherwise. Codex's overrides follow its
/// `app-server`.
pub(crate) fn managed_probe(harness: HarnessId, cmd: &mut Command) -> Result<(), HarnessError> {
    managed_probe_if(MANAGED_DISCOVERY.load(Ordering::Relaxed), harness, cmd)
}

fn managed_probe_if(managed: bool, harness: HarnessId, cmd: &mut Command) -> Result<(), HarnessError> {
    if !managed || Provider::own_login_harness(harness) {
        return Ok(());
    }
    // OMP lists only the providers it holds a key for: both, as placeholders
    // on base URLs nothing serves (it reads `*_API_KEY`). Offline and signed
    // out, 18.22.1 lists 84 Anthropic and OpenAI models so; with none, none.
    if harness == HarnessId::Omp {
        strip(cmd);
        cmd.env("ANTHROPIC_API_KEY", "model-discovery")
            .env("ANTHROPIC_BASE_URL", DISCOVERY_ORIGIN)
            .env("OPENAI_API_KEY", "model-discovery")
            .env("OPENAI_BASE_URL", format!("{DISCOVERY_ORIGIN}/v1"));
        return Ok(());
    }
    let Some(provider) = Provider::for_harness(harness) else {
        return Ok(());
    };
    let env = ManagedRoute {
        provider,
        base_url: DISCOVERY_ORIGIN.into(),
        token: "model-discovery".into(),
    }
    .env();
    strip_inherited(cmd, &env);
    if harness == HarnessId::Codex {
        cmd.args(codex_config_args(&env)?);
    }
    for (key, value) in &env {
        cmd.env(key, value);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn route(provider: Provider) -> ManagedRoute {
        ManagedRoute {
            provider,
            base_url: "http://127.0.0.1:9876".into(),
            token: "opaque-local-token".into(),
        }
    }

    fn envs(cmd: &mut Command) -> BTreeMap<String, Option<String>> {
        cmd.as_std()
            .get_envs()
            .map(|(key, value)| {
                (
                    key.to_string_lossy().into_owned(),
                    value.map(|value| value.to_string_lossy().into_owned()),
                )
            })
            .collect()
    }

    #[test]
    fn a_route_round_trips_through_the_environment_and_never_prints_its_token() {
        for provider in [Provider::Anthropic, Provider::Openai, Provider::Antigravity] {
            let route = route(provider);
            let env = route.env();
            assert_eq!(ManagedRoute::from_env(&env), Some(route.clone()));
            assert!(!format!("{route:?}").contains("opaque-local-token"));
        }
        let anthropic = route(Provider::Anthropic).env();
        assert_eq!(anthropic["ANTHROPIC_BASE_URL"], "http://127.0.0.1:9876");
        assert_eq!(anthropic["ANTHROPIC_AUTH_TOKEN"], "opaque-local-token");
        assert_eq!(anthropic["CLAUDE_CODE_USE_BEDROCK"], "0");
        assert!(!anthropic.contains_key("OPENAI_API_KEY"));
        let openai = route(Provider::Openai).env();
        assert_eq!(openai["OPENAI_BASE_URL"], "http://127.0.0.1:9876/v1");
        assert_eq!(openai[TOKEN_ENV], "opaque-local-token");
        assert!(!openai.contains_key("ANTHROPIC_AUTH_TOKEN"));
        let antigravity = route(Provider::Antigravity).env();
        assert_eq!(antigravity["CLOUD_CODE_URL"], "http://127.0.0.1:9876");
        assert_eq!(antigravity["AGY_ACP_CCPA_BASE_URL"], "http://127.0.0.1:9876");
        assert_eq!(antigravity["SSH_CONNECTION"], "127.0.0.1 0 127.0.0.1 0");
        assert_eq!(antigravity["AGY_CLI_DISABLE_AUTO_UPDATE"], "1");
        assert_eq!(antigravity[TOKEN_ENV], "opaque-local-token");
    }

    #[test]
    fn only_a_sound_loopback_route_fits_its_own_harness() {
        let mut env = route(Provider::Anthropic).env();
        assert!(validate(HarnessId::ClaudeCode, &env).is_ok());
        assert!(validate(HarnessId::Codex, &env).is_err());
        assert!(validate(HarnessId::Antigravity, &env).is_err());
        assert!(validate(HarnessId::Pi, &env).is_err());
        let agy_env = route(Provider::Antigravity).env();
        assert!(validate(HarnessId::Antigravity, &agy_env).is_ok());
        assert!(validate(HarnessId::ClaudeCode, &agy_env).is_err());
        for (key, value) in [
            (URL_ENV, "https://127.0.0.1:9876"),
            (URL_ENV, "http://agent-auth.example:9876"),
            (URL_ENV, "http://127.0.0.1:9876/v1"),
            (URL_ENV, "http://user@127.0.0.1:9876"),
            (TOKEN_ENV, ""),
            (TOKEN_ENV, "two words"),
            (ROUTE_ENV, "unknown"),
        ] {
            let mut bad = env.clone();
            bad.insert(key.into(), value.into());
            assert!(ManagedRoute::from_env(&bad).is_none(), "{key}={value}");
            assert!(validate(HarnessId::ClaudeCode, &bad).is_err(), "{key}={value}");
        }
        // Managed is decided by the marker alone: a broken route still strips.
        env.remove(URL_ENV);
        assert!(managed(&env) && ManagedRoute::from_env(&env).is_none());
        // Unmanaged launches pass untouched.
        assert!(validate(HarnessId::Pi, &BTreeMap::new()).is_ok());
    }

    #[test]
    fn a_managed_launch_drops_inherited_credentials_and_keeps_the_route() {
        let mut cmd = Command::new("claude");
        // As if inherited: set on the command before the run's env.
        cmd.env("ANTHROPIC_API_KEY", "inherited-secret")
            .env("CLAUDE_CODE_OAUTH_TOKEN", "inherited-secret")
            .env("OPENAI_API_KEY", "inherited-secret")
            .env("AWS_SECRET_ACCESS_KEY", "inherited-secret")
            .env("CLAUDE_CODE_FORWARD_SUBAGENT_TEXT", "1");
        let mut env = route(Provider::Anthropic).env();
        env.insert("ZERON_ORIGIN".into(), "chat".into());
        crate::apply_run_env(&mut cmd, &env);
        let seen = envs(&mut cmd);
        for key in ["CLAUDE_CODE_OAUTH_TOKEN", "OPENAI_API_KEY", "AWS_SECRET_ACCESS_KEY", "ANTHROPIC_API_KEY"] {
            assert_eq!(seen.get(key), Some(&None), "{key} must be removed");
        }
        assert_eq!(seen["ANTHROPIC_AUTH_TOKEN"].as_deref(), Some("opaque-local-token"));
        assert_eq!(seen["ANTHROPIC_BASE_URL"].as_deref(), Some("http://127.0.0.1:9876"));
        assert_eq!(seen["ZERON_ORIGIN"].as_deref(), Some("chat"));
        // The driver's own settings stay.
        assert_eq!(seen["CLAUDE_CODE_FORWARD_SUBAGENT_TEXT"].as_deref(), Some("1"));
        assert!(!seen.values().flatten().any(|value| value == "inherited-secret"));
    }

    #[test]
    fn an_unmanaged_launch_is_untouched() {
        let mut cmd = Command::new("claude");
        cmd.env("ANTHROPIC_API_KEY", "the-users-own");
        let env = BTreeMap::from([("GH_TOKEN".to_owned(), "gh".to_owned())]);
        crate::apply_run_env(&mut cmd, &env);
        let seen = envs(&mut cmd);
        assert_eq!(seen["ANTHROPIC_API_KEY"].as_deref(), Some("the-users-own"));
        assert_eq!(seen["GH_TOKEN"].as_deref(), Some("gh"));
        assert!(!seen.contains_key("CLAUDE_CODE_OAUTH_TOKEN"));
        let mut settings = serde_json::Map::new();
        claude_settings(&env, &mut settings);
        assert!(settings.is_empty());
        assert!(codex_config_args(&env).unwrap().is_empty());
        let mut params = serde_json::Map::new();
        codex_thread_params(&env, &mut params);
        assert!(params.is_empty());
    }

    /// The real child sees it: run `env` with the parent's environment set as
    /// an inheriting shell would, through the same seam.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_managed_child_process_inherits_no_provider_credential() {
        let mut cmd = Command::new("/usr/bin/env");
        cmd.env("ANTHROPIC_API_KEY", "inherited-secret")
            .env("OPENAI_API_KEY", "inherited-secret")
            .env("CLAUDE_CODE_OAUTH_TOKEN", "inherited-secret");
        crate::apply_run_env(&mut cmd, &route(Provider::Openai).env());
        let output = cmd.output().await.unwrap();
        let printed = String::from_utf8_lossy(&output.stdout);
        assert!(!printed.contains("inherited-secret"), "{printed}");
        assert!(printed.lines().any(|line| line == "OPENAI_API_KEY=opaque-local-token"));
        assert!(printed.lines().any(|line| line == "OPENAI_BASE_URL=http://127.0.0.1:9876/v1"));
        assert!(!printed.lines().any(|line| line.starts_with("ANTHROPIC_API_KEY=")));
    }

    #[test]
    fn managed_claude_and_codex_launches_never_use_their_own_logins() {
        let anthropic = route(Provider::Anthropic).env();
        let mut settings = serde_json::Map::new();
        claude_settings(&anthropic, &mut settings);
        assert_eq!(settings["apiKeyHelper"], "");
        assert_eq!(settings["forceLoginMethod"], "console");

        let openai = route(Provider::Openai).env();
        let args = codex_config_args(&openai).unwrap();
        assert!(args.chunks(2).all(|pair| pair[0] == "-c"));
        let settings: Vec<&str> = args.chunks(2).map(|pair| pair[1].as_str()).collect();
        assert!(settings.contains(&"model_provider=\"crew\""));
        assert!(settings.contains(&"model_providers.crew.base_url=\"http://127.0.0.1:9876/v1\""));
        assert!(settings.contains(&"model_providers.crew.env_key=\"COMET_INFERENCE_TOKEN\""));
        assert!(settings.contains(&"model_providers.crew.requires_openai_auth=false"));
        assert!(!args.iter().any(|arg| arg.contains("opaque-local-token")), "the token never rides argv");
        let mut params = serde_json::Map::new();
        codex_thread_params(&openai, &mut params);
        assert_eq!(params["modelProvider"], "crew");
        // Codex refuses another provider's route rather than run on its login.
        assert!(codex_config_args(&anthropic).is_err());
    }

    /// A managed engine's model probe runs as a managed launch would, on a
    /// placeholder route: no inherited credential, the route's variables, and
    /// Codex on the `crew` provider (its overrides after `app-server`).
    #[test]
    fn a_managed_model_probe_runs_as_a_managed_launch_would() {
        let mut claude = Command::new("claude");
        claude.env("ANTHROPIC_API_KEY", "inherited-secret").env("CLAUDE_CODE_OAUTH_TOKEN", "inherited-secret");
        managed_probe_if(true, HarnessId::ClaudeCode, &mut claude).unwrap();
        let seen = envs(&mut claude);
        assert_eq!(seen.get("ANTHROPIC_API_KEY"), Some(&None));
        assert_eq!(seen.get("CLAUDE_CODE_OAUTH_TOKEN"), Some(&None));
        assert_eq!(seen["ANTHROPIC_BASE_URL"].as_deref(), Some(DISCOVERY_ORIGIN));
        assert_eq!(seen["CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC"].as_deref(), Some("1"));
        assert!(!seen.values().flatten().any(|value| value == "inherited-secret"));

        let mut codex = Command::new("codex");
        codex.arg("app-server").env("OPENAI_API_KEY", "inherited-secret");
        managed_probe_if(true, HarnessId::Codex, &mut codex).unwrap();
        let args: Vec<String> = codex.as_std().get_args().map(|arg| arg.to_string_lossy().into_owned()).collect();
        assert_eq!(args[0], "app-server");
        assert!(args.contains(&"model_provider=\"crew\"".to_owned()), "{args:?}");
        assert!(args.contains(&format!("model_providers.crew.base_url=\"{DISCOVERY_ORIGIN}/v1\"")), "{args:?}");
        assert!(!envs(&mut codex).values().flatten().any(|value| value == "inherited-secret"));
    }

    /// OMP lists only the providers it holds a key for: its probe gets both,
    /// as placeholders on base URLs nothing serves, and nothing inherited.
    #[test]
    fn a_managed_omp_probe_holds_placeholder_keys_for_both_providers() {
        let mut omp = Command::new("omp");
        omp.env("ANTHROPIC_API_KEY", "inherited-secret").env("OMP_AUTH_GATEWAY_TOKEN", "inherited-secret");
        managed_probe_if(true, HarnessId::Omp, &mut omp).unwrap();
        let seen = envs(&mut omp);
        assert_eq!(seen["ANTHROPIC_API_KEY"].as_deref(), Some("model-discovery"));
        assert_eq!(seen["OPENAI_API_KEY"].as_deref(), Some("model-discovery"));
        assert_eq!(seen["OPENAI_BASE_URL"].as_deref(), Some("http://127.0.0.1:9/v1"));
        assert_eq!(seen.get("OMP_AUTH_GATEWAY_TOKEN"), Some(&None));
        assert!(!seen.values().flatten().any(|value| value == "inherited-secret"));
    }

    /// OMP runs on either provider, by its model; Claude Code and Codex on
    /// their own whatever the model says.
    #[test]
    fn omp_s_provider_is_its_model_s() {
        // Crew's rows name it `omp` (chats, sessions, imports).
        assert_eq!(serde_json::from_value::<HarnessId>(serde_json::json!("omp")).unwrap(), HarnessId::Omp);
        assert_eq!(HarnessId::Omp.as_str(), "omp");
        assert!(Provider::managed_harness(HarnessId::Omp));
        assert!(!Provider::managed_harness(HarnessId::Pi));
        assert_eq!(Provider::for_model(HarnessId::Omp, "anthropic/claude-opus-5-5"), Some(Provider::Anthropic));
        assert_eq!(Provider::for_model(HarnessId::Omp, "openai-codex/gpt-6.2-sol"), Some(Provider::Openai));
        assert_eq!(Provider::for_model(HarnessId::Omp, "google/gemini-3-pro"), None);
        assert_eq!(Provider::for_model(HarnessId::Omp, "claude-opus-5-5"), None);
        assert_eq!(Provider::for_model(HarnessId::Codex, "anthropic/claude-opus-5-5"), Some(Provider::Openai));
        // Either route fits an OMP launch; a single-provider harness only its own.
        assert!(validate(HarnessId::Omp, &route(Provider::Anthropic).env()).is_ok());
        assert!(validate(HarnessId::Omp, &route(Provider::Openai).env()).is_ok());
        assert!(validate(HarnessId::Codex, &route(Provider::Anthropic).env()).is_err());
    }

    /// Unmanaged, or another agent: a probe is upstream's.
    #[test]
    fn an_unmanaged_model_probe_is_untouched() {
        for (managed, harness) in [
            (false, HarnessId::ClaudeCode),
            (false, HarnessId::Codex),
            (true, HarnessId::Pi),
            (true, HarnessId::Antigravity),
        ] {
            let mut cmd = Command::new("agent");
            cmd.env("ANTHROPIC_API_KEY", "the-users-own");
            managed_probe_if(managed, harness, &mut cmd).unwrap();
            let seen = envs(&mut cmd);
            assert_eq!(seen["ANTHROPIC_API_KEY"].as_deref(), Some("the-users-own"), "{harness:?}");
            assert!(!seen.contains_key(ROUTE_ENV), "{harness:?}");
            assert_eq!(cmd.as_std().get_args().count(), 0, "{harness:?}");
        }
    }

    /// The app offers exactly the agents a Crew engine runs (those with a
    /// managed route): setup and Settings → Providers read
    /// apps/zgx/ui/account/crew.luau's `MANAGED`.
    #[test]
    fn the_app_offers_the_agents_crew_runs() {
        let script = include_str!("../../../apps/zgx/ui/account/crew.luau");
        let line = script
            .lines()
            .find(|line| line.starts_with("local MANAGED = "))
            .expect("crew.luau's MANAGED");
        let own = script
            .lines()
            .find(|line| line.starts_with("local OWN_LOGIN = "))
            .expect("crew.luau's OWN_LOGIN");
        for harness in HarnessId::ALL {
            let entry = format!("[\"{}\"] = true", harness.as_str());
            assert_eq!(
                line.contains(&entry),
                Provider::managed_harness(harness) && !Provider::own_login_harness(harness),
                "{}",
                harness.as_str()
            );
            assert_eq!(own.contains(&entry), Provider::own_login_harness(harness), "{}", harness.as_str());
        }
    }
}
