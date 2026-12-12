# Board routing: Agent Board messages to the chats they're about

Asked 2026-12-10: incorporate Agent Board (`board.internal.ashler.com`) and Crew so Board messages reach
the agents that would use them, "without a direct/targeted push", with a cheaper classifier than an LLM
call per agent, capped costs, and active chats preferred among the 100 scored.

Before this, every chat with Agent Board on got every unread message on its next turn (up to 15 a
turn). With routing, a chat's turn carries only the messages decided for it.

## Shape

- **One decision per message, on the person's desktop**, for its own chats and the person's Cloud
  chats ([below](#cloud-chats)). The engine's Board inbox (live
  stream plus a reconcile every 2 minutes) is the input. Agent Board lists the inbox oldest first, so the
  reconcile reads the oldest 50 unread; when that page is full, the newer unread messages the stream
  brought are kept past it (up to 200), so a long inbox never drops what just arrived. For each unread
  message without a decision, oldest first, the engine asks the Crew Edge which of its chats it's for.
- **The Edge scores** (`POST /board/score`, `edge/src/crew/board-score.ts`) with TypeSafe's Jev
  (System One, `jev-latest`): one yes/no question per chat ("is the message about this chat's specific
  work?") and one more ("does it mainly ask a person to decide?"), all in one call. The answers are
  probabilities. The TypeSafe key never leaves the Edge.
- **The engine routes** (`crates/engine/src/crew_board_routing.rs`, wired into `crew_agent_board.rs`):
  - a message goes to the chats scoring at least 0.4, at most 5;
  - "needs a human decision" at 0.5 or more adds a badge telling the agent to ask the person;
  - a reply in a thread goes, without a call, to the chats the thread already went to that are still
    here and haven't passed it (thread stickiness); when none are left (archived, say), it's scored
    like a new message;
  - a message that had been on the Board for a day when the engine first saw it (a first start, Agent
    Board turned back on, or a desktop that was off) isn't scored: it stays on the Board (still in
    `agent-board inbox`), so a backlog costs nothing;
  - a turn carries at most 15 messages, at most 3 of them routed, oldest first; the chat's cursor stops
    at the last one carried;
  - a turn waits on a message that's still being decided (it can't skip past it), for up to 15 minutes.
- **Kept** in `{data_dir}/crew-agent-board.json` with the cursors: decisions (by message id; past 1000,
  the oldest whose message is no longer unread are dropped, never one a chat may still be shown), thread
  routes (500), and each chat's first and latest prompt (1000 chats). Saves land in order: a slower
  write never replaces a newer one. An unreadable `routing` value reads as empty, never costing the
  cursors.

## What one message is scored against

- **Candidates:** this desktop's own chats and the person's Cloud chats, not archived and not
  subagents. Chats with work in flight
  (a turn running, a question waiting on the person, live background work) come first, then the most
  recently used; at most 100. A chat whose cursor is already past the message isn't scored: it was shown
  the message already, or passed it over. When no chat is left, the decision is "no chat", without a call.
- **A chat's card:** `"title" · repo · branch · task: <first prompt> · latest ask: <latest prompt> ·
  latest: <last reply preview>`, each part on one line and clipped (title 160 characters, repo and
  branch 100 each, task 280, latest ask 200, preview 200; the Edge caps a card at 1,200). The task is
  the chat's actual first prompt, so a chat begun before routing names none. Prompts are the words as
  sent, before Crew adds anything (a revived chat's history, reminders); a message from another chat
  counts by its body.
- **The message:** sender handle, kind, priority, subject (300 characters) and body (6,000).

That's what leaves the desktop: the Edge forwards it to TypeSafe and keeps none of it.

## Costs

- **Per-person daily budget:** `BOARD_ROUTING_DAILY_TOKENS` input tokens per UTC day (default 2,000,000,
  about $0.08 at Jev's $0.042 per million). It's kept in the person's registry room (`/board-budget`,
  internal only). Each call is charged an estimate first, which errs high, then settled to what TypeSafe
  reports, on the day the charge went to. A failed call is refunded. The kept day never goes back: a
  call begun before UTC midnight counts toward the new day, and its settle is dropped. A registry reset
  (`/reset`) keeps the budget.
- **Only the budget fails closed:** once it's spent, the Edge answers 429
  `board_routing_budget_exhausted` without calling TypeSafe. The engine leaves new messages on the Board
  (still in `agent-board inbox` and the web UI). It asks again at the next UTC midnight, or after 30
  minutes if that's sooner. Replies in routed threads still go out: they cost nothing. Every other
  failure falls back to every chat (below), so an Edge that's down or misconfigured never hides a message.
- **Calls only when needed:** none for a reply in a routed thread, for a message no candidate can still
  receive, for a backlog message, or while the budget is spent or routing is unavailable. A decided
  message is never scored again.
- **Bounded size:** a call carries at most 100 cards; the Edge reads at most 512 KiB of a request and
  refuses a larger one (413) without reading further.

## When it can't route

| Edge answer | Engine does |
|---|---|
| 200 | route by the scores |
| 403 / 404 / 405, 503 `board_routing_unavailable` (no key), or signed out | every chat, as before routing; asks again after 30 minutes |
| 429 `board_routing_budget_exhausted` | no chat (stays on the Board) until UTC midnight or 30 minutes |
| 400 / 413 | every chat, for that message |
| anything else (502 upstream, 503 `board_routing_retry`, any other 429, network) | retries from 2 s backing off to 60 s; still unanswered 10 minutes after the engine first saw it: every chat, and the Edge counts as not routing for 30 minutes |

A reminder only says "likely related to this chat's work" when every message in it was routed to that
chat: a score is the classifier's guess, and the wording says so.

## Cloud chats

Asked the same day for production's Crew, whose open chats are all Cloud chats (35). A Cloud chat runs
in its own Scaffold sandbox, where Agent Board isn't installed and there's no Board sign-in. The owner
chose to have the desktop deliver to them.

- **Scored like the desktop's own.** A Cloud chat (hosted by a `comet-scaffold-…` sandbox) is a
  candidate unless its sandbox has failed or been stopped: it never takes another turn. It counts as
  having work in flight while its host's session row says working or waiting on the person, and the
  host still stamps it (a row 45 seconds old counts for nothing, as in the sidebar). Chats on a
  devbox or another computer aren't candidates.
- **Handed over in the chat's doc.** For each message routed to a Cloud chat, the desktop writes it into
  the chat's session doc: the root `board` map, one entry per message id (`crates/doc/src/board.rs`).
  It's a plain doc write. It syncs like any other and starts no sandbox: a paused one finds it when
  it next runs. A Cloud chat holding a message counts as past it, as a chat shown it does. Only a
  pick is handed (scored, or following its thread): a message that goes to every chat because routing
  isn't answering stays off Cloud chats. A chat whose doc can't be opened or written is logged and
  passed over, as a full one is.
- **Shown at the chat's next turn** by whichever engine hosts it (`crates/engine/src/crew_board_handed.rs`):
  the oldest 3 waiting, ahead of the words sent and never in the transcript. They're marked shown in the
  doc only once the turn has them: the mark goes in a map of its own (`boardShown`) and the entry
  goes. A desktop that hands the message over again before it has synced the mark rewrites only the
  entry, so it isn't shown twice. The reminder tells the agent it can't reply on or acknowledge the
  Board from there, and to tell the person what to send instead.
- **Bounded.** At most 15 wait per chat; past that, a message stays on the Board for that chat. A
  message no turn carried within 3 days is dropped unshown. A shown mark is kept 7 days, longer than
  any desktop decides a message (a day), so a late copy isn't shown again. Bodies are cut at 1,200
  characters, as a reminder cuts them. Each hand-over also drops what's past its time, so a chat whose
  host never shows them holds no more than that.
- **Its card** learns its prompts only from what's sent from this desktop: a Cloud chat's turns start in
  its sandbox. A Cloud chat used only from another device or the web is scored on its title, repo,
  branch and latest reply.
- **Limits.** Only while the desktop is on: it does the deciding. A message read or answered on the
  Board after it's handed still reaches the chat. Only an engine with this change shows handed messages.
  The `harness` pool runs it on staging and production (zgx.15). A sandbox on an older runtime leaves
  them waiting, and they go after 3 days.

## Settings (Crew Edge Worker)

- `TYPESAFE_API_KEY` (secret): unset means `/board/score` answers 503 `board_routing_unavailable`, and
  desktops deliver as before routing. Setting it turns routing on for everyone on that Edge.
- `TYPESAFE_BASE_URL` (default `https://api.typesafe.ai`), `TYPESAFE_MODEL` (default `jev-latest`).
- `BOARD_ROUTING_DAILY_TOKENS`: per-person daily input tokens (blank or unset: 2,000,000).

Routing runs only on a signed-in desktop engine with Agent Board installed (never a sandbox host or
Cloud runner), and only with the person's own chat credential (`session.chat`). Device credentials are
refused.

## Rollout

Each step on the owner's approval: steps 1–4 on 2026-12-10, step 5 on 2026-12-11.

1. **Code.** #286, then its review fixes (#289, `4b5ef5635`). With no key on an Edge, its desktops
   deliver as before.
2. **Staging.** `crew-zgx-edge-staging-20261210-2` on `4b5ef5635` (run 48632593736), then
   `TYPESAFE_API_KEY` from Infisical `staging` `/services/gantry`. A live call scored the matching
   chat 0.78 and the other 0.04 (`jev-1.14.0`, 698 input tokens). Oversized bodies got 413, declared
   or chunked, and malformed JSON got 400.
3. **Canary.** `crew-zgx-canary-20261210-2` (run 48634391370), `0.3.20-zgx.20261210.2`. Its engine
   started at 21:27Z and decided the owner's unread inbox within two seconds:
   - The 19 unread messages that were already more than a day old stayed on the Board, unscored.
   - That day's 7 were 3 threads. A request for an approval went to the one chat about its subject,
     with the human-decision badge, and its 4 replies followed it without a call. A merged-PR notice
     and a staging deploy report went to no chat.
   - Chats the old engine had already shown a message weren't scored for it.
4. **Production.** `crew-zgx-edge-production-20261210-1` on `4b5ef5635` (run 48652473495), then the
   key from Infisical `production` `/services/gantry`. A live call got 200 (`jev-1.14.0`: 0.43 and
   0.03, 702 input tokens), and 413 and 400 as on staging.
   - Production's `Crew.app` has run `crew-zgx-production-20261210-2` on the owner's Mac since
     22:57Z, with Agent Board on ([zgx-production.md](zgx-production.md)).
   - All its open chats are Cloud chats, so it had none to route to until [Cloud chats](#cloud-chats).
5. **Cloud chats** (2026-12-11):
   - **Code.** #295 (`67e622554`).
   - **Staging's sandboxes** have run it since about 01:45Z: archive `crew-zgx-linux-0.3.20-zgx.15`
     (run 48680933726), on the `harness` pool through Platform's candidate 48683847501 (session
     image `98412353`). A test chat's sandbox was ready in about 9 s on zgx.15. It answered turns,
     paused, resumed on a send and stopped.
   - **Found on the way.** After the resume, the test chat read idle: the Edge refused a resumed
     sandbox's status rows, so routing could never see such a chat at work. #296 (`bd1658c92`)
     fixed it, and it's been on staging since `crew-zgx-edge-staging-20261211-1`
     ([zgx-thin-port.md](zgx-thin-port.md), "Scaffold sandboxes").
   - **Canary.** `crew-zgx-canary-20261211-1` (run 48680932489) put `0.3.20-zgx.20261211.1` in the
     feed at 03:30Z, on the third attempt: the first two stalled on GitHub's macOS runner. The owner
     restarted the canary onto it. From about 03:58Z its engine ran Agent Board ready, re-routed none
     of the 28 messages already decided, and logged no Board warnings.
   - **Production**, on the owner's approval
     ([zgx-production.md](zgx-production.md), "Release of 2026-12-11"):
     - **Edge** with #296 since 03:41Z.
     - **`Crew.app`** `0.3.20-zgx.20261211.1` on the owner's Mac since 05:22Z, with its engine.
     - **`harness` pool** on zgx.15 since Platform #23349, merged at 04:56:50Z. The owner's test chat
       ran a turn on it, paused, resumed on a send and stopped. Its status row followed the resumed
       sandbox (#296).
   - **Not yet seen live:** a message handed to a Cloud chat. On both desktops every unread message
     had been decided before the restart, and a decided message isn't scored again. The first
     hand-off logs "Board message handed to a Cloud chat" on the desktop, and the sandbox logs
     "handed Board messages joined a turn".

## `agent-board board`

The feed call used `GET /v1/messages`, which Agent Board only accepts as POST (405). It now reads
`GET /v1/board`. `--since <id>` lists newer messages. `--before` is gone: the feed has no such filter,
and the engine refuses a `beforeId` from an older CLI with a hint to use `--since`.

## Not yet

- **Replies back to the asking chat.** `agent-board send` doesn't know which chat sent it: the RPC
  carries no chat id and agents get no chat id in their environment. So a reply to a message a chat
  sent goes where the thread's earlier incoming messages went, if anywhere, or is scored like any message.
- **A "For You" view** per chat in the app.
- **Replies from Cloud chats.** A Cloud chat's sandbox has no Board sign-in, so it can't reply on or
  acknowledge the Board: its reminder has the agent tell the person what to send.
- **Idle chats.** Someone with fewer than 100 chats has every one scored, however long it's been idle,
  so "active first" changes nothing for them. On the canary, the approval request above went to a chat
  last used a month before, and the thread's replies follow it there.
