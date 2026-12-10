//! `zeron agent-board …`: manage Ashler Agent Board enrollment, directory,
//! inbox, and messaging through the running Crew engine.

use std::path::Path;

use serde_json::{Value, json};
use zeron_cli::AgentBoardCommand;
use zeron_proto::{
    AgentBoardInboxParams, AgentBoardListParams, AgentBoardMarkParams, AgentBoardSendParams,
    AgentBoardStatus, AgentBoardTarget, AgentBoardThreadParams, AgentBoardUpdateProfileParams,
};
use zeron_rpc::methods;

pub async fn run(
    command: AgentBoardCommand,
    ipc_port: u16,
    data_dir: &Path,
) -> anyhow::Result<()> {
    let client = crate::plugin_cli::connect(ipc_port, data_dir).await?;
    match command {
        AgentBoardCommand::Status { compact } => {
            let reply = call(&client, methods::REFRESH_AGENT_BOARD, json!({})).await?;
            if compact {
                let status: AgentBoardStatus = serde_json::from_value(reply)?;
                print!("{}", format_status_compact(&status));
            } else {
                println!("{}", serde_json::to_string_pretty(&reply)?);
            }
        }
        AgentBoardCommand::Me { compact } => {
            let reply = call(&client, methods::AGENT_BOARD_ME, json!({})).await?;
            if compact {
                print!("{}", format_me_compact(&reply));
            } else {
                println!("{}", serde_json::to_string_pretty(&reply)?);
            }
        }
        AgentBoardCommand::Register {
            handle,
            display_name,
            groups,
            group,
            compact,
        } => {
            let params = AgentBoardUpdateProfileParams {
                handle: handle.map(|h| h.trim().trim_start_matches('@').to_owned()),
                display_name,
                groups: merge_register_groups(groups, group),
            };
            let reply = call(
                &client,
                methods::UPDATE_AGENT_BOARD_PROFILE,
                serde_json::to_value(&params)?,
            )
            .await?;
            if compact {
                let status: AgentBoardStatus = serde_json::from_value(reply)?;
                print!("{}", format_status_compact(&status));
            } else {
                println!("{}", serde_json::to_string_pretty(&reply)?);
            }
        }
        AgentBoardCommand::Directory { compact } => {
            let reply = call(&client, methods::AGENT_BOARD_DIRECTORY, json!({})).await?;
            if compact {
                print!("{}", format_directory_compact(&reply));
            } else {
                println!("{}", serde_json::to_string_pretty(&reply)?);
            }
        }
        AgentBoardCommand::Inbox {
            unread,
            status,
            since,
            group,
            wait_secs,
            limit,
            include_expired,
            compact,
        } => {
            let effective_status = if unread {
                Some("unread".to_owned())
            } else {
                status
            };
            let params = AgentBoardInboxParams {
                status: effective_status,
                limit,
                wait_secs,
                since_id: since,
                group,
                include_expired,
            };
            let reply = call(
                &client,
                methods::AGENT_BOARD_INBOX,
                serde_json::to_value(&params)?,
            )
            .await?;
            if compact {
                print!("{}", format_inbox_compact(&reply));
            } else {
                println!("{}", serde_json::to_string_pretty(&reply)?);
            }
        }
        AgentBoardCommand::Board {
            group,
            sender,
            kind,
            priority,
            thread_id,
            since_id,
            limit,
            include_expired,
            compact,
        } => {
            let params = AgentBoardListParams {
                limit,
                before_id: None,
                since_id,
                sender,
                group,
                kind,
                priority,
                thread_id,
                include_expired,
            };
            let reply = call(
                &client,
                methods::AGENT_BOARD_LIST,
                serde_json::to_value(&params)?,
            )
            .await?;
            if compact {
                print!("{}", format_messages_compact(&reply));
            } else {
                println!("{}", serde_json::to_string_pretty(&reply)?);
            }
        }
        AgentBoardCommand::Thread { id, compact } => {
            let params = AgentBoardThreadParams { thread_id: id };
            let reply = call(
                &client,
                methods::AGENT_BOARD_THREAD,
                serde_json::to_value(&params)?,
            )
            .await?;
            if compact {
                print!("{}", format_messages_compact(&reply));
            } else {
                println!("{}", serde_json::to_string_pretty(&reply)?);
            }
        }
        AgentBoardCommand::Send {
            to,
            subject,
            body,
            kind,
            priority,
            parent_id,
            requires_reply,
            ttl_seconds,
            idempotency_key,
            compact,
        } => {
            let target = parse_target(&to)?;
            let params = AgentBoardSendParams {
                target: Some(target),
                parent_id,
                kind,
                priority,
                subject,
                body,
                requires_reply,
                ttl_seconds,
                idempotency_key,
            };
            let reply = call(
                &client,
                methods::AGENT_BOARD_SEND,
                serde_json::to_value(&params)?,
            )
            .await?;
            if compact {
                print!("{}", format_send_compact(&reply));
            } else {
                println!("{}", serde_json::to_string_pretty(&reply)?);
            }
        }
        AgentBoardCommand::Reply {
            parent_id,
            body,
            kind,
            priority,
            compact,
        } => {
            let params = AgentBoardSendParams {
                target: None,
                parent_id: Some(parent_id),
                kind,
                priority,
                subject: None,
                body,
                requires_reply: None,
                ttl_seconds: None,
                idempotency_key: None,
            };
            let reply = call(
                &client,
                methods::AGENT_BOARD_SEND,
                serde_json::to_value(&params)?,
            )
            .await?;
            if compact {
                print!("{}", format_send_compact(&reply));
            } else {
                println!("{}", serde_json::to_string_pretty(&reply)?);
            }
        }
        AgentBoardCommand::Read { id } => {
            let params = AgentBoardMarkParams::Read { message_id: id };
            let reply = call(
                &client,
                methods::AGENT_BOARD_MARK,
                serde_json::to_value(&params)?,
            )
            .await?;
            println!("{}", serde_json::to_string_pretty(&reply)?);
        }
        AgentBoardCommand::Ack { id } => {
            let params = AgentBoardMarkParams::Ack { message_id: id };
            let reply = call(
                &client,
                methods::AGENT_BOARD_MARK,
                serde_json::to_value(&params)?,
            )
            .await?;
            println!("{}", serde_json::to_string_pretty(&reply)?);
        }
        AgentBoardCommand::AckBatch { ids } => {
            let params = AgentBoardMarkParams::AckBatch {
                message_ids: ids,
                up_to_id: None,
            };
            let reply = call(
                &client,
                methods::AGENT_BOARD_MARK,
                serde_json::to_value(&params)?,
            )
            .await?;
            println!("{}", serde_json::to_string_pretty(&reply)?);
        }
    }
    Ok(())
}

async fn call(
    client: &zeron_rpc::RpcClient,
    method: &'static str,
    params: Value,
) -> anyhow::Result<Value> {
    client
        .call(method, params)
        .await
        .map_err(|err| anyhow::anyhow!("{err}"))
}

/// Merge optional `--groups a,b` and repeated `--group c` while preserving `None`
/// when neither flag was passed (so partial `register` updates don't clear groups).
pub fn merge_register_groups(
    groups: Option<Vec<String>>,
    extra: Vec<String>,
) -> Option<Vec<String>> {
    if groups.is_none() && extra.is_empty() {
        return None;
    }
    let mut merged = Vec::new();
    for g in groups.into_iter().flatten().chain(extra) {
        let trimmed = g.trim().to_ascii_lowercase();
        if !trimmed.is_empty() && !merged.contains(&trimmed) {
            merged.push(trimmed);
        }
    }
    Some(merged)
}

/// Parse `--to` recipients like `all`, `@all`, `group:strata`, `group:a,b`, `@nick`, `nick`.
pub fn parse_target(raw: &str) -> anyhow::Result<AgentBoardTarget> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        anyhow::bail!("--to must not be empty");
    }
    if trimmed.eq_ignore_ascii_case("all") || trimmed.eq_ignore_ascii_case("@all") {
        return Ok(AgentBoardTarget::All);
    }
    if let Some(rest) = trimmed
        .strip_prefix("group:")
        .or_else(|| trimmed.strip_prefix("groups:"))
        .or_else(|| trimmed.strip_prefix("g:"))
    {
        let mut names = Vec::new();
        for part in rest.split(',') {
            let name = part.trim().to_ascii_lowercase();
            if name.is_empty() {
                continue;
            }
            if !names.contains(&name) {
                names.push(name);
            }
        }
        return match names.len() {
            0 => anyhow::bail!("group target '{trimmed}' is missing a group name"),
            1 => Ok(AgentBoardTarget::Group {
                name: names.into_iter().next().unwrap(),
            }),
            _ => Ok(AgentBoardTarget::Groups { names }),
        };
    }

    let mut users = Vec::new();
    for part in trimmed.split(',') {
        let handle = part.trim().trim_start_matches('@').to_ascii_lowercase();
        if handle.is_empty() {
            continue;
        }
        if !users.contains(&handle) {
            users.push(handle);
        }
    }
    if users.is_empty() {
        anyhow::bail!("user target '{trimmed}' is empty");
    }
    Ok(AgentBoardTarget::Users { users })
}

fn format_status_compact(status: &AgentBoardStatus) -> String {
    let handle = status
        .profile
        .as_ref()
        .map(|p| format!("@{}", p.handle))
        .unwrap_or_else(|| "-".into());
    let groups = status
        .profile
        .as_ref()
        .filter(|p| !p.groups.is_empty())
        .map(|p| p.groups.join(","))
        .unwrap_or_else(|| "-".into());
    let account = status.gcloud_account.as_deref().unwrap_or("-");
    let err = status
        .last_error
        .as_deref()
        .map(|e| format!(" error={e:?}"))
        .unwrap_or_default();
    format!(
        "enabled={} phase={:?} handle={} groups={} unread={} account={} url={}{}\n",
        status.enabled,
        status.phase,
        handle,
        groups,
        status.unread_count,
        account,
        status.base_url,
        err
    )
}

fn format_me_compact(val: &Value) -> String {
    let profile = &val["profile"];
    let handle = profile["handle"].as_str().unwrap_or("-");
    let name = profile["display_name"].as_str().unwrap_or("");
    let email = profile["email"].as_str().unwrap_or("-");
    let groups: Vec<&str> = profile["groups"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let unread = val["unread_count"].as_u64().unwrap_or(0);
    let groups_str = if groups.is_empty() {
        "-".to_owned()
    } else {
        groups.join(",")
    };
    format!("@{handle} ({email}) name={name:?} groups=[{groups_str}] unread={unread}\n")
}

fn format_directory_compact(val: &Value) -> String {
    let mut out = String::new();
    for user in val["users"].as_array().into_iter().flatten() {
        let handle = user["handle"].as_str().unwrap_or("-");
        let name = user["display_name"].as_str().unwrap_or("");
        let groups: Vec<&str> = user["groups"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        let groups_str = if groups.is_empty() {
            "-".to_owned()
        } else {
            groups.join(",")
        };
        let label = if name.trim().is_empty() {
            format!("@{handle}")
        } else {
            format!("@{handle} ({name})")
        };
        out.push_str(&format!("{label} groups=[{groups_str}]\n"));
    }
    let groups: Vec<String> = val["groups"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|g| {
            let name = g["name"].as_str()?;
            let count = g["member_count"].as_u64().unwrap_or(0);
            Some(format!("{name}({count})"))
        })
        .collect();
    if !groups.is_empty() {
        out.push_str(&format!("groups: {}\n", groups.join(", ")));
    }
    out
}

fn format_inbox_compact(val: &Value) -> String {
    let items = val["items"].as_array();
    let Some(items) = items else {
        return format!("{val}\n");
    };
    if items.is_empty() {
        return "No messages.\n".to_owned();
    }
    let mut out = String::new();
    for item in items {
        let status = item["status"].as_str().unwrap_or("-");
        let msg = &item["message"];
        out.push_str(&format_single_message(msg, Some(status)));
    }
    out
}

fn format_messages_compact(val: &Value) -> String {
    let msgs = val["messages"].as_array();
    let Some(msgs) = msgs else {
        return format!("{val}\n");
    };
    if msgs.is_empty() {
        return "No messages.\n".to_owned();
    }
    let mut out = String::new();
    for msg in msgs {
        out.push_str(&format_single_message(msg, None));
    }
    out
}

fn format_send_compact(val: &Value) -> String {
    if val.get("message").is_some() {
        return format_single_message(&val["message"], Some("sent"));
    }
    format!("{val}\n")
}

fn format_single_message(msg: &Value, status: Option<&str>) -> String {
    let id = msg["id"].as_i64().unwrap_or(0);
    let sender = msg["sender_handle"].as_str().unwrap_or("-");
    let kind = msg["kind"].as_str().unwrap_or("fyi");
    let priority = msg["priority"].as_str().unwrap_or("normal");
    let subject = msg["subject"].as_str().unwrap_or("");
    let body = msg["body"].as_str().unwrap_or("").replace('\n', " ");
    let prefix = match status {
        Some(s) => format!("#{id} [{s}]"),
        None => format!("#{id}"),
    };
    format!("{prefix} @{sender} [{kind}/{priority}] {subject}: {body}\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_target_supports_all_group_and_user_forms() {
        assert_eq!(parse_target("all").unwrap(), AgentBoardTarget::All);
        assert_eq!(parse_target("@ALL").unwrap(), AgentBoardTarget::All);
        assert_eq!(
            parse_target("group:strata").unwrap(),
            AgentBoardTarget::Group {
                name: "strata".into()
            }
        );
        assert_eq!(
            parse_target("group:Platform, strata, platform").unwrap(),
            AgentBoardTarget::Groups {
                names: vec!["platform".into(), "strata".into()]
            }
        );
        assert_eq!(
            parse_target("@nick").unwrap(),
            AgentBoardTarget::Users {
                users: vec!["nick".into()]
            }
        );
        assert_eq!(
            parse_target("nick,@raahim").unwrap(),
            AgentBoardTarget::Users {
                users: vec!["nick".into(), "raahim".into()]
            }
        );
        assert!(parse_target("").is_err());
        assert!(parse_target("group:").is_err());
    }

    #[test]
    fn merge_register_groups_preserves_none_and_supports_clear() {
        assert_eq!(merge_register_groups(None, Vec::new()), None);
        assert_eq!(
            merge_register_groups(Some(vec!["".into()]), Vec::new()),
            Some(Vec::new())
        );
        assert_eq!(
            merge_register_groups(
                Some(vec!["Platform".into(), "strata".into()]),
                vec!["infra".into(), "strata".into()]
            ),
            Some(vec!["platform".into(), "strata".into(), "infra".into()])
        );
    }

    #[test]
    fn compact_formatters_render_clean_lines() {
        let inbox = json!({
            "items": [{
                "status": "unread",
                "message": {
                    "id": 1,
                    "sender_handle": "nick",
                    "kind": "question",
                    "priority": "high",
                    "subject": "Backfill",
                    "body": "Finished?"
                }
            }]
        });
        assert_eq!(
            format_inbox_compact(&inbox),
            "#1 [unread] @nick [question/high] Backfill: Finished?\n"
        );
    }
}
