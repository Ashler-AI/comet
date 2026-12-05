# Upgrading Crew to zgx in place

*Plan, 2026-11-30. It re-baselines [zgx-migration-evaluation.md](zgx-migration-evaluation.md)
(2026-11-18) against Crew main `b5621e7af` (0.2.160) and `crew/zgx-thin-port` `0b84ccf7c`,
from a file-level inventory of the desktop app, the engine and its data, and every external
client. The thin port's state is in [zgx-thin-port.md](zgx-thin-port.md).*

## Goal

The owner's goal: Crew Staging and production users get the zgx Crew as an ordinary update,
with nothing to migrate by hand and no feature lost.

Today the zgx Crew can only run beside Crew. It has its own data folder, ports, bundle id, link
scheme, Edge and update feed, and it refuses Crew's by design (thin port, "Isolation rules").
So none of a user's chats, devices or devboxes would appear in it.

A transparent update means the zgx build *becomes* Crew:
- the same identities;
- the store upgraded in place;
- the same Edges, serving 0.2.160 and zgx clients in the same rooms during the rollout;
- delivered by the updater users already run;
- every client kept working: desktop, iOS, crew-web, Scaffold's runtime and devboxes.

## Who uses production Crew (measured 2026-11-30)

Read-only: production `scaffold-metadata` D1, and the production Edge's request log
(crew.internal.ashler.com, Cloudflare GraphQL, seven days).

- **The desktop app: only the owner.**
  - Seven days showed one desktop install, `comet/0.2.148`. That's the Crew.app on the
    owner's Mac (0.2.148), seen from a home Verizon network and one Charter address. It was
    last seen on 11-26.
  - Nothing else spoke to the production Edge but sandboxes and the Scaffold Worker.
- **The infrastructure: other people, daily.** Production Scaffold's sandboxes run Crew's
  engine (`comet_remote`) through the production Edge, and are viewed in crew-web.
  - Since 11-16: clee 618 sessions, lyang 154, acoates 73, nkuo 35, wcai 32, cgoggins 17,
    jfu 9, rsalman 2, the owner 17, plus 274 owner-less `remote_code` sessions.
  - Four of them were active within the hour of the check.
  - About 25,000 Edge requests a day come from the E2B sandbox NAT, and about 570 from the
    platform cluster's NAT (the production harness, Crew 0.2.160).
- **So a hard cutover of the desktop affects only the owner.** A hard cutover of the Edge,
  the Scaffold runtime or crew-web affects colleagues' live sessions.

## The owner's choice: a one-time import (2026-11-30)

Instead of the in-place upgrade below, for now:
- **Desktop only.** The owner moves from Crew's desktop apps to the zgx app on staging.
  Production Scaffold's Edge, runtime and crew-web stay on Crew 0.2.x for colleagues.
- **Crew Staging's chats come along once.** Crew Staging's local store is copied into the zgx
  app (the original is only read), with the agents' saved sessions, so this Mac's chats
  continue there. They then sync to the zgx Edge.

How (`crates/engine/src/local_import.rs`, `scripts/crew/import-crew-profile.mjs`):
1. `snapshot`: a consistent copy of Crew's signed-in profile, taken with SQLite's `VACUUM INTO`
   over a read-only connection. Its uploads are APFS clones. Both go to
   `<zgx data>/imports/<name>/`, with `crew-source.json` naming Crew's device id and the
   uploads folder its transcripts name.
2. `sessions`: clones each saved session this Mac's chats resume from into the zgx engine's
   agent home. Existing files are kept. The sources:
   - Claude Code `projects/<folder>/<id>.jsonl` and its folder;
   - Codex rollouts;
   - OMP journals;
   - Antigravity conversations from Crew's managed home or `~/.gemini`.
3. `status`, then `import`: the engine's `CrewImportStatus` and `ImportCrewProfile`. These
   are local-only, and a person's Scaffold profile only; a sandbox host's imports nothing.
   The import is the local→synced import with a Crew source:
   - **Moved to this device:** chats and projects Crew ran on this Mac. A project this device
     already has (same folder) is used instead. Checkout ids and git checks are left to be
     made again.
   - **History only:** other hosts' chats (devboxes, Scaffold sandboxes) come along when the
     copy holds their transcript.
   - **Projects:** a chat whose project isn't carried gets none. Otherwise this device's
     orphan sweep would delete it.
   - **Subagent transcripts** come along with their chat.
   - **Journals stay behind:** Crew's events aren't this build's, and boot recovery would
     take them for runs that died. A command's full output is lost; its tail stays in the
     transcript.
   - **Uploads:** Crew's upload paths read from the copy, on every boot (the marker).

Measured on a copy of Crew Staging's store (`crew_profile_probe`, 2026-11-30): this build
decodes all of it.
- **Rows:** 897 chats, 10 projects, 447 devices. No row is malformed.
- **Transcripts:** 638 chat transcripts and 631 subagent transcripts, none failing.
- **Where the chats are:**
  - this Mac: 456 (42 active), all with transcripts;
  - the two devboxes: 95 (86 with transcripts);
  - about 190 Scaffold sandboxes: 346, nearly all archived.
- **Saved sessions referenced by this Mac's chats, and found:**
  - Claude Code 203 of 205;
  - Codex 47 of 47;
  - OMP 104 of 108;
  - Antigravity 26 of 88. The rest predate Crew's managed home.

Not carried: Crew's sidebar pins and preferences, and the command ledger's Crew-only tables.

Rehearsed offline before the real run (`crew_import_rehearsal`). The setup:
- a live snapshot taken by the script;
- a read-only copy of the canary's own synced store, as its device;
- no Edge.

The results:
- **Imported:** 631 chats and 9 projects in 5.8 s, with no errors. 5,420 ledger rows merged.
- **Skipped:** 267 chats (sandbox chats whose transcripts aren't in the copy) and 1 project,
  mapped onto the canary's own project at that folder.
- **After:** the canary's workspace went from 57 chats to 688. 458 are on this device
  (43 active); 230 are history from other hosts.
- **No orphans:** none of this device's chats names a missing project.
- **Transcripts:** 15 active ones open through the doc host (1,063 entries).
- **Uploads:** 25 of 25 of Crew's upload paths read from the copy.

**Run on the owner's canary (2026-11-30, release `crew-zgx-canary-20261130-6`).**
- **Snapshot:** `imports/crew-staging-20261130T2318`, 1,278 docs, over a read-only connection.
- **Sessions carried:** Claude Code 205 of 207, Codex 47 of 47, OMP 104 of 108, Antigravity
  28 of 90.
- **Import:** 636 chats and 9 projects in 5.6 s, with no errors. The canary went from 58
  chats to 694; 461 are on this device.
- **Edge:** the registry's pending pushes are 0, so every row is acknowledged. Transcripts
  are served whole (the largest has 653 entries).
- **Uploads:** a Crew upload path reads from the copy through `ReadAttachmentChunk`.
- **Resume:** a migrated Claude Code chat continued its carried session.
  - Its first message had asked for an exact reply; asked what that was, it answered
    `MIGRATION_PROBE_OK` in 5 s.
  - The canary's copy of the session grew, and the original in `~/.claude` is unchanged.
- **Check scripts:** read `WatchDocMessages` items at the top level. The frame is
  `#[serde(flatten)]` (`{reset: […]}`), so an item has no `frame` key.

The owner disliked the default (Zeron v3) interface. Zeron v2 (upstream's earlier layout,
a built-in template) barely differed, so the canary took Crew's look instead
(zgx-thin-port.md, "Crew's look", releases 7–9). On that, the owner chose to move to zgx
(2026-12-01).

**The cutover's refresh.** Crew Staging kept being used after the first copy. A second
copy at 2026-12-01T03:45Z had:
- 5 new chats, all other hosts';
- 28 transcripts that grew, 16 on this Mac.

So a later copy refreshes what an earlier one brought:
- **Engine:** `refresh_chat`. Crew's messages the chat lacks go into its chat outbox as one
  Loro delta, under an id stable per copy. The doc host applies it on open and pushes it
  as it syncs, and the row takes Crew's. A chat open here is deferred to another run.
- **Script:** `sessions` clones again a session file that only grew in Crew, since its copy
  here is a prefix of the original. One written here is kept.

## Order

Each step depends on the one before. The parity work (D and E) can run in parallel with A–C.

| # | Step | Why first | Exit gate |
| --- | --- | --- | --- |
| A | Data compatibility in the engine | Nothing else matters if the engine can't open a user's store | A copied 0.2.160 profile opens, nothing is lost, and 0.2.160 still opens it afterwards (rollback) |
| B | Crew identities in the zgx build | The update must land in the same app and folder | A staging-flavour zgx build runs on `~/.crew-staging`'s copy, on Crew's Edge, and its agents resume their sessions |
| C | One Edge for both versions | zgx engines must not break 0.2.160 rooms, and vice versa | On a staging copy, mixed 0.2.160/zgx desktops, iOS and sandbox hosts share rooms with no dropped rows or refused batches |
| D | Engine parity | iOS, devboxes, the Crew CLI and Platform call methods the port lacks | Every method in the RPC table below is answered with Crew's shape |
| E | Desktop parity | Users must keep every feature | Each feature in the table below passes its acceptance check in the headed app |
| F | Distribution through Crew's pipeline | Users' installed updater must take it | A 0.2.160 Crew Staging install updates itself to the zgx build from `desktop-staging-manifest.json` |
| G | Rollout | Staging soak first | Crew Staging dogfood, then production only with the owner's approval |

## A. Data compatibility

Measured blockers:
1. **The store won't open.** `docs.sqlite3` numbers migrations by position.
   - Crew 0.2.160 has 10. Its 7–10 are `crew_commands`, `legacy_crew_records`,
     `crew_directory_state` and `processed_commands.outcome` (Crew `crates/sync/src/store.rs:38-100`).
   - The port has 12. Its 7–12 are upstream's `chat_inbox`, `held_sends`, `snapshot_deltas`
     plus two columns, and `row_deltas` (port `crates/sync/src/store.rs:58-158`).
   - On a Crew store the port skips its own 7–10, then its 11 alters a table that doesn't exist,
     so the engine fails to start.
   - Fix: detect history by the tables present, create upstream's missing tables, and keep Crew's
     tables. A rolled-back 0.2.160 reads `user_version ≥ 10` and skips its own migrations, so
     Crew's tables must stay as they are.
   - **Done 2026-11-30 (`151e3915d`, `crates/sync/src/crew_store.rs`).** Tested from 0.2.160's
     exact migrations:
     - a store from any Crew (part way through or done) opens with nothing lost;
     - 0.2.160 reads and writes its tables after the upgrade;
     - upstream's re-run migrations are checked to stay re-runnable.
2. **The command ledger** moved from `docs.sqlite3`'s `crew_commands` to `crew-commands.sqlite3`.
   Carry it over: Scaffold command ids, `start-association:` and `original-epoch-start:`
   receipts, so pending Create and Start commands still reconcile.
3. **Loro:** Crew uses a patched 1.13.9; the port uses 1.17.1.
   - **Format: verified 2026-11-30.** Two builds of one program, one on Crew's exact patched
     Loro and one on 1.17.1, cover every container kind both engines use (maps, lists,
     movable lists, text) and every export mode (snapshot, all updates, updates since a
     version, shallow snapshot):
     - each side read the other's snapshots and updates to an identical state;
     - concurrent edits from both merged to the same 3,106-byte state on both sides.
   - **Still to do: the ordering half of Crew's patch, not in 1.17.1.**
     - Crew stages each commit's local update under the commit lock and drains them in order
       (vendored `loro-internal-1.13.9`, `txn.rs`).
     - 1.17.1 still emits after releasing the lock and after observers run, so a reentrant or
       concurrent commit can publish out of causal order.
     - Both engines publish to the Edge through local updates (`doc_host.rs`,
       `chat2_host.rs`).
     - Re-apply it as a vendored `loro-internal-1.17.1`, with Crew's tests.
4. **Crew-only document data:**
   - `commandReceipts` (`acceptedAt` receipts);
   - annotation containers (`crewAnnotations`, `crewAnnotationCommands`);
   - the typed chat-row `crew` field.

   The port must read and keep all three.
5. **Enum values 0.2.160 drops.** 0.2.160 skips a whole registry row it can't decode, so the
   chat disappears for that user (Crew `crates/doc/src/registry.rs:1137-1147`).
   - zgx must never write a value 0.2.160 lacks while 0.2.160 clients exist.
   - The values in question: `HarnessId::Fx` and `Registry(acp.*)`, `AccessMode::Auto`, and
     `crew.environment.source.lifecycle`.
   - Make it a test over the shared schema, so a new value fails CI.
6. **Agents' homes.** The port runs agents with `HOME`, `CLAUDE_CONFIG_DIR` and `CODEX_HOME` in
   `<data>/home`, so every existing chat's saved agent session fails to resume. A Crew flavour
   uses the real home, as 0.2.160 does.

## B. Crew identities

Today:

| | Crew prod | Crew Staging | zgx canary today |
| --- | --- | --- | --- |
| Data dir / IPC port | `~/.crew` / 27958 | `~/.crew-staging` / 27957 | `~/.crew-zgx-canary` / 27959 |
| Bundle id / scheme | `ai.ashler.comet` / `comet` | `ai.ashler.comet.staging` / `comet-staging` | `ai.ashler.crew.zgx-canary` / `crew-zgx-canary` |
| Executables | `MacOS/comet` + `MacOS/Crew Engine` | same | `MacOS/zeron` + `MacOS/zeron-engine` |
| launchd / systemd | `ai.ashler.crew.production` / `crew-production.service` | `ai.ashler.crew.staging` / `crew-staging.service` | `sh.zeron.app` / `zeron.service` (upstream's, a bug) |
| Edge | crew.internal.ashler.com | comet-staging.internal.ashler.com | its own staging Edge |
| Feed | `desktop-manifest.json` | `desktop-staging-manifest.json` | `desktop-zgx-canary-manifest.json` |

Work:
- **Channel table.** Add `staging` and `production` flavours to `crates/cli/src/crew.rs` with
  exactly Crew's values. The refusals stay for the canary and dev flavours, and stay for other
  channels' folders.
- **Configuration.** Honour `COMET_*` and `desktop-profile.json` as Crew does, with compiled
  Edge and Scaffold defaults; `crew-runtime.json` stays optional. Allow Crew's own Edge for its
  own channel.
- **Executables.** Ship `MacOS/comet` (the zgx app, printing `comet <version>`) and
  `MacOS/Crew Engine`. The zgx engine manager learns that name; Crew already accepts both
  (`crates/engine/src/managed.rs:34`).
- **Daemon labels.** Use Crew's launchd and systemd labels, which also fixes the port's
  `sh.zeron.app` collision.
- **Interface settings.** Carry what maps from the GPUI app (theme, layout, shortcuts) into
  zgx's own interface folder on first launch.

## C. One Edge for both versions

Base: the port's Edge (upstream 0.3.20 rooms plus Crew's auth front). Add:
1. **From Crew main's Edge:**
   - #220: a resumed sandbox host's ops from earlier epochs are dropped, not refused;
   - the push payload's `userId/projectScope/deploymentId`, which iOS needs to act on a tap;
   - Crew's deployment wrappers: `staging.ts`, `production.ts`, the `native-v2/` R2 prefix,
     the `Native*` Durable Object classes and migrations, and the legacy release route.
2. **The union of both Edges' typed allow-lists:**
   - registry columns: `spaces.icon`, `chats.childKind/sleepUntil/sleptAt/sleepWokeAt`,
     `sessions.backgroundTasks/waiting`;
   - scoped host RPCs: the queue methods, `StopWaiting`, `StopBackgroundTask`.
3. **Rollback safety.**
   - The relay layer stays off, so chats stay on `roomGen` 2, which crew-web needs.
   - Run `CHAT_ROOM_WRITE_THROUGH=1` and `REGISTRY_ROOM_WRITE_THROUGH=1` while rollback to
     0.2.160's Edge is possible.
4. **Large-checkpoint and attachment routes** (`checkpoint-part`, `/blob/:chatId/attachments`),
   which 0.2.160 never calls.
5. **Verification.** Before any zgx client connects, deploy to a staging copy (its own Worker
   and storage, like `crew-zgx-edge-staging`) and run 0.2.160 desktops, iOS and sandbox hosts
   against it. Then deploy the same build as Crew Staging's Edge.

## D. Engine parity (RPCs the port must answer with Crew's shape)

| Area | Methods | Used by |
| --- | --- | --- |
| Crew controller | `crew.status`, `scaffold.control/reconcile/refresh/outcome`, `ResolveCrewSessionLink`, `crew.route.receipt`, `crew.directory.get` | iOS (sandbox launches, links), the desktop's Sandboxes page, the Crew CLI |
| Handoff | `HandoffSessionToScaffold`, `RecoverSessionHandoffToScaffold` and the SessionOnly variants | Hand off to Scaffold, `comet session handoff` (release.yml runs `--help`) |
| Peer agents | `SendPeerMessage`, `ReplyPeerMessage`, `WaitPeerReply`, `DeliverPeerMessage`, `ForkSession`, `SearchSessions`, `FindChats`, `RetainSessionSupervision` | `comet session send/reply/wait/fork`, agents' delegation |
| Annotations | `ListCrewAnnotations`, `ApplyCrewAnnotation` plus the document containers | Desktop, sandbox hosts |
| Devboxes | `WakeDevice`, the Boat lease, the device row's `devboxProvider/devboxId` | Desktop wake-on-send, devbox hosts |
| Accounts | `crew.accounts.list/revoke/importLocal/login.*`, relayed account calls | Desktop, iOS |
| Settings | `Get/SetHarnessAutoUpdate` | Desktop |
| Compatibility | `WatchChats`/`WatchSessions`/`WatchDevices` with `listDelta` and `includeArchived`; Mutate `deleteDevice` | 0.2.160 desktops talking to a zgx engine |
| Import/backup | `Import/ExportCrewBackup`, `ImportNativeProfile`, `Verify/PublishImportedCrewSession` | `comet import-backup` and the remaining import tools |

Also needed:
- **Antigravity:** managed Antigravity through Agent Auth and its shared accounts. Computer use
  isn't ported: since 2026-12-04 it is cua-driver's MCP server (`cua-driver mcp`), at the
  owner's direction (zgx-production.md, "First release").
- **OMP:** OMP as the default for Scaffold destinations and `COMET_HARNESS`, its supervisor and
  fork, the Google provider, and the Zeron MCP tools.
- **Auth:** the rejection fence (an Edge 401 sends the engine back to Scaffold sign-in).
- **Scaffold runtime:** a `headless` with Crew's devbox flags, and aarch64 Linux archives.

## E. Desktop parity

Missing or partial in the zgx app (✔ = present already):

| Feature | Status | Note |
| --- | --- | --- |
| Settings → Sandboxes (existing, resume, apply model/account, new epoch, inspect, stop) | Missing | The port's "Scaffold owns the lifecycle" choice is replaced by parity |
| Run on Scaffold with Local/Staging/Production database targets | Partial | Local only; also attachments, model change after create, titles |
| Sandbox session card (owner/project, Manage sandboxes, Web/Tilt) | Partial | |
| Shared accounts: Antigravity, "Remove copies…", controller gating | Partial | Claude and ChatGPT ✔ |
| Devices: add devbox, wake Boat/Namespace hosts, wake-on-send, Boat lease | Missing | Rename/remove ✔ |
| Session handoff to Scaffold; PR "Hand off to an agent" | Missing | |
| Shared annotations and Settings → Annotations | Missing | Browser element annotations ✔ |
| Deep links: `comet(-staging)://session/…`, `scaffold/…`, "Open in Crew" from crew-web | Partial | `open/chat` ✔. A session's `scaffold/…` and `session/…` links in the app's own scheme ✔ (2026-12-05). Scaffold makes them once Platform's `SCAFFOLD_CREW_ZGX_LINK_SCHEME` is set. `comet(-staging)://` stays Crew 0.2's. |
| Local → synced import prompt, backups | Missing | |
| Crew directory, sandbox recovery and original-epoch history | Missing | |
| Realtime voice mode | Missing | Low impact: off for managed runs in Crew too |
| Updates on Crew's channels | Partial | The lifecycle ✔ (canary feed, 2026-11-30) |
| Chats, composer, side chats, git/PRs, terminals, files, notifications, shortcuts, plugins, dictation | ✔ | Upstream's |

## F. Distribution

To arrive as an ordinary update through 0.2.160's updater (Crew `crates/update`):
- **Bundle:** same bundle ids and names, `MacOS/comet` and `MacOS/Crew Engine`, an XML
  Info.plist, and `comet --version` printing `comet <version>` within 30 s.
- **Version:** plain dotted numbers, above 0.2.160 (e.g. 0.3.0), equal to the Cargo workspace
  version.
- **Signing:** a designated requirement byte-equal to Crew's pinned Developer ID requirement,
  notarized, passing Gatekeeper.
- **Feed:** the same manifest names and tarball names (`comet[-staging]-<v>-macos-arm64-app.tar.gz`,
  unpacking to `Crew.app` / `Crew Staging.app`).
- **After the swap:** stop the old engine, which lacks `zgx-interface-v1`; 0.2.160 has
  `StopEngine`.

Crew's release workflow builds it:
- the zgx job on macOS 26 with Xcode 26 and Zig 0.16;
- `verify-macos-app.sh` and the `comet session handoff --help` check (D);
- x86_64 and aarch64 Linux archives under `scaffold.comet-runtime.v2`, with a version Crew's
  Linux feed parses.

A bridge release (a 0.2.16x that accepts new names or versions) is only needed if any of
these must change; the plan keeps them, so none is.

**Repository.** The port became Crew main on 2026-12-02, at the owner's request and ahead of
parity, so every future build comes from this architecture. Crew 0.2, with `crates/ui`,
continues on `release/0.2` for production until G moves it; its release gates require
`release/0.2` (#254).

## G. Rollout

1. **Crew Staging's Edge**, on the version-tolerant build (C). Then soak with 0.2.160
   clients only.
2. **Platform's staging runtime pin**, to the zgx Linux archive. The Edge already admits it.
3. **Crew Staging's desktop**, through `desktop-staging-manifest.json`.
   - The owner first, by a staging-only manifest held back for others if needed.
   - Then everyone on Crew Staging.
4. **iOS (TestFlight)**, if it needs anything beyond the Edge's push fields; it shouldn't.
5. **Devboxes**, per the devbox skill: rebuild when idle.
6. **Production**, with the owner's explicit approval: the Edge, the runtime pin, then
   `desktop-manifest.json`.

Rollback, rehearsed on staging before production:
- reinstall 0.2.16x (its updater accepts an older build only by hand);
- 0.2.160 reads the upgraded store (A.1);
- the Edge writes through (C.3).

## Effort

Remaining, inferred:
- A: 6–10 days
- B: 4–6 days
- C: 8–12 days
- D: 15–25 days
- E: 15–25 days
- F: 5–8 days
- G: 5–10 days

About 60–95 engineer-days. Done since the evaluation: its phases 0–3 and the updater lifecycle.

## Decisions for the owner

1. **Retire or port legacy import/backup** (8.2k lines, from before the native cutover). Full
   parity says port; retiring saves about a week.
2. **Sandboxes.** Settings → Sandboxes, as Crew has it. The port's "Scaffold owns the
   lifecycle" (no pause/stop/start controls) was the owner's 2026-11-24 direction, and full
   parity reverses it.
3. **Production Edge timing.** C deploys to Crew Staging's Edge first; production waits for a
   staging soak and the owner's approval.
