# Native Crew production cutover

Production desktop and production Scaffold run native Crew against `crew.internal.ashler.com`:
the release channels carry 0.2.160 (since 2026-11-28) and Scaffold's E2B template 0.2.152.
Before the cutover, production ran legacy Crew 0.1.156
(`scaffold.comet-runtime.v1`) on the legacy Edge Worker `ashler-comet-edge-production` at
`comet.internal.ashler.com`, which keeps serving legacy sessions until step 7 retires it.
This is the plan for moving production to native without breaking legacy Scaffold
sessions that are still in use, and the record of how it went.

## Who uses production (measured 2026-11-12, read-only)

Cloudflare analytics for `comet.internal.ashler.com`, 2026-11-05 to 2026-11-12:

| Client | Requests | What it is |
| --- | --- | --- |
| `35.237.177.159` | 1.62M | NAT of `ashler-e2b-dev-egress-router`, i.e. production Scaffold sandboxes |
| `2a06:98c0:3600::103` | 2.3k | Scaffold control-plane Worker (745 `POST /auth/device-grants`) |
| `69.193.150.98` | 112 | One device on the office network, on 11-12 only, failing status polls |
| 36 other IPs | 3.4k | Scanners (`/admin`, `/login`, …) |

No desktop or mobile client used production outside the office. The production
Scaffold D1 (`scaffold-metadata`) had 744 sessions created or active in that
window. 92 of them are `comet_remote` sessions that can still resume
(paused/ready/starting/restoring), spread over six users. Scaffold stops paused
sessions after 7 days, so those 92 age out on their own.

## Design

Native production is a separate Worker on a separate origin:
`ashler-crew-edge-production` at `crew.internal.ashler.com` (`edge/src/production.ts`,
`env.production` in `edge/wrangler.jsonc`). The legacy Worker is not deployed or
modified.

- **Why not replace legacy in place, as staging did?** Legacy and native mint the
  same credential shapes (`cs1.` device grants, `sc_rc_` Scaffold tokens), so one
  Worker would have to consult two grant authorities to admit both. A paused legacy
  sandbox resumes with its 0.1.156 binary, which needs legacy routes that the native
  Edge answers with 410. Keeping two origins keeps every legacy session working until
  it ages out, with no migration. No legacy-to-native session migration exists for
  production.
- **Shared resources.** The native Worker shares the production R2 bucket. Native
  access is fenced to `native-v2/`; legacy writes only `att/` and `backup/`. Release
  reads (`GET|HEAD /api/releases/<file>`) go over the `LEGACY_EDGE` service binding to
  the legacy Worker, which remains the only GCS release reader and authenticates the
  caller itself. No secret is copied.
- **Desktop.** The packaged production app (`apps/zeron/src/environment.rs`) dials
  `crew.internal.ashler.com` and keeps its own `~/.crew` root. It starts fresh: legacy
  `~/.comet-native` is retained, not imported. No legacy desktop client is active.
- **Not wired yet.** No APNs key is bound, so notifications are logged, not sent.
  Native sandboxes' `cs1.` release reads are refused by the legacy route, the same as
  on staging.

## Order of operations

Each production step needs point-of-execution approval. `comet-production` (Edge)
requires a reviewer; `comet-release-production` (release) has not since 2026-11-28.

1. **Land this change, then deploy the native production Edge.** Run
   `deploy.yml --ref main -f source_sha=<merged sha> -f target=production`. The
   `comet-production` environment needs `CLOUDFLARE_API_TOKEN` and
   `CLOUDFLARE_ACCOUNT_ID` secrets. The job checks `/health` on the new origin.
2. **Release the next workspace version to staging** and verify the signed Crew
   Staging app.
3. **Publish an immutable production candidate.** Run `release.yml` with
   `promotion_target=production-candidate`, `release_surface=desktop-and-scaffold` and
   `candidate_run_id=<staging run>`. This writes only
   `releases/<version>/*` to `ashler-comet-releases-production`. No channel, alias or
   Scaffold manifest moves, and the runtime guard is not consulted. This gives primary
   Scaffold real v2 bytes to build from before production is acknowledged.
4. **Primary Scaffold, in reviewed `ashler-platform` PRs plus an approved primary
   dispatch:**
   - Give each session generation its own Edge URL. Legacy `session` sessions keep
     `comet.internal.ashler.com`; `chat2` sessions use `crew.internal.ashler.com`.
   - Set `SCAFFOLD_CREW_SYNC_GENERATION=chat2` for new sessions.
   - Build the `chat2` template from the step 3 tuple (version, production bucket,
     Linux SHA-256) while existing legacy sandboxes keep resuming.
   - The provider must hand sandboxes Scaffold's public https origin
     (ashler-platform #13388). Primary's own control-plane URL is cluster-private, and
     native Crew refuses it.
   - The Crew release must include #215: crew-web must present the engine's IPC
     token, or every native sandbox stalls with crew-web at 503.
   - The Worker must publish each `chat2` session's registry chat row
     (ashler-platform #13616), and the native Edge must admit the host's registry
     columns (#218). Otherwise sandboxes from agents, the web UI and other non-native
     creators never become ready.
   - Set the pins in both places. The primary build job runs in the `staging` GitHub
     environment, and its `SCAFFOLD_ASHLER_COMET_VERSION` and
     `SCAFFOLD_ASHLER_COMET_LINUX_SHA256` override the repository variables.
   - Flip the template and the Worker back to back, at a quiet time. Each provider pod
     runs one template generation. Until the `chat2` Worker is deployed, new Crew
     sessions are refused with `crew_session_migration_required`. Prebuild the images
     and template, materialize the lock, and deploy the Worker as soon as the new
     provider pods take traffic.
   - Verify a fresh session from the Scaffold web UI or an agent, not only from the
     native app, and a legacy resume. If a native session stays `starting`, read
     `/workspace/.scaffold/logs/comet.log` in its sandbox.
5. **Promote production.** Run `release.yml` with `promotion_target=production`,
   `scaffold_runtime_deployment=production-deployed` and the same `candidate_run_id`.
6. **Verify.** Check production desktop login and `update --check` against
   `crew.internal.ashler.com`, a new native Scaffold session, and a legacy paused
   session resume.
7. **Retire the legacy Worker** in a separate change, after the last legacy session has
   stopped.

Everything up to step 4 is additive and invisible to existing users. Step 5 moves
production channels, and they never move backward, so recovering after step 5 means a
newer forward release.

## 2026-11-12 attempt: Scaffold rolled back, desktop shipped ahead

Steps 1–3 completed. Step 4 rolled every primary Scaffold service, the sandbox
provider and the template forward from `master`. From 21:40Z to 22:31Z, no new Crew
(`comet_remote`) session became ready. There were two causes:

- **Skew, 21:40–21:49Z.** The first run's lock (`f2118967eb`) rolled the `chat2`
  provider and the native-only template but kept the legacy Worker. Every new Crew
  session was created as `session` and refused with `crew_session_migration_required`.
  This lasted until the second run deployed the `chat2` Worker.
- **Native Crew could not authenticate, from 21:49Z.** The provider passed its own
  cluster-private URL (`http://scaffold-control-plane.scaffold.svc.cluster.local`)
  into sandboxes as `SCAFFOLD_CONTROL_PLANE_URL`. The supervisor gives that URL to the
  engine as `--scaffold-url`, and the engine accepts only an https origin. It logged
  `Scaffold auth is not configured correctly` and exited, so crew-web stayed at 503
  and startup health never passed. Staging's control-plane URL is already public,
  which is why staging never showed this. ashler-platform #13388 fixes it.

The coordinator was not overloaded. SessionCoordinator Durable Objects stayed near 2×
baseline, with p99 around 100 ms, while sessions were already failing. A `remote_code`
canary became ready at 22:16Z. Separately, from 22:06 to 22:15Z, client traffic to the
Worker and the provider dropped about 75%, and the Worker threw exceptions. That dip
is still unexplained, so watch for it on the retry.

ashler-platform #13360 restored the previous lock, and the control-plane Worker was
rolled back to its legacy-config version. #13368 reverts the primary `chat2` config
until a retry.

The desktop app ships ahead of Scaffold instead: `release_surface=desktop`,
`scaffold_runtime_deployment=desktop-ahead-of-scaffold`, reusing the staging candidate
run. Production Scaffold stays on the v1 runtime.

## 2026-11-13 retry: rolled back, third cause found

The retry shipped #13388 with Crew 0.2.148. The template flipped at 19:08Z, and the
Worker flipped at 19:14Z after a 5-minute skew window. #13388 worked: the engine started
with `--scaffold-url https://scaffold.internal.ashler.com` and stayed up. But a fresh
native session still never became ready. The 0.2.148 engine refused crew-web's IPC
connections ("rejecting IPC handshake without the engine's bearer token", 401). Since
`454c93e72` the engine requires `Authorization: Bearer <{data_dir}/ipc-token>`, and
crew-web's `CrewRpc` never sent it. The supervisor's engine probe and agent bridge import
the same client. #215 fixes that.

Recovery:

- The Worker was rolled back to `f4925073` at 19:25Z. ashler-platform #13524 restored the
  pre-flip lock and reverted the `chat2` config.
- A new Crew session was ready 28 s after launch on the legacy stack (19:42Z).
- No user session was affected; only the test session was created in the window.

The next retry needs a Crew release that includes #215.

## 2026-11-13 0.2.149 attempt: rolled back, cutover blocked on a design gap

0.2.149 (#215, #216) flipped at 21:31Z, and #215 worked: the engine came up and
crew-web reached it over IPC. But no new native session became ready. The engine logged
"directory update awaits synchronization or reconciliation … directory awaits
acknowledged registry row", and `WatchChats` returned no rows. crew-web never found its
session context, so it stayed at 503.

A `chat2` sandbox only hosts a chat that already has a row in the native Edge's org
registry. Only a native Crew client creates that row: it creates the chat, then calls
`POST /api/code-sandboxes` with that chat id. Production sandboxes mostly come from other
creators, none of which create the row:

- agents through the Scaffold MCP (`/mcp/code-sandboxes`; the origin defaults to `ui`);
- legacy clients;
- the Scaffold web UI's "Launch sandbox".

Staging never showed this, because every staging native session came from the native
Crew app.

Recovery:

- The Worker was rolled back at 21:36Z, and ashler-platform #13594 restored the lock.
- A new legacy session was ready at 21:53Z.
- One user session created in the window stalled.

### The fix: Scaffold publishes the row

ashler-platform #13616 (merged 2026-11-13) has the Worker publish the chat row
itself. It writes with the owner's Scaffold credential, to the owner's registry room
on the Edge that minted the device grant, during every `chat2` device bootstrap:

- **Every bootstrap** writes the row a native controller would, at the oldest registry
  clock. That clock never beats an existing write, so the row lands only where none
  exists. It never overrides a native client or the host, and never revives a deleted
  chat.
- **Chats whose id Scaffold minted** have no native controller. No client sent a
  runtime profile, so the session records `crewChatController: "scaffold"`. Every
  bootstrap, including resumes, rebinds the chat's device and Crew environment, and
  the host's status row, to the epoch that just started.
- **A refused write fails the bootstrap** and revokes its grant.

Staging masked the gap a second way: a running native desktop publishes rows for all
of its owner's sandboxes on its 30 s `scaffold.refresh`. So test with a session whose
owner runs no desktop, or check that the row the host received is Scaffold's.

Before the retry, deploy #218 to the native production Edge
(`deploy.yml target=production`). Its native host batches carry columns the current
production Edge refuses. #218 has been on the staging Edge since 2026-11-13.

## 2026-11-16: production Scaffold is native

The fourth retry succeeded, with Crew 0.2.149, ashler-platform #13616 and the native
production Edge at `1a78e75b78` (#218 and #220).

Timeline (UTC):

| Time | Step |
| --- | --- |
| 18:53:55 | Native production Edge deployed: #218, plus #220, which drops a resumed host's previous-epoch registry ops instead of refusing its batch. |
| 19:00:45 | ashler-platform #13906 re-landed the `chat2` config. Pins were set to 0.2.149 / `bc4ff78a…` in the repo and in the `staging` environment. |
| 19:38:54 | Run 1 (43934955469) committed the lock: provider and template `e2b-6532-f0b027aed732`. |
| 19:41:31 | First new provider pod Ready. The Worker-only Run 2 was dispatched. |
| 19:42:47 | `chat2` Worker live (`03ef3898`). The skew window was about 76 s, and no user session was created in it. |

Verification:

- **The first web-UI session failed.** It landed on an *old* provider pod that was
  still serving during the rolling update (`maxSurge 1`, `maxUnavailable 0`). A legacy
  template sandbox received a `chat2` bootstrap, and its engine exited with
  `device_join_grant_unavailable`.
- **After the old pod drained:**
  - A web-UI session was ready in 36 s, on Crew 0.2.149 with Scaffold's registry row.
  - A native pause and resume came back ready at the new epoch.
  - A legacy session resumed.
  - A `chat2` session stranded by the 11-13 attempt resumed ready, because Scaffold
    created its row on that start.
- **The first agent-created sandboxes** (`rcs_`, through the MCP route) were ready in
  about a minute.

Gaps found:

- **Flip gap.** Flipping the Worker when the *first* new provider pod is Ready still
  leaves old pods serving until the rollout completes. A `chat2` session that lands on
  an old pod fails. Next time, wait for the old ReplicaSet to drain before the Worker
  flip, or make old providers refuse `chat2` requests so the Worker can retry.
- **E2B resume failures.** These predate the cutover and are not caused by it:
  - `connect_sandbox` timeouts appeared twice in the 24 h before the flip, and once on a
    three-day-old legacy pause after it.
  - A resume issued seconds after a pause can fail with "sandbox files … not found"
    until E2B finishes the snapshot.
- **Stale-op root fix.** #220 handles a resumed host's previous-epoch ops at the Edge.
  The root fix still belongs in the engine: on an epoch change, retire or rewrite the
  ops the old device id authored.

Promotion (step 5) followed the same day. 0.2.149 could no longer be promoted: the 0.2.150
staging release had moved the staging channels, and `publish-staging` refuses to move a
channel backward. So 0.2.150 went to production instead. It is 0.2.149 plus #213 and has
the same Scaffold runtime contract:

- a production candidate reusing staging run 43938356680 (run 43950630210);
- the production promotion with `desktop-and-scaffold` and `production-deployed`
  (run 43951678943), verified at 20:44:38Z.

Production `desktop` and `scaffold` channels moved to 0.2.150 (from 0.2.148 and
0.1.156). Scaffold's own template pins are still 0.2.149, which is compatible; bump them
with the next primary build.

## 2026-11-21: 0.2.152 on production desktop and Scaffold

0.2.152 is `main` at `a38d901c0` (#228).

| Time (UTC) | Step |
| --- | --- |
| 04:36 | Staging release (run 44864433045). |
| 04:41 | Production candidate (run 44866994966). |
| 05:33 | Every provider pod serves template `scaffold-ashler-platform-e2b-6551-57600fcfb2a0`, with Crew 0.2.152 (template-only primary run 44867406839). The pins are 0.2.152 / `2920cd3d…` in the repository and the `staging` environment. |
| 06:18 | Production promotion (run 44874323443): `desktop` and `scaffold` channels moved from 0.2.150 to 0.2.152. |
| 07:04 | Every provider pod serves template `scaffold-ashler-platform-e2b-6552-309f76fe56be`, which adds ashler-platform #15620 (template-only primary run 44875421409). |

A new web-UI session became ready on 0.2.152. A turn queued from the local production
Crew app reached the sandbox's engine and replied, and crew-web in the browser showed it.

Two bugs surfaced:

- **Browser sends failed** with `503 Crew engine request failed` on every `chat2` sandbox.
  Before each send, crew-web checks the model route the host authorized in
  `<SCAFFOLD_RUNTIME_DIR>/omp-inference/profile.json`. The supervisor writes that file under
  its own runtime directory, but gave crew-web the Crew runtime directory. ashler-platform
  #15620 fixes it. On the 07:04 template, a new web-UI session was ready in about a minute,
  a send from the browser replied, and a turn from the local Crew app replied in the same
  chat. Staging's `scaffold-staging` branch still has the bug.
- **crew-web's "Open in Crew" opened Crew Staging.** It hard-coded `comet-staging://`.
  #229 takes the scheme from the session's project and ships with the next Crew release.
  Scaffold's own "Open in Crew" links were already right.

Browser sends on Antigravity-routed sandboxes remain unsupported. The supervisor writes no
profile for Antigravity routes, and crew-web admits only `openai-codex/` and `anthropic/`
models. No production native session has used an Antigravity route so far.

## 2026-11-28: 0.2.159 on the production channels

0.2.159 is `main` at `8dac44a82` (#248). It adds #229 through #247, including sends that
resume a paused Scaffold session and queue while it starts.

| Time (UTC) | Step |
| --- | --- |
| 11-27 05:41 | Staging release (run 45944880411). |
| 11-28 03:21 | Production promotion (run 46082200479), reusing that candidate with `scaffold_runtime_deployment=unchanged` (`scaffold.comet-runtime.v2` on both sides): `desktop` and `scaffold` channels moved from 0.2.152 to 0.2.159. |

The production desktop app's `comet update --check` reported `0.2.148 → 0.2.159 available`.
Scaffold's primary pins in ashler-platform are now 0.2.159 / `32d10d33…`, which the next
primary build bakes in. The E2B template still carries 0.2.152, which is compatible.

After this promotion, `comet-release-production` no longer requires a reviewer.

## 2026-11-28: 0.2.160 on the production channels

0.2.160 is `main` at `5ef00dba` (#251). It adds #250. When a credential refresh lands during
Agent Auth authority issuance, the engine now issues once more for the same principal. Before,
it failed the turn. On a resumed Scaffold host the engine refreshes its device token about a
second after start, so the first turn after a resume was often rejected with `credential_changed`.

| Time (UTC) | Step |
| --- | --- |
| 11-28 05:14 | Staging release (run 46109452743). |
| 11-28 21:01 | Production promotion (run 46188898686), reusing that candidate with `scaffold_runtime_deployment=unchanged`: `desktop` and `scaffold` channels moved from 0.2.159 to 0.2.160. |

- **Staging:** the Board ran four resumes on a 0.2.160 harness, and every first turn applied. On
  0.2.159, three of four were rejected with `credential_changed`.
- **Production desktop:** `comet update --check` reported `0.2.148 → 0.2.160 available`.
- **Scaffold:** the primary pins moved to 0.2.160 / `9debafbf…`. The E2B template still carries 0.2.152.

Remaining: retire the legacy Worker (step 7) after the last legacy session stops.
