//! The board tools against a fake engine: what they send it, for which chat,
//! and when `board_wait` wakes.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use futures::StreamExt as _;
use serde_json::{Value, json};
use zeron_rpc::{RpcError, RpcReply, RpcService, memory_client};

use super::*;
use crate::zeron::{Origin, Zeron};

const CHAT: &str = "8f0c7c1e-0b55-4bd6-9a51-6f3c1f6c2a10";

/// The engine's board half: answers from `view`, which a test moves on,
/// and records every call.
struct Engine {
    view: tokio::sync::watch::Sender<Value>,
    calls: Mutex<Vec<(String, Value)>>,
}

impl Engine {
    fn new(view: Value) -> Arc<Self> {
        Arc::new(Self { view: tokio::sync::watch::channel(view).0, calls: Mutex::new(Vec::new()) })
    }

    fn calls(&self, method: &str) -> Vec<Value> {
        self.calls.lock().unwrap().iter().filter(|(m, _)| m == method).map(|(_, p)| p.clone()).collect()
    }
}

#[async_trait]
impl RpcService for Engine {
    async fn handle(&self, method: &str, params: Value) -> Result<RpcReply, RpcError> {
        self.calls.lock().unwrap().push((method.to_owned(), params.clone()));
        match method {
            methods::BOARD_START | methods::BOARD_READ => Ok(RpcReply::Value(self.view.borrow().clone())),
            methods::BOARD_SAY => Ok(RpcReply::Value(json!({ "message": { "seq": 9, "kind": "human", "text": params["text"] } }))),
            methods::BOARD_CANCEL => Ok(RpcReply::Value(json!({ "cancelled": params.get("taskIds").cloned().unwrap_or(json!(["bt_all"])) }))),
            methods::WATCH_BOARD => {
                let rx = self.view.subscribe();
                Ok(RpcReply::Stream(
                    futures::stream::unfold((rx, false), |(mut rx, sent)| async move {
                        if sent {
                            rx.changed().await.ok()?;
                        }
                        let value = rx.borrow_and_update().clone();
                        Some((value, (rx, true)))
                    })
                    .boxed(),
                ))
            }
            other => Err(RpcError::UnknownMethod(other.into())),
        }
    }
}

fn view(tasks: Value, asks: Value, messages: Value) -> Value {
    json!({ "chatId": CHAT, "threadKey": format!("crew:{CHAT}"), "folder": "/work/.crew/board/x", "version": 1,
        "thread": { "title": "Count the lines", "agents": 3, "counts": { "ready": 1 } },
        "tasks": tasks, "asks": asks, "messages": messages })
}

fn ready() -> Value {
    json!([{ "id": "bt_1first", "title": "Count server lines", "status": "ready", "attempts": 0, "maxAttempts": 3 }])
}

fn tools(engine: &Arc<Engine>, origin: Origin) -> Tools {
    Tools::new(Arc::new(Zeron::with_client(memory_client(engine.clone()), origin)))
}

fn lead() -> Origin {
    Origin { chat_id: Some(CHAT.into()), board: true, ..Default::default() }
}

#[tokio::test]
async fn the_board_tools_are_offered_to_a_chat_whose_engine_leads_boards_and_nowhere_else() {
    let engine = Engine::new(view(ready(), json!([]), json!([])));
    assert!(tools(&engine, lead()).has(BOARD_START));
    let no_board = tools(&engine, Origin { chat_id: Some(CHAT.into()), ..Default::default() });
    assert!(NAMES.iter().all(|name| !no_board.has(name)), "a sandbox host's agents work the Board with vb");
    let no_chat = tools(&engine, Origin { board: true, ..Default::default() });
    assert!(!no_chat.has(BOARD_STATUS));
    assert!(no_board.call(BOARD_START, json!({ "tasks": [] })).await.is_err());
    assert!(engine.calls(methods::BOARD_START).is_empty());
}

#[tokio::test]
async fn a_round_goes_to_the_engine_for_the_calling_chat_in_the_board_s_words() {
    let engine = Engine::new(view(ready(), json!([]), json!([])));
    let tools = tools(&engine, lead());
    let args = json!({
        "tasks": [{ "title": "Count server lines", "body": "Count them." }, { "title": "Add up", "body": "Sum.", "after": [0] }],
        "agents": 4, "model": "anthropic/claude-opus-5-5", "harness": "claude-code", "effort": "high", "swarm": "off",
        "chat": "someone-else-entirely",
    });
    let reply = tools.call(BOARD_START, args.clone()).await.unwrap();

    let sent = &engine.calls(methods::BOARD_START)[0];
    assert_eq!(sent["chatId"], CHAT, "the calling chat, never one the model names");
    assert_eq!(sent["settings"], "model:anthropic/claude-opus-5-5 harness:claude-code effort:high swarm:off");
    assert_eq!(sent["agents"], 4);
    assert_eq!(sent["tasks"][1], json!({ "title": "Add up", "body": "Sum.", "after": [0] }));
    let id = sent["requestId"].as_str().unwrap();
    assert!((8..=80).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'), "{id}");
    assert_eq!(reply["board"], "/work/.crew/board/x/BOARD.md");
    assert_eq!(reply["tasks"][0]["state"], "queued");
    assert!(reply["next"].as_str().unwrap().contains("board_wait"));

    // The same round again is the same request; another round isn't.
    tools.call(BOARD_START, args).await.unwrap();
    tools.call(BOARD_START, json!({ "tasks": [{ "title": "Other", "body": "x" }] })).await.unwrap();
    let ids: Vec<Value> = engine.calls(methods::BOARD_START).iter().map(|sent| sent["requestId"].clone()).collect();
    assert_eq!(ids[0], ids[1]);
    assert_ne!(ids[0], ids[2]);
}

#[tokio::test]
async fn settings_are_single_words() {
    let engine = Engine::new(view(ready(), json!([]), json!([])));
    let refused = tools(&engine, lead())
        .call(BOARD_START, json!({ "tasks": [{ "title": "t", "body": "b" }], "model": "claude opus" }))
        .await
        .unwrap_err();
    assert!(refused.contains("model is one word"), "{refused}");
    assert!(engine.calls(methods::BOARD_START).is_empty());
}

#[tokio::test]
async fn board_wait_wakes_on_what_the_lead_has_not_seen_yet() {
    let engine = Engine::new(view(ready(), json!([]), json!([])));
    let tools = Arc::new(tools(&engine, lead()));
    tools.call(BOARD_STATUS, json!({})).await.unwrap();

    // Nothing new: it waits out its time.
    let waited = tools.call(BOARD_WAIT, json!({ "timeout_secs": 1 })).await.unwrap();
    assert_eq!(waited["woke"], "timed out");

    // A task finishes while it waits.
    let waiting = {
        let tools = tools.clone();
        tokio::spawn(async move { tools.call(BOARD_WAIT, json!({ "timeout_secs": 30 })).await })
    };
    tokio::time::sleep(Duration::from_millis(100)).await;
    engine.view.send_replace(view(
        json!([{ "id": "bt_1first", "title": "Count server lines", "status": "done", "result": "983 lines." }]),
        json!([]),
        json!([]),
    ));
    let woke = waiting.await.unwrap().unwrap();
    assert_eq!(woke["woke"], "tasks finished");
    assert_eq!(woke["changed"][0]["result"], "983 lines.");

    // Seen now: the next wait doesn't wake on it again, but on a question.
    let waiting = {
        let tools = tools.clone();
        tokio::spawn(async move { tools.call(BOARD_WAIT, json!({ "timeout_secs": 30 })).await })
    };
    tokio::time::sleep(Duration::from_millis(100)).await;
    engine.view.send_replace(view(
        json!([{ "id": "bt_1first", "title": "Count server lines", "status": "done", "result": "983 lines." }]),
        json!([{ "messageId": "bms_3", "taskId": "bt_1first", "text": "Blank lines too?" }]),
        json!([]),
    ));
    let woke = waiting.await.unwrap().unwrap();
    assert_eq!(woke["woke"], "an agent asked a question");
    assert_eq!(woke["asks"][0]["question"], "Blank lines too?");
    assert!(woke["next"].as_str().unwrap().contains("board_say"));
}

#[tokio::test]
async fn waiting_until_done_wakes_once_nothing_is_open() {
    let engine = Engine::new(view(ready(), json!([]), json!([])));
    let tools = Arc::new(tools(&engine, lead()));
    let waiting = {
        let tools = tools.clone();
        tokio::spawn(async move { tools.call(BOARD_WAIT, json!({ "until": "done", "timeout_secs": 30 })).await })
    };
    tokio::time::sleep(Duration::from_millis(100)).await;
    let mut finished = view(json!([{ "id": "bt_1first", "title": "Count server lines", "status": "done" }]), json!([]),
        json!([{ "seq": 5, "kind": "summary", "text": "1 of 1 done." }]));
    finished["thread"]["counts"] = json!({ "done": 1 });
    engine.view.send_replace(finished);
    let woke = waiting.await.unwrap().unwrap();
    assert_eq!(woke["woke"], "no work is open");
    assert_eq!(woke["summary"], "1 of 1 done.");
}

#[tokio::test]
async fn a_note_and_a_cancel_name_only_the_calling_chat() {
    let engine = Engine::new(view(ready(), json!([]), json!([])));
    let tools = tools(&engine, lead());
    let said = tools.call(BOARD_SAY, json!({ "text": "Count blank lines too.", "chat": "other" })).await.unwrap();
    assert_eq!(said["said"], true);
    let sent = &engine.calls(methods::BOARD_SAY)[0];
    assert_eq!(sent["chatId"], CHAT);
    assert_eq!(sent["text"], "Count blank lines too.");
    assert!(sent["requestId"].as_str().unwrap().starts_with("crew-note-"));

    let cancelled = tools.call(BOARD_CANCEL, json!({ "task_ids": ["bt_1first"] })).await.unwrap();
    assert_eq!(cancelled["cancelled"], json!(["bt_1first"]));
    assert_eq!(engine.calls(methods::BOARD_CANCEL)[0], json!({ "chatId": CHAT, "taskIds": ["bt_1first"] }));
    tools.call(BOARD_CANCEL, json!({})).await.unwrap();
    assert_eq!(engine.calls(methods::BOARD_CANCEL)[1], json!({ "chatId": CHAT }), "no ids: all open work");
}
