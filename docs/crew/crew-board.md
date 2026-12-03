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
- **Each agent's chat is already a Crew chat**: Board sessions on the zgx Edge (`harness-zgx`
  then; staging's `harness` pool since 2026-12-02) publish theirs to the owner's registry, so the
  canary lists them (141 on 2026-12-01). A task's `worker.crew.sessionId` names it once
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

## When a lead reaches for the Board

Christopher asked that a swarm start when someone asks for one, without naming the Board.
Claude Code loads MCP tools only once it searches for them, so `board_start`'s description can't
make that choice alone. The Zeron server's instructions can: Claude Code puts them in the system
prompt ("MCP Server Instructions"), and a fresh chat quotes them word for word. Where the engine
leads boards (a chat's server with `ZERON_BOARD`), they carry one rule (`BOARDS`,
`crates/mcp/src/jsonrpc.rs`), and `board_start`'s description leads with it:

- a swarm, or several, parallel or separate agents on work in Ashler-AI/ashler-platform start
  with `board_start`, not the agent's own subagent tool;
- its own subagents stay for help it decides on itself, and for work outside that repository.

Tried from fresh Claude Code chats on the canary (read-only tasks on ashler-platform's master,
no Board words in the prompt):

| Asked | Release 2 | Release 3 | Release 4 |
|---|---|---|---|
| "Start a swarm of 3 agents: each one reads one of these files …" | Board | | |
| "Split this into parallel agents: … count the top-level exported functions" | own subagents | own subagents | Board: 2 + 13 + 2 = 17, right |
| "Use several agents in parallel to review these three files … for bugs" | | own subagents | Board: one agent per file, two findings each with lines (unchecked) |
| "Fan this out, one worker per file: … count the lines that contain `throw`" | | | Board: 47 + 18 + 22 = 87, right |
| One question, no agents asked (the control) | | | answered itself: 13, right |

Release 2 had no rule; release 3's kept "for quick lookups … use your own subagents", which
every small test fit. Codex, OMP and Antigravity leads weren't tried. If the instructions ever
aren't enough, the next lever is the system prompt itself (`--append-system-prompt`, as
`wait_on_background`'s note in `crates/harness/src/claude/mod.rs`).

## The page, in Crew's browser panel

The owner wants the board beside the lead chat, in the side panel, with the chat left free ("if
we can reach a server running in the main chat we can have it run there and render using the
built in browser side panel"). The full design is in Paper, "Crew Board — swarm panel": a
round running beside the lead chat, a task opened, a round finished, no board yet, the Board
unreachable.

- **The engine serves it** (`crates/engine/src/crew_board_page.rs`) at
  `http://127.0.0.1:<port>/b/<token>/`:
  - the page (`crew_board_page.html`: one file, Crew's look and glyphs);
  - `state` (the board, without its cursor or token);
  - `events` (the same on every change, as server-sent events);
  - `say`, `cancel`, `add` (POST, JSON).
- **The token is the board's own, kept with it.** The port is kept in
  `crew-boards/page-port` and taken again while free, so a link lasts across restarts.
- **Guards:**
  - loopback only;
  - this port's own `Host` (no DNS rebinding);
  - POSTs only as JSON, so a page elsewhere needs a preflight that's never answered, and only
    from this origin when one is named;
  - `no-referrer`, a strict CSP (`connect-src 'self'`);
  - agents' words are set as text, never markup.
- **What it shows:**
  - the round header (progress by state, agents, model, harness, splitting);
  - questions on top, with an answer box (one note answers them all);
  - tasks grouped by state;
  - a task view (its question and answers, latest line, result with PR chips, instructions,
    session and chat);
  - the summary once nothing is open;
  - the Board-unreachable notice.

  "Open its chat" is `<scheme>://notification/<chat>`, which opens the agent's chat in Crew.
- **Where it shows:** `board_start` and `board_status` return `page`, which the lead hands the
  person, and `BOARD.md` names it. The chat's head shows a **Board** button while it leads a
  board (`WatchBoards` → the app's shared `boards`, `apps/zgx/src/crew_board.rs`;
  `screens/shell/page.luau`), which opens the page in the chat's browser panel
  (`Links.panel`).

## Verified on staging (2026-12-01)

Canary `0.3.20-zgx.20261201.2` (engine `c46a3891d`), Platform #18573 live (control plane
`c7e6bec3`). A Claude Code lead chat (`4647c773…`) in a scratch checkout used only the board
tools:

- **Round 1:** its tasks said "do not run any tools", so the agents never ran `vb done`. The
  Board retried three times, failed the task and cancelled its dependent; the board showed the
  failure, cascade and summary.
- **Round 2,** on the same thread:
  - "Report OK one" ran 18:34:49–18:35:07Z;
  - "Report OK two" (after it) started 18:35:07 and was done 18:35:27Z;
  - both results were "OK", the summary came, and the lead's `board_wait` woke when nothing was
    open.
- **On disk:** the board followed by cursor (17 versions). Its files sat in the checkout,
  ignored by git. The agents' chats synced into the canary, whole.

Canary `.3` (engine `55d480fb1`): the chat's Board button showed its count and opened the page
in the browser panel.

Canary `.4` (engine `41eeab422`), the trigger tests above:

- three rounds of three overlapped. Staging's crew pool held at six running at once, and the
  rest queued for a slot. All ten workers (nine tasks and one retry) finished;
- an agent that died was retried by the Board and finished;
- after the restart the boards came back on the same page addresses;
- the pages showed the Board's markdown (bold, code) as text, never markup.

## Tests

- **App** `crew_board::tests` (apps/zgx): a row reads as the Board button needs it, and only a
  page on this device's loopback opens.
- **Page:** three tests serve the page, its state and its events. The page answers only at its
  own host and takes only its own JSON acts. Its address lasts across a restart.
- **Engine** `crew_board::tests`, 19 with the page's three and the app's list:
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

- Retry of a failed task (needs a Board op), and changing a running board's agent count without
  a new round (lead-start sets it today). The design shows both.
- A swarm map (dependency graph and agent timeline) for big rounds: brainstormed, not built.
- A lead chat hosted on another of the person's devices serves its page on that device's
  loopback. Seeing it from here needs the previews' peer link (docs/preview-networking.md); the
  Board button shows only for a page on this device.
- Agents nested under their lead in the sidebar: brainstormed, not chosen.
- An orchestrator that is itself a Scaffold session: Platform's runtime-token lead variant.
- Scaffold agents work in `Ashler-AI/ashler-platform` (the session image's checkout).
