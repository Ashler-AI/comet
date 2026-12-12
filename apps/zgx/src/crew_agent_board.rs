//! Crew: automatic Ashler Agent Board enrollment & profile state for the
//! desktop UI (`crew_agent_board.luau`, `crew_agent_board_banner.luau`).
//!
//! Subscribes to the engine's `WatchAgentBoardStatus` stream on every engine
//! connection and publishes `agent_board` shared state + three host actions:
//! - `crew.agent_board.refresh`
//! - `crew.agent_board.set_enabled`
//! - `crew.agent_board.update_profile`

use serde_json::{Map, Value as Json, json};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};
use zgx_script::{ScriptHost, Shared, Value};

use crate::engine::{self, rpc::Watch};

const DEFAULT_AGENT_BOARD_URL: &str = "https://board.internal.ashler.com";

#[derive(Default)]
struct AgentBoardState {
    shared: RefCell<Vec<Shared>>,
    watch: RefCell<Option<Watch>>,
    listening: Cell<bool>,
}

thread_local! {
    static AGENT_BOARD: Rc<AgentBoardState> = Rc::new(AgentBoardState::default());
}

pub fn install(host: &ScriptHost) {
    let state = AGENT_BOARD.with(Rc::clone);
    state
        .shared
        .borrow_mut()
        .push(host.shared("agent_board", default_status_value()));

    if !state.listening.replace(true) {
        let weak = Rc::downgrade(&state);
        engine::get().on_connect(move |rpc| {
            let Some(state) = weak.upgrade() else { return };
            let publish = Rc::downgrade(&state);
            let watch = rpc.watch("WatchAgentBoardStatus", json!({}), move |item| {
                if let Some(state) = publish.upgrade() {
                    state.publish(status_value(&item));
                }
            });
            *state.watch.borrow_mut() = Some(watch);
        });
    }

    host.async_action("crew.agent_board.refresh", |_| async {
        crate::plugins::preview::refuse("crew.agent_board.refresh")?;
        let reply = engine::get().call("RefreshAgentBoard", json!({})).await?;
        let value = status_value(&reply);
        publish_local(value.clone());
        Ok(value)
    });

    host.async_action("crew.agent_board.set_enabled", |arg| {
        let enabled = match &arg {
            Value::Bool(on) => Some(*on),
            other => match other.field("enabled") {
                Some(Value::Bool(on)) => Some(*on),
                _ => None,
            },
        };
        async move {
            crate::plugins::preview::refuse("crew.agent_board.set_enabled")?;
            let Some(enabled) = enabled else {
                return Err("enabled boolean is required".into());
            };
            let reply = engine::get()
                .call("SetAgentBoardEnabled", json!({ "enabled": enabled }))
                .await?;
            let value = status_value(&reply);
            publish_local(value.clone());
            Ok(value)
        }
    });

    host.async_action("crew.agent_board.update_profile", |arg| {
        let mut params = Map::new();
        if let Some(handle) = opt_text(arg.field("handle")) {
            let trimmed = handle.trim().trim_start_matches('@');
            if !trimmed.is_empty() {
                params.insert("handle".into(), json!(trimmed));
            }
        }
        if let Some(display_name) =
            opt_text(arg.field("display_name").or_else(|| arg.field("displayName")))
        {
            params.insert("displayName".into(), json!(display_name.trim()));
        }
        if let Some(Value::List(groups)) = arg.field("groups") {
            let list: Vec<String> = groups
                .iter()
                .filter_map(|v| opt_text(Some(v)))
                .map(|s| s.trim().to_ascii_lowercase())
                .filter(|s| !s.is_empty())
                .collect();
            params.insert("groups".into(), json!(list));
        }
        async move {
            crate::plugins::preview::refuse("crew.agent_board.update_profile")?;
            // Forward exact server errors (e.g. HTTP 409 handle conflict) to the UI.
            let reply = engine::get()
                .call("UpdateAgentBoardProfile", Json::Object(params))
                .await?;
            let value = status_value(&reply);
            publish_local(value.clone());
            Ok(value)
        }
    });
}

impl AgentBoardState {
    fn publish(&self, value: Value) {
        for shared in self.shared.borrow().iter() {
            shared.set(value.clone());
        }
    }
}

fn publish_local(value: Value) {
    AGENT_BOARD.with(|state| state.publish(value));
}

fn opt_text(value: Option<&Value>) -> Option<String> {
    match value {
        Some(Value::Str(s)) => Some(s.to_string()),
        Some(Value::Text(s)) => Some(s.to_string()),
        _ => None,
    }
}

fn default_status_value() -> Value {
    status_value(&json!({
        "enabled": true,
        "phase": "checking",
        "baseUrl": DEFAULT_AGENT_BOARD_URL,
        "unreadCount": 0,
        "activeGroups": [],
        "directoryUserCount": 0,
        "needsGroups": false
    }))
}

/// Convert `zeron_proto::AgentBoardStatus` JSON into the Luau record shape
/// consumed by Settings → Agent Board and the groups nudge banner.
pub fn status_value(item: &Json) -> Value {
    let mut fields: Vec<(&'static str, Value)> = vec![
        (
            "enabled",
            Value::Bool(item["enabled"].as_bool().unwrap_or(false)),
        ),
        (
            "phase",
            Value::from(item["phase"].as_str().unwrap_or("disabled")),
        ),
        (
            "board_url",
            Value::from(item["baseUrl"].as_str().unwrap_or_default()),
        ),
        (
            "unread_count",
            Value::Num(item["unreadCount"].as_u64().unwrap_or(0) as f64),
        ),
        (
            "directory_user_count",
            Value::Num(item["directoryUserCount"].as_u64().unwrap_or(0) as f64),
        ),
        (
            "needs_groups",
            Value::Bool(item["needsGroups"].as_bool().unwrap_or(false)),
        ),
    ];

    if let Some(account) = item["gcloudAccount"]
        .as_str()
        .filter(|s| !s.is_empty())
    {
        fields.push(("gcloud_account", Value::from(account)));
    }
    if let Some(err) = item["lastError"].as_str().filter(|s| !s.is_empty()) {
        fields.push(("last_error", Value::from(err)));
    }
    if let Some(ts) = item["lastSyncedAt"].as_i64() {
        fields.push(("last_synced_at", Value::Num(ts as f64)));
    }

    if let Some(profile) = item["profile"].as_object() {
        let groups: Vec<Value> = profile
            .get("groups")
            .and_then(Json::as_array)
            .into_iter()
            .flatten()
            .filter_map(Json::as_str)
            .map(Value::from)
            .collect();
        fields.push((
            "profile",
            Value::record([
                (
                    "email",
                    Value::from(
                        profile
                            .get("email")
                            .and_then(Json::as_str)
                            .unwrap_or_default(),
                    ),
                ),
                (
                    "handle",
                    Value::from(
                        profile
                            .get("handle")
                            .and_then(Json::as_str)
                            .unwrap_or_default(),
                    ),
                ),
                (
                    "display_name",
                    Value::from(
                        profile
                            .get("displayName")
                            .and_then(Json::as_str)
                            .unwrap_or_default(),
                    ),
                ),
                ("groups", Value::List(groups.into())),
                (
                    "can_broadcast_all",
                    Value::Bool(
                        profile
                            .get("canBroadcastAll")
                            .and_then(Json::as_bool)
                            .unwrap_or(false),
                    ),
                ),
            ]),
        ));
    }

    let directory_groups: Vec<Value> = item["activeGroups"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|g| {
            let name = g["name"].as_str()?;
            let member_count = g["memberCount"].as_u64().unwrap_or(0) as f64;
            Some(Value::record([
                ("name", Value::from(name)),
                ("member_count", Value::Num(member_count)),
            ]))
        })
        .collect();
    fields.push(("directory_groups", Value::List(directory_groups.into())));

    Value::record(fields)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_value_maps_needs_gcloud_auth_without_profile() {
        let input = json!({
            "enabled": true,
            "phase": "needs_gcloud_auth",
            "baseUrl": "https://board.internal.ashler.com",
            "unreadCount": 0,
            "activeGroups": [],
            "directoryUserCount": 0,
            "needsGroups": false,
            "lastError": "Run gcloud auth login",
        });
        let v = status_value(&input);
        assert_eq!(v.field("enabled"), Some(&Value::Bool(true)));
        assert_eq!(crate::auth::text(v.field("phase").unwrap()), "needs_gcloud_auth");
        assert_eq!(
            crate::auth::text(v.field("board_url").unwrap()),
            "https://board.internal.ashler.com"
        );
        assert_eq!(
            crate::auth::text(v.field("last_error").unwrap()),
            "Run gcloud auth login"
        );
        assert!(v.field("profile").is_none());
        assert!(v.field("gcloud_account").is_none());
    }

    #[test]
    fn status_value_maps_ready_profile_and_directory_groups() {
        let input = json!({
            "enabled": true,
            "phase": "ready",
            "baseUrl": "http://127.0.0.1:4123",
            "gcloudAccount": "alex@ashler.ai",
            "profile": {
                "email": "alex@ashler.ai",
                "handle": "alex",
                "displayName": "Alex Chen",
                "groups": ["strata", "platform"],
                "canBroadcastAll": true
            },
            "unreadCount": 3,
            "activeGroups": [
                { "name": "platform", "memberCount": 4 },
                { "name": "strata", "memberCount": 2 }
            ],
            "directoryUserCount": 8,
            "needsGroups": false,
            "lastSyncedAt": 1796300000000i64
        });
        let v = status_value(&input);
        assert_eq!(crate::auth::text(v.field("phase").unwrap()), "ready");
        assert_eq!(
            crate::auth::text(v.field("gcloud_account").unwrap()),
            "alex@ashler.ai"
        );
        assert_eq!(v.field("unread_count"), Some(&Value::Num(3.0)));
        assert_eq!(v.field("needs_groups"), Some(&Value::Bool(false)));
        let profile = v.field("profile").expect("profile");
        assert_eq!(crate::auth::text(profile.field("handle").unwrap()), "alex");
        assert_eq!(
            crate::auth::text(profile.field("display_name").unwrap()),
            "Alex Chen"
        );
        let Value::List(groups) = v.field("directory_groups").unwrap() else {
            panic!("directory_groups should be a list");
        };
        assert_eq!(groups.len(), 2);
        assert_eq!(crate::auth::text(groups[0].field("name").unwrap()), "platform");
        assert_eq!(groups[0].field("member_count"), Some(&Value::Num(4.0)));
    }
}
