# Crew Board: Scaffold's Board, led from a Crew chat

Asked 2026-12-01: "build a version of board (using the same api) from crew … when run from crew, it
should be able to start a swarm of scaffold agents without using a slack board and instead use another
board stored on the orchestrating session's file system … allow the orchestrating session to define
params like number of agents, model/harness, etc." Built with the Board's own session (Platform PR
#18573, the `crew:` lead threads); this file is the Crew side.

## Shape

- **The Board stays the coordinator.** Platform's Board (`internal/scaffold/control-plane/worker/src/board.ts`)
  keeps the tasks, dependencies, leases, retries, dispatch on the harness tier, session reuse, `vb`
  and auto-merge. A round goes on while the Mac sleeps; Crew catches up when it's back. Running the
  board on the lead's own disk would stop the swarm whenever the laptop does: sandboxed agents can't
  reach it.
- **Crew replaces Slack as the front end.** A chat hosted on a signed-in Crew desktop leads a thread
  `crew:<chat id>` through the Board's lead API (`/tools/board/lead-{start,read,say,cancel}`) with the
  desktop's own `sc_rc_` bearer. The person is the lead and the owner: agents run as them (their
  sessions, Agent Auth pool and GitHub identity). Another person's chat by the same id is another thread.
- **The board lives in the lead chat's folder:** `<cwd>/.crew/board/<chat>/`
  - `BOARD.md`: the card (counts, what needs an answer, each task's state and line or result, the
    latest summary, the lead's notes);
  - `tasks/<id>.md`: each task whole (instructions, settings, its agent's chat and session, result);
  - `board.json`: everything, as the engine keeps it.

  They're rewritten as the board changes (only files whose bytes changed), and `.crew/` goes in the
  checkout's own `info/exclude` unless git ignores it already, so a lead's `git add -A` never takes them.
- **Each agent's chat is already a Crew chat**: harness-zgx sessions publish theirs to the owner's
  registry, so the canary lists them (141 on 2026-12-01). A task's `worker.crew.sessionId` names it once
  its agent runs.

## Engine (`crates/engine/src/crew_board.rs`)

- `CrewBoard::install`: on a signed-in Scaffold desktop only (as `CrewCloud`; never a sandbox host),
  over a `ScaffoldClient` for the authority's origin. `ScaffoldClient::board` is the one new call: a
  POST to the four lead ops only, with the client's rules (bearer only to that origin, no redirects,
  bounded answers, refusals by code and Platform's message).
- **Follower**, one per board while it has something to do:
  - reads at once when set going (a lead's act, a restart);
  - every 3 s while a task is open or an agent waits on an answer;
  - every 30 s for 15 minutes after the last change (a summary, a late reply);
  - then rests until the lead acts again.

  Failures back off from 6 s to a minute. A refusal that won't change (400/401/403/404) rests at once,
  on the board as `error`.
- **Reading** follows the contract's cursor. Messages continue exactly; tasks are merged by id (the
  cursor overlaps 5 s). A page with `more` is read straight on. A cut task list (200 on a page) gets one
  read from the start, whose cursor is not adopted, so no message is skipped. A read from the start has
  every open task, and its `more` (older finished ones left out) isn't paged on. `asks` is always the
  full open list, so it replaces. A read that only moves the cursor is kept quietly, without waking
  watchers.
- **Kept** in the profile store as `crew-boards/<chat>.json` and followed again after a restart when
  it has work or changed lately.
- **RPCs** (local only; the first five are also agent-allowed for the MCP tools):
  - `BoardStart {chatId, tasks[{title, body, after}], settings?, agents?, requestId}`;
  - `BoardRead {chatId, refresh?}`;
  - `BoardSay {chatId, text, requestId}`;
  - `BoardCancel {chatId, taskIds?}`;
  - `WatchBoard {chatId}` (the board, then every change);
  - `ListBoards`.

  Only a chat hosted on this device leads. Checks before sending: 1–25 tasks, `after` names only
  earlier tasks, titles 1–200 characters, bodies up to 16,000, agents 1–50, request ids 8–80 of
  `[A-Za-z0-9_-]`, at most 50 task ids per cancel.

## Tools for the lead (`crates/mcp/src/tools/board.rs`)

Offered only to a chat's agent on an engine that leads boards (`ZERON_BOARD`, `Origin::board`); a
sandbox host's agents never see them, since they work the Board with `vb`. Each names only the calling
chat.

- `board_start`: tasks, `agents`, `model`, `harness`, `effort` and `swarm` (off by default), and an
  optional `request_id`. By default the id is a hash of the round itself, so a retried call replays
  instead of starting twice.
- `board_status`: the board, read now, briefly (each task's state, line or result cut to 600
  characters, its agent's chat, questions, summary, `next`).
- `board_wait {timeout_secs ≤ 3600, until: change|done}`: sleeps on `WatchBoard` until something the
  lead hasn't seen: a task finishing, failing or cancelled, a new question, a summary (or no open work).
  What was seen is remembered per run, so a wait right after a status call wakes only on news.
- `board_say {text}`: one note to every agent. It answers every open question, as the Board counts
  them. The default id is a hash of the chat, the text and the minute.
- `board_cancel {task_ids?}`: those tasks, or all open work.

## Tests

- **Engine** `crew_board::tests`, 15:
  - against a scripted Board: start, files, follower and cursor, cut pages and the cut-list resync,
    questions, refusals that rest, failures retried, a quiet board resting and waking, the
    device/validation refusals, git exclude (added once, left alone when ignored), restart;
  - against a loopback Scaffold: the request line, the bearer, codes kept, ops outside the four never
    sent.
- **MCP** `tools::board::tests`, 6, against a fake engine: offered only with the flag in a chat, the
  calling chat only, settings in the Board's words, deterministic ids, waits waking on news (finished,
  asked, done), notes and cancels.
- **Local baselines.** `tools::tests::discovery_and_creation_use_the_selected_hosts_catalogs`
  overflows the default 2 MiB test stack on this branch's base (1698c00a5) as well. Run the MCP suite
  with `RUST_MIN_STACK=16777216`.

## Open

- The UI (brainstorm, 2026-12-01): a live card in the lead's transcript, agents nested under the
  lead in the sidebar, a Board tab in the chat's panel, a swarm map later. See the review page's
  concepts and the owner's picks.
- Retry of a failed task, and "add one task" from the UI. A one-task `lead-start` adds today; retry
  needs a Board op.
- An orchestrator that is itself a Scaffold session: Platform's runtime-token lead variant.
- Scaffold agents work in `Ashler-AI/ashler-platform` (the session image's checkout).
