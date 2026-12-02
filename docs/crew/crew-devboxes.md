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
  (or `devbox`) CLI, runs this build's channel there (`crew-devbox-autostart zgx-canary`: the
  build decides, since the canary shares Crew Staging's deployment), and waits for that exact
  engine (device, synced scope, binding, capabilities). A sign-out, a new credential or another
  workspace during the wake stops it before the next provider command. Settings → Devices offers
  Wake on an away devbox.
- **Sign-in on the box**: the Scaffold sign-in loopback takes `ZERON_CALLBACK_PORT` when it's
  set (the devbox channel's `27661`), so the owner's browser reaches it through a forward set up
  beforehand. `login` needs an interactive terminal (`boat ssh`).
- **Coordinates kept**: a person's headless host launched with its authority on the command line
  keeps it in `crew-runtime.json` (with `ipcPort`, Crew's shape) when it has none, as Crew's
  does; the devbox setup re-attaches the device by it on updates. A kept file is never rewritten.

## The devbox setup

ashler-platform `skills/devbox`, branch `czhen/devbox-zgx-canary` (local; a Platform PR needs the
owner's approval): a `zgx-canary` channel (`~/.crew-zgx-canary`, IPC 27959, callback 27661, the
zgx staging Edge, Scaffold staging), chosen by name only, which may run beside `staging` and no
other channel. Its engine is the Linux archive's `comet` (`crew-zgx-linux-*` tags), not a source
build.

## Moving the chats

`scripts/crew/import-crew-profile.mjs` with the owner's rule: `--created-before
2026-12-02T04:21:13Z --skip-archived yes` (the engine's `CrewSelection`; `ImportCrewProfile`'s
`createdBefore`/`skipArchived`).

- **The Mac**: done by the refresh at 04:21:13Z (its 27 chats in use moved to the canary). A later
  refresh with the rule brings what they added in Crew Staging since, and nothing newer.
- **A devbox**: its own canary engine imports a copy of its own Crew Staging profile
  (`refresh --home /home/user`: the headless engine runs agents in the real home, so their saved
  sessions are in place and nothing is cloned). Its chats came earlier as history with the Mac's
  copy; its own copy moves them and their projects onto it, even with unchanged transcripts
  (`local_import.rs`). Crew Staging's engine on the box keeps running for new work.

At 04:21 the rule takes 27 chats on the Mac, 17 on `devbox-dj4qsp5m`, 11 on `devbox-y54ptvkr`,
and 2 on Crew Staging's Scaffold sandboxes (history only: they run on Crew Staging's sandbox
runtime).

## Open

- Wake-on-send (Crew wakes a sleeping devbox when a message is sent to it); here, Wake is in
  Settings → Devices.
- Namespace devboxes: the binding and wake are ported, Namespace's task markers aren't.
- On the devbox the engine's own worktrees and agent installs go to `~/.zeron`, beside
  `~/.crew-zgx-canary`.
