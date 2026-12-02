//! Crew: devboxes (`crate::devbox`, docs/crew/crew-devboxes.md), ported from
//! Crew's `crates/engine/src/rpc.rs` (Ashler-AI/comet).
//!
//! - `EngineInfo` names this host's devbox beside upstream's fields, as
//!   Crew's engines answer it: the desktop that woke it checks it's the
//!   machine it meant.
//! - `WakeDevice {deviceId}` starts another device's devbox with this
//!   desktop's provider CLI, in this build's channel, and waits for that exact
//!   engine. Only from this device's own app (local IPC), signed in to a
//!   synced workspace; a sign-out, a new credential or another workspace
//!   during the wake stops it before the next provider command.

use serde::Deserialize;
use zeron_proto::WorkspaceScope;
use zeron_rpc::{RpcError, RpcReply, TokenSource as _};

use super::EngineRpc;

impl EngineRpc {
    pub(super) fn crew_engine_info(&self) -> Result<RpcReply, RpcError> {
        let mut info = serde_json::to_value(&self.engine_info).map_err(|e| RpcError::Failed(e.to_string()))?;
        if let Ok(Some(binding)) = crate::devbox::host_binding()
            && let Some(fields) = info.as_object_mut()
        {
            fields.insert("devboxProvider".into(), binding.provider.as_str().into());
            fields.insert("devboxId".into(), binding.id.into());
        }
        Ok(RpcReply::Value(info))
    }

    pub(super) async fn crew_wake_device(&self, params: serde_json::Value) -> Result<RpcReply, RpcError> {
        if params.get("targetDeviceId").is_some() || self.engine_info.workspace_scope != WorkspaceScope::Synced {
            return Err(RpcError::Failed("Devbox wake requires explicit local controller consent".into()));
        }
        let channel = crate::devbox::HostChannel::for_build().map_err(RpcError::Failed)?;
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase", deny_unknown_fields)]
        struct Input {
            device_id: String,
        }
        let input: Input = serde_json::from_value(params).map_err(|e| RpcError::BadParams(e.to_string()))?;
        if input.device_id.is_empty() || input.device_id.len() > 128 || input.device_id == self.doc_host.device_id() {
            return Err(RpcError::BadParams("Select a registered remote device".into()));
        }
        let auth = self.auth.as_ref().ok_or_else(|| RpcError::Failed("Crew sign-in required".into()))?;
        // Fence credential replacement or revocation even if a later sign-in
        // returns to the same visible owner and scope.
        let authority_epoch =
            auth.subscribe().ok_or_else(|| RpcError::Failed("Crew authority notifications unavailable".into()))?;
        let controller = || match auth.state() {
            crate::auth::AuthState::SignedIn { user, org_id } => Ok((user.id, org_id)),
            _ => Err("Crew sign-in required".to_owned()),
        };
        let signed_in = controller().map_err(RpcError::Failed)?;
        let links = self.links.as_ref().ok_or_else(|| RpcError::Failed("Crew peer routing is unavailable".into()))?;
        let authorize = || {
            if authority_epoch.has_changed().unwrap_or(true) {
                return Err("Crew controller authority changed during wake".to_owned());
            }
            if controller()? != signed_in {
                return Err("Crew controller scope changed during wake".to_owned());
            }
            Ok(())
        };
        let mut authority_changes = authority_epoch.clone();
        let device = tokio::select! {
            biased;
            _ = authority_changes.changed() => return Err(RpcError::Failed("Crew controller authority changed during wake".into())),
            result = crate::devbox::wake(&self.workspace, links, &input.device_id, channel, &authorize) => result.map_err(RpcError::Failed)?,
        };
        authorize().map_err(RpcError::Failed)?;
        let binding = self.workspace.crew_device_devbox(&device.id);
        RpcReply::value(&serde_json::json!({
            "deviceId": device.id,
            "devboxProvider": binding.as_ref().map(|b| b.provider.as_str()),
            "devboxId": binding.as_ref().map(|b| b.id.as_str()),
            "device": device,
            "ready": true,
        }))
    }
}
