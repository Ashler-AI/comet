//! Crew: a devbox's immutable identity (docs/crew/crew-devboxes.md), ported
//! from Crew's `crates/proto/src/entities.rs` (Ashler-AI/comet).
//!
//! A devbox is one of the person's own machines at a provider (Boat or
//! Namespace) that runs Crew headless and hosts chats. Its device row carries
//! the provider and the provider's immutable machine id beside upstream's typed
//! columns (`devboxProvider`, `devboxId`; zeron-doc's `registry/crew.rs`), so a
//! desktop can wake it. Display names never authorize anything.

use serde::{Deserialize, Serialize};

/// Longest one explicit devbox wake may take, end to end:
/// - provider lookup (30 s);
/// - resume (180 s);
/// - the channel's start command (180 s);
/// - the Crew peer becoming ready (180 s).
///
/// A cold Boat wake took 167 s on 2026-11-03, too close to the 180 s the
/// whole wake used to get. The engine enforces this budget. Callers wait
/// [`DEVBOX_WAKE_REPLY_GRACE_SECS`] longer so that the engine's own error
/// reaches them first.
pub const DEVBOX_WAKE_TIMEOUT_SECS: u64 = 30 + 180 + 180 + 180;
/// See [`DEVBOX_WAKE_TIMEOUT_SECS`].
pub const DEVBOX_WAKE_REPLY_GRACE_SECS: u64 = 15;

/// Immutable host provider identity, independent of OS and peer routing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DeviceEnvironment {
    Namespace,
    Boat,
}

impl DeviceEnvironment {
    /// As the registry and the Edge spell it (`devboxProvider`).
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Namespace => "namespace",
            Self::Boat => "boat",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "namespace" => Some(Self::Namespace),
            "boat" => Some(Self::Boat),
            _ => None,
        }
    }

    pub fn valid_devbox_id(&self, id: &str) -> bool {
        match self {
            Self::Namespace => {
                id.len() == 13 && id.bytes().all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
            }
            Self::Boat => valid_boat_sandbox_id(id),
        }
    }
}

/// A device's devbox: the provider and its immutable machine id, both checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DevboxBinding {
    pub provider: DeviceEnvironment,
    pub id: String,
}

impl DevboxBinding {
    /// The binding a row's two columns name, when they name a valid one.
    pub fn from_columns(provider: Option<&str>, id: Option<&str>) -> Option<Self> {
        let provider = DeviceEnvironment::parse(provider?)?;
        let id = id?;
        provider.valid_devbox_id(id).then(|| Self { provider, id: id.to_owned() })
    }
}

/// Boat's immutable sandbox ID, not a display name or another provider's ID.
pub fn valid_boat_sandbox_id(id: &str) -> bool {
    id.strip_prefix("bx_").is_some_and(|suffix| {
        suffix.len() == 8 && suffix.bytes().all(|byte| b"23456789abcdefghjkmnpqrstuvwxyz".contains(&byte))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_provider_and_an_id_of_its_own_shape_bind_a_device() {
        let boat = DevboxBinding::from_columns(Some("boat"), Some("bx_y54ptvkr")).unwrap();
        assert_eq!((boat.provider, boat.id.as_str()), (DeviceEnvironment::Boat, "bx_y54ptvkr"));
        assert!(DevboxBinding::from_columns(Some("namespace"), Some("abcdefghjk234")).is_some());
        for (provider, id) in [
            (Some("boat"), Some("y54ptvkr")),         // Boat's prefix is part of the id
            (Some("boat"), Some("bx_y54ptvk1")),      // 1 isn't in Boat's alphabet
            (Some("boat"), Some("bx_Y54PTVKR")),
            (Some("boat"), Some("devbox-y54ptvkr")),  // a display name
            (Some("namespace"), Some("bx_y54ptvkr")), // another provider's id
            (Some("cloud"), Some("bx_y54ptvkr")),
            (None, Some("bx_y54ptvkr")),
            (Some("boat"), None),
        ] {
            assert_eq!(DevboxBinding::from_columns(provider, id), None, "{provider:?} {id:?}");
        }
    }
}
