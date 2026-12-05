//! What the `zeron` app/CLI and the `zeron-engine` background engine share
//! that needs the engine: its env-resolved configuration, the allocator, the
//! MCP bridge agents run, the background engine's entry point, and the
//! subcommands that run the engine's code here (`zeron_cli::EngineCommand`).
//! The command line itself, paths, logging and the rest are `zeron_cli`'s.

#[cfg(target_os = "macos")]
pub mod allocator;
pub mod auth_cli;
pub mod background;
pub mod crew_agent_board_cli;
pub mod crew_cli;
pub mod crew_runtime;
pub mod engine_commands;
pub mod ipc_cli;
pub mod mcp_cli;
pub mod plugin_cli;

pub use engine_commands::run_engine_command;
pub use zeron_cli::{
    DEFAULT_EDGE_URL, DEFAULT_WORKOS_CLIENT_ID, edge_url_from_env, init_logging,
    long_running_setup, open_log_file, paths, workos_client_id_from_env,
};

/// mimalloc, macOS only: libmalloc never returns the streaming churn's
/// high-water pages, so transient allocation became permanent RSS
/// (docs/memory-plan.md §1). Pinned to mimalloc v2 in the workspace manifest —
/// the crate's default v3 has the same pathology (churn retained as permanent
/// RSS, ~6x glibc's growth on identical workloads, no idle recovery). Linux
/// measured flat on glibc, so it keeps the system allocator. Its regions are
/// tagged as heap, not GPU memory ([`allocator`]).
#[cfg(target_os = "macos")]
#[global_allocator]
static ALLOC: allocator::Allocator = allocator::Allocator;

/// The env-resolved engine configuration shared by `headless`, `login`,
/// `logout`, and `status` — one resolution so the CLI auth commands always
/// operate on the exact session the daemon will load.
pub fn engine_config_from_env() -> zeron_engine::EngineConfig {
    // (Every way an engine starts here resolves its configuration first.)
    #[cfg(target_os = "macos")]
    zeron_engine::heap::set_trim(allocator::trim);
    // Dev-mode bearer (no WorkOS): an explicit token enables sync.
    let edge_token = std::env::var("ZERON_EDGE_TOKEN").ok();
    let (data_dir, ipc_port) = (paths::data_dir(), zeron_cli::ipc_port_from_env());
    // Crew: never another install's store or engine, whatever the
    // environment says (zeron_cli::crew); and a clicked banner opens this
    // flavour's app, by its own scheme.
    zeron_cli::crew::exit_if_refused(&data_dir, ipc_port);
    zeron_notify::set_scheme(zeron_cli::crew::URL_SCHEME);
    let mut config = zeron_engine::EngineConfig {
        data_dir,
        edge_url: edge_url_from_env(),
        ipc_port,
        default_harness: harness_from_env(),
        // WorkOS mode: the signed-in session's org wins; ZERON_ORG_ID (dev
        // default "dev-org") scopes the workspace room otherwise.
        org_id: std::env::var("ZERON_ORG_ID").ok(),
        // Real auth against production by default; see
        // `workos_client_id_from_env` for the dev-mode escape hatches.
        workos_client_id: workos_client_id_from_env(&edge_token),
        edge_token,
        scaffold: None,
        device: None,
    };
    // Crew: the Scaffold authority the data dir names, if it names one
    // (crew_runtime.rs); a file it can't use stops it, as a refusal does.
    if let Err(why) = crew_runtime::apply(&mut config) {
        eprintln!("refusing to start: {why} (docs/crew/zgx-thin-port.md)");
        std::process::exit(78);
    }
    // Crew: what the command line names, a sandbox host's authority and
    // device bootstrap (crew_cli.rs); a launch it can't use stops it too.
    let launch = zeron_cli::crew_args::launch();
    if let Err(why) = crew_cli::apply(&mut config, &launch) {
        eprintln!("refusing to start: {why} (docs/crew/zgx-thin-port.md)");
        std::process::exit(78);
    }
    // Crew: a person's host launched with its authority (a devbox) keeps it,
    // as Crew's does (crew_runtime.rs); a sandbox host's is its bootstrap's.
    if launch.runtime.names_authority()
        && launch.device_bootstrap_file.is_none()
        && !config.data_dir.join(zeron_engine::crew_sandbox::DEVICE_SESSION_FILE).exists()
        && let Err(why) = crew_runtime::keep(&config)
    {
        eprintln!("refusing to start: {why} (docs/crew/zgx-thin-port.md)");
        std::process::exit(78);
    }
    config
}

/// `ZERON_HARNESS` (kebab-case id) picks the default harness for chats without a
/// config row — `mock` powers the e2e smoke; default `claude-code`.
pub fn harness_from_env() -> zeron_engine::HarnessId {
    match std::env::var("ZERON_HARNESS").as_deref().map(str::trim) {
        Ok("mock") => zeron_engine::HarnessId::Mock,
        Ok("codex") => zeron_engine::HarnessId::Codex,
        Ok("cursor") => zeron_engine::HarnessId::Cursor,
        Ok("devin") => zeron_engine::HarnessId::Devin,
        Ok("grok") => zeron_engine::HarnessId::Grok,
        Ok("hermes") => zeron_engine::HarnessId::Hermes,
        Ok("pi") => zeron_engine::HarnessId::Pi,
        Ok("antigravity") => zeron_engine::HarnessId::Antigravity,
        Ok("muse") => zeron_engine::HarnessId::Muse,
        _ => zeron_engine::HarnessId::ClaudeCode,
    }
}

/// `zeron mcp`: one bridge per agent session, and it only relays — stdio
/// requests out to the engine over IPC and replies back. Two workers keep a
/// burst of parallel tool calls (large replies to encode) close to per-core
/// speed without a worker per core in every agent's bridge.
pub fn run_mcp() -> anyhow::Result<()> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    runtime.block_on(zeron_mcp::run(mcp_config()))
}

/// The engine `zeron mcp` relays to. Crew: the one every command of this
/// build dials (`--ipc-port` and `--data-dir`, then ZERON_IPC_PORT and
/// ZERON_DATA_DIR, then this flavour's own: crates/cli/src/crew_args.rs),
/// never the MCP library's default port, Zeron's 27654. (An agent's bridge
/// gets the engine's port in ZERON_IPC_PORT; one run by hand, as an MCP
/// client's config runs it, dialled 27654 and ignored `--ipc-port`.)
fn mcp_config() -> zeron_mcp::McpConfig {
    let mut config = zeron_mcp::McpConfig::from_env();
    config.ipc_port = zeron_cli::ipc_port_from_env();
    // The engine's IPC bearer lives in its data dir (the injected
    // ZERON_IPC_TOKEN_FILE wins when present).
    config.data_dir = Some(paths::data_dir());
    config
}

#[cfg(test)]
mod tests {
    /// Crew: `zeron mcp` dials this build's engine, as every other command
    /// does, not the MCP library's default (Zeron's port 27654).
    #[test]
    fn mcp_dials_the_engine_every_command_does() {
        let config = super::mcp_config();
        assert_eq!(config.ipc_port, zeron_cli::ipc_port_from_env());
        assert_eq!(config.data_dir, Some(zeron_cli::paths::data_dir()));
        assert_ne!(zeron_cli::DEFAULT_IPC_PORT, 27654);
    }
}
