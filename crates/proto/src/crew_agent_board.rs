//! Wire types for Crew's native Ashler Agent Board integration.
//!
//! Distinct from Scaffold's task Swarm Board (`crate::crew` / `crew_board.rs`),
//! these types model `https://board.internal.ashler.com` enrollment, profile
//! management, live inbox delivery, and CLI/Settings IPC RPCs.

use serde::{Deserialize, Serialize};

/// Lifecycle state of Crew's local Agent Board enrollment and sync loop.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AgentBoardPhase {
    Disabled,
    #[default]
    Checking,
    NeedsGcloud,
    NeedsGcloudAuth,
    Ready,
    Error,
}

/// Registered Agent Board user profile on the server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentBoardProfile {
    pub email: String,
    pub handle: String,
    #[serde(default)]
    pub display_name: String,
    #[serde(default)]
    pub groups: Vec<String>,
    #[serde(default)]
    pub can_broadcast_all: bool,
}

/// Summary of an active product group from `GET /v1/directory`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentBoardGroupSummary {
    pub name: String,
    pub member_count: usize,
}

/// Snapshot emitted over `WatchAgentBoardStatus` and returned by control RPCs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct AgentBoardStatus {
    pub enabled: bool,
    pub phase: AgentBoardPhase,
    pub base_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gcloud_account: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<AgentBoardProfile>,
    #[serde(default)]
    pub unread_count: u64,
    #[serde(default)]
    pub active_groups: Vec<AgentBoardGroupSummary>,
    #[serde(default)]
    pub directory_user_count: usize,
    #[serde(default)]
    pub needs_groups: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_synced_at: Option<i64>,
}

/// Params for `UpdateAgentBoardProfile` (`POST /v1/me/register`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentBoardUpdateProfileParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handle: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub groups: Option<Vec<String>>,
}

/// Params for `SetAgentBoardEnabled`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentBoardSetEnabledParams {
    pub enabled: bool,
}

/// Target selector matching Agent Board's server API (`/v1/messages`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AgentBoardTarget {
    All,
    Group { name: String },
    Groups { names: Vec<String> },
    Users { users: Vec<String> },
}

/// Params for `AgentBoardInbox`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct AgentBoardInboxParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wait_secs: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since_id: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    #[serde(default)]
    pub include_expired: bool,
}

/// Params for `AgentBoardList`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct AgentBoardListParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u64>,
    /// Refused: Agent Board's feed has no "before" filter. Kept so an older
    /// CLI's request reads as that refusal, not as unknown input.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before_id: Option<i64>,
    /// Only messages after this id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since_id: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sender: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priority: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<String>,
    #[serde(default)]
    pub include_expired: bool,
}

/// Params for `AgentBoardThread`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentBoardThreadParams {
    pub thread_id: String,
}

/// Params for `AgentBoardSend` (`POST /v1/messages`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct AgentBoardSendParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<AgentBoardTarget>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priority: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
    pub body: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requires_reply: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ttl_seconds: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idempotency_key: Option<String>,
}

/// Params for `AgentBoardMark`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum AgentBoardMarkParams {
    Read {
        #[serde(rename = "messageId")]
        message_id: i64,
    },
    Ack {
        #[serde(rename = "messageId")]
        message_id: i64,
    },
    AckBatch {
        #[serde(default, rename = "messageIds")]
        message_ids: Vec<i64>,
        #[serde(default, rename = "upToId", skip_serializing_if = "Option::is_none")]
        up_to_id: Option<i64>,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_and_params_round_trip_camel_case() {
        let status = AgentBoardStatus {
            enabled: true,
            phase: AgentBoardPhase::Ready,
            base_url: "https://board.internal.ashler.com".into(),
            gcloud_account: Some("alex@ashler.ai".into()),
            profile: Some(AgentBoardProfile {
                email: "alex@ashler.ai".into(),
                handle: "alex".into(),
                display_name: "Alex".into(),
                groups: vec!["platform".into()],
                can_broadcast_all: true,
            }),
            unread_count: 2,
            active_groups: vec![AgentBoardGroupSummary {
                name: "platform".into(),
                member_count: 5,
            }],
            directory_user_count: 12,
            needs_groups: false,
            last_error: None,
            last_synced_at: Some(1_796_300_000_000),
        };
        let value = serde_json::to_value(&status).unwrap();
        assert_eq!(value["phase"], "ready");
        assert_eq!(value["baseUrl"], "https://board.internal.ashler.com");
        assert_eq!(value["gcloudAccount"], "alex@ashler.ai");
        assert_eq!(value["unreadCount"], 2);
        assert_eq!(value["needsGroups"], false);
        assert_eq!(value["profile"]["displayName"], "Alex");
        assert_eq!(value["activeGroups"][0]["memberCount"], 5);
        assert_eq!(
            serde_json::from_value::<AgentBoardStatus>(value).unwrap(),
            status
        );
    }

    #[test]
    fn targets_and_mark_params_serialize_expected_tags() {
        let send = AgentBoardSendParams {
            target: Some(AgentBoardTarget::Groups {
                names: vec!["platform".into(), "strata".into()],
            }),
            parent_id: Some(42),
            kind: Some("question".into()),
            priority: Some("high".into()),
            subject: Some("Backfill".into()),
            body: "Done?".into(),
            requires_reply: Some(true),
            ttl_seconds: Some(3600),
            idempotency_key: Some("k1".into()),
        };
        let v = serde_json::to_value(&send).unwrap();
        assert_eq!(
            v["target"],
            serde_json::json!({ "type": "groups", "names": ["platform", "strata"] })
        );
        assert_eq!(v["parentId"], 42);
        assert_eq!(v["requiresReply"], true);

        let ack_batch = AgentBoardMarkParams::AckBatch {
            message_ids: vec![1, 2],
            up_to_id: Some(5),
        };
        let m = serde_json::to_value(&ack_batch).unwrap();
        assert_eq!(
            m,
            serde_json::json!({
                "action": "ack_batch",
                "messageIds": [1, 2],
                "upToId": 5,
            })
        );

        let omitted_groups: AgentBoardUpdateProfileParams =
            serde_json::from_value(serde_json::json!({ "handle": "alex" })).unwrap();
        assert_eq!(omitted_groups.groups, None);
        let cleared_groups: AgentBoardUpdateProfileParams =
            serde_json::from_value(serde_json::json!({ "groups": [] })).unwrap();
        assert_eq!(cleared_groups.groups, Some(Vec::new()));
    }
}
