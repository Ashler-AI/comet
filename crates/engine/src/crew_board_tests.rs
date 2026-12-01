//! Crew's boards (crew_board.rs) against a scripted Board, and its calls
//! against a loopback Scaffold.

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use zeron_harness::CancellationToken;
use zeron_rpc::StaticToken;

use super::*;
use crate::crew_cloud::scaffold::tests::{mock_steps, ok, status};

const CHAT: &str = "8f0c7c1e-0b55-4bd6-9a51-6f3c1f6c2a10";
const HERE: &str = "device-here";

/// A Board that answers from a script and records every call.
#[derive(Default)]
struct Scripted {
    answers: Mutex<HashMap<String, VecDeque<Result<Value, BoardError>>>>,
    /// What every op answers once its script is spent.
    after: Mutex<HashMap<String, Result<Value, BoardError>>>,
    calls: Mutex<Vec<(String, Value)>>,
}

impl Scripted {
    fn answer(&self, op: &str, answer: Result<Value, BoardError>) {
        lock(&self.answers).entry(op.to_owned()).or_default().push_back(answer);
    }

    fn then_always(&self, op: &str, answer: Result<Value, BoardError>) {
        lock(&self.after).insert(op.to_owned(), answer);
    }

    fn calls(&self, op: &str) -> Vec<Value> {
        lock(&self.calls).iter().filter(|(called, _)| called == op).map(|(_, body)| body.clone()).collect()
    }
}

#[async_trait]
impl LeadApi for Scripted {
    async fn call(&self, op: &str, body: Value) -> Result<Value, BoardError> {
        lock(&self.calls).push((op.to_owned(), body));
        if let Some(answer) = lock(&self.answers).get_mut(op).and_then(VecDeque::pop_front) {
            return answer;
        }
        lock(&self.after)
            .get(op)
            .cloned()
            .unwrap_or_else(|| Err(BoardError::Unreachable(format!("no answer scripted for {op}"))))
    }
}

/// This device's chats: one lead chat, in `cwd`.
struct Chats {
    cwd: Option<String>,
    device: String,
}

impl LeadChats for Chats {
    fn device_id(&self) -> String {
        HERE.to_owned()
    }

    fn chat(&self, chat_id: &str) -> Option<LeadChat> {
        (chat_id == CHAT).then(|| LeadChat { device_id: self.device.clone(), cwd: self.cwd.clone() })
    }
}

fn quick() -> Timing {
    Timing {
        open: Duration::from_millis(20),
        linger: Duration::from_millis(30),
        linger_for: Duration::from_millis(250),
        backoff_max: Duration::from_millis(80),
    }
}

struct World {
    boards: CrewBoard,
    api: Arc<Scripted>,
    cwd: tempfile::TempDir,
    store: tempfile::TempDir,
}

fn world_on(device: &str) -> World {
    let cwd = tempfile::tempdir().unwrap();
    let store = tempfile::tempdir().unwrap();
    let api = Arc::new(Scripted::default());
    let chats = Arc::new(Chats { cwd: Some(cwd.path().to_str().unwrap().to_owned()), device: device.to_owned() });
    let boards = CrewBoard::from_parts(api.clone(), chats, store.path().join("crew-boards"), quick(), CancellationToken::new());
    World { boards, api, cwd, store }
}

fn world() -> World {
    world_on(HERE)
}

fn thread(counts: Value) -> Value {
    json!({ "id": "bth_0123456789abcdef01234567", "threadKey": format!("crew:{CHAT}"), "title": "Count the lines",
        "agents": 4, "counts": counts, "createdAt": "2026-12-01T17:00:00Z", "updatedAt": "2026-12-01T17:00:00Z" })
}

fn task(id: &str, title: &str, status: &str, extra: Value) -> Value {
    let mut task = json!({ "id": id, "title": title, "body": format!("Do {title}."), "status": status, "attempts": 0,
        "maxAttempts": 3, "dependsOn": [], "settings": { "model": "anthropic/claude-opus-5-5", "harness": "claude-code", "swarm": 0 },
        "createdBy": "crew:lead", "createdAt": format!("2026-12-01T17:00:0{}Z", &id[3..4]), "updatedAt": "2026-12-01T17:00:00Z",
        "worker": null });
    for (key, value) in extra.as_object().cloned().unwrap_or_default() {
        task[key] = value;
    }
    task
}

fn started() -> Value {
    json!({ "ok": true, "thread": thread(json!({ "ready": 1, "blocked": 1 })), "tasks": [
        task("bt_1first", "Count server lines", "ready", json!({})),
        task("bt_2second", "Add them up", "blocked", json!({ "dependsOn": ["bt_1first"] })),
    ] })
}

fn round() -> StartParams {
    StartParams {
        chat_id: CHAT.into(),
        tasks: vec![
            TaskInput { title: "Count server lines".into(), body: "Count server.mjs's lines.".into(), after: vec![] },
            TaskInput { title: "Add them up".into(), body: "Add the counts.".into(), after: vec![0] },
        ],
        settings: Some("model:anthropic/claude-opus-5-5 harness:claude-code effort:high".into()),
        agents: Some(4),
        request_id: "round-0001".into(),
    }
}

fn read_answer(tasks: Vec<Value>, messages: Vec<Value>, asks: Vec<Value>, counts: Value, cursor: &str, more: bool) -> Value {
    json!({ "ok": true, "thread": thread(counts), "tasks": tasks, "messages": messages, "asks": asks, "cursor": cursor, "more": more })
}

fn quiet(cursor: &str, counts: Value) -> Value {
    read_answer(vec![], vec![], vec![], counts, cursor, false)
}

/// The board once `done` says so, within a few seconds. (A read that only
/// moves the cursor changes the board quietly, telling no watcher, so this
/// looks now and then too.)
async fn until(boards: &CrewBoard, done: impl Fn(&BoardView) -> bool) -> BoardView {
    let mut rx = boards.watch(CHAT).unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if done(&rx.borrow_and_update()) {
                return rx.borrow().clone();
            }
            tokio::select! {
                changed = rx.changed() => changed.unwrap(),
                _ = tokio::time::sleep(Duration::from_millis(20)) => {}
            }
        }
    })
    .await
    .expect("the board got there")
}

fn folder(world: &World) -> std::path::PathBuf {
    world.cwd.path().join(".crew").join("board").join(CHAT)
}

#[tokio::test]
async fn a_round_starts_on_the_board_and_its_board_is_in_the_lead_chats_folder() {
    let world = world();
    world.api.answer("lead-start", Ok(started()));
    world.api.then_always("lead-read", Ok(quiet("c1", json!({ "ready": 1, "blocked": 1 }))));

    let view = world.boards.start(round()).await.unwrap();

    let sent = &world.api.calls("lead-start")[0];
    assert_eq!(sent["threadKey"], format!("crew:{CHAT}"));
    assert_eq!(sent["requestId"], "round-0001");
    assert_eq!(sent["settings"], "model:anthropic/claude-opus-5-5 harness:claude-code effort:high");
    assert_eq!(sent["agents"], 4);
    assert_eq!(sent["tasks"][1], json!({ "title": "Add them up", "body": "Add the counts.", "after": [0] }));
    assert_eq!(view.tasks.len(), 2);
    assert_eq!(view.folder.as_deref(), folder(&world).to_str());
    assert!(view.open_work());

    let card = std::fs::read_to_string(folder(&world).join("BOARD.md")).unwrap();
    assert!(card.contains("# Count the lines"), "{card}");
    assert!(card.contains("[queued] **Count server lines** `bt_1first`"), "{card}");
    assert!(card.contains("[waiting] **Add them up** `bt_2second`: after bt_1first"), "{card}");
    assert!(card.contains("0 of 2 done"), "{card}");
    let whole = std::fs::read_to_string(folder(&world).join("tasks").join("bt_2second.md")).unwrap();
    assert!(whole.contains("Do Add them up."), "{whole}");
    let json: Value = serde_json::from_slice(&std::fs::read(folder(&world).join("board.json")).unwrap()).unwrap();
    assert_eq!(json["threadKey"], format!("crew:{CHAT}"));
    assert!(world.store.path().join("crew-boards").join(format!("{CHAT}.json")).is_file(), "kept in the profile store");
}

#[tokio::test]
async fn the_follower_reads_on_from_its_cursor_and_each_change_reaches_the_files() {
    let world = world();
    world.api.answer("lead-start", Ok(started()));
    let working = task("bt_1first", "Count server lines", "claimed", json!({
        "attempts": 1, "progress": "Counting lines in server.mjs",
        "worker": { "id": "bw_1", "status": "running", "sessionId": "rcs_1", "sessionUrl": "https://scaffold.example/s/rcs_1",
            "crew": { "sessionId": "agent-chat-1", "targetDeviceId": "comet-scaffold-sb1-e1" } } }));
    world.api.answer("lead-read", Ok(read_answer(vec![working], vec![], vec![], json!({ "claimed": 1, "blocked": 1 }), "c1", false)));
    // Done, its worker finished: the Board no longer names its chat.
    let done = task("bt_1first", "Count server lines", "done", json!({ "attempts": 1, "result": "server.mjs has 983 lines.",
        "worker": { "id": "bw_1", "status": "finished", "sessionId": "rcs_1", "crew": null } }));
    let next = task("bt_2second", "Add them up", "done", json!({ "attempts": 1, "result": "The total is 3060." }));
    let summary = json!({ "seq": 7, "id": "bms_7", "kind": "summary", "text": "2 of 2 done: the total is 3060.", "createdAt": "2026-12-01T17:09:00Z" });
    world.api.answer("lead-read", Ok(read_answer(vec![done, next], vec![summary], vec![], json!({ "done": 2 }), "c2", false)));
    world.api.then_always("lead-read", Ok(quiet("c2", json!({ "done": 2 }))));

    world.boards.start(round()).await.unwrap();
    let view = until(&world.boards, |view| view.summary().is_some()).await;

    let afters: Vec<Value> = world.api.calls("lead-read").iter().map(|body| body["after"].clone()).collect();
    assert_eq!(afters[0], Value::Null, "the first read starts at the newest");
    assert_eq!(afters[1], "c1", "then from its cursor");
    assert!(!view.open_work());
    assert_eq!(view.cursor.as_deref(), Some("c2"));
    let card = std::fs::read_to_string(folder(&world).join("BOARD.md")).unwrap();
    assert!(
        card.contains("[done] **Count server lines** `bt_1first`: server.mjs has 983 lines. · chat `agent-chat-1`"),
        "the finished worker keeps the chat it ran in: {card}"
    );
    assert!(card.contains("## Latest summary"), "{card}");
    assert!(card.contains("2 of 2 done: the total is 3060."), "{card}");
}

#[tokio::test]
async fn a_task_s_agent_chat_and_its_line_are_on_the_card() {
    let world = world();
    world.api.answer("lead-start", Ok(started()));
    let working = task("bt_1first", "Count server lines", "claimed", json!({
        "attempts": 2, "maxAttempts": 3, "progress": "Counting lines in server.mjs",
        "worker": { "id": "bw_1", "status": "running", "crew": { "sessionId": "agent-chat-1", "targetDeviceId": "comet-scaffold-sb1-e1" } } }));
    world.api.answer("lead-read", Ok(read_answer(vec![working], vec![], vec![], json!({ "claimed": 1, "blocked": 1 }), "c1", false)));
    world.api.then_always("lead-read", Ok(quiet("c1", json!({ "claimed": 1, "blocked": 1 }))));

    world.boards.start(round()).await.unwrap();
    until(&world.boards, |view| view.tasks.iter().any(|task| task.status == "claimed")).await;

    let card = std::fs::read_to_string(folder(&world).join("BOARD.md")).unwrap();
    assert!(
        card.contains("[working] **Count server lines** `bt_1first` (attempt 2/3): Counting lines in server.mjs · chat `agent-chat-1`"),
        "{card}"
    );
    let whole = std::fs::read_to_string(folder(&world).join("tasks").join("bt_1first.md")).unwrap();
    assert!(whole.contains("chat `agent-chat-1` on `comet-scaffold-sb1-e1`"), "{whole}");
}

#[tokio::test]
async fn a_page_cut_short_is_read_on_at_once() {
    let world = world();
    world.api.answer("lead-start", Ok(started()));
    // The first read is from the start: its `more` (older finished tasks
    // left out) isn't paged on.
    world.api.answer("lead-read", Ok(read_answer(vec![], vec![], vec![], json!({ "ready": 1, "blocked": 1 }), "c0", true)));
    world.api.answer("lead-read", Ok(read_answer(vec![task("bt_1first", "Count server lines", "claimed", json!({}))], vec![], vec![],
        json!({ "claimed": 1, "blocked": 1 }), "p1", true)));
    world.api.answer("lead-read", Ok(read_answer(vec![task("bt_2second", "Add them up", "ready", json!({}))], vec![], vec![],
        json!({ "claimed": 1, "ready": 1 }), "p2", false)));
    world.api.then_always("lead-read", Ok(quiet("p2", json!({ "claimed": 1, "ready": 1 }))));

    world.boards.start(round()).await.unwrap();
    let view = until(&world.boards, |view| view.cursor.as_deref() == Some("p2")).await;

    let reads = world.api.calls("lead-read");
    assert_eq!(reads[1]["after"], "c0", "the next read goes on from the start's cursor");
    assert_eq!(reads[2]["after"], "p1", "a cut page's cursor, read straight on");
    assert!(reads.iter().skip(1).all(|read| !read["after"].is_null()), "a short page needs no read from the start");
    assert_eq!(view.tasks.iter().map(|task| task.status.as_str()).collect::<Vec<_>>(), ["claimed", "ready"]);
}

#[tokio::test]
async fn a_task_list_cut_short_is_read_again_from_the_start_keeping_the_message_cursor() {
    let world = world();
    world.api.answer("lead-start", Ok(started()));
    world.api.answer("lead-read", Ok(quiet("c0", json!({ "ready": 1, "blocked": 1 }))));
    let many: Vec<Value> = (0..TASKS_PAGE).map(|i| task(&format!("bt_9{i:03}"), &format!("Part {i}"), "ready", json!({}))).collect();
    world.api.answer("lead-read", Ok(read_answer(many, vec![], vec![], json!({ "ready": 202 }), "p1", true)));
    world.api.answer("lead-read", Ok(read_answer(vec![], vec![], vec![], json!({ "ready": 202 }), "p2", false)));
    let resynced = task("bt_1first", "Count server lines", "claimed", json!({}));
    world.api.answer("lead-read", Ok(read_answer(vec![resynced], vec![], vec![], json!({ "claimed": 1, "ready": 201 }), "fresh", false)));
    world.api.then_always("lead-read", Ok(quiet("p2", json!({ "claimed": 1, "ready": 201 }))));

    world.boards.start(round()).await.unwrap();
    let view = until(&world.boards, |view| view.tasks.iter().any(|task| task.id == "bt_1first" && task.status == "claimed")).await;

    let reads = world.api.calls("lead-read");
    assert_eq!(reads[1]["after"], "c0");
    assert_eq!(reads[2]["after"], "p1");
    assert_eq!(reads[3]["after"], Value::Null, "the tasks were cut: one read from the start");
    assert_eq!(view.cursor.as_deref(), Some("p2"), "the paged cursor, so no message is skipped");
    assert_eq!(view.tasks.len(), TASKS_PAGE + 2);
}

#[tokio::test]
async fn an_agent_s_question_waits_at_the_top_until_answered() {
    let world = world();
    world.api.answer("lead-start", Ok(started()));
    let ask = json!({ "messageId": "bms_3", "taskId": "bt_1first", "text": "Count blank lines too?", "createdAt": "2026-12-01T17:03:00Z" });
    world.api.answer("lead-read", Ok(read_answer(vec![], vec![], vec![ask], json!({ "claimed": 1, "blocked": 1 }), "c1", false)));
    world.api.then_always("lead-read", Ok(quiet("c1", json!({ "claimed": 1, "blocked": 1 }))));
    world.api.answer("lead-say", Ok(json!({ "ok": true, "message": { "seq": 4, "id": "bms_4", "kind": "human",
        "text": "Yes, count them.", "createdAt": "2026-12-01T17:04:00Z" } })));

    world.boards.start(round()).await.unwrap();
    until(&world.boards, |view| !view.asks.is_empty()).await;
    let card = std::fs::read_to_string(folder(&world).join("BOARD.md")).unwrap();
    let asked = card.find("## Needs an answer").expect("the question is on the card");
    assert!(asked < card.find("## Tasks").unwrap(), "above the tasks: {card}");
    assert!(card.contains("**Count server lines** (`bt_1first`) asks (17:03Z): Count blank lines too?"), "{card}");

    let said = world.boards.say(CHAT, "Yes, count them.", "note-0001").await.unwrap();
    assert_eq!(said.unwrap().text, "Yes, count them.");
    assert_eq!(world.api.calls("lead-say")[0], json!({ "threadKey": format!("crew:{CHAT}"), "text": "Yes, count them.", "requestId": "note-0001" }));
    let card = std::fs::read_to_string(folder(&world).join("BOARD.md")).unwrap();
    assert!(card.contains("## Notes from the lead"), "{card}");
}

#[tokio::test]
async fn a_refusal_is_on_the_board_and_its_follower_rests_until_the_lead_acts() {
    let world = world();
    world.api.answer("lead-start", Ok(started()));
    world.api.answer("lead-read", Err(BoardError::Refused { status: 404, code: "board_crew_disabled".into(), message: None }));
    world.api.then_always("lead-read", Ok(quiet("c1", json!({ "ready": 1, "blocked": 1 }))));

    world.boards.start(round()).await.unwrap();
    let view = until(&world.boards, |view| view.error.is_some()).await;
    assert!(view.error.as_deref().unwrap().contains("board_crew_disabled"));
    let card = std::fs::read_to_string(folder(&world).join("BOARD.md")).unwrap();
    assert!(card.contains("Crew couldn't read the Board"), "{card}");

    // It rests: no read for a while, though work is open.
    tokio::time::sleep(Duration::from_millis(150)).await;
    let reads = world.api.calls("lead-read").len();
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(world.api.calls("lead-read").len(), reads, "a final refusal stops the reads");

    // The lead acts: it reads again, and the failure clears.
    world.api.answer("lead-cancel", Ok(json!({ "ok": true, "cancelled": ["bt_2second"] })));
    assert_eq!(world.boards.cancel(CHAT, Some(vec!["bt_2second".into()])).await.unwrap(), ["bt_2second"]);
    let view = until(&world.boards, |view| view.error.is_none()).await;
    assert_eq!(view.cursor.as_deref(), Some("c1"));
}

#[tokio::test]
async fn a_failing_read_is_tried_again_and_its_board_kept_as_it_was() {
    let world = world();
    world.api.answer("lead-start", Ok(started()));
    world.api.answer("lead-read", Err(BoardError::Unreachable("connect_failure".into())));
    world.api.answer("lead-read", Err(BoardError::Refused { status: 503, code: "board_unavailable".into(), message: None }));
    world.api.then_always("lead-read", Ok(quiet("c1", json!({ "ready": 1, "blocked": 1 }))));

    world.boards.start(round()).await.unwrap();
    let view = until(&world.boards, |view| view.cursor.as_deref() == Some("c1")).await;
    assert!(view.error.is_none(), "cleared once a read succeeds");
    assert_eq!(view.tasks.len(), 2, "the board stayed as it was meanwhile");
    assert!(world.api.calls("lead-read").len() >= 3);
}

#[tokio::test]
async fn a_quiet_board_rests_and_a_note_wakes_it() {
    let world = world();
    let all_done = json!({ "ok": true, "thread": thread(json!({ "done": 1 })), "tasks": [task("bt_1first", "Count server lines", "done", json!({}))] });
    world.api.answer("lead-start", Ok(all_done));
    world.api.then_always("lead-read", Ok(quiet("c1", json!({ "done": 1 }))));
    world.api.then_always("lead-say", Ok(json!({ "ok": true, "message": null })));

    world.boards.start(round()).await.unwrap();
    // It lingers (250 ms here), then rests.
    tokio::time::sleep(Duration::from_millis(600)).await;
    let reads = world.api.calls("lead-read").len();
    assert!(reads >= 2, "it read while it lingered ({reads})");
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(world.api.calls("lead-read").len(), reads, "then it rests");

    world.boards.say(CHAT, "Check CI again.", "note-0002").await.unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(world.api.calls("lead-read").len() > reads, "a note wakes it");
}

#[tokio::test]
async fn only_a_chat_on_this_device_leads_and_only_a_round_the_board_takes_is_sent() {
    let elsewhere = world_on("device-elsewhere");
    let refused = elsewhere.boards.start(round()).await.unwrap_err();
    assert!(matches!(refused, BoardError::NotHere(_)), "{refused}");

    let world = world();
    let mut cases: Vec<(StartParams, &str)> = Vec::new();
    let mut none = round();
    none.tasks.clear();
    cases.push((none, "give 1 to 25 tasks"));
    let mut many = round();
    many.tasks = (0..26).map(|i| TaskInput { title: format!("t{i}"), body: String::new(), after: vec![] }).collect();
    cases.push((many, "give 1 to 25 tasks"));
    let mut forward = round();
    forward.tasks[0].after = vec![1];
    cases.push((forward, "names only earlier tasks"));
    let mut untitled = round();
    untitled.tasks[1].title = "  ".into();
    cases.push((untitled, "needs a title"));
    let mut agents = round();
    agents.agents = Some(0);
    cases.push((agents, "agents is 1 to"));
    let mut id = round();
    id.request_id = "has space".into();
    cases.push((id, "requestId"));
    let mut chat = round();
    chat.chat_id = "../../x".into();
    cases.push((chat, "chatId"));
    for (params, words) in cases {
        let refused = world.boards.start(params).await.unwrap_err();
        assert!(matches!(&refused, BoardError::Invalid(said) if said.contains(words)), "{refused} / {words}");
    }
    assert!(world.api.calls("lead-start").is_empty(), "nothing was sent");
    assert!(matches!(world.boards.say(CHAT, "hi", "n").await, Err(BoardError::NotHere(_))), "no board yet");
}

fn git(cwd: &std::path::Path, args: &[&str]) -> Option<String> {
    let out = std::process::Command::new("git").arg("-C").arg(cwd).args(args).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

#[tokio::test]
async fn the_board_stays_out_of_its_checkout_s_git() {
    let world = world();
    if git(world.cwd.path(), &["init", "-q"]).is_none() {
        eprintln!("no git here; skipped");
        return;
    }
    world.api.answer("lead-start", Ok(started()));
    world.api.answer("lead-start", Ok(started()));
    world.api.then_always("lead-read", Ok(quiet("c1", json!({ "ready": 1, "blocked": 1 }))));

    world.boards.start(round()).await.unwrap();
    assert!(folder(&world).join("BOARD.md").is_file());
    assert_eq!(git(world.cwd.path(), &["status", "--porcelain", "--untracked-files=all"]).unwrap(), "", "git sees nothing new");
    let exclude = std::fs::read_to_string(world.cwd.path().join(".git/info/exclude")).unwrap();
    assert!(exclude.lines().any(|line| line == ".crew/"), "{exclude}");

    let mut again = round();
    again.request_id = "round-0002".into();
    world.boards.start(again).await.unwrap();
    let exclude = std::fs::read_to_string(world.cwd.path().join(".git/info/exclude")).unwrap();
    assert_eq!(exclude.matches(".crew/").count(), 1, "said once: {exclude}");
}

#[tokio::test]
async fn a_checkout_that_ignores_the_board_already_is_left_alone() {
    let world = world();
    if git(world.cwd.path(), &["init", "-q"]).is_none() {
        eprintln!("no git here; skipped");
        return;
    }
    std::fs::write(world.cwd.path().join(".gitignore"), ".crew\n").unwrap();
    let before = std::fs::read_to_string(world.cwd.path().join(".git/info/exclude")).unwrap_or_default();
    world.api.answer("lead-start", Ok(started()));
    world.api.then_always("lead-read", Ok(quiet("c1", json!({ "ready": 1, "blocked": 1 }))));

    world.boards.start(round()).await.unwrap();
    assert_eq!(std::fs::read_to_string(world.cwd.path().join(".git/info/exclude")).unwrap_or_default(), before);
}

#[tokio::test]
async fn kept_boards_are_followed_again_after_a_restart() {
    let world = world();
    world.api.answer("lead-start", Ok(started()));
    world.api.then_always("lead-read", Ok(quiet("c1", json!({ "ready": 1, "blocked": 1 }))));
    world.boards.start(round()).await.unwrap();
    until(&world.boards, |view| view.cursor.as_deref() == Some("c1")).await;
    world.boards.shutdown();

    let api = Arc::new(Scripted::default());
    api.then_always("lead-read", Ok(quiet("c9", json!({ "claimed": 2 }))));
    let chats = Arc::new(Chats { cwd: Some(world.cwd.path().to_str().unwrap().to_owned()), device: HERE.into() });
    let again = CrewBoard::from_parts(api.clone(), chats, world.store.path().join("crew-boards"), quick(), CancellationToken::new());
    again.resume();

    let rows = again.list();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].chat_id, CHAT);
    assert_eq!(rows[0].title, "Count the lines");
    let view = until(&again, |view| view.cursor.as_deref() == Some("c9")).await;
    assert_eq!(api.calls("lead-read")[0]["after"], "c1", "from the kept cursor");
    assert_eq!(view.thread.unwrap().counts.claimed, 2);
}

#[tokio::test]
async fn board_calls_reach_the_scaffold_origin_with_the_bearer_and_keep_a_refusal_s_code() {
    let (origin, server) = mock_steps(vec![
        ok(r#"{"ok":true,"thread":null,"tasks":[],"messages":[],"asks":[],"cursor":"c1","more":false}"#),
        status(404, r#"{"ok":false,"error":"board_thread_not_found"}"#),
        ok(r#"{"ok":false,"error":"board_request_conflict","message":"another round has this requestId"}"#),
    ])
    .await;
    let client = ScaffoldClient::new(&origin, "project-a", Arc::new(StaticToken("sc_rc_test".into()))).unwrap();
    let lead = ScaffoldLead { client, stop: CancellationToken::new() };

    let read = lead.call("lead-read", json!({ "threadKey": format!("crew:{CHAT}") })).await.unwrap();
    assert_eq!(read["cursor"], "c1");
    let missing = lead.call("lead-read", json!({ "threadKey": format!("crew:{CHAT}") })).await.unwrap_err();
    assert_eq!(missing, BoardError::Refused { status: 404, code: "board_thread_not_found".into(), message: None });
    let conflict = lead.call("lead-start", json!({})).await.unwrap_err();
    assert!(matches!(&conflict, BoardError::Refused { status: 200, code, message: Some(_) } if code == "board_request_conflict"), "{conflict}");
    let elsewhere = lead.call("claim", json!({})).await.unwrap_err();
    assert!(matches!(elsewhere, BoardError::Unreachable(_)), "{elsewhere}");

    let requests = server.await.unwrap();
    assert_eq!(requests.len(), 3, "the op outside the lead's was never sent");
    assert!(requests[0].starts_with("POST /tools/board/lead-read HTTP/1.1"), "{}", requests[0]);
    assert!(requests[2].starts_with("POST /tools/board/lead-start HTTP/1.1"), "{}", requests[2]);
    assert!(
        requests[0].lines().any(|line| line.eq_ignore_ascii_case("authorization: Bearer sc_rc_test")),
        "the bearer, to the Scaffold origin: {}",
        requests[0]
    );
}

#[test]
fn a_board_without_a_thread_yet_says_so_in_words() {
    let view = BoardView::new(CHAT, None);
    let card = render_board(&view);
    assert!(card.starts_with("# Board\n"), "{card}");
    assert!(card.contains("None yet."), "{card}");
    assert!(!view.open_work());
}

#[tokio::test]
async fn a_board_s_page_shows_its_state_and_follows_its_changes() {
    let world = world();
    world.api.answer("lead-start", Ok(started()));
    world.api.then_always("lead-read", Ok(quiet("c1", json!({ "ready": 1, "blocked": 1 }))));
    let port = world.boards.serve_pages().await.unwrap();
    let view = world.boards.start(round()).await.unwrap();
    let page = view.page.clone().expect("a page once they're served");
    assert!(page.starts_with(&format!("http://127.0.0.1:{port}/b/")) && page.ends_with('/'), "{page}");

    let http = reqwest::Client::new();
    let html = http.get(&page).send().await.unwrap();
    assert_eq!(html.status(), 200);
    assert_eq!(html.headers()["referrer-policy"], "no-referrer", "a link out never carries the address");
    assert!(html.headers()["content-security-policy"].to_str().unwrap().contains("connect-src 'self'"));
    assert!(html.text().await.unwrap().contains("<title>Board</title>"));

    let state: Value = http.get(format!("{page}state")).send().await.unwrap().json().await.unwrap();
    assert_eq!(state["threadKey"], format!("crew:{CHAT}"));
    assert!(state.get("cursor").is_none() && state.get("pageToken").is_none(), "no secret in the state: {state}");
    assert_eq!(state["tasks"].as_array().unwrap().len(), 2);
    assert!(state["linkScheme"].is_string());

    let mut events = http.get(format!("{page}events")).send().await.unwrap();
    assert_eq!(events.headers()["content-type"], "text/event-stream");
    let first = String::from_utf8(events.chunk().await.unwrap().unwrap().to_vec()).unwrap();
    assert!(first.starts_with("data: {") && first.contains(&format!("crew:{CHAT}")), "{first}");
    // A note changes the board: the stream says so.
    world.api.answer("lead-say", Ok(json!({ "ok": true, "message": { "seq": 4, "id": "bms_4", "kind": "human",
        "text": "Count blank lines too.", "createdAt": "2026-12-01T17:04:00Z" } })));
    world.boards.say(CHAT, "Count blank lines too.", "note-0001").await.unwrap();
    let next = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let chunk = String::from_utf8(events.chunk().await.unwrap().unwrap().to_vec()).unwrap();
            if chunk.contains("Count blank lines too.") {
                return chunk;
            }
        }
    })
    .await
    .expect("the change came down the stream");
    assert!(next.starts_with("data: "), "{next}");

    let card = std::fs::read_to_string(folder(&world).join("BOARD.md")).unwrap();
    assert!(card.contains(&format!("Live page, for Crew's browser panel: {page}")), "{card}");
}

#[tokio::test]
async fn the_page_answers_only_at_its_own_address_and_takes_only_its_own_acts() {
    let world = world();
    world.api.answer("lead-start", Ok(started()));
    world.api.then_always("lead-read", Ok(quiet("c1", json!({ "ready": 1, "blocked": 1 }))));
    let port = world.boards.serve_pages().await.unwrap();
    let page = world.boards.start(round()).await.unwrap().page.unwrap();
    let http = reqwest::Client::new();

    let rebound = http.get(&page).header("Host", "attacker.example").send().await.unwrap();
    assert_eq!(rebound.status(), 421, "another name for this port (DNS rebinding)");
    let unknown = http.get(format!("http://127.0.0.1:{port}/b/{}/state", "0".repeat(64))).send().await.unwrap();
    assert_eq!(unknown.status(), 404);
    let bare = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).build().unwrap();
    let slashless = bare.get(page.trim_end_matches('/')).send().await.unwrap();
    assert_eq!(slashless.status(), 301, "the page's addresses are relative to its slash");

    let form = http
        .post(format!("{page}say"))
        .header("Content-Type", "text/plain")
        .body(r#"{"text":"x","requestId":"note-0001"}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(form.status(), 403, "a form's post needs no preflight: refused");
    let foreign = http
        .post(format!("{page}say"))
        .header("Origin", "http://attacker.example")
        .json(&json!({ "text": "x", "requestId": "note-0001" }))
        .send()
        .await
        .unwrap();
    assert_eq!(foreign.status(), 403, "another origin's post: refused");
    assert!(world.api.calls("lead-say").is_empty(), "nothing went to the Board");

    world.api.answer("lead-say", Ok(json!({ "ok": true, "message": { "seq": 4, "id": "bms_4", "kind": "human",
        "text": "Count blank lines.", "createdAt": "2026-12-01T17:04:00Z" } })));
    let said = http
        .post(format!("{page}say"))
        .header("Origin", format!("http://127.0.0.1:{port}"))
        .json(&json!({ "text": "Count blank lines.", "requestId": "note-0001" }))
        .send()
        .await
        .unwrap();
    assert_eq!(said.status(), 200);
    assert_eq!(world.api.calls("lead-say")[0]["text"], "Count blank lines.");

    world.api.answer("lead-cancel", Ok(json!({ "ok": true, "cancelled": ["bt_2second"] })));
    let cancelled: Value = http.post(format!("{page}cancel")).json(&json!({ "taskIds": ["bt_2second"] })).send().await.unwrap().json().await.unwrap();
    assert_eq!(cancelled["cancelled"], json!(["bt_2second"]));
    assert_eq!(world.api.calls("lead-cancel")[0]["taskIds"], json!(["bt_2second"]));

    world.api.answer("lead-start", Ok(started()));
    let added = http
        .post(format!("{page}add"))
        .json(&json!({ "title": "Check CI", "body": "Look at CI.", "requestId": "add-00000001" }))
        .send()
        .await
        .unwrap();
    assert_eq!(added.status(), 200);
    let sent = world.api.calls("lead-start").last().cloned().unwrap();
    assert_eq!(sent["tasks"], json!([{ "title": "Check CI", "body": "Look at CI.", "after": [] }]));

    let empty = http.post(format!("{page}say")).json(&json!({ "text": "  ", "requestId": "note-0002" })).send().await.unwrap();
    assert_eq!(empty.status(), 400);
    let words: Value = empty.json().await.unwrap();
    assert_eq!(words["ok"], false);
}

#[tokio::test]
async fn a_board_s_page_keeps_its_address_across_a_restart() {
    let world = world();
    world.api.answer("lead-start", Ok(started()));
    world.api.then_always("lead-read", Ok(quiet("c1", json!({ "ready": 1, "blocked": 1 }))));
    world.boards.serve_pages().await.unwrap();
    let page = world.boards.start(round()).await.unwrap().page.unwrap();
    world.boards.shutdown();
    tokio::time::sleep(Duration::from_millis(100)).await;

    let api = Arc::new(Scripted::default());
    api.then_always("lead-read", Ok(quiet("c2", json!({ "ready": 1, "blocked": 1 }))));
    let chats = Arc::new(Chats { cwd: Some(world.cwd.path().to_str().unwrap().to_owned()), device: HERE.into() });
    let again = CrewBoard::from_parts(api, chats, world.store.path().join("crew-boards"), quick(), CancellationToken::new());
    again.resume();
    again.serve_pages().await.unwrap();
    assert_eq!(again.read(CHAT, false).await.unwrap().page.as_deref(), Some(page.as_str()), "the same port and token");
    let http = reqwest::Client::new();
    assert_eq!(http.get(format!("{page}state")).send().await.unwrap().status(), 200);
}

#[tokio::test]
async fn the_app_follows_every_board_s_row_in_one_list() {
    let world = world();
    world.api.answer("lead-start", Ok(started()));
    world.api.then_always("lead-read", Ok(quiet("c1", json!({ "ready": 1, "blocked": 1 }))));
    world.boards.serve_pages().await.unwrap();
    let mut rows = world.boards.watch_list();
    assert!(rows.borrow_and_update().is_empty(), "no board yet");

    world.boards.start(round()).await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), rows.changed()).await.unwrap().unwrap();
    let list = rows.borrow_and_update().clone();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].chat_id, CHAT);
    assert_eq!(list[0].title, "Count the lines");
    assert!(list[0].open);
    assert!(list[0].page.as_deref().is_some_and(|page| page.contains("/b/")), "its page, for the Board button");
}
