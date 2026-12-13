
/// The edge when nothing names one. Crew: none yet, and never Zeron's
/// (crate::crew::DEFAULT_EDGE_URL). `ZERON_EDGE_URL` overrides.
pub const DEFAULT_EDGE_URL: &str = crate::crew::DEFAULT_EDGE_URL;

pub const DEFAULT_WORKOS_CLIENT_ID: &str = "client_01KWD0EAKZKD50YCQJNYSRE4BY";

pub fn edge_url_from_env() -> String {
    std::env::var("ZERON_EDGE_URL")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_EDGE_URL.into())
}

pub fn workos_client_id_from_env(edge_token: &Option<String>) -> Option<String> {
    match std::env::var("ZERON_WORKOS_CLIENT_ID") {
        Ok(v) if v.trim().is_empty() => None,
        Ok(v) => Some(v),
        Err(_) if edge_token.is_some() => None,
        Err(_) => Some(DEFAULT_WORKOS_CLIENT_ID.into()),
    }
}

/// The engine's IPC port: `ZERON_IPC_PORT`, else [`DEFAULT_IPC_PORT`].
/// Crew: `--ipc-port` first (crate::crew_args).
pub fn ipc_port_from_env() -> u16 {
    crate::crew_args::ipc_port()
        .unwrap_or_else(|| ipc_port_from(std::env::var("ZERON_IPC_PORT").ok().as_deref()))
}

pub fn ipc_port_from(value: Option<&str>) -> u16 {
    value.and_then(|p| p.parse().ok()).unwrap_or(DEFAULT_IPC_PORT)
}

/// The engine's IPC port when nothing names one. Crew: this flavour's
/// (crate::crew), never Zeron's 27654.
pub const DEFAULT_IPC_PORT: u16 = crate::crew::DEFAULT_IPC_PORT;
