# Crew devboxes on zgx

Asked 2026-12-02: move Crew Staging's chats to the zgx canary and set the canary up on the owner's
devboxes (`devbox-dj4qsp5m`, `devbox-y54ptvkr`, both Boat). Scope, the owner's words: "migrate
sessions that started before our migration and aren't archived"; chats started on Crew Staging
after it stay there. The cutoff is the import that moved the orchestrating chat,
2026-12-02T04:21:13Z.

## What a devbox needs from this build

Ported from Crew main (`crates/engine/src/{devbox,boat_lease}.rs`, the device row's
`devboxProvider`/`devboxId`, `WakeDevice`), on this build's own seams:

- **Identity** (`crates/proto/src/devbox.rs`, `crates/engine/src/devbox.rs`): a devbox's engine
  reads its binding from `COMET_DEVBOX_PROVIDER`/`COMET_DEVBOX_ID` (Boat's own `BOAT_ID` must
  match) and refuses to start when they disagree. It writes the binding beside upstream's typed
  device row (`zeron-doc`'s `registry/crew.rs`), as Crew's rows carry it; upstream's `Device` is
  unchanged. `EngineInfo` names it, and `WatchDevices` rows carry it to the app.
- **Boat TTL** (`crates/engine/src/boat_lease.rs`, Crew's module on std's mutex): Boat stops a
  box an hour after its TTL was set. Before user work reaches a harness the engine confirms the TTL
  (`boat extend <id> --ttl 3600`); while a chat's turn is under way (working, waiting on an answer,
  or waiting on background work that will wake it) it renews every five minutes, and the last
  turn's end resets the idle hour once. A failed renewal or a missed deadline interrupts the turns
  it protected (recoverable). The port follows turns by the published session statuses
  (`sessions.rs`, `follow_turns_for_boat`) instead of Crew's per-request inference admission.
  Off a Boat devbox none of it runs.
- **Wake** (`WakeDevice`, local IPC only): the desktop starts a stopped devbox with its own `boat`
  (or `devbox`) CLI, runs this build's channel there (`crew-devbox-autostart zgx-canary` from the
  canary, `production` from Crew.app: the build decides, since each signs in with an Edge of its
  own), and waits for that exact engine (device, synced scope, binding, capabilities). A sign-out,
  a new credential or another workspace during the wake stops it before the next provider command.
  Settings → Devices offers Wake on an away devbox, and a send wakes a sleeping Boat box itself
  ("Wake on send" below).
- **The provider CLI on a desktop**: a desktop engine runs with its agents' home (`<data dir>/home`)
  and a bare `PATH`. Boat keeps its sign-in under the home it runs with
  (`~/Library/Application Support/ascii/boat` on macOS). When only the account's home has one, as
  with Crew.app, whose agents' home was never signed in to Boat, the CLI runs there. The engine
  looks for the CLI on `PATH`, then in the account's `~/.local/bin` (where Boat's installer puts
  it), then in Homebrew's. The agents' home's `~/.local/bin` comes after the account's, and only
  when the CLI runs with that home's own sign-in: the agents can write there, and the person's
  sign-in must never run a copy they put there.
- **Sign-in on the box**: the Scaffold sign-in loopback takes `ZERON_CALLBACK_PORT` when it's
  set (the devbox channel's `27661`), so the owner's browser reaches it through a forward set up
  beforehand. `login` needs an interactive terminal (`boat ssh`).
- **Coordinates kept**: a person's headless host launched with its authority on the command line
  keeps it in `crew-runtime.json` (with `ipcPort`, Crew's shape) when it has none, as Crew's
  does; the devbox setup re-attaches the device by it on updates. A kept file is never rewritten.

## Wake on send

A message sent from a desktop to a chat whose host is a sleeping Boat devbox wakes the box
(`crates/engine/src/devbox_send_wake.rs`), as Crew 0.2's composer did before it sent. Here the send
goes first: its command is in the chat, and the Edge keeps the host's nudge until the host joins.
What a sleeping box lacks is someone to start it.

- **When**: the desktop's remote-wake delivery (`doc_host_delivery.rs`) reads the Edge's answer to
  the send's nudge. `delivered: false` (no host connected), or a 404 from a device room no host has
  claimed, wakes the box at once.
  - A connected host isn't proof the box is up: the Edge counts a silent host live for 75 s. So
    the chat is looked at from 90 s after its latest send, then every 30 s for up to 30 min after
    that send.
  - Once nothing waits there, the chat is left alone. Once the device's presence stops, the box is
    woken. A live box may hold a message in its queue behind a long turn and stop during it.
  - The desktop calls a box asleep only while its own registry room is connected: with the room
    down, every device's presence looks stale.
- **Which messages**: the runs and steers the host hasn't taken and that haven't expired, the
  chat's queued rows, and sends the desktop still holds while their attachments upload. An
  interrupt wakes nothing, and neither does a message the box took in the meantime.
- **Once per message**: a send's nudge is retried until its rows reach the Edge, and for as long
  as the device room is unclaimed (every 16 s). A box that stops again before taking a message
  isn't woken for that message again. A message that wasn't waiting before wakes it again.
- **How**: the same wake as Settings → Devices (`wake_signed_in`), with the desktop's own Boat
  sign-in. One wake runs per device at a time; wakes of different devices don't wait on each
  other.
  - A failure that may pass is tried again, backing off from 30 s to 5 min, for up to 30 min after
    the latest new message. Examples: Boat still saving the machine after a stop or in a state it
    may leave, a step out of time, a provider command that failed.
  - A refusal (Boat's sign-in, billing) is logged (`crew: a send's devbox wasn't woken`). A new
    message tries again.
- **Who wakes**: a person's desktop on a build with a devbox channel (Crew zgx Canary, Crew.app),
  signed in to a synced workspace. Never a devbox, a Cloud runner or a sandbox host. A send that no
  desktop makes, such as one from the phone or the web, wakes nothing.

## The devbox setup

ashler-platform `skills/devbox` (`master` since #19116): a `zgx-canary` channel (`~/.crew-zgx-canary`, IPC 27959, callback 27661, the
zgx staging Edge, Scaffold staging), chosen by name only, which may run beside `production`
(Crew.app's: `~/.crew-zgx-production`, IPC 27962, callback 27662) and no other channel. Its engine is the Linux archive's `comet` (`crew-zgx-linux-*` tags), not a source
build. Its agent installs and worktrees stay in its own data dir (`ZERON_ADAPTERS_DIR`,
`ZERON_WORKTREES_DIR` under `~/.crew-zgx-canary`). Agents run in the real home, as Crew Staging's
did, so the chats moved from it resume their saved sessions. No box runs Crew Staging's engine any
more: Crew 0.2 is retired, and on 2026-12-10 `bx_vc229sxz` and `bx_uy93v6ps` had only
`crew-devbox-zgx-canary` and `crew-devbox-disk-reclaim`, and no Crew 0.2 folders.

- **Boat's own sign-in on the box.** The engine renews the TTL with the box's own `boat` CLI. A
  resume can leave that CLI signed out (seen 2026-12-02: `~/.config/ascii/boat` empty after the
  resume relinked `~/.ascii/boat`). Then `boat extend` fails for every channel, and setup's
  keepalive refuses ("Could not protect work; check this sandbox's Boat sign-in"). The fix: rotate
  the box's own key (`crew-ttl-bx_<id>`), then `boat login --key-stdin` on the box, never printing
  the key. After a resume, check that `boat extend` works from inside.
- **Updating the engine** keeps the device. Stop the unit, set its env and unit aside, then rerun
  `configure-host.sh` with the new `CREW_BINARY`/`CREW_BINARY_SHA256` and
  `CREW_EXISTING_DEVICE_ID`. That adopts the profile by its kept `crew-runtime.json`. Then
  `crew-devbox-autostart zgx-canary`, and roll back to the set-aside files on any failure. Do it
  only while the engine is idle, which means no process in its cgroup besides the engine.

## Moving the chats (historical, 2026-12-02)

Chats were migrated one-time with the owner's rule (`createdBefore` `2026-12-02T04:21:13Z`,
`skipArchived: true`) before Crew 0.2's import tools were retired.

- **The Mac**: done by the refresh at 04:21:13Z (its 27 chats in use moved to the canary). A later
  refresh with the rule brings what they added in Crew Staging since, and nothing newer.
- **A devbox**: its own canary engine imports a copy of its own Crew Staging profile (`snapshot`,
  then `import` with the rule). The headless engine runs agents in the real home, so their saved
  sessions are in place and nothing is cloned. Its chats came earlier as history with the Mac's
  copy. Its own copy moves them and their projects onto it, even with unchanged transcripts
  (`local_import.rs`). Crew Staging's engine on the box kept running for new work until Crew 0.2
was retired.
- **A refresh moves a chat only onto the importing device.** A devbox's copy also holds the
  Mac's chats as history. In `0.3.20-zgx.7`, refreshing them set their host to what the copy
  said, which was Crew Staging's own Mac device. That moved three of the Mac's chats in the canary
  onto a device no engine runs. Fixed in `23737671c` (`zgx.8`): a refreshed chat keeps the
  canary's host unless it's this device's own. The test is
  `a_devbox_s_own_copy_moves_its_chats_and_takes_only_those_in_use`.

At 04:21 the rule takes 27 chats on the Mac, 17 on `devbox-dj4qsp5m`, 11 on `devbox-y54ptvkr`,
and 2 on Crew Staging's Scaffold sandboxes (history only: they run on Crew Staging's sandbox
runtime).

## Run record (2026-12-02)

- `devbox-y54ptvkr` (canary device `8019edad…`): signed in at 16:46Z on `zgx.7`. Its import took
  2 chats new and refreshed 16, moving 1 project, with 0 errors. That refresh is the one that hit
  the bug above. Updated in place to `zgx.8` at 17:31:44Z with the update steps above, same
  device, about 10 s down.
- `devbox-dj4qsp5m` (canary device `4df37a16…`): set up on `zgx.8` and signed in at 17:14Z. Its
  import refreshed 28 chats and moved 2 projects, with 0 errors.
- The canary hosts 10 + 1 of y54ptvkr's chats and 18 of dj4qsp5m's, every one created before the
  cutoff. Each one that has run has its agent's saved session where a resume looks for it. The
  check reads `harnessSessionId`/`harnessSessionCwd` from the engine's `WatchChats` and looks for
  `~/.claude/projects/<cwd>/<id>.jsonl` on the box. One y54ptvkr chat never ran.
- A new Claude Code chat on each box answered through the canary (17:32Z). At the end of each
  turn, the engine's renewal moved both boxes' Boat stop time to an hour later (`archiveAfter`
  18:32:41Z).
- The Mac, repaired: with the owner's OK, the canary was restarted onto
  `crew-zgx-canary-20261202-2` at 17:46Z. The app was quit and relaunched; its check 2 s after
  launch staged the release, and quitting again installed it. Then `StopEngine` from a detached
  watchdog; the app started the new engine 3 s later. The refresh with the rule ran at 18:17Z:
  0 chats new, 12 refreshed, 1 deferred (open), 0 errors. The three chats are back on the Mac,
  their saved sessions in the canary's home. A census over `WatchChats` finds no unarchived chat
  made before the cutoff on any device but the canary's own three.

## Open

- Namespace devboxes: the binding and wake are ported, Namespace's task markers aren't, and a send
  doesn't wake one.
- The `zgx-canary` channel is on ashler-platform `master` (#19116, with #19119's test).
