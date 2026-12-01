//! Crew: the board tools, for a chat leading Scaffold's Board (the engine's
//! `crew_board.rs`, docs/crew/crew-board.md). Each names only the calling
//! chat (this server's origin), never one the model gives. Offered only
//! where the engine leads boards (`Origin::board`): a Crew desktop signed in
//! to Scaffold, never a Scaffold session's own host, whose agents work the
//! Board with `vb`.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use serde_json::{Value, json};
use zeron_rpc::{RpcError, methods};

use super::{ToolDef, Tools};

pub(super) const BOARD_START: &str = "board_start";
pub(super) const BOARD_STATUS: &str = "board_status";
pub(super) const BOARD_WAIT: &str = "board_wait";
pub(super) const BOARD_SAY: &str = "board_say";
pub(super) const BOARD_CANCEL: &str = "board_cancel";

pub(super) const NAMES: [&str; 5] = [BOARD_START, BOARD_STATUS, BOARD_WAIT, BOARD_SAY, BOARD_CANCEL];

const DEFAULT_WAIT: Duration = Duration::from_secs(600);
const MAX_WAIT: Duration = Duration::from_secs(3600);
/// A result or line as a tool quotes it (its task file has it whole).
const QUOTE_CHARS: usize = 600;

pub(super) fn catalog() -> Vec<ToolDef> {
    vec![
        ToolDef {
            name: BOARD_START,
            description: "Use this when the person asks for a swarm, for several or parallel agents, or for work in Ashler-AI/ashler-platform that splits into independent parts big enough for a session and a pull request each; for quick lookups, and for work in this checkout, use your own subagents instead. It starts a round of tasks on Scaffold's Board, led by your chat. Each task runs as its own agent in a Scaffold session (shared compute, as you: your Scaffold sessions, Agent Auth accounts and GitHub identity), working in a fresh checkout of Ashler-AI/ashler-platform at master. Agents may split their task into more tasks, open pull requests (auto-merge turned on) and report back; a task whose agent dies is retried. Give each task a short title and a body an agent with no other context can act on; `after` makes a task wait for earlier ones of this round (by index), for a final merge or review step. `agents` is how many run at once (default 3; the Board caps it). `model`, `harness`, `effort` and `swarm` choose how they work; left out, your Board defaults apply. Your board is kept in your chat's folder, `.crew/board/<your chat>/BOARD.md` (each task whole in `tasks/<id>.md`), rewritten as the round goes: read it, call board_status, or call board_wait to sleep until a task finishes or an agent asks something. Give the person the answer's `page`: the board's live page, which opens in Crew's browser panel beside this chat. Steer every agent with board_say; stop work with board_cancel. Calling again with the same tasks and settings gives the same round back; another round adds to the same board.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "tasks": {
                        "type": "array", "minItems": 1, "maxItems": 25,
                        "items": {
                            "type": "object",
                            "properties": {
                                "title": { "type": "string", "description": "Two to five words." },
                                "body": { "type": "string", "description": "Everything the agent needs: the goal, where to look, what done means, what to report." },
                                "after": { "type": "array", "items": { "type": "integer", "minimum": 0 }, "description": "Earlier tasks of this round (0-based indexes) that must be done first." }
                            },
                            "required": ["title", "body"]
                        }
                    },
                    "agents": { "type": "integer", "minimum": 1, "maximum": 50, "description": "Agents running at once on your board (default 3; the Board caps it)." },
                    "model": { "type": "string", "description": "provider/model, e.g. anthropic/claude-opus-5-5 or openai/gpt-6.1-sol." },
                    "harness": { "type": "string", "enum": ["codex", "claude-code", "omp", "antigravity"] },
                    "effort": { "type": "string", "enum": ["low", "medium", "high", "xhigh", "max"] },
                    "swarm": { "type": ["string", "integer"], "description": "Whether each agent may split its task into more tasks: \"off\" (the default: each works alone), \"on\", or the most tasks one may add (1 to 25)." },
                    "request_id": { "type": "string", "description": "Optional, 8 to 80 letters, digits, '_' or '-'. The same id again gives the same round back; by default it's made from the round's own tasks and settings." }
                },
                "required": ["tasks"]
            }),
        },
        ToolDef {
            name: BOARD_STATUS,
            description: "Your board as it stands, read from Scaffold now: each task's state (waiting, queued, starting, working, done, failed, cancelled), its agent's latest line or its result, its agent's chat (read it with read_chat), the questions agents wait on, and the latest round's summary. Results are cut short here; `tasks/<id>.md` in the board's folder has each whole.",
            input_schema: json!({ "type": "object", "properties": {} }),
        },
        ToolDef {
            name: BOARD_WAIT,
            description: "Sleep until your board changes in a way you'd act on: a task finishes, fails or is cancelled, an agent asks a question, or a round's summary comes. With until \"done\", until no work is open (or an agent asks). Returns at once when that already happened after your last board tool call in this turn. Returns why it woke, the tasks that changed, and the board.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "timeout_secs": { "type": "integer", "minimum": 1, "maximum": 3600, "description": "Default 600." },
                    "until": { "type": "string", "enum": ["change", "done"], "description": "Default change." }
                }
            }),
        },
        ToolDef {
            name: BOARD_SAY,
            description: "A note to every agent on your board, as its lead: steering, more context, or the answer to a question an agent asked (they read notes between steps). Agents that start later read it too.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "text": { "type": "string", "description": "At most 16,000 characters." },
                    "request_id": { "type": "string", "description": "Optional: the same id again sends nothing new." }
                },
                "required": ["text"]
            }),
        },
        ToolDef {
            name: BOARD_CANCEL,
            description: "Cancel open work on your board: the tasks in task_ids, or every open task. Their agents stop; finished results stay.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "task_ids": { "type": "array", "items": { "type": "string" }, "minItems": 1, "maxItems": 50 }
                }
            }),
        },
    ]
}

/// What the lead was last shown: so a wait wakes on what's new to it.
#[derive(Debug, Clone, Default)]
pub(super) struct Seen {
    statuses: HashMap<String, String>,
    asks: HashSet<String>,
    summary: Option<i64>,
}

impl Seen {
    fn of(view: &Value) -> Self {
        Self {
            statuses: tasks(view)
                .iter()
                .filter_map(|task| Some((text(task, "id")?.to_owned(), text(task, "status")?.to_owned())))
                .collect(),
            asks: list(view, "asks").iter().filter_map(|ask| text(ask, "messageId").map(str::to_owned)).collect(),
            summary: summary(view).and_then(|message| message.get("seq").and_then(Value::as_i64)),
        }
    }
}

fn list<'a>(value: &'a Value, key: &str) -> &'a [Value] {
    value.get(key).and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[])
}

fn tasks(view: &Value) -> &[Value] {
    list(view, "tasks")
}

fn text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str).filter(|text| !text.trim().is_empty())
}

fn summary(view: &Value) -> Option<&Value> {
    list(view, "messages").iter().rev().find(|message| text(message, "kind") == Some("summary"))
}

fn terminal(status: &str) -> bool {
    matches!(status, "done" | "failed" | "cancelled")
}

fn open_work(view: &Value) -> bool {
    let counted = view
        .pointer("/thread/counts")
        .map(|counts| ["blocked", "ready", "claimed"].iter().any(|key| counts.get(key).and_then(Value::as_u64).unwrap_or(0) > 0))
        .unwrap_or(false);
    counted
        || tasks(view).iter().any(|task| text(task, "status").is_some_and(|status| !terminal(status)))
        || !list(view, "asks").is_empty()
}

/// A task's state in a word (the board file's words).
fn state(task: &Value) -> &'static str {
    match text(task, "status").unwrap_or_default() {
        "blocked" => "waiting",
        "ready" => "queued",
        "claimed" if task.pointer("/worker/status").and_then(Value::as_str) == Some("starting") => "starting",
        "claimed" => "working",
        "done" => "done",
        "failed" => "failed",
        "cancelled" => "cancelled",
        _ => "unknown",
    }
}

fn quote(text: &str) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= QUOTE_CHARS {
        return flat;
    }
    flat.chars().take(QUOTE_CHARS - 1).collect::<String>() + "…"
}

/// One task as the lead reads it.
fn task_line(task: &Value) -> Value {
    let mut line = json!({
        "id": task.get("id"),
        "title": text(task, "shortTitle").or_else(|| text(task, "title")),
        "state": state(task),
    });
    let attempts = task.get("attempts").and_then(Value::as_u64).unwrap_or(0);
    if attempts > 1 {
        line["attempts"] = json!(format!("{attempts} of {}", task.get("maxAttempts").and_then(Value::as_u64).unwrap_or(attempts)));
    }
    let status = text(task, "status").unwrap_or_default();
    if terminal(status) {
        if let Some(result) = text(task, "result") {
            line["result"] = json!(quote(result));
        }
    } else if let Some(progress) = text(task, "progress") {
        line["line"] = json!(quote(progress));
    }
    if status == "blocked" && !list(task, "dependsOn").is_empty() {
        line["after"] = task["dependsOn"].clone();
    }
    if let Some(chat) = task.pointer("/worker/crew/sessionId").and_then(Value::as_str) {
        line["chat"] = json!(chat);
    }
    line
}

/// The board as a tool answers it: what the lead acts on, briefly.
fn brief(view: &Value) -> Value {
    let folder = text(view, "folder");
    let titles: HashMap<&str, &str> = tasks(view)
        .iter()
        .filter_map(|task| Some((text(task, "id")?, text(task, "shortTitle").or_else(|| text(task, "title"))?)))
        .collect();
    let asks: Vec<Value> = list(view, "asks")
        .iter()
        .map(|ask| {
            let task = text(ask, "taskId");
            json!({ "task": task, "title": task.and_then(|id| titles.get(id)), "question": text(ask, "text").map(quote), "at": ask.get("createdAt") })
        })
        .collect();
    let open = open_work(view);
    let next = if !asks.is_empty() {
        "An agent waits on an answer: reply with board_say."
    } else if open {
        "Agents are working: board_wait sleeps until a task finishes or an agent asks."
    } else if tasks(view).is_empty() {
        "Nothing on the board yet."
    } else {
        "Every task has finished; each one's whole result is in tasks/<id>.md."
    };
    let mut out = json!({
        "board": folder.map(|folder| format!("{folder}/BOARD.md")),
        "page": text(view, "page"),
        "title": view.pointer("/thread/title"),
        "agents": view.pointer("/thread/agents"),
        "counts": view.pointer("/thread/counts"),
        "open": open,
        "asks": asks,
        "tasks": tasks(view).iter().map(task_line).collect::<Vec<_>>(),
        "next": next,
    });
    if let Some(summary) = summary(view) {
        out["summary"] = json!(text(summary, "text").unwrap_or_default());
    }
    if let Some(error) = text(view, "error") {
        out["error"] = json!(error);
    }
    out
}

/// What woke a wait, if anything: against what the lead last saw.
fn woke(seen: &Seen, view: &Value, until_done: bool) -> Option<(&'static str, Vec<Value>)> {
    let finished: Vec<Value> = tasks(view)
        .iter()
        .filter(|task| {
            let (Some(id), Some(status)) = (text(task, "id"), text(task, "status")) else { return false };
            terminal(status) && seen.statuses.get(id).map(String::as_str) != Some(status)
        })
        .map(task_line)
        .collect();
    let asked = list(view, "asks").iter().any(|ask| text(ask, "messageId").is_some_and(|id| !seen.asks.contains(id)));
    if asked {
        return Some(("an agent asked a question", finished));
    }
    if until_done {
        return (!open_work(view)).then_some(("no work is open", finished));
    }
    let summarized = summary(view).and_then(|message| message.get("seq").and_then(Value::as_i64)) > seen.summary;
    if !finished.is_empty() {
        return Some(("tasks finished", finished));
    }
    summarized.then_some(("a round's summary came", finished))
}

fn plain(error: RpcError) -> String {
    match error {
        RpcError::Failed(message) | RpcError::BadParams(message) => message,
        RpcError::UnknownMethod(_) => "This Crew doesn't lead boards yet; update Crew to use them.".into(),
        other => other.to_string(),
    }
}

/// `model:… harness:… effort:… swarm:…` from the tool's fields, each one
/// word (the Board checks what they mean).
fn settings_words(args: &Value) -> Result<Option<String>, String> {
    let mut words = Vec::new();
    for key in ["model", "harness", "effort", "swarm"] {
        let value = match args.get(key) {
            None | Some(Value::Null) => continue,
            Some(Value::String(text)) => text.trim().to_owned(),
            Some(Value::Number(number)) => number.to_string(),
            Some(_) => return Err(format!("{key} is a word")),
        };
        if value.is_empty() {
            continue;
        }
        if value.chars().any(char::is_whitespace) || value.len() > 128 {
            return Err(format!("{key} is one word"));
        }
        words.push(format!("{key}:{value}"));
    }
    Ok((!words.is_empty()).then(|| words.join(" ")))
}

/// A stable id for what was asked: the same call again replays.
fn request_id(kind: &str, parts: &[&str]) -> String {
    // FNV-1a, twice over (two seeds): an id, not a secret.
    let hash = |seed: u64| {
        parts.iter().fold(seed, |hash, part| {
            part.bytes().chain(std::iter::once(0xff)).fold(hash, |hash, byte| (hash ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3))
        })
    };
    format!("crew-{kind}-{:016x}{:016x}", hash(0xcbf2_9ce4_8422_2325), hash(0x6c62_272e_07bb_0142))
}

impl Tools {
    /// A board tool, for the calling chat only.
    pub(super) async fn board(&self, tool: &str, args: Value) -> Result<Value, String> {
        let Some(chat) = self.zeron.origin().chat_id.clone() else {
            return Err("The board tools lead from a chat: call them from a chat's agent.".into());
        };
        let args = if args.is_null() { json!({}) } else { args };
        if !args.is_object() {
            return Err("invalid arguments: expected an object".into());
        }
        let view = match tool {
            BOARD_START => {
                let raw = args.get("tasks").and_then(Value::as_array).ok_or("tasks: give 1 to 25 tasks")?;
                let tasks: Vec<Value> = raw
                    .iter()
                    .map(|task| {
                        json!({
                            "title": task.get("title").and_then(Value::as_str).unwrap_or_default(),
                            "body": task.get("body").and_then(Value::as_str).unwrap_or_default(),
                            "after": task.get("after").cloned().filter(Value::is_array).unwrap_or_else(|| json!([])),
                        })
                    })
                    .collect();
                let settings = settings_words(&args)?;
                let agents = match args.get("agents") {
                    None | Some(Value::Null) => None,
                    Some(value) => Some(value.as_u64().filter(|n| (1..=50).contains(n)).ok_or("agents is a whole number from 1 to 50")?),
                };
                let id = match args.get("request_id").and_then(Value::as_str).map(str::trim).filter(|id| !id.is_empty()) {
                    Some(id) => id.to_owned(),
                    None => {
                        let (listed, count) = (Value::Array(tasks.clone()).to_string(), agents.map(|n| n.to_string()).unwrap_or_default());
                        request_id("round", &[chat.as_str(), listed.as_str(), settings.as_deref().unwrap_or(""), count.as_str()])
                    }
                };
                let mut params = json!({ "chatId": chat, "tasks": tasks, "requestId": id });
                if let Some(settings) = settings {
                    params["settings"] = json!(settings);
                }
                if let Some(agents) = agents {
                    params["agents"] = json!(agents);
                }
                self.zeron.call_rpc(methods::BOARD_START, params).await.map_err(plain)?
            }
            BOARD_STATUS => self
                .zeron
                .call_rpc(methods::BOARD_READ, json!({ "chatId": chat, "refresh": true }))
                .await
                .map_err(plain)?,
            BOARD_WAIT => return self.board_wait(&chat, &args).await,
            BOARD_SAY => {
                let note = args.get("text").and_then(Value::as_str).map(str::trim).filter(|t| !t.is_empty()).ok_or("text: say something")?;
                let minute = chrono::Utc::now().format("%Y%m%d%H%M").to_string();
                let id = match args.get("request_id").and_then(Value::as_str).map(str::trim).filter(|id| !id.is_empty()) {
                    Some(id) => id.to_owned(),
                    None => request_id("note", &[chat.as_str(), note, minute.as_str()]),
                };
                let said = self
                    .zeron
                    .call_rpc(methods::BOARD_SAY, json!({ "chatId": chat, "text": note, "requestId": id }))
                    .await
                    .map_err(plain)?;
                return Ok(json!({ "said": true, "message": said.get("message"), "next": "Agents read it between steps; board_wait wakes when one finishes or asks." }));
            }
            BOARD_CANCEL => {
                let mut params = json!({ "chatId": chat });
                if let Some(ids) = args.get("task_ids").filter(|ids| !ids.is_null()) {
                    params["taskIds"] = ids.clone();
                }
                let cancelled = self.zeron.call_rpc(methods::BOARD_CANCEL, params).await.map_err(plain)?;
                return Ok(json!({ "cancelled": cancelled.get("cancelled") }));
            }
            other => return Err(format!("unknown tool: {other}")),
        };
        *self.board_seen.lock().await = Some(Seen::of(&view));
        Ok(brief(&view))
    }

    /// Wait on the board's stream until something the lead hasn't seen.
    async fn board_wait(&self, chat: &str, args: &Value) -> Result<Value, String> {
        let timeout = args
            .get("timeout_secs")
            .and_then(Value::as_u64)
            .map(Duration::from_secs)
            .unwrap_or(DEFAULT_WAIT)
            .clamp(Duration::from_secs(1), MAX_WAIT);
        let until_done = args.get("until").and_then(Value::as_str) == Some("done");
        let mut stream = self
            .zeron
            .subscribe(methods::WATCH_BOARD, json!({ "chatId": chat }))
            .await
            .map_err(|error| {
                let words = format!("{error:#}");
                words.split_once(": ").map(|(_, rest)| rest.to_owned()).unwrap_or(words)
            })?;
        let first = stream.recv().await.ok_or("the board's stream ended")?;
        let seen = self.board_seen.lock().await.clone().unwrap_or_else(|| Seen::of(&first));
        let deadline = tokio::time::Instant::now() + timeout;
        let mut view = first;
        loop {
            if let Some((reason, changed)) = woke(&seen, &view, until_done) {
                *self.board_seen.lock().await = Some(Seen::of(&view));
                let mut out = brief(&view);
                out["woke"] = json!(reason);
                out["changed"] = json!(changed);
                return Ok(out);
            }
            match tokio::time::timeout_at(deadline, stream.recv()).await {
                Ok(Some(next)) => view = next,
                Ok(None) => return Err("the board's stream ended; call board_status".into()),
                Err(_) => {
                    let mut out = brief(&view);
                    out["woke"] = json!("timed out");
                    out["changed"] = json!([]);
                    return Ok(out);
                }
            }
        }
    }
}

#[cfg(test)]
#[path = "board_tests.rs"]
mod tests;
