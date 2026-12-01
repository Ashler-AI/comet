//! Crew: Scaffold's Board, led from a chat (docs/crew/crew-board.md).
//!
//! A chat hosted here leads rounds of tasks that Scaffold's Board (Platform's
//! `board.ts`, its lead API) runs as agents in Scaffold sessions on the
//! harness tier, as the signed-in person: their sessions, their Agent Auth
//! accounts, their GitHub identity. In Slack a board is a thread; here it is
//! the lead chat's folder. `<cwd>/.crew/board/<chat>/` holds `BOARD.md` (the
//! card: what needs an answer, each task's state and line, the latest
//! summary), `board.json` (all of it) and `tasks/<id>.md` (each task whole),
//! rewritten as the board changes and kept out of git. The lead reads those
//! files, or the Zeron MCP board tools, and steers with notes; each agent's
//! own chat is the person's Crew chat, on its session's host.
//!
//! The Board stays the coordinator: claims, leases, retries, dependencies,
//! agents splitting work, session reuse. So a round goes on while this Mac
//! sleeps, and the follower catches up when it's back: it reads `lead-read`
//! from its cursor every few seconds while work is open, then now and then
//! for a while after, then rests until the lead acts again.
//!
//! The thread is `crew:<chat id>` under the bearer's person, so another
//! person's chat by the same id is another thread. Every call goes through
//! [`ScaffoldClient::board`]: the bearer only to the Scaffold origin.

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::{Notify, watch};
use zeron_harness::CancellationToken;
use zeron_rpc::TokenSource;

use crate::auth::Auth;
use crate::crew_cloud::scaffold::{ScaffoldClient, ScaffoldError};
use crate::now_ms;
use crate::workspace_host::WorkspaceHost;

/// Where a lead chat's board lives in its folder: `<cwd>/.crew/board/<chat>/`.
pub const BOARD_DIR: [&str; 2] = [".crew", "board"];
/// The tasks one round may give (the Board's `maxTasksPerParent`).
pub const MAX_TASKS: usize = 25;
const MAX_TITLE: usize = 200;
const MAX_BODY: usize = 16_000;
const MAX_NOTE: usize = 16_000;
/// The agents a round may ask for; the Board caps it at its crew pool.
const MAX_AGENTS: u32 = 50;
/// Messages kept per board (the newest), and each one's text.
const KEEP_MESSAGES: usize = 400;
const KEEP_MESSAGE_CHARS: usize = 8_000;
/// Pages one refresh reads before it rests (`more` with a cursor).
const MAX_PAGES: usize = 10;
/// The most tasks one read gives: a read that gives this many may have cut
/// the list, so the board reads once more from the start.
const TASKS_PAGE: usize = 200;
/// Tasks one cancel may name (the Board binds at most 100 parameters).
const MAX_CANCEL: usize = 50;
/// Lead notes `BOARD.md` lists (the newest).
const NOTES_SHOWN: usize = 10;
/// A task's result or line as `BOARD.md` quotes it (its file has it whole).
const QUOTE_CHARS: usize = 600;

/// How often the follower reads, by what the board is doing.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Timing {
    /// While any task is open or an agent waits on an answer.
    pub open: Duration,
    /// After the last change, nothing open: a summary or a late reply.
    pub linger: Duration,
    /// How long it lingers before it rests.
    pub linger_for: Duration,
    /// The longest wait after failures (doubling from `open`).
    pub backoff_max: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            open: Duration::from_secs(3),
            linger: Duration::from_secs(30),
            linger_for: Duration::from_secs(15 * 60),
            backoff_max: Duration::from_secs(60),
        }
    }
}

// -- the contract (Platform's board.ts, lead ops for `crew:` threads) ---------

/// A thread's open and finished tasks, by state.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Counts {
    pub blocked: u32,
    pub ready: u32,
    pub claimed: u32,
    pub done: u32,
    pub failed: u32,
    pub cancelled: u32,
}

impl Counts {
    pub fn open(&self) -> u32 {
        self.blocked + self.ready + self.claimed
    }

    pub fn total(&self) -> u32 {
        self.open() + self.done + self.failed + self.cancelled
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Thread {
    pub id: String,
    pub thread_key: String,
    pub title: String,
    /// Agents the thread runs at once (the latest round's ask, capped).
    pub agents: u32,
    pub counts: Counts,
    pub created_at: Option<String>,
    pub updated_at: Option<String>,
}

/// Where a task's agent's chat is: the person's Crew chat on its session's
/// host.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct WorkerCrew {
    pub session_id: String,
    pub target_device_id: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Worker {
    pub id: String,
    /// starting, running, finished or failed.
    pub status: String,
    pub session_id: Option<String>,
    pub session_url: Option<String>,
    pub crew: Option<WorkerCrew>,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Task {
    pub id: String,
    pub title: String,
    pub short_title: Option<String>,
    pub body: String,
    /// blocked, ready, claimed, done, failed or cancelled.
    pub status: String,
    pub attempts: u32,
    pub max_attempts: u32,
    pub progress: Option<String>,
    pub result: Option<String>,
    pub parent_task_id: Option<String>,
    pub depends_on: Vec<String>,
    /// `{model?, harness?, effort?, swarm}`, as the Board resolved them.
    pub settings: Value,
    pub created_by: Option<String>,
    pub created_at: String,
    pub updated_at: String,
    pub completed_at: Option<String>,
    pub worker: Option<Worker>,
}

impl Task {
    pub fn is_open(&self) -> bool {
        matches!(self.status.as_str(), "blocked" | "ready" | "claimed")
    }

    /// Its 2–5 word title when the Board made one.
    pub fn label(&self) -> &str {
        self.short_title.as_deref().filter(|title| !title.trim().is_empty()).unwrap_or(&self.title)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Message {
    pub seq: i64,
    pub id: String,
    /// human (a lead note), post (an agent's line), ask, summary, or another.
    pub kind: String,
    pub author: Option<String>,
    pub author_name: Option<String>,
    pub task_id: Option<String>,
    pub text: String,
    pub created_at: String,
}

/// An agent's question that no note has followed yet.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Ask {
    pub message_id: String,
    pub task_id: Option<String>,
    pub text: String,
    pub created_at: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct StartAnswer {
    thread: Option<Thread>,
    tasks: Vec<Task>,
    replayed: bool,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct ReadAnswer {
    thread: Option<Thread>,
    tasks: Vec<Task>,
    messages: Vec<Message>,
    asks: Vec<Ask>,
    cursor: Option<String>,
    more: bool,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct SayAnswer {
    message: Option<Message>,
    replayed: bool,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct CancelAnswer {
    cancelled: Vec<String>,
}

// -- errors ----------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BoardError {
    /// What the caller asked can't be asked (checked before anything is sent).
    #[error("{0}")]
    Invalid(String),
    /// Not this engine's to lead: no such chat here, or it has no board yet.
    #[error("{0}")]
    NotHere(String),
    /// The Board answered with a refusal.
    #[error("Scaffold's Board refused it ({status} {code}){}", .message.as_deref().map(|m| format!(": {m}")).unwrap_or_default())]
    Refused { status: u16, code: String, message: Option<String> },
    /// Crew isn't signed in to Scaffold (or its sign-in is renewing).
    #[error("{0}")]
    SignedOut(String),
    /// Nothing usable came back: the network, a timeout, an answer of
    /// another shape.
    #[error("Scaffold's Board couldn't be reached: {0}")]
    Unreachable(String),
}

impl BoardError {
    /// A refusal that asking again won't change: the follower rests.
    fn is_final(&self) -> bool {
        match self {
            Self::Refused { status, .. } => matches!(status, 400 | 401 | 403 | 404),
            Self::NotHere(_) | Self::Invalid(_) => true,
            Self::SignedOut(_) | Self::Unreachable(_) => false,
        }
    }
}

impl From<ScaffoldError> for BoardError {
    fn from(error: ScaffoldError) -> Self {
        match error {
            ScaffoldError::Api(display) => Self::Refused {
                status: display.0.status,
                code: display.0.code,
                message: display.0.message,
            },
            ScaffoldError::AuthUnavailable => Self::SignedOut("Crew isn't signed in to Scaffold, so it can't lead a board.".into()),
            ScaffoldError::AuthTemporarilyUnavailable => {
                Self::SignedOut("Crew's Scaffold sign-in is renewing; try again in a moment.".into())
            }
            other => Self::Unreachable(other.to_string()),
        }
    }
}

/// A refusal in a successful answer (`{ok: false, error, message?}`).
fn refusal_in(value: &Value, status: u16) -> Option<BoardError> {
    (value.get("ok") == Some(&Value::Bool(false))).then(|| BoardError::Refused {
        status,
        code: value.get("error").and_then(Value::as_str).unwrap_or("board_request_rejected").chars().take(128).collect(),
        message: value
            .get("message")
            .and_then(Value::as_str)
            .map(|message| message.chars().filter(|c| !c.is_control()).take(240).collect()),
    })
}

fn answer<T: for<'de> Deserialize<'de>>(value: Value) -> Result<T, BoardError> {
    serde_json::from_value(value).map_err(|_| BoardError::Unreachable("its answer wasn't the Board's".into()))
}

// -- what the engine talks to ------------------------------------------------------

/// The Board's lead operations (`lead-start`, `lead-read`, `lead-say`,
/// `lead-cancel`): Scaffold's, or a test's.
#[async_trait]
pub(crate) trait LeadApi: Send + Sync {
    async fn call(&self, op: &str, body: Value) -> Result<Value, BoardError>;
}

/// The lead API at the signed-in Scaffold authority, with its bearer.
struct ScaffoldLead {
    client: ScaffoldClient,
    stop: CancellationToken,
}

#[async_trait]
impl LeadApi for ScaffoldLead {
    async fn call(&self, op: &str, body: Value) -> Result<Value, BoardError> {
        let value: Value = self.client.board(op, &body, &self.stop).await?;
        match refusal_in(&value, 200) {
            Some(refused) => Err(refused),
            None => Ok(value),
        }
    }
}

/// A chat as a lead: where it runs and its folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LeadChat {
    pub device_id: String,
    pub cwd: Option<String>,
}

/// This device's chats: the workspace's, or a test's.
pub(crate) trait LeadChats: Send + Sync {
    fn device_id(&self) -> String;
    fn chat(&self, chat_id: &str) -> Option<LeadChat>;
}

impl LeadChats for WorkspaceHost {
    fn device_id(&self) -> String {
        WorkspaceHost::device_id(self).to_owned()
    }

    fn chat(&self, chat_id: &str) -> Option<LeadChat> {
        WorkspaceHost::chat(self, chat_id).ok().flatten().map(|chat| LeadChat {
            device_id: chat.device_id,
            cwd: chat.cwd,
        })
    }
}

// -- a board as this engine keeps it --------------------------------------------------

/// A lead chat's board: what the Board last said, and where its files are.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct BoardView {
    pub chat_id: String,
    pub thread_key: String,
    /// Where its files are (`<cwd>/.crew/board/<chat>`).
    pub folder: Option<String>,
    pub thread: Option<Thread>,
    /// Oldest first.
    pub tasks: Vec<Task>,
    /// By `seq`, the newest [`KEEP_MESSAGES`].
    pub messages: Vec<Message>,
    pub asks: Vec<Ask>,
    pub cursor: Option<String>,
    /// When the Board was last read (ms).
    pub synced_at: Option<i64>,
    /// When anything last changed (ms).
    pub changed_at: Option<i64>,
    /// Why the last read failed, until one succeeds.
    pub error: Option<String>,
    /// Counts each change, so a reader can say "since".
    pub version: u64,
    /// The secret part of the board's page's address (random, kept with the
    /// board, so a link to it lasts).
    pub page_token: String,
    /// The board's page, for Crew's browser panel, while this engine serves
    /// it (crew_board_page.rs).
    pub page: Option<String>,
}

/// A fresh page token: 32 random bytes, hex.
fn page_token() -> String {
    format!("{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple())
}

impl BoardView {
    fn new(chat_id: &str, folder: Option<String>) -> Self {
        Self {
            chat_id: chat_id.to_owned(),
            thread_key: thread_key(chat_id),
            folder,
            page_token: page_token(),
            ..Self::default()
        }
    }

    /// Whether anything is still going: a task open, or an agent's question
    /// waiting.
    pub fn open_work(&self) -> bool {
        let counted = self.thread.as_ref().is_some_and(|thread| thread.counts.open() > 0);
        counted || self.tasks.iter().any(Task::is_open) || !self.asks.is_empty()
    }

    /// The latest round's report, when one came.
    pub fn summary(&self) -> Option<&Message> {
        self.messages.iter().rev().find(|message| message.kind == "summary")
    }

    fn apply_thread(&mut self, thread: Option<Thread>) -> bool {
        match thread {
            Some(thread) if self.thread.as_ref() != Some(&thread) => {
                self.thread = Some(thread);
                true
            }
            _ => false,
        }
    }

    fn apply_tasks(&mut self, tasks: Vec<Task>) -> bool {
        let mut changed = false;
        for mut task in tasks {
            if task.id.is_empty() {
                continue;
            }
            // The Board names a worker's Crew chat only while it runs: the
            // same worker's chat, learned before, is kept once it's done.
            if let Some(worker) = task.worker.as_mut().filter(|worker| worker.crew.is_none())
                && let Some(known) = self
                    .tasks
                    .iter()
                    .find(|known| known.id == task.id)
                    .and_then(|known| known.worker.as_ref())
                    .filter(|known| known.id == worker.id)
            {
                worker.crew = known.crew.clone();
            }
            match self.tasks.iter_mut().find(|known| known.id == task.id) {
                Some(known) if *known == task => {}
                Some(known) => {
                    *known = task;
                    changed = true;
                }
                None => {
                    self.tasks.push(task);
                    changed = true;
                }
            }
        }
        if changed {
            // Stable: one round's tasks share a time, and keep the order the
            // Board first gave them in (the round's own).
            self.tasks.sort_by(|a, b| a.created_at.cmp(&b.created_at));
        }
        changed
    }

    fn apply_messages(&mut self, messages: Vec<Message>) -> bool {
        let mut changed = false;
        for mut message in messages {
            if self.messages.iter().any(|known| known.seq == message.seq && known.id == message.id) {
                continue;
            }
            if message.text.chars().count() > KEEP_MESSAGE_CHARS {
                message.text = message.text.chars().take(KEEP_MESSAGE_CHARS).collect::<String>() + "…";
            }
            self.messages.push(message);
            changed = true;
        }
        if changed {
            self.messages.sort_by_key(|message| message.seq);
            let extra = self.messages.len().saturating_sub(KEEP_MESSAGES);
            self.messages.drain(..extra);
        }
        changed
    }

    fn apply_asks(&mut self, asks: Vec<Ask>) -> bool {
        if self.asks == asks {
            return false;
        }
        self.asks = asks;
        true
    }

    /// One row of [`CrewBoard::list`].
    fn row(&self) -> BoardRow {
        BoardRow {
            chat_id: self.chat_id.clone(),
            title: self.thread.as_ref().map(|thread| thread.title.clone()).unwrap_or_default(),
            counts: self.thread.as_ref().map(|thread| thread.counts).unwrap_or_default(),
            agents: self.thread.as_ref().map(|thread| thread.agents).unwrap_or_default(),
            asks: self.asks.len(),
            open: self.open_work(),
            changed_at: self.changed_at,
            folder: self.folder.clone(),
            error: self.error.clone(),
            page: self.page.clone(),
        }
    }
}

/// A board in [`CrewBoard::list`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BoardRow {
    pub chat_id: String,
    pub title: String,
    pub counts: Counts,
    pub agents: u32,
    pub asks: usize,
    pub open: bool,
    pub changed_at: Option<i64>,
    pub folder: Option<String>,
    pub error: Option<String>,
    /// Its page, for Crew's browser panel, while the pages are served.
    pub page: Option<String>,
}

/// `crew:<chat id>`: the Board's key for a chat's thread.
pub fn thread_key(chat_id: &str) -> String {
    format!("crew:{chat_id}")
}

/// A chat id the Board takes in a thread key (`^[A-Za-z0-9._-]{6,128}$`), and
/// so a safe file name.
fn valid_chat_id(chat_id: &str) -> bool {
    (6..=128).contains(&chat_id.len()) && chat_id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        && !matches!(chat_id, "." | "..")
}

/// A request id the Board takes (`[A-Za-z0-9_-]`, 8 to 80).
fn valid_request_id(id: &str) -> bool {
    (8..=80).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

const REQUEST_ID_RULE: &str = "requestId is 8 to 80 letters, digits, '_' or '-'";

// -- requests --------------------------------------------------------------------------

/// One task of a round, as the lead gives it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskInput {
    pub title: String,
    #[serde(default)]
    pub body: String,
    /// Earlier tasks of the same round, by index, that must be done first.
    #[serde(default)]
    pub after: Vec<usize>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StartParams {
    pub chat_id: String,
    pub tasks: Vec<TaskInput>,
    /// The Board's words, e.g. `model:anthropic/claude-opus-5-5 harness:claude-code effort:high swarm:off`.
    #[serde(default)]
    pub settings: Option<String>,
    /// Agents at once for this thread (the Board caps it at its crew pool).
    #[serde(default)]
    pub agents: Option<u32>,
    /// The same id again gives the same round back, never a second one.
    pub request_id: String,
}

impl StartParams {
    fn check(&self) -> Result<(), BoardError> {
        let invalid = |words: &str| Err(BoardError::Invalid(words.to_owned()));
        if !valid_chat_id(&self.chat_id) {
            return invalid("chatId isn't a chat's id");
        }
        if !valid_request_id(&self.request_id) {
            return invalid(REQUEST_ID_RULE);
        }
        if self.tasks.is_empty() || self.tasks.len() > MAX_TASKS {
            return invalid(&format!("give 1 to {MAX_TASKS} tasks"));
        }
        for (index, task) in self.tasks.iter().enumerate() {
            if task.title.trim().is_empty() || task.title.chars().count() > MAX_TITLE {
                return invalid(&format!("task {index} needs a title of at most {MAX_TITLE} characters"));
            }
            if task.body.chars().count() > MAX_BODY {
                return invalid(&format!("task {index}'s body is longer than {MAX_BODY} characters"));
            }
            if task.after.iter().any(|&earlier| earlier >= index) {
                return invalid(&format!("task {index}'s after names only earlier tasks, by index"));
            }
        }
        if let Some(agents) = self.agents
            && !(1..=MAX_AGENTS).contains(&agents)
        {
            return invalid(&format!("agents is 1 to {MAX_AGENTS}"));
        }
        if let Some(settings) = &self.settings
            && settings.chars().count() > 400
        {
            return invalid("settings is a short line of the Board's words");
        }
        Ok(())
    }
}

/// `BoardRead` and `WatchBoard`.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadParams {
    pub chat_id: String,
    #[serde(default)]
    pub refresh: bool,
}

/// `BoardSay`.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SayParams {
    pub chat_id: String,
    pub text: String,
    pub request_id: String,
}

/// `BoardCancel`.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CancelParams {
    pub chat_id: String,
    #[serde(default)]
    pub task_ids: Option<Vec<String>>,
}

/// A board's refusal as the engine's RPC says it: what can't be asked is the
/// caller's (bad params), the rest a failure in words.
pub fn rpc_error(error: BoardError) -> zeron_rpc::RpcError {
    match error {
        BoardError::Invalid(words) => zeron_rpc::RpcError::BadParams(words),
        other => zeron_rpc::RpcError::Failed(other.to_string()),
    }
}

// -- the engine's boards -------------------------------------------------------------------

/// The boards this engine leads (one per lead chat), each followed while it
/// has work going.
pub struct CrewBoard {
    inner: Arc<Inner>,
}

struct Inner {
    api: Arc<dyn LeadApi>,
    chats: Arc<dyn LeadChats>,
    /// `<profile store>/crew-boards`: each board as `<chat>.json`.
    store: PathBuf,
    boards: Mutex<HashMap<String, Arc<Board>>>,
    /// Folders whose git ignore was seen to (once each).
    ignored: Mutex<HashSet<PathBuf>>,
    /// The port the boards' pages are served on, once they are.
    page_port: std::sync::OnceLock<u16>,
    /// Every board's row, as one list that changes with them (`WatchBoards`).
    rows: watch::Sender<Vec<BoardRow>>,
    timing: Timing,
    stop: CancellationToken,
}

struct Board {
    chat_id: String,
    view: watch::Sender<BoardView>,
    wake: Notify,
    following: AtomicBool,
    /// One read, start or change applied at a time.
    gate: tokio::sync::Mutex<()>,
}

impl Drop for Inner {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}

impl CrewBoard {
    /// The boards of a desktop on a Scaffold authority's synced profile;
    /// none for a sandbox host or without an authority.
    pub fn install(
        config: &crate::EngineConfig,
        auth: &Auth,
        tokens: Arc<dyn TokenSource>,
        workspace: WorkspaceHost,
        store_root: &Path,
    ) -> Option<Arc<Self>> {
        let scaffold = config.scaffold.as_ref()?;
        if auth.device_mode() || config.device.is_some() {
            return None;
        }
        match ScaffoldClient::new(&scaffold.control_origin, &scaffold.project_scope, tokens) {
            Ok(client) => {
                let stop = CancellationToken::new();
                let api = Arc::new(ScaffoldLead { client, stop: stop.clone() });
                Some(Arc::new(Self::from_parts(api, Arc::new(workspace), store_root.join("crew-boards"), Timing::default(), stop)))
            }
            Err(error) => {
                tracing::warn!(%error, "crew: Scaffold's Board unavailable");
                None
            }
        }
    }

    pub(crate) fn from_parts(
        api: Arc<dyn LeadApi>,
        chats: Arc<dyn LeadChats>,
        store: PathBuf,
        timing: Timing,
        stop: CancellationToken,
    ) -> Self {
        Self {
            inner: Arc::new(Inner {
                api,
                chats,
                store,
                boards: Mutex::new(HashMap::new()),
                ignored: Mutex::new(HashSet::new()),
                page_port: std::sync::OnceLock::new(),
                rows: watch::channel(Vec::new()).0,
                timing,
                stop,
            }),
        }
    }

    /// Serve the boards' pages (crew_board_page.rs) on this device's loopback,
    /// and give each board its page's address. The port is kept, so a link
    /// lasts across restarts while it's free.
    pub async fn serve_pages(&self) -> std::io::Result<u16> {
        std::fs::create_dir_all(&self.inner.store)?;
        let port = page::serve(Arc::downgrade(&self.inner), self.inner.store.join("page-port"), self.inner.stop.clone()).await?;
        let _ = self.inner.page_port.set(port);
        let boards: Vec<Arc<Board>> = lock(&self.inner.boards).values().cloned().collect();
        for board in boards {
            let _gate = board.gate.lock().await;
            let url = self.inner.page_url(&board.view.borrow().page_token);
            self.inner.change(&board, |view| {
                let changed = view.page != url;
                view.page = url;
                changed
            });
        }
        Ok(port)
    }

    /// The boards kept from before, each followed again if it has work going
    /// or changed lately.
    pub fn resume(&self) {
        let Ok(entries) = std::fs::read_dir(&self.inner.store) else { return };
        for entry in entries.flatten() {
            let path = entry.path();
            let Some(chat_id) = path.file_stem().and_then(|stem| stem.to_str()).filter(|_| path.extension().is_some_and(|ext| ext == "json"))
            else {
                continue;
            };
            if !valid_chat_id(chat_id) {
                continue;
            }
            let Some(view) = std::fs::read(&path).ok().and_then(|bytes| serde_json::from_slice::<BoardView>(&bytes).ok()) else {
                tracing::warn!(path = %path.display(), "crew: a kept board couldn't be read; skipped");
                continue;
            };
            if view.chat_id != chat_id {
                continue;
            }
            let board = self.inner.board(view);
            let recent = board
                .view
                .borrow()
                .changed_at
                .is_some_and(|at| now_ms() - at < self.inner.timing.linger_for.as_millis() as i64);
            if board.view.borrow().open_work() || recent {
                self.inner.follow(&board);
            }
        }
    }

    pub fn shutdown(&self) {
        self.inner.stop.cancel();
    }

    /// Start a round led by `chat_id` (hosted here): its tasks go to the
    /// Board, and its board to the chat's folder.
    pub async fn start(&self, params: StartParams) -> Result<BoardView, BoardError> {
        params.check()?;
        let chat = self.inner.lead_chat(&params.chat_id)?;
        let mut body = json!({
            "threadKey": thread_key(&params.chat_id),
            "requestId": params.request_id,
            "tasks": params.tasks.iter().map(|task| json!({
                "title": task.title.trim(),
                "body": task.body,
                "after": task.after,
            })).collect::<Vec<_>>(),
        });
        if let Some(settings) = params.settings.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            body["settings"] = json!(settings);
        }
        if let Some(agents) = params.agents {
            body["agents"] = json!(agents);
        }
        let started: StartAnswer = answer(self.inner.api.call("lead-start", body).await?)?;
        let board = self.inner.board_for(&params.chat_id, folder_for(&params.chat_id, chat.cwd.as_deref()));
        {
            let _gate = board.gate.lock().await;
            self.inner.change(&board, |view| {
                let thread = view.apply_thread(started.thread);
                let tasks = view.apply_tasks(started.tasks);
                thread | tasks
            });
        }
        if started.replayed {
            tracing::info!(chat = %params.chat_id, "crew: a board round asked again; the Board gave the first back");
        }
        self.inner.follow(&board);
        board.wake.notify_one();
        Ok(board.view.borrow().clone())
    }

    /// The chat's board; with `refresh`, read from the Board first (a read
    /// that fails leaves the board as it was, its `error` saying why). A
    /// board the Board has but this engine doesn't (it was cleared here) is
    /// read in when `refresh` asks.
    pub async fn read(&self, chat_id: &str, refresh: bool) -> Result<BoardView, BoardError> {
        if !valid_chat_id(chat_id) {
            return Err(BoardError::Invalid("chatId isn't a chat's id".into()));
        }
        let board = match self.inner.existing(chat_id) {
            Some(board) => board,
            None if refresh => {
                let chat = self.inner.lead_chat(chat_id)?;
                let board = self.inner.board_for(chat_id, folder_for(chat_id, chat.cwd.as_deref()));
                if let Err(error) = self.inner.refresh(&board).await {
                    self.inner.forget(chat_id);
                    return Err(error);
                }
                self.inner.follow(&board);
                return Ok(board.view.borrow().clone());
            }
            None => return Err(no_board()),
        };
        if refresh {
            if let Err(error) = self.inner.refresh(&board).await {
                tracing::debug!(chat = %chat_id, %error, "crew: a board's read failed; answering with what it had");
            }
            self.inner.follow(&board);
        }
        Ok(board.view.borrow().clone())
    }

    /// A note from the lead to every agent on the board: steering, or an
    /// answer to an ask.
    pub async fn say(&self, chat_id: &str, text: &str, request_id: &str) -> Result<Option<Message>, BoardError> {
        let board = self.inner.existing(chat_id).ok_or_else(no_board)?;
        let text = text.trim();
        if text.is_empty() || text.chars().count() > MAX_NOTE {
            return Err(BoardError::Invalid(format!("a note is 1 to {MAX_NOTE} characters")));
        }
        if !valid_request_id(request_id) {
            return Err(BoardError::Invalid(REQUEST_ID_RULE.into()));
        }
        let said: SayAnswer = answer(
            self.inner
                .api
                .call("lead-say", json!({ "threadKey": thread_key(chat_id), "text": text, "requestId": request_id }))
                .await?,
        )?;
        if let Some(message) = said.message.clone() {
            let _gate = board.gate.lock().await;
            self.inner.change(&board, |view| view.apply_messages(vec![message]));
        }
        if said.replayed {
            tracing::info!(chat = %chat_id, "crew: a board note sent again; the Board kept the first");
        }
        self.inner.follow(&board);
        board.wake.notify_one();
        Ok(said.message)
    }

    /// Cancel the board's open work: `task_ids`, or all of it.
    pub async fn cancel(&self, chat_id: &str, task_ids: Option<Vec<String>>) -> Result<Vec<String>, BoardError> {
        let board = self.inner.existing(chat_id).ok_or_else(no_board)?;
        let mut body = json!({ "threadKey": thread_key(chat_id) });
        if let Some(ids) = task_ids {
            if ids.is_empty() || ids.len() > MAX_CANCEL || ids.iter().any(|id| !id.starts_with("bt_") || id.len() > 64) {
                return Err(BoardError::Invalid(format!("taskIds names 1 to {MAX_CANCEL} of the board's tasks (bt_…)")));
            }
            body["taskIds"] = json!(ids);
        }
        let cancelled: CancelAnswer = answer(self.inner.api.call("lead-cancel", body).await?)?;
        self.inner.follow(&board);
        board.wake.notify_one();
        Ok(cancelled.cancelled)
    }

    /// The chat's board now, then on every change.
    pub fn watch(&self, chat_id: &str) -> Result<watch::Receiver<BoardView>, BoardError> {
        let board = self.inner.existing(chat_id).ok_or_else(no_board)?;
        Ok(board.view.subscribe())
    }

    /// The boards this engine knows, the latest change first.
    pub fn list(&self) -> Vec<BoardRow> {
        self.inner.rows_now()
    }

    /// [`Self::list`] now, then again on every change (`WatchBoards`: the
    /// app's, for the Board button on a chat that leads one).
    pub fn watch_list(&self) -> watch::Receiver<Vec<BoardRow>> {
        self.inner.publish_rows();
        self.inner.rows.subscribe()
    }
}

fn no_board() -> BoardError {
    BoardError::NotHere("This chat leads no board yet: start one with board_start.".into())
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// `<cwd>/.crew/board/<chat>` when the chat has a folder here.
fn folder_for(chat_id: &str, cwd: Option<&str>) -> Option<String> {
    let cwd = Path::new(cwd?);
    if !cwd.is_absolute() || !cwd.is_dir() {
        return None;
    }
    let mut folder = cwd.to_path_buf();
    folder.extend(BOARD_DIR);
    folder.push(chat_id);
    folder.to_str().map(str::to_owned)
}

impl Inner {
    fn lead_chat(&self, chat_id: &str) -> Result<LeadChat, BoardError> {
        let chat = self
            .chats
            .chat(chat_id)
            .ok_or_else(|| BoardError::NotHere(format!("There's no chat {chat_id} on this device.")))?;
        if chat.device_id != self.chats.device_id() {
            return Err(BoardError::NotHere(
                "A board is led from the device its chat runs on, with that device's Scaffold sign-in.".into(),
            ));
        }
        Ok(chat)
    }

    fn existing(&self, chat_id: &str) -> Option<Arc<Board>> {
        lock(&self.boards).get(chat_id).cloned()
    }

    fn forget(&self, chat_id: &str) {
        lock(&self.boards).remove(chat_id);
        self.publish_rows();
    }

    fn rows_now(&self) -> Vec<BoardRow> {
        let mut rows: Vec<BoardRow> = lock(&self.boards).values().map(|board| board.view.borrow().row()).collect();
        rows.sort_by(|a, b| b.changed_at.cmp(&a.changed_at).then_with(|| a.chat_id.cmp(&b.chat_id)));
        rows
    }

    /// Tell `WatchBoards` when a row changed.
    fn publish_rows(&self) {
        let rows = self.rows_now();
        self.rows.send_if_modified(|current| {
            if *current == rows {
                return false;
            }
            *current = rows;
            true
        });
    }

    /// The chat's board, made when it has none; a folder learned now is kept.
    fn board_for(&self, chat_id: &str, folder: Option<String>) -> Arc<Board> {
        if let Some(board) = self.existing(chat_id) {
            if folder.is_some() && board.view.borrow().folder != folder {
                board.view.send_modify(|view| view.folder = folder);
            }
            return board;
        }
        self.board(BoardView::new(chat_id, folder))
    }

    /// A board's page, while the pages are served.
    fn page_url(&self, token: &str) -> Option<String> {
        self.page_port.get().map(|port| format!("http://127.0.0.1:{port}/b/{token}/"))
    }

    /// The board whose page token is `token`.
    fn by_token(&self, token: &str) -> Option<Arc<Board>> {
        if token.len() != 64 || !token.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        lock(&self.boards).values().find(|board| board.view.borrow().page_token == token).cloned()
    }

    fn board(&self, mut view: BoardView) -> Arc<Board> {
        if view.page_token.len() != 64 {
            view.page_token = page_token();
        }
        view.page = self.page_url(&view.page_token);
        let mut boards = lock(&self.boards);
        let board = boards
            .entry(view.chat_id.clone())
            .or_insert_with(|| {
                Arc::new(Board {
                    chat_id: view.chat_id.clone(),
                    view: watch::channel(view).0,
                    wake: Notify::new(),
                    following: AtomicBool::new(false),
                    gate: tokio::sync::Mutex::new(()),
                })
            })
            .clone();
        drop(boards);
        self.publish_rows();
        board
    }

    /// Apply `edit` to the board (under its gate); when it changed anything,
    /// count it, keep it, rewrite its files and tell its watchers.
    fn change(&self, board: &Board, edit: impl FnOnce(&mut BoardView) -> bool) {
        let mut view = board.view.borrow().clone();
        if !edit(&mut view) {
            return;
        }
        view.version += 1;
        view.changed_at = Some(now_ms());
        self.keep(&view);
        self.write_files(&view);
        board.view.send_replace(view);
        self.publish_rows();
    }

    /// Read the Board from the board's cursor, every page it has. Messages
    /// go on exactly from a cursor; a task list cut short doesn't, so then
    /// one read from the start brings the tasks up to date (its own cursor
    /// unused: the paged one keeps every message). A read from the start
    /// has every open task; its `more` only says older finished ones were
    /// left out, so it isn't paged on.
    async fn refresh(&self, board: &Board) -> Result<(), BoardError> {
        let _gate = board.gate.lock().await;
        let mut cursor = board.view.borrow().cursor.clone();
        let mut pages = Vec::new();
        let mut resync = false;
        let mut paged = false;
        for _ in 0..MAX_PAGES {
            let from_start = cursor.is_none();
            let mut body = json!({ "threadKey": thread_key(&board.chat_id) });
            if let Some(cursor) = &cursor {
                body["after"] = json!(cursor);
            }
            let read = match self.api.call("lead-read", body).await.and_then(answer::<ReadAnswer>) {
                Ok(read) => read,
                Err(error) => {
                    // What was read before the failure still counts.
                    self.apply_pages(board, pages, cursor, Some(error.to_string()));
                    return Err(error);
                }
            };
            let more = read.more && !from_start;
            resync |= more && read.tasks.len() >= TASKS_PAGE;
            if read.cursor.is_some() {
                cursor = read.cursor.clone();
            }
            pages.push(read);
            if !more {
                paged = true;
                break;
            }
        }
        if resync || !paged {
            let body = json!({ "threadKey": thread_key(&board.chat_id) });
            match self.api.call("lead-read", body).await.and_then(answer::<ReadAnswer>) {
                Ok(read) => pages.push(read),
                Err(error) => {
                    self.apply_pages(board, pages, cursor, Some(error.to_string()));
                    return Err(error);
                }
            }
        }
        self.apply_pages(board, pages, cursor, None);
        Ok(())
    }

    /// What a refresh read, its cursor and its failure (`None`: it
    /// succeeded). A change to the board or its failure is counted, kept,
    /// written and told; a cursor that only moved is kept, quietly.
    fn apply_pages(&self, board: &Board, pages: Vec<ReadAnswer>, cursor: Option<String>, failure: Option<String>) {
        let mut view = board.view.borrow().clone();
        let mut changed = false;
        for read in pages {
            changed |= view.apply_thread(read.thread);
            changed |= view.apply_tasks(read.tasks);
            changed |= view.apply_messages(read.messages);
            changed |= view.apply_asks(read.asks);
        }
        if view.error != failure {
            view.error = failure.clone();
            changed = true;
        }
        let moved = view.cursor != cursor;
        view.cursor = cursor;
        if failure.is_none() {
            view.synced_at = Some(now_ms());
        }
        if changed {
            view.version += 1;
            view.changed_at = Some(now_ms());
            self.keep(&view);
            self.write_files(&view);
            board.view.send_replace(view);
            self.publish_rows();
        } else {
            if moved {
                self.keep(&view);
            }
            board.view.send_if_modified(|current| {
                *current = view;
                false
            });
        }
    }

    /// Follow the board (once at a time): read it while work is open, now
    /// and then for a while after its last change, then rest.
    fn follow(self: &Arc<Self>, board: &Arc<Board>) {
        if board.following.swap(true, Ordering::AcqRel) {
            return;
        }
        let (inner, board) = (Arc::downgrade(self), board.clone());
        tokio::spawn(async move {
            let mut failures = 0_u32;
            // A follower set going (a lead's act, a restart) reads at once.
            let mut first = true;
            loop {
                let Some(this) = inner.upgrade() else { break };
                let delay = {
                    let view = board.view.borrow();
                    let quiet = view.changed_at.map_or(i64::MAX, |at| now_ms() - at);
                    if std::mem::take(&mut first) {
                        Some(Duration::ZERO)
                    } else if failures > 0 {
                        Some(this.timing.open.saturating_mul(1 << failures.min(5)).min(this.timing.backoff_max))
                    } else if view.open_work() {
                        Some(this.timing.open)
                    } else if quiet < this.timing.linger_for.as_millis() as i64 {
                        Some(this.timing.linger)
                    } else {
                        None
                    }
                };
                let Some(delay) = delay else {
                    // Rest. A lead that acted just now may have found this
                    // follower still going: look once more before leaving.
                    board.following.store(false, Ordering::Release);
                    if board.view.borrow().open_work() && !board.following.swap(true, Ordering::AcqRel) {
                        continue;
                    }
                    return;
                };
                let stop = this.stop.clone();
                drop(this);
                tokio::select! {
                    _ = stop.cancelled() => break,
                    _ = board.wake.notified() => {}
                    _ = tokio::time::sleep(delay) => {}
                }
                let Some(this) = inner.upgrade() else { break };
                match this.refresh(&board).await {
                    Ok(()) => failures = 0,
                    Err(error) if error.is_final() => {
                        tracing::warn!(chat = %board.chat_id, %error, "crew: the Board refused a board's read; it rests until its lead acts");
                        break;
                    }
                    Err(error) => {
                        failures = failures.saturating_add(1);
                        tracing::debug!(chat = %board.chat_id, %error, failures, "crew: a board's read failed; trying again");
                    }
                }
            }
            board.following.store(false, Ordering::Release);
        });
    }

    /// Keep the board in the profile store (`<chat>.json`), whole.
    fn keep(&self, view: &BoardView) {
        let path = self.store.join(format!("{}.json", view.chat_id));
        let written = std::fs::create_dir_all(&self.store)
            .and_then(|()| serde_json::to_vec(view).map_err(std::io::Error::other))
            .and_then(|bytes| write_if_changed(&path, &bytes));
        if let Err(error) = written {
            tracing::warn!(%error, path = %path.display(), "crew: a board couldn't be kept");
        }
    }

    /// The board's files in its lead chat's folder (`BOARD.md`, `board.json`,
    /// `tasks/<id>.md`), each written only when it changed. The folder is
    /// kept out of git first.
    fn write_files(&self, view: &BoardView) {
        let Some(folder) = view.folder.as_deref().map(PathBuf::from) else { return };
        if let Some(cwd) = folder.ancestors().nth(BOARD_DIR.len() + 1) {
            self.ignore_in_git(cwd);
        }
        let written = (|| -> std::io::Result<()> {
            std::fs::create_dir_all(folder.join("tasks"))?;
            write_if_changed(&folder.join("BOARD.md"), render_board(view).as_bytes())?;
            write_if_changed(&folder.join("board.json"), &serde_json::to_vec_pretty(view).map_err(std::io::Error::other)?)?;
            for task in &view.tasks {
                if task.id.starts_with("bt_") && task.id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
                    write_if_changed(&folder.join("tasks").join(format!("{}.md", task.id)), render_task(task).as_bytes())?;
                }
            }
            Ok(())
        })();
        if let Err(error) = written {
            tracing::warn!(%error, folder = %folder.display(), "crew: a board's files couldn't be written");
        }
    }

    /// `.crew/` in the checkout's own exclude list (`.git/info/exclude`, never
    /// a tracked file) unless git ignores it already, so a lead's
    /// `git add -A` never takes its board. Once per folder; nothing when the
    /// folder isn't in a checkout.
    fn ignore_in_git(&self, cwd: &Path) {
        if !lock(&self.ignored).insert(cwd.to_path_buf()) {
            return;
        }
        let git = |args: &[&str]| {
            std::process::Command::new("git")
                .arg("-C")
                .arg(cwd)
                .args(args)
                .env("GIT_OPTIONAL_LOCKS", "0")
                .stdin(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .output()
        };
        let probe = format!("{}/{}/probe", BOARD_DIR[0], BOARD_DIR[1]);
        match git(&["check-ignore", "-q", "--no-index", &probe]) {
            Ok(out) if out.status.code() == Some(1) => {}
            // Ignored already, not a checkout, or no git.
            _ => return,
        }
        let Some(exclude) = git(&["rev-parse", "--git-path", "info/exclude"])
            .ok()
            .filter(|out| out.status.success())
            .and_then(|out| String::from_utf8(out.stdout).ok())
            .map(|path| path.trim().to_owned())
            .filter(|path| !path.is_empty())
            .map(|path| cwd.join(path))
        else {
            return;
        };
        let current = std::fs::read_to_string(&exclude).unwrap_or_default();
        let mut next = current.clone();
        if !next.is_empty() && !next.ends_with('\n') {
            next.push('\n');
        }
        next.push_str("# Crew's boards (crew_board.rs): rewritten as their rounds go.\n.crew/\n");
        let written = exclude.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|()| std::fs::write(&exclude, next));
        if let Err(error) = written {
            tracing::warn!(%error, path = %exclude.display(), "crew: couldn't keep the board out of git");
        }
    }
}

/// Write `bytes` to `path` (through a temporary beside it) unless it holds
/// them already.
fn write_if_changed(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if std::fs::read(path).is_ok_and(|current| current == bytes) {
        return Ok(());
    }
    let temporary = path.with_extension(format!("tmp-{}", std::process::id()));
    std::fs::write(&temporary, bytes)?;
    std::fs::rename(&temporary, path).inspect_err(|_| {
        let _ = std::fs::remove_file(&temporary);
    })
}

// -- the board in words ---------------------------------------------------------------------

/// A task's state in a word: claimed is `working` once its agent runs.
fn state_word(task: &Task) -> &'static str {
    match task.status.as_str() {
        "blocked" => "waiting",
        "ready" => "queued",
        "claimed" if task.worker.as_ref().is_some_and(|worker| worker.status == "starting") => "starting",
        "claimed" => "working",
        "done" => "done",
        "failed" => "failed",
        "cancelled" => "cancelled",
        _ => "unknown",
    }
}

/// `text` on one line, at most `max` characters.
fn one_line(text: &str, max: usize) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= max {
        return flat;
    }
    flat.chars().take(max.saturating_sub(1)).collect::<String>() + "…"
}

/// `2026-12-01T17:05:09Z` as `17:05Z`, or the text itself.
fn clock(at: &str) -> String {
    chrono::DateTime::parse_from_rfc3339(at)
        .map(|at| at.with_timezone(&chrono::Utc).format("%H:%MZ").to_string())
        .unwrap_or_else(|_| at.to_owned())
}

fn ms_clock(ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ms).map(|at| at.format("%Y-%m-%d %H:%MZ").to_string()).unwrap_or_default()
}

/// `BOARD.md`: the card, as the lead reads it.
pub fn render_board(view: &BoardView) -> String {
    let mut out = String::new();
    let title = view.thread.as_ref().map(|thread| thread.title.as_str()).filter(|t| !t.is_empty()).unwrap_or("Board");
    let _ = writeln!(out, "# {title}");
    let _ = writeln!(out);
    let _ = writeln!(
        out,
        "<!-- Crew rewrites this file as the round goes ({}). Don't edit it: steer with board_say, stop with board_cancel. -->",
        view.thread_key
    );
    let _ = writeln!(out);
    if let Some(thread) = &view.thread {
        let counts = thread.counts;
        let mut parts = vec![format!("{} of {} done", counts.done, counts.total())];
        if counts.claimed > 0 {
            parts.push(format!("{} working", counts.claimed));
        }
        if counts.ready > 0 {
            parts.push(format!("{} queued", counts.ready));
        }
        if counts.blocked > 0 {
            parts.push(format!("{} waiting", counts.blocked));
        }
        if counts.failed > 0 {
            parts.push(format!("{} failed", counts.failed));
        }
        if counts.cancelled > 0 {
            parts.push(format!("{} cancelled", counts.cancelled));
        }
        let _ = writeln!(out, "**{}** · {} agents at once", parts.join(" · "), thread.agents);
    }
    if let Some(page) = &view.page {
        let _ = writeln!(out, "Live page, for Crew's browser panel: {page}");
    }
    if let Some(error) = &view.error {
        let since = view.synced_at.map(|at| format!(" (last read {})", ms_clock(at))).unwrap_or_default();
        let _ = writeln!(out, "_Crew couldn't read the Board{since}: {}_", one_line(error, 200));
    }
    if !view.asks.is_empty() {
        let _ = writeln!(out, "\n## Needs an answer\n");
        for ask in &view.asks {
            let task = ask.task_id.as_deref().and_then(|id| view.tasks.iter().find(|task| task.id == id));
            let who = task.map(|task| format!("**{}** (`{}`)", task.label(), task.id)).unwrap_or_else(|| "An agent".into());
            let _ = writeln!(out, "- {who} asks ({}): {}", clock(&ask.created_at), one_line(&ask.text, QUOTE_CHARS));
        }
        let _ = writeln!(out, "\nAnswer with board_say; every agent on the board reads it.");
    }
    let _ = writeln!(out, "\n## Tasks\n");
    if view.tasks.is_empty() {
        let _ = writeln!(out, "None yet.");
    }
    for task in &view.tasks {
        let state = state_word(task);
        let mut line = format!("- [{state}] **{}** `{}`", one_line(task.label(), 80), task.id);
        if task.attempts > 1 || (task.max_attempts > 0 && task.status == "failed") {
            let _ = write!(line, " (attempt {}/{})", task.attempts, task.max_attempts.max(task.attempts));
        }
        let detail = match task.status.as_str() {
            "done" | "failed" | "cancelled" => task.result.as_deref().map(|r| one_line(r, QUOTE_CHARS)),
            "blocked" if !task.depends_on.is_empty() => Some(format!("after {}", task.depends_on.join(", "))),
            _ => task.progress.as_deref().map(|p| one_line(p, QUOTE_CHARS)),
        };
        if let Some(detail) = detail.filter(|d| !d.is_empty()) {
            let _ = write!(line, ": {detail}");
        }
        if let Some(crew) = task.worker.as_ref().and_then(|worker| worker.crew.as_ref()) {
            let _ = write!(line, " · chat `{}`", crew.session_id);
        }
        let _ = writeln!(out, "{line}");
    }
    let _ = writeln!(out, "\nEach task whole (instructions, result, its agent's session): `tasks/<id>.md`.");
    if let Some(summary) = view.summary() {
        let _ = writeln!(out, "\n## Latest summary ({})\n\n{}", clock(&summary.created_at), summary.text.trim());
    }
    let notes: Vec<&Message> = view.messages.iter().filter(|message| message.kind == "human").collect();
    if !notes.is_empty() {
        let _ = writeln!(out, "\n## Notes from the lead\n");
        for note in notes.iter().rev().take(NOTES_SHOWN).rev() {
            let _ = writeln!(out, "- {}: {}", clock(&note.created_at), one_line(&note.text, QUOTE_CHARS));
        }
    }
    out
}

/// `tasks/<id>.md`: one task whole.
pub fn render_task(task: &Task) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "# {}\n", task.title.trim());
    let _ = writeln!(out, "- id: `{}`", task.id);
    let _ = writeln!(out, "- state: {} ({})", state_word(task), task.status);
    let _ = writeln!(out, "- attempts: {} of {}", task.attempts, task.max_attempts);
    if !task.depends_on.is_empty() {
        let _ = writeln!(out, "- after: {}", task.depends_on.join(", "));
    }
    if let Some(parent) = &task.parent_task_id {
        let _ = writeln!(out, "- split from: `{parent}`");
    }
    if let Some(settings) = task.settings.as_object().filter(|s| !s.is_empty()) {
        let words: Vec<String> = settings
            .iter()
            .filter(|(_, value)| !value.is_null())
            .map(|(key, value)| format!("{key}: {}", value.as_str().map(str::to_owned).unwrap_or_else(|| value.to_string())))
            .collect();
        let _ = writeln!(out, "- settings: {}", words.join(", "));
    }
    if let Some(worker) = &task.worker {
        let mut line = format!("- agent: {}", worker.status);
        if let Some(crew) = &worker.crew {
            let _ = write!(line, ", chat `{}`", crew.session_id);
            if let Some(device) = &crew.target_device_id {
                let _ = write!(line, " on `{device}`");
            }
        }
        if let Some(url) = &worker.session_url {
            let _ = write!(line, ", session {url}");
        }
        let _ = writeln!(out, "{line}");
    }
    let _ = writeln!(out, "- created {}{}", clock(&task.created_at), task.completed_at.as_deref().map(|at| format!(", finished {}", clock(at))).unwrap_or_default());
    if let Some(progress) = task.progress.as_deref().filter(|p| !p.trim().is_empty()) {
        let _ = writeln!(out, "\n## Latest line\n\n{}", progress.trim());
    }
    if let Some(result) = task.result.as_deref().filter(|r| !r.trim().is_empty()) {
        let _ = writeln!(out, "\n## Result\n\n{}", result.trim());
    }
    let _ = writeln!(out, "\n## Instructions\n\n{}", if task.body.trim().is_empty() { "(none)" } else { task.body.trim() });
    out
}

#[path = "crew_board_page.rs"]
mod page;

#[cfg(test)]
#[path = "crew_board_tests.rs"]
mod tests;
