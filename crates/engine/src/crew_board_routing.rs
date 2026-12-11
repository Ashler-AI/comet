//! Board routing (docs/crew/board-routing.md): which of this desktop's chats
//! an Agent Board message is for, so a chat's next turn carries the messages
//! about its own work instead of the whole inbox. The person's Cloud chats
//! are scored too: one routed to them is handed to the chat's sandbox in its
//! doc ([`HandOff`], zeron_doc's board.rs), for the chat's next turn there.
//!
//! The Crew Edge scores one message against at most [`MAX_CANDIDATES`] chat
//! cards with TypeSafe's Jev (`POST /board/score`, edge/src/crew/board-score.ts);
//! the key and each person's daily budget live there. Here:
//! - which chats are scored ([`select_candidates`]: chats with work in flight
//!   first, then the most recently used) and what each says ([`chat_card`]);
//! - what each answer means ([`RouteDecision`]): a reply follows its thread's
//!   chats without a call; a spent budget leaves the message on the Board
//!   (`agent-board inbox` still lists it), as does a message that was already
//!   old when routing first saw it ([`BACKLOG_AGE`]); an Edge that doesn't
//!   route, doesn't answer in time or refuses the request means every chat
//!   gets it, as before routing;
//! - which decided messages a chat's turn carries ([`select_for_chat`]).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use zeron_doc::board::{BoardNotice, Handoff};
use zeron_proto::view::Indicator;
use zeron_proto::{Chat, ChildKind, Session};

use crate::auth::Auth;

/// Most chats one message is scored against (the Edge refuses more).
pub const MAX_CANDIDATES: usize = 100;
/// A chat gets a message it scores at least this for.
pub const ROUTE_THRESHOLD: f64 = 0.4;
/// Most chats one message goes to.
pub const MAX_ROUTES_PER_MESSAGE: usize = 5;
/// At or above: the message mainly asks a person to decide something.
pub const HUMAN_DECISION_THRESHOLD: f64 = 0.5;
/// Most routed messages one turn carries.
pub const ROUTED_REMINDER_MAX_ITEMS: usize = 3;
/// Most messages one turn carries in all, as before routing.
pub const REMINDER_MAX_ITEMS: usize = 15;
/// How long a message is retried before it goes to every chat, as before routing.
pub const DECISION_DEADLINE: Duration = Duration::from_secs(10 * 60);
/// How long a chat's turn waits for an undecided message before going on
/// past it (a router that stopped answering never holds delivery for good).
pub const HOLD_LIMIT: Duration = Duration::from_secs(15 * 60);
/// How long an Edge that doesn't route, or stopped answering, is believed
/// before it's asked again.
pub const UNAVAILABLE_RECHECK: Duration = Duration::from_secs(30 * 60);
/// A message that had been in the inbox this long when routing first saw it
/// isn't scored: a first start, or turning Agent Board back on, would
/// otherwise score the whole unread backlog.
pub const BACKLOG_AGE: Duration = Duration::from_secs(24 * 60 * 60);
/// How long a spent budget is believed before it's asked again (the end of
/// the UTC day comes first when it's nearer).
pub const EXHAUSTED_RECHECK: Duration = Duration::from_secs(30 * 60);

const CARD_TITLE_CHARS: usize = 160;
const CARD_PLACE_CHARS: usize = 100;
const CARD_TASK_CHARS: usize = 280;
const CARD_ASK_CHARS: usize = 200;
const CARD_PREVIEW_CHARS: usize = 200;
const MESSAGE_LABEL_CHARS: usize = 128;
const MESSAGE_SUBJECT_CHARS: usize = 300;
const MESSAGE_BODY_CHARS: usize = 6_000;
const MAX_DECISIONS: usize = 1_000;
const MAX_THREADS: usize = 500;
const MAX_PROMPTS: usize = 1_000;

// ---------------------------------------------------------------------------
// Candidates and their cards
// ---------------------------------------------------------------------------

/// One chat a message may be scored against.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteCandidate {
    pub chat_id: String,
    pub title: Option<String>,
    pub repo: Option<String>,
    pub branch: Option<String>,
    pub preview: Option<String>,
    /// A turn in flight, a question waiting on the person, or background work live.
    pub active: bool,
    pub last_activity_ms: i64,
    /// A Cloud chat: what's routed to it is handed to its sandbox ([`HandOff`]).
    pub cloud: bool,
}

/// The chats this desktop hosts and the person's Cloud chats, as candidates
/// (unsorted, uncapped).
pub type CandidateSource = Arc<dyn Fn() -> Vec<RouteCandidate> + Send + Sync>;

/// Hands a routed message to a Cloud chat: into its doc, where its sandbox's
/// host finds it at the chat's next turn.
pub type HandOff = Arc<dyn Fn(&str, &BoardNotice) -> Result<Handoff, String> + Send + Sync>;

/// [`HandOff`] through this engine's copies of the chats' docs. A plain doc
/// write, which syncs as any other and starts no sandbox: only a send
/// resumes a paused one (the room's wake for a reader just nudges a host
/// that's up), and the host finds it then.
pub fn doc_hand_off(docs: crate::doc_host::DocHost) -> HandOff {
    Arc::new(move |chat_id, notice| {
        let handle = docs.open(chat_id).map_err(|error| error.to_string())?;
        handle
            .doc()
            .hand_board_notice(notice)
            .map_err(|error| error.to_string())
    })
}

/// The Edge's chat id rule (board-score.ts `CHAT_ID_RE`).
fn valid_chat_id(id: &str) -> bool {
    (1..=128).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Active chats first, then the most recently used; at most [`MAX_CANDIDATES`].
pub fn select_candidates(candidates: Vec<RouteCandidate>) -> Vec<RouteCandidate> {
    let mut seen = HashSet::new();
    let mut kept: Vec<RouteCandidate> = candidates
        .into_iter()
        .filter(|c| valid_chat_id(&c.chat_id) && seen.insert(c.chat_id.clone()))
        .collect();
    kept.sort_by(|a, b| {
        b.active
            .cmp(&a.active)
            .then_with(|| b.last_activity_ms.cmp(&a.last_activity_ms))
            .then_with(|| a.chat_id.cmp(&b.chat_id))
    });
    kept.truncate(MAX_CANDIDATES);
    kept
}

/// The candidate a chat row makes. `repo` is the checkout's folder name, or
/// for a Crew worktree (`…/worktrees/<repo>/<name>`) the repository's.
pub fn candidate_from_chat(chat: &Chat, active: bool) -> RouteCandidate {
    let place = chat
        .source_context
        .as_ref()
        .map(|source| source.repo_root.as_str())
        .or(chat.cwd.as_deref())
        .map(Path::new);
    let repo = place.and_then(|path| {
        let parent = path.parent();
        let in_worktrees = parent
            .and_then(Path::parent)
            .and_then(Path::file_name)
            .is_some_and(|name| name == "worktrees");
        let named = if in_worktrees { parent } else { Some(path) };
        named
            .and_then(Path::file_name)
            .map(|name| name.to_string_lossy().into_owned())
    });
    let branch = chat
        .branch
        .clone()
        .or_else(|| chat.source_context.as_ref().map(|s| s.branch.clone()))
        .filter(|b| !b.trim().is_empty());
    RouteCandidate {
        chat_id: chat.id.clone(),
        title: chat.title.clone(),
        repo,
        branch,
        preview: chat.last_message_preview.clone(),
        active,
        last_activity_ms: chat
            .last_message_at
            .unwrap_or(chat.created_at)
            .timestamp_millis(),
        cloud: false,
    }
}

/// This desktop's chats and the person's Cloud chats ([`candidates_among`]).
pub fn chat_candidates(
    workspace: crate::workspace_host::WorkspaceHost,
    sessions: crate::sessions::SessionsEngine,
) -> CandidateSource {
    Arc::new(move || {
        let chats = match workspace.read_chats() {
            Ok(chats) => chats,
            Err(error) => {
                tracing::debug!(%error, "Board routing: chats unreadable");
                return Vec::new();
            }
        };
        let at_work: HashSet<String> = sessions.chats_with_work().into_iter().collect();
        let rows = workspace.read_sessions().unwrap_or_default();
        candidates_among(
            &chats,
            workspace.device_id(),
            &at_work,
            &rows,
            chrono::Utc::now(),
            |chat| crate::crew_cloud::sandbox_retired(&workspace, &chat.id, &chat.device_id),
        )
    })
}

/// The candidates among `chats`: this desktop's (`device`; at work when in
/// `at_work`) and the person's Cloud chats (at work by their hosts' session
/// rows at `now`, a row its host stopped stamping counting for nothing),
/// none archived nor an agent's subagent. A Cloud chat whose sandbox is
/// `retired` (failed or stopped) is left out: it never takes another turn.
pub fn candidates_among(
    chats: &[Chat],
    device: &str,
    at_work: &HashSet<String>,
    sessions: &[Session],
    now: chrono::DateTime<chrono::Utc>,
    retired: impl Fn(&Chat) -> bool,
) -> Vec<RouteCandidate> {
    let at_work_in_cloud: HashSet<(&str, &str)> = sessions
        .iter()
        .filter(|session| {
            matches!(
                zeron_proto::view::effective_indicator(Some(session), now),
                Indicator::Working | Indicator::AwaitingInput
            )
        })
        .map(|session| (session.chat_id.as_str(), session.device_id.as_str()))
        .collect();
    chats
        .iter()
        .filter(|chat| !chat.archived && !matches!(chat.child_kind, Some(ChildKind::Subagent)))
        .filter_map(|chat| {
            if chat.device_id == device {
                return Some(candidate_from_chat(chat, at_work.contains(&chat.id)));
            }
            if !crate::crew_cloud::is_sandbox_host(&chat.device_id) || retired(chat) {
                return None;
            }
            let at_work = at_work_in_cloud.contains(&(chat.id.as_str(), chat.device_id.as_str()));
            Some(RouteCandidate {
                cloud: true,
                ..candidate_from_chat(chat, at_work)
            })
        })
        .collect()
}

/// Whitespace runs as single spaces.
fn one_line(input: &str) -> String {
    input.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// At most `max` characters, with `…` when cut.
fn clip(input: &str, max: usize) -> String {
    let mut out: String = input.chars().take(max).collect();
    if input.chars().nth(max).is_some() {
        out.push('…');
    }
    out
}

/// What the scorer reads about a chat: `"title" · repo · branch · task: … ·
/// latest ask: … · latest: …`.
pub fn chat_card(candidate: &RouteCandidate, prompts: Option<&ChatPrompts>) -> String {
    let title = one_line(candidate.title.as_deref().unwrap_or_default());
    let mut parts = vec![format!(
        "\"{}\"",
        if title.is_empty() {
            "Untitled".to_string()
        } else {
            clip(&title, CARD_TITLE_CHARS)
        }
    )];
    for place in [&candidate.repo, &candidate.branch].into_iter().flatten() {
        let place = one_line(place);
        if !place.is_empty() {
            parts.push(clip(&place, CARD_PLACE_CHARS));
        }
    }
    if let Some(prompts) = prompts {
        if !prompts.first.is_empty() {
            parts.push(format!("task: {}", prompts.first));
        }
        if !prompts.latest.is_empty() {
            parts.push(format!("latest ask: {}", prompts.latest));
        }
    }
    if let Some(preview) = candidate.preview.as_deref().map(one_line)
        && !preview.is_empty()
    {
        parts.push(format!("latest: {}", clip(&preview, CARD_PREVIEW_CHARS)));
    }
    parts.join(" · ")
}

// ---------------------------------------------------------------------------
// Decisions, kept in crew-agent-board.json
// ---------------------------------------------------------------------------

/// Where one Board message goes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum RouteDecision {
    /// These chats, scored or (`sticky`) following the message's thread.
    Routed {
        chats: Vec<String>,
        /// The message mainly asks a person to decide something.
        #[serde(default)]
        human: bool,
        #[serde(default)]
        sticky: bool,
    },
    /// Every chat, as before routing: the Edge doesn't route, didn't answer
    /// before [`DECISION_DEADLINE`], or refused the request.
    Everyone,
    /// Left on the Board: no chat's turn carries it.
    Unrouted { reason: UnroutedReason },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum UnroutedReason {
    /// The day's routing budget is spent.
    BudgetExhausted,
    /// Already [`BACKLOG_AGE`] old when routing first saw it.
    Backlog,
}

impl RouteDecision {
    pub fn delivers_to(&self, chat_id: &str) -> bool {
        match self {
            Self::Routed { chats, .. } => chats.iter().any(|chat| chat == chat_id),
            Self::Everyone => true,
            Self::Unrouted { .. } => false,
        }
    }

    pub fn human(&self) -> bool {
        matches!(self, Self::Routed { human: true, .. })
    }
}

/// The chats a thread's messages went to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadRoutes {
    pub chats: Vec<String>,
    pub updated_at: i64,
}

/// What a chat was asked, each on one line and clipped: its first prompt
/// (only when that's the first one routing saw), and its latest after that.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ChatPrompts {
    pub first: String,
    pub latest: String,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct RoutingState {
    /// By Board message id.
    pub decisions: BTreeMap<i64, RouteDecision>,
    /// By Board thread id.
    pub threads: HashMap<String, ThreadRoutes>,
    /// By chat id.
    pub prompts: HashMap<String, ChatPrompts>,
}

impl RoutingState {
    /// Note a prompt sent to `chat_id`; `first`: it's the chat's first prompt.
    pub fn note_prompt(&mut self, chat_id: &str, prompt: &str, first: bool, now_ms: i64) {
        let line = one_line(prompt);
        if line.is_empty() {
            return;
        }
        match self.prompts.get_mut(chat_id) {
            Some(prompts) => {
                prompts.latest = clip(&line, CARD_ASK_CHARS);
                prompts.updated_at = now_ms;
            }
            None => {
                let prompts = if first {
                    ChatPrompts {
                        first: clip(&line, CARD_TASK_CHARS),
                        latest: String::new(),
                        updated_at: now_ms,
                    }
                } else {
                    // A chat older than routing here: what it was first
                    // asked isn't known, so its card names no task.
                    ChatPrompts {
                        first: String::new(),
                        latest: clip(&line, CARD_ASK_CHARS),
                        updated_at: now_ms,
                    }
                };
                self.prompts.insert(chat_id.to_string(), prompts);
                prune_by_age(&mut self.prompts, MAX_PROMPTS, |p| p.updated_at);
            }
        }
    }

    /// The chats `thread_id`'s earlier messages went to, if any.
    pub fn thread_chats(&self, thread_id: &str) -> Option<Vec<String>> {
        self.threads
            .get(thread_id)
            .filter(|routes| !routes.chats.is_empty())
            .map(|routes| routes.chats.clone())
    }

    /// Keep `decision` for a message of `thread_id`; its chats join the
    /// thread's. Past [`MAX_DECISIONS`] the oldest decisions go, but never one
    /// for a message `still_unread`: that would only be decided (and paid
    /// for) again, over and over.
    pub fn record(
        &mut self,
        message_id: i64,
        thread_id: &str,
        decision: RouteDecision,
        now_ms: i64,
        still_unread: impl Fn(i64) -> bool,
    ) {
        if let RouteDecision::Routed { chats, .. } = &decision
            && !chats.is_empty()
        {
            let routes = self
                .threads
                .entry(thread_id.to_string())
                .or_insert_with(|| ThreadRoutes {
                    chats: Vec::new(),
                    updated_at: now_ms,
                });
            for chat in chats {
                if !routes.chats.contains(chat) {
                    routes.chats.push(chat.clone());
                }
            }
            routes.updated_at = now_ms;
            prune_by_age(&mut self.threads, MAX_THREADS, |t| t.updated_at);
        }
        self.decisions.insert(message_id, decision);
        let excess = self.decisions.len().saturating_sub(MAX_DECISIONS);
        if excess > 0 {
            let gone: Vec<i64> = self
                .decisions
                .keys()
                .copied()
                .filter(|id| !still_unread(*id))
                .take(excess)
                .collect();
            for id in gone {
                self.decisions.remove(&id);
            }
        }
    }
}

/// Drop the oldest entries past `max`.
fn prune_by_age<V>(map: &mut HashMap<String, V>, max: usize, age: impl Fn(&V) -> i64) {
    if map.len() <= max {
        return;
    }
    let mut keys: Vec<(i64, String)> = map.iter().map(|(k, v)| (age(v), k.clone())).collect();
    keys.sort();
    for (_, key) in keys.into_iter().take(map.len() - max) {
        map.remove(&key);
    }
}

/// `RoutingState` from a stored value, or empty when it can't be read, so a
/// newer engine's routing never costs the cursors kept beside it.
pub fn lenient_routing_state<'de, D>(deserializer: D) -> Result<RoutingState, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(serde_json::from_value(value).unwrap_or_default())
}

/// The chats with the highest scores at or over [`ROUTE_THRESHOLD`], at most
/// [`MAX_ROUTES_PER_MESSAGE`].
pub fn routed_chats(scores: &HashMap<String, f64>) -> Vec<String> {
    let mut hits: Vec<(&String, f64)> = scores
        .iter()
        .filter(|(_, p)| **p >= ROUTE_THRESHOLD)
        .map(|(chat, p)| (chat, *p))
        .collect();
    hits.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(b.0)));
    hits.into_iter()
        .take(MAX_ROUTES_PER_MESSAGE)
        .map(|(chat, _)| chat.clone())
        .collect()
}

/// What a chat's turn carries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatSelection {
    /// Oldest first: at most [`ROUTED_REMINDER_MAX_ITEMS`] routed to this
    /// chat, and [`REMINDER_MAX_ITEMS`] in all.
    pub ids: Vec<i64>,
    /// Every message for this chat up to the first undecided one, `ids` included.
    pub deliverable: usize,
    /// The last id carried.
    pub new_cursor: i64,
}

/// Walk the unread messages after `cursor`, oldest first: carry the ones
/// decided for `chat_id`, pass over the rest, and stop at the first one
/// still `held` for a decision (the cursor can't move past it). Once a cap
/// is reached nothing later is carried, so the cursor never moves past a
/// message this chat hasn't been shown.
pub fn select_for_chat(
    chat_id: &str,
    cursor: i64,
    unread: impl IntoIterator<Item = i64>,
    decisions: &BTreeMap<i64, RouteDecision>,
    held: impl Fn(i64) -> bool,
) -> ChatSelection {
    let mut selection = ChatSelection {
        ids: Vec::new(),
        deliverable: 0,
        new_cursor: cursor,
    };
    let mut routed = 0;
    let mut full = false;
    for id in unread.into_iter().filter(|id| *id > cursor) {
        match decisions.get(&id) {
            Some(decision) if decision.delivers_to(chat_id) => {
                selection.deliverable += 1;
                let is_routed = matches!(decision, RouteDecision::Routed { .. });
                full = full
                    || selection.ids.len() >= REMINDER_MAX_ITEMS
                    || (is_routed && routed >= ROUTED_REMINDER_MAX_ITEMS);
                if !full {
                    selection.ids.push(id);
                    selection.new_cursor = id;
                    routed += usize::from(is_routed);
                }
            }
            Some(_) => {}
            None if held(id) => break,
            None => {}
        }
    }
    selection
}

/// Whether a message that reached the inbox at `delivered_at_ms` was
/// already [`BACKLOG_AGE`] old when routing first saw it. Unknown: no.
pub fn is_backlog(delivered_at_ms: Option<i64>, first_seen_ms: i64) -> bool {
    delivered_at_ms
        .is_some_and(|at| first_seen_ms.saturating_sub(at) >= BACKLOG_AGE.as_millis() as i64)
}

// ---------------------------------------------------------------------------
// Scoring on the Crew Edge
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ScoreRequest {
    pub message: ScoreMessage,
    pub chats: Vec<ScoreChat>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ScoreMessage {
    pub from: String,
    pub kind: String,
    pub priority: String,
    pub subject: String,
    pub body: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ScoreChat {
    pub id: String,
    pub card: String,
}

impl ScoreMessage {
    pub fn new(from: &str, kind: &str, priority: &str, subject: &str, body: &str) -> Self {
        Self {
            from: clip_exact(from, MESSAGE_LABEL_CHARS),
            kind: clip_exact(kind, MESSAGE_LABEL_CHARS),
            priority: clip_exact(priority, MESSAGE_LABEL_CHARS),
            subject: clip_exact(subject.trim(), MESSAGE_SUBJECT_CHARS),
            body: clip_exact(body.trim(), MESSAGE_BODY_CHARS),
        }
    }
}

/// At most `max` characters, nothing added (the Edge's own caps).
fn clip_exact(input: &str, max: usize) -> String {
    input.chars().take(max).collect()
}

/// One scoring call's result.
#[derive(Debug, Clone, PartialEq)]
pub enum ScoreOutcome {
    Scored {
        scores: HashMap<String, f64>,
        human_decision: Option<f64>,
    },
    /// This Edge doesn't route (no route, no key, or not for this caller).
    Unavailable(String),
    /// The person's routing budget is spent for the day.
    BudgetExhausted,
    /// The request itself was refused: asking again won't help (the
    /// message goes to every chat instead).
    Rejected(String),
    /// Try again later.
    Retry(String),
}

#[async_trait::async_trait]
pub trait BoardScorer: Send + Sync {
    async fn score(&self, request: &ScoreRequest) -> ScoreOutcome;
}

/// What an Edge answer to `POST /board/score` means.
pub fn classify_score_response(status: u16, body: &str) -> ScoreOutcome {
    #[derive(Deserialize)]
    struct Answer {
        #[serde(default)]
        scores: HashMap<String, f64>,
        #[serde(default, rename = "humanDecision")]
        human_decision: Option<f64>,
    }
    #[derive(Deserialize)]
    struct Failure {
        #[serde(default)]
        error: String,
    }
    let error = serde_json::from_str::<Failure>(body)
        .map(|failure| failure.error)
        .unwrap_or_default();
    match status {
        200 => match serde_json::from_str::<Answer>(body) {
            Ok(answer) => ScoreOutcome::Scored {
                scores: answer.scores,
                human_decision: answer.human_decision,
            },
            Err(error) => ScoreOutcome::Retry(format!("unreadable answer: {error}")),
        },
        // An Edge from before routing, or one that won't route for this caller.
        403 | 404 | 405 => ScoreOutcome::Unavailable(format!("HTTP {status}")),
        503 if error == "board_routing_unavailable" => {
            ScoreOutcome::Unavailable("no TypeSafe key on the Edge".into())
        }
        // Only the Edge's own budget answer: a 429 from anything in between
        // (a rate limit) is worth another try.
        429 if error == "board_routing_budget_exhausted" => ScoreOutcome::BudgetExhausted,
        400 | 413 => ScoreOutcome::Rejected(format!("HTTP {status} {error}")),
        _ => ScoreOutcome::Retry(format!("HTTP {status} {error}")),
    }
}

/// Scores on the Crew Edge this desktop is signed in to, with its own credential.
pub struct EdgeBoardScorer {
    auth: Auth,
    http: reqwest::Client,
}

impl EdgeBoardScorer {
    pub fn new(auth: Auth) -> Self {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(30))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self { auth, http }
    }
}

#[async_trait::async_trait]
impl BoardScorer for EdgeBoardScorer {
    async fn score(&self, request: &ScoreRequest) -> ScoreOutcome {
        let token = match self.auth.access_token().await {
            Ok(token) => token,
            // Signed out: nothing to route with, so deliver as before routing.
            Err(zeron_rpc::TokenError::SignedOut) => {
                return ScoreOutcome::Unavailable("signed out".into());
            }
            Err(error) => return ScoreOutcome::Retry(error.to_string()),
        };
        let url = format!("{}/board/score", self.auth.edge_url().trim_end_matches('/'));
        let response = match self
            .http
            .post(url)
            .bearer_auth(token)
            .json(request)
            .send()
            .await
        {
            Ok(response) => response,
            Err(error) => return ScoreOutcome::Retry(error.without_url().to_string()),
        };
        let status = response.status().as_u16();
        let body = response.text().await.unwrap_or_default();
        classify_score_response(status, &body)
    }
}

/// The next 00:00 UTC, in ms.
pub fn next_utc_midnight_ms(now_ms: i64) -> i64 {
    const DAY_MS: i64 = 24 * 60 * 60 * 1000;
    (now_ms.div_euclid(DAY_MS) + 1) * DAY_MS
}

#[cfg(test)]
mod tests {
    use super::*;

    fn candidate(id: &str, active: bool, last: i64) -> RouteCandidate {
        RouteCandidate {
            chat_id: id.into(),
            title: Some(format!("chat {id}")),
            repo: None,
            branch: None,
            preview: None,
            active,
            last_activity_ms: last,
            cloud: false,
        }
    }

    #[test]
    fn candidates_put_active_chats_first_then_recent_and_stop_at_the_cap() {
        let mut all = vec![
            candidate("old", false, 10),
            candidate("busy-old", true, 5),
            candidate("new", false, 50),
            candidate("busy-new", true, 40),
            candidate("new", false, 60),
            candidate("bad/id", true, 99),
        ];
        let ids: Vec<String> = select_candidates(all.clone())
            .into_iter()
            .map(|c| c.chat_id)
            .collect();
        assert_eq!(ids, ["busy-new", "busy-old", "new", "old"]);

        all = (0..150)
            .map(|i| candidate(&format!("c{i}"), i % 50 == 0, i))
            .collect();
        let kept = select_candidates(all);
        assert_eq!(kept.len(), MAX_CANDIDATES);
        // The 3 active chats survive the cap, ahead of every idle one.
        assert!(kept[..3].iter().all(|c| c.active));
        assert_eq!(kept[3].chat_id, "c149");
    }

    #[test]
    fn cards_carry_title_place_task_latest_ask_and_preview_on_one_line() {
        let mut state = RoutingState::default();
        state.note_prompt("c1", "  Fix the crew-web\nbrowser send 503  ", true, 1);
        let mut chat = candidate("c1", true, 1);
        chat.title = Some("Browser send".into());
        chat.repo = Some("ashler-platform".into());
        chat.branch = Some("fix/browser-send".into());
        chat.preview = Some("Opened PR #15620\n\nwaiting on review".into());
        assert_eq!(
            chat_card(&chat, state.prompts.get("c1")),
            "\"Browser send\" · ashler-platform · fix/browser-send · task: Fix the crew-web browser send 503 · latest: Opened PR #15620 waiting on review"
        );
        state.note_prompt("c1", "ship it to staging", false, 2);
        state.note_prompt("c1", "   ", false, 3);
        let prompts = &state.prompts["c1"];
        assert_eq!(prompts.first, "Fix the crew-web browser send 503");
        assert_eq!(prompts.latest, "ship it to staging");
        assert_eq!(prompts.updated_at, 2);
        assert!(chat_card(&chat, Some(prompts)).contains(" · latest ask: ship it to staging · "));

        let long = "x".repeat(400);
        state.note_prompt("c2", &long, true, 1);
        assert_eq!(
            state.prompts["c2"].first.chars().count(),
            CARD_TASK_CHARS + 1
        );
        // A chat whose first prompt routing never saw names no task.
        state.note_prompt("c5", "continue", false, 1);
        assert_eq!(
            chat_card(&candidate("c5", false, 0), state.prompts.get("c5")),
            "\"chat c5\" · latest ask: continue"
        );
        assert_eq!(chat_card(&candidate("c3", false, 0), None), "\"chat c3\"");
        let untitled = RouteCandidate {
            title: None,
            ..candidate("c4", false, 0)
        };
        assert_eq!(chat_card(&untitled, None), "\"Untitled\"");
    }

    #[test]
    fn a_chat_row_names_its_repository_even_from_a_worktree() {
        let mut chat: Chat = serde_json::from_value(serde_json::json!({
            "id": "c1", "deviceId": "d1", "title": "T", "archived": false,
            "cwd": "/Users/x/.zeron/worktrees/ashler-comet/quiet-raven", "branch": null,
            "checkoutId": null, "config": null, "lastMessagePreview": "p",
            "lastMessageAt": "2026-12-10T10:00:00Z", "createdAt": "2026-12-01T10:00:00Z"
        }))
        .unwrap();
        let made = candidate_from_chat(&chat, true);
        assert_eq!(made.repo.as_deref(), Some("ashler-comet"));
        assert_eq!(made.last_activity_ms, 1_796_896_800_000);
        chat.cwd = Some("/Users/x/ashler-platform".into());
        chat.branch = Some("main".into());
        let made = candidate_from_chat(&chat, false);
        assert_eq!(made.repo.as_deref(), Some("ashler-platform"));
        assert_eq!(made.branch.as_deref(), Some("main"));
    }

    #[test]
    fn cloud_chats_are_candidates_until_their_sandbox_retires() {
        let chat = |id: &str, device: &str, archived: bool| -> Chat {
            serde_json::from_value(serde_json::json!({
                "id": id, "deviceId": device, "title": id, "archived": archived,
                "cwd": "/workspace/ashler-platform", "branch": "master", "checkoutId": null,
                "config": null, "lastMessagePreview": null,
                "lastMessageAt": null, "createdAt": "2026-12-01T10:00:00Z"
            }))
            .unwrap()
        };
        let session = |chat: &str, device: &str, status: &str, updated: &str| -> Session {
            serde_json::from_value(serde_json::json!({
                "chatId": chat, "deviceId": device, "status": status,
                "startedAt": null, "updatedAt": updated
            }))
            .unwrap()
        };
        let mut subagent = chat("sub", "comet-scaffold-rcs_s-e1", false);
        subagent.child_kind = Some(ChildKind::Subagent);
        let chats = [
            chat("here", "mac", false),
            chat("here-idle", "mac", false),
            chat("cloud-busy", "comet-scaffold-rcs_a-e2", false),
            chat("cloud-asking", "comet-scaffold-rcs_e-e1", false),
            chat("cloud-idle", "comet-scaffold-rcs_b-e1", false),
            chat("cloud-gone-quiet", "comet-scaffold-rcs_f-e1", false),
            chat("cloud-stopped", "comet-scaffold-rcs_c-e1", false),
            chat("cloud-archived", "comet-scaffold-rcs_d-e1", true),
            chat("devbox", "bx_vc229sxz", false),
            chat("other-mac", "mac-2", false),
            subagent,
        ];
        let fresh = "2026-12-10T10:00:00Z";
        let rows = [
            session("cloud-busy", "comet-scaffold-rcs_a-e2", "working", fresh),
            session(
                "cloud-asking",
                "comet-scaffold-rcs_e-e1",
                "awaitingInput",
                fresh,
            ),
            // Its last epoch's row says nothing of the host it has now.
            session("cloud-idle", "comet-scaffold-rcs_b-e0", "working", fresh),
            // A host that stopped stamping its row (it died mid-turn).
            session(
                "cloud-gone-quiet",
                "comet-scaffold-rcs_f-e1",
                "working",
                "2026-12-10T09:00:00Z",
            ),
            session("devbox", "bx_vc229sxz", "working", fresh),
        ];
        let now = "2026-12-10T10:00:20Z".parse().unwrap();
        let at_work = HashSet::from(["here".to_string()]);
        let made = candidates_among(&chats, "mac", &at_work, &rows, now, |chat| {
            chat.id == "cloud-stopped"
        });
        let said: Vec<(&str, bool, bool)> = made
            .iter()
            .map(|c| (c.chat_id.as_str(), c.active, c.cloud))
            .collect();
        assert_eq!(
            said,
            [
                ("here", true, false),
                ("here-idle", false, false),
                ("cloud-busy", true, true),
                ("cloud-asking", true, true),
                ("cloud-idle", false, true),
                ("cloud-gone-quiet", false, true),
            ]
        );
        assert_eq!(made[2].repo.as_deref(), Some("ashler-platform"));
        assert_eq!(made[2].branch.as_deref(), Some("master"));
    }

    #[test]
    fn answers_mean_scored_unavailable_spent_refused_or_try_again() {
        assert_eq!(
            classify_score_response(
                200,
                r#"{"model":"jev-1.14.0","scores":{"a":0.8,"b":0.1},"humanDecision":0.7,"usage":{"inputTokens":9}}"#
            ),
            ScoreOutcome::Scored {
                scores: HashMap::from([("a".into(), 0.8), ("b".into(), 0.1)]),
                human_decision: Some(0.7),
            }
        );
        assert!(matches!(
            classify_score_response(200, r#"{"scores":{},"humanDecision":null}"#),
            ScoreOutcome::Scored {
                human_decision: None,
                ..
            }
        ));
        assert!(matches!(
            classify_score_response(200, "<html>"),
            ScoreOutcome::Retry(_)
        ));
        for status in [403, 404, 405] {
            assert!(matches!(
                classify_score_response(status, ""),
                ScoreOutcome::Unavailable(_)
            ));
        }
        assert!(matches!(
            classify_score_response(503, r#"{"error":"board_routing_unavailable"}"#),
            ScoreOutcome::Unavailable(_)
        ));
        assert!(matches!(
            classify_score_response(503, r#"{"error":"board_routing_retry"}"#),
            ScoreOutcome::Retry(_)
        ));
        assert_eq!(
            classify_score_response(429, r#"{"error":"board_routing_budget_exhausted"}"#),
            ScoreOutcome::BudgetExhausted
        );
        // Anyone else's 429 (a rate limit on the way) is worth another try.
        for body in [
            "",
            "<html>Too Many Requests</html>",
            r#"{"error":"rate_limited"}"#,
        ] {
            assert!(matches!(
                classify_score_response(429, body),
                ScoreOutcome::Retry(_)
            ));
        }
        assert!(matches!(
            classify_score_response(400, "{}"),
            ScoreOutcome::Rejected(_)
        ));
        for status in [401, 500, 502] {
            assert!(matches!(
                classify_score_response(status, ""),
                ScoreOutcome::Retry(_)
            ));
        }
    }

    #[test]
    fn routes_go_to_the_best_chats_over_the_threshold() {
        let scores: HashMap<String, f64> = [
            ("a", 0.85),
            ("b", 0.39),
            ("c", 0.4),
            ("d", 0.6),
            ("e", 0.5),
            ("f", 0.7),
            ("g", 0.45),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect();
        assert_eq!(routed_chats(&scores), ["a", "f", "d", "e", "g"]);
        assert!(routed_chats(&HashMap::from([("a".into(), 0.2)])).is_empty());
    }

    #[test]
    fn a_turn_carries_its_own_messages_and_waits_for_undecided_ones() {
        let routed = |chats: &[&str]| RouteDecision::Routed {
            chats: chats.iter().map(|c| c.to_string()).collect(),
            human: false,
            sticky: false,
        };
        let decisions = BTreeMap::from([
            (1, routed(&["a"])),
            (2, routed(&["b"])),
            (3, RouteDecision::Everyone),
            (
                4,
                RouteDecision::Unrouted {
                    reason: UnroutedReason::BudgetExhausted,
                },
            ),
            (6, routed(&["a", "b"])),
            (7, routed(&["a"])),
        ]);
        // 5 is undecided: held, everything after it waits.
        let held = |id: i64| id == 5;
        let a = select_for_chat("a", 0, 1..=7, &decisions, held);
        assert_eq!(
            a,
            ChatSelection {
                ids: vec![1, 3],
                deliverable: 2,
                new_cursor: 3
            }
        );
        let b = select_for_chat("b", 0, 1..=7, &decisions, held);
        assert_eq!(
            b,
            ChatSelection {
                ids: vec![2, 3],
                deliverable: 2,
                new_cursor: 3
            }
        );
        // No longer held (the router gave up on it): passed over.
        let a = select_for_chat("a", 3, 1..=7, &decisions, |_| false);
        assert_eq!(
            a,
            ChatSelection {
                ids: vec![6, 7],
                deliverable: 2,
                new_cursor: 7
            }
        );
        // At most three a turn; the cursor stops at the last one carried.
        let many: BTreeMap<i64, RouteDecision> = (10..15).map(|id| (id, routed(&["a"]))).collect();
        let a = select_for_chat("a", 0, 10..15, &many, |_| true);
        assert_eq!(
            a,
            ChatSelection {
                ids: vec![10, 11, 12],
                deliverable: 5,
                new_cursor: 12
            }
        );
        let other = select_for_chat("z", 0, 10..15, &many, |_| true);
        assert_eq!(
            other,
            ChatSelection {
                ids: vec![],
                deliverable: 0,
                new_cursor: 0
            }
        );

        // What went to every chat comes fifteen a turn, as before routing.
        let everyone: BTreeMap<i64, RouteDecision> =
            (1..=20).map(|id| (id, RouteDecision::Everyone)).collect();
        let z = select_for_chat("z", 0, 1..=20, &everyone, |_| false);
        assert_eq!(z.ids, (1..=15).collect::<Vec<_>>());
        assert_eq!((z.deliverable, z.new_cursor), (20, 15));

        // Past a cap nothing later is carried, so the cursor can't skip the
        // routed message that didn't fit.
        let mut mixed: BTreeMap<i64, RouteDecision> =
            (1..=4).map(|id| (id, routed(&["a"]))).collect();
        mixed.insert(5, RouteDecision::Everyone);
        let a = select_for_chat("a", 0, 1..=5, &mixed, |_| false);
        assert_eq!(
            a,
            ChatSelection {
                ids: vec![1, 2, 3],
                deliverable: 5,
                new_cursor: 3
            }
        );
        let mut mixed: BTreeMap<i64, RouteDecision> =
            (1..=14).map(|id| (id, RouteDecision::Everyone)).collect();
        mixed.insert(15, routed(&["a"]));
        mixed.insert(16, routed(&["a"]));
        let a = select_for_chat("a", 0, 1..=16, &mixed, |_| false);
        assert_eq!(a.ids, (1..=15).collect::<Vec<_>>());
        assert_eq!((a.deliverable, a.new_cursor), (16, 15));
    }

    #[test]
    fn only_messages_already_a_day_old_when_first_seen_are_backlog() {
        let day_ms = BACKLOG_AGE.as_millis() as i64;
        let seen = 10 * day_ms;
        assert!(is_backlog(Some(seen - day_ms), seen));
        assert!(!is_backlog(Some(seen - day_ms + 1), seen));
        assert!(!is_backlog(None, seen));
        // A clock behind the server's never makes a message old.
        assert!(!is_backlog(Some(seen + 60_000), seen));
    }

    #[test]
    fn threads_remember_their_chats_and_old_state_is_pruned() {
        let read = |_: i64| false;
        let mut state = RoutingState::default();
        state.record(
            1,
            "t1",
            RouteDecision::Routed {
                chats: vec!["a".into()],
                human: true,
                sticky: false,
            },
            1,
            read,
        );
        state.record(
            2,
            "t1",
            RouteDecision::Routed {
                chats: vec!["b".into(), "a".into()],
                human: false,
                sticky: false,
            },
            2,
            read,
        );
        state.record(3, "t2", RouteDecision::Everyone, 3, read);
        state.record(
            4,
            "t3",
            RouteDecision::Routed {
                chats: vec![],
                human: false,
                sticky: false,
            },
            4,
            read,
        );
        assert_eq!(
            state.thread_chats("t1"),
            Some(vec!["a".to_string(), "b".to_string()])
        );
        assert_eq!(state.thread_chats("t2"), None);
        assert_eq!(state.thread_chats("t3"), None);
        assert!(state.decisions[&1].human());

        // #2 is still unread: its decision outlives newer ones, or it would
        // be decided (and scored) again.
        let unread = |id: i64| id == 2;
        for id in 10..(10 + MAX_DECISIONS as i64) {
            state.record(
                id,
                &format!("thread-{id}"),
                RouteDecision::Routed {
                    chats: vec!["a".into()],
                    human: false,
                    sticky: false,
                },
                id,
                unread,
            );
        }
        assert_eq!(state.decisions.len(), MAX_DECISIONS);
        assert!(!state.decisions.contains_key(&1));
        assert!(state.decisions.contains_key(&2));
        assert!(!state.decisions.contains_key(&10));
        assert_eq!(state.threads.len(), MAX_THREADS);
        assert!(state.thread_chats("t1").is_none());

        // With every one still unread, none goes: the map outgrows the cap
        // instead (unread is bounded itself).
        let mut state = RoutingState::default();
        for id in 0..=(MAX_DECISIONS as i64) {
            state.record(id, "t", RouteDecision::Everyone, id, |_| true);
        }
        assert_eq!(state.decisions.len(), MAX_DECISIONS + 1);
    }

    #[test]
    fn stored_state_round_trips_and_unreadable_routing_reads_as_empty() {
        let mut state = RoutingState::default();
        state.record(
            7,
            "t",
            RouteDecision::Unrouted {
                reason: UnroutedReason::Backlog,
            },
            1,
            |_| false,
        );
        state.note_prompt("c", "hello", true, 1);
        let json = serde_json::to_value(&state).unwrap();
        assert_eq!(
            json["decisions"]["7"],
            serde_json::json!({"kind": "unrouted", "reason": "backlog"})
        );
        assert_eq!(serde_json::from_value::<RoutingState>(json).unwrap(), state);

        #[derive(Deserialize)]
        struct Holder {
            #[serde(default, deserialize_with = "lenient_routing_state")]
            routing: RoutingState,
            kept: bool,
        }
        let holder: Holder = serde_json::from_value(serde_json::json!({
            "routing": {"decisions": {"1": {"kind": "fromTheFuture"}}},
            "kept": true
        }))
        .unwrap();
        assert!(holder.kept);
        assert_eq!(holder.routing, RoutingState::default());
    }

    #[test]
    fn messages_are_clipped_to_the_edge_caps_and_days_end_at_utc_midnight() {
        let message = ScoreMessage::new(
            "rs",
            "fyi",
            "normal",
            &"s".repeat(400),
            &format!("  {}  ", "b".repeat(7_000)),
        );
        assert_eq!(message.subject.chars().count(), MESSAGE_SUBJECT_CHARS);
        assert_eq!(message.body.chars().count(), MESSAGE_BODY_CHARS);
        // 2026-12-10T23:30:00Z → 2026-12-11T00:00:00Z
        assert_eq!(next_utc_midnight_ms(1_796_945_400_000), 1_796_947_200_000);
    }
}
