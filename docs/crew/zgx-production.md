# Crew on zgx in production

*Plan, 2026-12-02, revised the same day with Scaffold's read (sharp-onyx, chat f6a67f32).
`main` is Crew on zgx since that day (#255). The owner's direction was to plan production,
build the parts that touch nothing in production, and wait for their approval before each
production deploy. The Platform facts below were read from ashler-platform `master` `e6f6ee9`
and `scaffold-staging` `15d7fb8`.*

## Where production is

- **Desktop: only the owner.** The owner runs Crew zgx Canary and, since 2026-12-04, production's
  zgx Crew.app ("The desktop app", below). `Crew 0.2.app` stayed installed beside it until
  2026-12-07, when E2B cut over to zgx and it was moved to Trash (`Crew 0.2 (retired 2026-12-07).app`).
- **Scaffold: colleagues, daily.**
  - Until 2026-12-07, production E2B sandboxes ran Crew 0.2.152 from the `chat2` template on
    `ashler-crew-edge-production` (`crew.internal.ashler.com`), while the `harness` pool ran zgx.
    On 2026-12-07, Platform PR #21867 and `scaffold-sandbox-images.yml` run `47875816421` cut E2B
    (`default`) over to `0.3.20-zgx.14` and `crew-zgx-edge-production` (template
    `scaffold-ashler-platform-e2b-6590-a832fab37a1f`, Argo `8183c54d1d7b`).
  - The template is built from three GitHub variables in Platform's repo and `staging` environment:
    `SCAFFOLD_ASHLER_COMET_VERSION`, `COMET_RELEASES_GCS_BUCKET` and
    `SCAFFOLD_ASHLER_COMET_LINUX_SHA256` (`.github/workflows/scaffold-sandbox-images.yml`). The
    build reads `gs://<bucket>/releases/<v>/` (`internal/scaffold/scripts/build-images.sh`).
  - Production's `harness` pool (`scaffold-runner-pool.yaml`) became production's default region on
    2026-12-04 (Platform #20900, Z7).
  - It already has what staging's lane lacks: autoscaling 2–6, Lizard runners with demand
    spares and the reaper, eviction protection, capabilities, snapshots, and the GitHub App
    environment.
- **iOS** (`Crew Staging`, `ai.ashler.crew.staging`) cut over on 2026-12-07 from `release/0.2` to
  `main`'s build 45 (`crew-zgx-ios.yml` run `47870614215`, `https://crew-zgx-edge-staging.cgoggins.workers.dev`),
  `ashler-comet-edge-staging` was deleted, and `release/0.2` was archived at `archive/crew-0.2`.
- **Staging, for comparison.** On 2026-12-02 sharp-onyx moved staging's main `harness` pool onto
  zgx, rather than promoting the one-pod `harness-zgx` lane.
  - The pool first ran `0.3.20-zgx.8`, published unchanged to
    `gs://ashler-comet-releases-staging/releases/0.3.20-zgx.8/`. It takes each later Crew before
    production does ("Crew updates since", below).
  - The pool syncs through `crew-zgx-edge-staging` (#19115).
  - `harness-zgx` was retired on 2026-12-03, at the owner's request (Platform `c41ac5b8`): its
    sessions were stopped and its Helm release uninstalled, and staging offers only `harness`. A
    send in one of the canary's chats from that lane is turned away, not woken.

## The approach: production's `harness` pool, on an Edge of its own

The shape is staging's, and it keeps what Crew 0.2's own production cutover did on 2026-11-16
(`release/0.2` `docs/production-native-cutover.md`):
- **Two origins.** The zgx runtime gets an Edge of its own.
- **Only new sessions move.** Existing sessions keep resuming on their own Edge and binary until
  they end. No session is migrated.

For zgx:
- **The Edge.** `crew-zgx-edge-production` is its own Worker, with its own Durable Objects and
  buckets, no routes, and production Scaffold's authority (`ashler-production`). Platform's
  Worker reaches it through a service binding (`CREW_ZGX_EDGE`).
- **Where its sessions run.** Production's existing `harness` pool, moved onto zgx. A second,
  hand-applied release would have to duplicate everything the pool already has.
- **An Edge per region, unlike staging.**
  - Staging swapped its one Edge, because only the owner used it.
  - Production kept its default region (E2B, Crew 0.2) on `crew.internal.ashler.com` while
    `harness` used the zgx Edge, until both regions ran zgx (Z7 on 2026-12-04, R3 on 2026-12-07).
  - A session's region never changes, so a region→Edge map is enough, as long as a region's
    runtime never changes under live sessions.
- **When new sessions move.** That happens when production's default region becomes `harness`.
  It waited on Lizard's running-sandbox limit for the shared project (about 5; boots got 429s
  on 12-02). The limit rose to 220 running vCPU on 12-04, and Platform #20900 made `harness`
  production's default that day (Z7).
- **Rollback.** The default region goes back to `default`. zgx sessions keep their Edge through
  their region until they end.

## Steps and gates

| # | Step | Who | What it touches | Gate |
| --- | --- | --- | --- | --- |
| Z0 | Production Edge config (`edge/wrangler.crew-zgx-production.jsonc`), its guard lane (`edge/scripts/crew-zgx-edge-guard.mjs production`) and its deploy (`.github/workflows/crew-zgx-edge-production.yml`) | Crew | Nothing | Done (#256) |
| Z1 | Deploy `crew-zgx-edge-production`: a `crew-zgx-edge-production-YYYYMMDD-N` tag on a `main` commit, then `comet-production`'s reviewers approve the run | Crew | A new Worker with no traffic | Done (run record) |
| Z2 | Publish a zgx Linux archive to Crew's production release bucket, as an immutable `releases/<v>/` (staging's zgx.8 was published by hand to the staging bucket) | Crew | New objects nothing reads yet | Owner approval for the bucket write |
| Z3 | The harness session image gets a Crew version input of its own. Today `scaffold-sandbox-images.yml` reads one version for both the harness image and the E2B template, so pinning zgx there would also move production's next E2B template. Production images come from `master` commits only (#18410). | Platform (sharp-onyx) | Image build inputs | Platform PR to master |
| Z4 | A region→Edge map on `master`. Generalize scaffold-staging's map: drop its staging-only gate and its native-only, preference and default-region limits, so `harness` can be the default and a saved preference. #19115's fetcher binds every origin `CREW_ZGX_EDGE` serves. | Platform (sharp-onyx, test-first) | Worker code; production keeps `default` on `crew.internal.ashler.com` | Platform PR to master; owner approval to deploy |
| Z5 | Production's `harness` pool onto zgx: a values PR to `scaffold-runner-pool.yaml` (`crewRunner.edgeUrl` is the Z1 Edge, plus its allowlist; the session image from Z2 and Z3), after draining the pool's few test sessions | Platform | The opt-in pool | Platform PR to master; owner approval |
| Z6 | Owner-only soak on `harness`, which is still opt-in | Owner, Crew | The owner's sessions only | The checks below |
| Z7 | New sessions default to `harness`. Board, Slack and web first, through a production-enabled `SCAFFOLD_CREW_SCAFFOLD_SESSIONS_REGION`, then `SCAFFOLD_REMOTE_CODE_DEFAULT_REGION=harness`. It waited on Lizard's running-sandbox limit. | Platform | Colleagues' new sessions | Done 2026-12-04 (Platform #20900, owner-approved deploy); roll back by setting the default to `default` |
| Z8 | Retire Crew 0.2's production Edges (and move remaining E2B onto Crew zgx). | Crew | 0.2's Workers | Done 2026-12-07 (R3/R5 below) |

## Run record (2026-12-02)

The owner chose "Start production now" and confirmed each step as it ran.

- **Z1.** `crew-zgx-edge-production` is live at `https://crew-zgx-edge-production.cgoggins.workers.dev`
  (`/health`: `crew-zgx-production`).
  - Deployed by run 46976637458 from `main` `9d02af430` (tag `crew-zgx-edge-production-20261202-1`), with
    the `comet-production` gate approved on the owner's instruction.
  - Its Edge code is staging's since 11-30. Crew 0.2's `crew.internal.ashler.com` wasn't touched.
- **Z2.** sharp-onyx published staging's verified `0.3.20-zgx.8` unchanged to
  `gs://ashler-comet-releases-production/releases/0.3.20-zgx.8/` (archive `fc09599c…`, version
  folder only, nothing overwritten).
- **Z3–Z5** (Platform, sharp-onyx):
  - **Image.** A production harness image from `master` carries its own Crew version (zgx.8). The
    E2B template stays Crew 0.2.
  - **Worker.** The production Worker binds `CREW_ZGX_EDGE` to the Z1 Edge, with
    `SCAFFOLD_CREW_REGION_EDGE_URLS={"harness": <Z1 Edge>}` (run 46985469555, master `43da180b`).
    The default region and `crew.internal` are unchanged.
  - **Pods.** Both production `harness` pods run `scaffold-session@9deed13a` (#19277), with
    Crew zgx.8 and the zgx production Edge.
- **Checked as the owner.** Test session `rcs_118c462bfd7aae5c8857c66a` (region `harness`):
  - `crewEdgeOrigin` is the Z1 Edge, and it was ready 13.9 s after create;
  - pause took 12.4 s, and resume was ready in 4.6 s, re-enrolled at epoch 3.

  Not yet seen: an agent's reply in crew-web. Resume the session from the web UI to see one.
- **Still to come.**
  - Z6 is the owner's soak, with the checks below.
  - Z7, the default region, waits on Lizard's running-sandbox limit.
  - Colleagues' sessions stay on E2B with Crew 0.2 until then.
  - The staging canary's Edge check (#263) refuses production sandboxes, as it should: their
    `crewEdgeOrigin` is the production Edge.

## Crew updates since

An update repeats Z2, Z3 and Z5 with the new archive:
1. Publish it unchanged to the production bucket.
2. Build a `scaffold-session` image from a `master` commit with that Crew
   (`session_comet_version`).
3. Change only `imageRef`.

Staging's `harness` pool takes the same archive first. The Edges are redeployed only when
`edge/` changed.

- **`0.3.20-zgx.12`**: Platform #20385, merged 2026-12-04 00:50Z by the Antigravity chat a99a1918.
  - The image is `1432a668`, built from master `a7c2ce89`.
  - That commit installs Antigravity 1.5.22 (Platform #20073), so sandboxes can run Antigravity
    on Agent Auth (#267).
- **2026-12-04: `0.3.20-zgx.13`**, main `87dcd58ee`. It adds #268's Antigravity input forms and
  #269's Agent Board enrollment.
  - **Archive.** `releases/0.3.20-zgx.13/` was published to both buckets at 16:03–16:04Z.
  - **Edge.** `crew-zgx-edge-production-20261204-1` on `87dcd58ee` (run 47369088085). The
    `comet-production` gate was approved on the owner's instruction. `edge/` hasn't changed since
    staging's last Edge deploy (`crew-zgx-edge-staging-20261202-1`), so staging's Edge needed none.
  - **Staging.** The pool has run it since 17:03Z (scaffold-staging `15c1860b`, image
    `d31df047…`, archive `608f8888…`).
    - It replaced an unowned perf-test image, without Antigravity, that had held staging since
      00:55Z.
    - A Claude Code sandbox answered two turns, and the Antigravity sandbox E2E passed.
  - **Production.** Image `91649612` (run 47371920926) is built from the same `a7c2ce89` as
    zgx.12, so only Crew's labels differ.
    - Platform #20752 merged at 17:14Z. Both pods were Ready on the image at 17:46Z, with no
      restarts and no errors logged.
    - The roll began four minutes after the merge, when the root app (`ashler-apps-platform`, on
      `master`) pinned `scaffold` to a newer commit.
    - Each pod pulls the image and builds its session base before it's Ready: 16 minutes for the
      first pod, 10 for the second.
  - **Desktop.** Canary `crew-zgx-canary-20261204-1` (run 47375124401) is in the feed as
    `0.3.20-zgx.20261204.1`.
- **2026-12-05: `0.3.20-zgx.14`**, main `e54137bba`. It adds #275: crew-web offers a session
  link in any Crew app's scheme (`crew://` from Platform #21101, above all), not only `comet`'s.
  The owner approved production in the Platform chat f6a67f32, which ran it.
  - **Archive.** Tag `crew-zgx-linux-0.3.20-zgx.14` (run 47527772732) built it (sha256
    `35443d09585c1d2e4b910e7c5b76bbdad95c16e2ab1f7a577b7e31144bebc0ab`). It went to the staging
    bucket, then unchanged to the production bucket, with a byte-identical manifest.
  - **Staging.** Platform's candidate (run 47529564349) had both harness pods on it by 15:11Z. A
    fresh session was ready in 7 s on zgx.14. It answered a turn, then paused, resumed and stopped.
  - **Production pool.** Image `scaffold-session@sha256:478dc52a…` (Scaffold Sandbox Images run
    47541572631, master `f157a6a2`) also carries #21128 and #21147.
    - Values PR #21229 rolled both pods from 16:50 to 17:30:23Z, with no restarts.
    - The owner's test session `rcs_ad467a83…` was ready in 10.4 s on zgx.14.
  - **Production Workers.** Since 17:33Z, run 47548330487 (master `f5d3db85`, no D1 migrations)
    has run #21114, #21189, #21193 and #21101.
    - Versions: control plane `7a1ef8e0`, then `38702b30`; Agent Auth `89435827`; Agent Auth v2
      `e49ccc2c`.
    - Rollback versions: `3c1aa382`/`293fdde8`, `8a96e9b3` and `4131703a`.
    - `SCAFFOLD_CREW_ZGX_LINK_SCHEME` is `crew`.
    - The test session then paused in 13 s, resumed in 5 s (still zgx.14) and stopped in 1.5 s.
  - **Not checked in production.** The failure wording was checked on staging only: no production
    failure was approved. No "Open in Crew" link was opened from a browser either: the pages sit
    behind IAP, and the owner chose to skip that check. Production's app opened the same link
    shape for the Codex check's session ("Second release"), and Platform's tests cover the page
    that builds it.
- **2026-12-11: `0.3.20-zgx.15`**, main `67e622554`. It adds #295: a sandbox shows the Agent Board
  messages that the desktop handed its chat ([board-routing.md](board-routing.md), "Cloud chats").
  It also carries the rest of `main` since zgx.14, most of which acts on desktops. Board routing
  itself (#286, #289) and wake on send (#284, #285) run only there.
  - **Archive.** Tag `crew-zgx-linux-0.3.20-zgx.15` (run 48680933726) built it (sha256
    `04e51918c7a2d3670156b53abf11b5476fac4315ed09e62e2e08190d709e108b`). It went to the staging
    bucket, then unchanged to the production bucket: md5, crc32c and size match.
  - **Staging.** Platform's candidate (run 48683847501, session image `98412353`) has had the
    `harness` pool on it since about 01:45Z. A fresh session was ready in about 9 s. It answered
    turns, paused, resumed on a send and stopped.
  - **Edge.** #296 (`bd1658c92`) lets a resumed sandbox write its chat's status row
    ([zgx-thin-port.md](zgx-thin-port.md), "Scaffold sandboxes"). It's been on staging since
    `crew-zgx-edge-staging-20261211-1` (run 48703273953).
    - On the owner's approval, production's Edge has run it since
      `crew-zgx-edge-production-20261211-1` (run 48707412282, version `4fd57b64`, 03:41Z).
    - That deploy also brought #290's removal of the Edge's GCS feed reader. Production's
      manifest and archive still answered afterwards.
  - **Production pool**, on the owner's approval with auto-merge (2026-12-11):
    - **Image.** `scaffold-session@sha256:6f992114…` (Scaffold Sandbox Images run 48714022310,
      `master` `59ef344c`). Its labels differ from zgx.14's `582b4aba` only in Crew's version and
      sha256.
    - **Two failed attempts came first.**
      - Platform's CI sign-in to Google Cloud now refuses a dispatch from a personal branch
        (run 48708056462), so builds run on `master`'s tip.
      - The first `master` build (run 48709833693, `dc717824`) failed because Platform #23315 and
        #23317 had left the action catalog stale. The build regenerates the catalog, so the image's
        reset to its source commit couldn't find the committed blobs. Platform #23340 regenerated
        it.
    - **Values PR.** Platform #23349 (merge `e3d25344`, 04:56:50Z) changed `imageRef`,
      `sourceRevision` and the comment. Pod 1 rolled by 05:19:45Z and pod 0 by 05:43:14Z, with no
      restarts, and Argo read Synced and Healthy.
      - Of the resident sessions, 7 were adopted.
      - A colleague's session wasn't adopted: its save was cut at shutdown, and the reopen got
        409, as in the 2026-12-04 roll.
    - **Test session.** A first try with Claude Code on `claude-opus-5-5` failed at once: none of
      the owner's Claude accounts had Opus usage left. The second, `rcs_aec8ffc9…` (OMP,
      `openai-codex/gpt-5.6-terra`):
      - was ready about 10 s after it was made, and answered a turn;
      - paused in about 8 s;
      - resumed on a send in about 7 s (epoch 3), and its status row passed to the resumed host
        (#296);
      - reported `0.3.20-zgx.15` with the archive's sha256 in `.scaffold/crew/runtime-ready`;
      - stopped at once.

## The desktop app

*Added 2026-12-04, at the owner's request: main's zgx app as production's Crew.app, on
production Scaffold.*

It is a third flavour of the same build (`crates/cli/src/crew.rs`, `CREW_FLAVOR`):

| | Crew zgx Canary | Crew (production) |
| --- | --- | --- |
| Bundle | `Crew zgx Canary.app`, `ai.ashler.crew.zgx-canary` | `Crew.app`, `ai.ashler.crew.zgx-production` |
| Data dir, IPC port | `~/.crew-zgx-canary`, 27959 | `~/.crew-zgx-production`, 27962 |
| Links | `crew-zgx-canary://` | `crew://` |
| Authority | its `crew-runtime.json` (staging's) | production Scaffold's, built in |
| Feed | `crew-zgx-staging-releases`, through `comet-staging` | `crew-zgx-production-releases`, through `comet-production` |

- **Authority.** Production's is `scaffold.internal.ashler.com`, project and deployment
  `ashler-production`, Edge `crew-zgx-edge-production`, sandboxes in `harness`. It needs no
  `crew-runtime.json`: without one, the engine and the app use the built-in authority, which is
  never written to disk. A file in the data dir still wins, checked as before. Production and the
  other flavours refuse each other's data dirs and ports.
- **Releasing.** Tag `crew-zgx-production-YYYYMMDD-N`, newer than production's last, on a commit
  that a `crew-zgx-canary-*` tag already names. `crew-zgx-canary.yml` builds it as production's
  and refuses a commit no canary shipped. Its publish job waits for `comet-production`'s
  reviewers. Installed apps find the release on `crew-zgx-edge-production`'s `/api/releases`
  within the hour and install it on quit.
- **Installing.** Crew 0.2's app was also `/Applications/Crew.app` (`ai.ashler.comet`, `~/.crew`,
  port 27958). Move it aside first, because `ditto` would merge the two bundles. Nothing reads
  `~/.crew`. Importing its chats once, as the canary did from Crew Staging, is the owner's call.
  Open the app from Finder or the Dock. `open` in a shell hands the app that shell's environment,
  and an agent's shell has another Crew's `HOME` and data dir, which the app refuses: it starts
  no engine.
- **Links.** The zgx app opens a Scaffold session's link in its own scheme:
  `crew://scaffold/<project>/<deployment>/<session>/<sandbox>`, or a Crew session's
  `crew://session/<project>/<session uuid>`. The engine finds the session's chat
  (`ResolveCrewSessionLink`), and the app opens it (`apps/zgx/src/links.rs`). Platform #21101,
  in production since 2026-12-05, links each session in the scheme of its Edge's Crew. A session
  on `SCAFFOLD_CREW_ZGX_EDGE_URL` (the `harness` pool, and since 2026-12-07 E2B `default` via Platform #21867) gets `SCAFFOLD_CREW_ZGX_LINK_SCHEME`,
  `crew`, on every surface, including crew-web's `api/native-open`. `Crew 0.2.app` stayed installed as
  `/Applications/Crew 0.2.app` for `comet://` links until E2B cut over on 2026-12-07, then moved to
  Trash. A harness sandbox's
  crew-web offers `crew://` links from `0.3.20-zgx.14` (#275). Before that it refused any scheme
  but `comet`'s.
  - The session list builds the link from the session's `cometRuntimeProfile`:
    `crew://scaffold/<project>/<deployment>/<profile.sessionId>/<sandbox>`. The engine accepts it
    when `profile.sessionId` is a lowercase UUID (`is_cloud_session_id`), as a Crew chat's id is.
- **Cloud with no project.** A Cloud chat runs in a Scaffold sandbox, which clones
  `Ashler-AI/ashler-platform` whichever project is picked. When that is the only repository Cloud
  can open, "Work in" offers Cloud even with no project: the project row names the repository,
  and the chat is made with none. A new user needs no setup. Before this, Cloud showed only beside
  a project whose GitHub repository Cloud can open. The owner's Mac got `~/ashler-platform` as a
  project on 2026-12-05.
- **Cache header.** Production's manifest is served uncached (`private, no-store`) since
  `crew-zgx-edge-production-20261210-1` (2026-12-10). Before that it was marked
  `private, immutable`, which the updater's client ignores.

### First release (2026-12-04)

The owner chose "Release it" and "Replace 0.2", and approved the publish gate.

- **Build.** `crew-zgx-production-20261204-1` on `main` `473b78b77` (#272), which canary
  `crew-zgx-canary-20261204-2` (run 47429707674) shipped first. Run 47435155829 built, signed and
  notarized `Crew.app`: `ai.ashler.crew.zgx-production`, `crew://`, `CrewSourceCommit` 473b78b77.
- **Publish.** `0.3.20-zgx.20261204.1` went to `crew-zgx-production-releases` at 22:54Z, then
  production's manifest, after `comet-production`'s gate was approved on the owner's instruction.
  `comet-production`'s Cloudflare token can write that bucket.
- **The owner's Mac.** Crew 0.2 was idle. It quit and moved to `/Applications/Crew 0.2.app`, and
  production's `Crew.app` took its place. Its engine serves 27962 from `~/.crew-zgx-production`,
  and `zeron status` names production's Edge and Scaffold (project `ashler-production`). It is
  signed out until the owner signs in. No chats were imported.
- **Computer use.** cua-driver's MCP server (`cua-driver mcp`) took the place of Crew 0.2's
  `Crew Engine mcp --computer-use` in the canary's MCP list and in the owner's Claude Code, Codex
  and Antigravity configs (each backed up beside it). Production's own list takes it once the
  owner has signed in: a signed-out engine keeps its servers in its local profile, which signing
  in leaves behind.

### Scaffold from production Crew (2026-12-05)

*The owner asked whether Scaffold works with production's zgx app. Platform's side was checked
by the Platform chat f6a67f32.*

- **It works.** Signed in, the app offers Cloud, in region `harness`. "Work in" hid Cloud only
  because Cloud then needed a project ("Cloud with no project", #274). The checks ran the
  composer's own calls over the engine's IPC, with the owner's approval.
  - **Codex.** Chat `42c96622`, sandbox `rcs_3f38e4bafbd8…`: its host attached 7.9 s after the
    create, and the agent answered in 17.7 s. Platform read a clean launch. Then the sandbox was
    stopped and the chat archived.
  - **Claude.** Chat `851d3b3c`, sandbox `rcs_30008d1a…`: `failed` at launch. Neither of
    production's shared Claude accounts could serve. One needs signing in again, and the other
    was at its weekly limit until 2026-12-08. So Agent Auth's broker answered
    `omp_inference_route_exhausted` (429), and the Worker failed the launch without recording
    why. The chat said only "Its sandbox failed."
- **Why a launch failed.** Platform #21114 (in production since 2026-12-05 17:33Z) records a failed
  start or resume on its session as `lifecycleError`: `action`, `lifecycleEpoch`, `phase`
  (`setup` or `provider_request`), a snake_case `code`, an optional `statusCode`, a fixed
  `message` and `occurredAt`. A failed launch leaves the session `failed`. A failed resume leaves
  it `paused`, and the next lifecycle clears it.
  - Platform words `message` itself, as one sentence from a fixed set (#21189, merged
    2026-12-05; #21193 words the case where the account service can't be reached). Raw host text
    stays in the session's events. For example: "No connected Claude account has claude-opus-5-5
    usage left".
  - The engine shows that sentence as is (`crew_scaffold.rs` `lifecycle_failure`) and maps no
    codes. The code only decides what the chat suggests next. When the accounts are spent, a new
    chat on the same model would fail too, so it says "Start a new chat once a usage limit
    resets, or with another model." (#276).
  - A paused session's failed resume isn't shown yet.
- **Turns weren't reported.** A harness sandbox didn't tell Scaffold when Crew's agent was
  working: the harness `supervisorEnv` had no activity token. So Scaffold's idle timer could pause
  a session mid-turn.
  - Platform #21128 reports Crew's activity from harness sessions, and #21147 refuses a harness
    pause while a Crew turn runs (409 `agent_turn_running`). Both were verified on staging, and
    reached production with the harness pool's zgx.14 image (#21229, 17:30Z).
  - The desktop needs no change. Its Cloud UI never pauses a sandbox, and the engine settles a
    refused pause as rejected (`ScaffoldError::is_rejection`), so the idle timer decides later.
- **`zeron mcp`.** Run by hand, as an MCP client's config runs it, production's `zeron mcp`
  before #274 dialed Zeron's port 27654, not its own 27962, and ignored `--ipc-port`. Set
  `ZERON_IPC_PORT` and `ZERON_DATA_DIR` for an older build. Its own agents were unaffected: the
  engine passes them its port.
- **Links.** Production's engine resolved both `crew://` shapes of the Codex check's link to its
  chat (`ResolveCrewSessionLink`, read-only for a known chat).

### Second release (2026-12-05)

The owner chose "Release on these checks", which approved the publish gate.

- **Build.** `crew-zgx-production-20261205-1` on `main` `452fbfcca` (#274, "Cloud with no
  project"). Canary `crew-zgx-canary-20261205-1` (run 47487312927) shipped it first, and the
  relaunched canary started cleanly. Staging offers Cloud with exactly one repository, which is
  the case where #274 offers Cloud with no project. Run 47527214148 built, signed and notarized
  `Crew.app` (`CrewSourceCommit` 452fbfcca).
- **Publish.** `0.3.20-zgx.20261205.1` (sha256 `a73db703…`) went to
  `crew-zgx-production-releases` at 14:31Z, replacing `0.3.20-zgx.20261204.1` in production's
  manifest, after `comet-production`'s gate was approved on the owner's instruction.
- **The owner's Mac.** No chat was running. The app was quit and reopened twice: the first launch
  staged the update within 6 s, and the second quit installed it. The engine moved to the new
  bundle on its own, as an idle engine does.
- **Links.** The Codex check's `crew://scaffold/ashler-production/ashler-production/<session>/<sandbox>`
  link was opened in the background. It took the app straight to the archived chat and its
  transcript, and the stopped sandbox stayed stopped. Production Scaffold sends no such links
  until Platform #21101.
- **Not in it.** #276 (what a chat whose shared accounts are spent suggests next) merged after
  `452fbfcca`. The third release carries it.

### Third release (2026-12-05)

The owner chose "Release it": #276, without relaunching the canary.

- **Build.** `crew-zgx-production-20261205-2` on `main` `1939eed99` (#276 and #277's docs). Canary
  `crew-zgx-canary-20261205-2` (run 47531638782) shipped it first. #276 changes only the engine,
  and the canary's engine still ran 2026-12-02's build: it restarts only once no chat is running.
  So relaunching the canary app wouldn't have exercised it. Run 47543621872 built, signed and
  notarized `Crew.app` (`CrewSourceCommit` 1939eed99).
- **Publish.** `0.3.20-zgx.20261205.2` (sha256 `2e3c1a23…`) went to
  `crew-zgx-production-releases` at 17:13Z, after `comet-production`'s gate was approved on the
  owner's instruction.
- **The owner's Mac.** No chat was running. Two relaunches again: the first staged the update
  within 7 s, and the second installed it. The engine moved to the new bundle within seconds,
  still signed in to `ashler-production`.
- **What it changes.** A failed Cloud chat's words now end with the way on (#276), after
  Platform's reason. Production Scaffold records that reason since 17:33Z (#21114, #21189).
  Before then, a failed launch read "Its sandbox failed. Start a new chat to try again."
- **Platform's side.** The owner approved Platform's production rollout the same day: zgx.14 on
  the `harness` pool, then one Workers deploy of #21114, #21189, #21193 and #21101. It was done
  by 17:33Z ("Crew updates since", `0.3.20-zgx.14`).

### Release of 2026-12-10

The owner chose "Tag a production release" for wake on send, then asked for the gate to be
approved for them.

- **Build.** `crew-zgx-production-20261210-1` on `main` `23c89ec79` (#285). Canary
  `crew-zgx-canary-20261210-1` (run 48618634501) shipped that commit first. `main`'s tip already
  had #286–#288, which no canary had shipped, so the tag couldn't go there. Run 48627846406 built,
  signed and notarized `Crew.app` (`CrewSourceCommit` 23c89ec79).
- **Queue.** Production runs share one concurrency group. `crew-zgx-production-20261207-3`
  (run 47890605429, `b720beab9`, #283) had waited at the gate since 2026-12-07, so the new run
  stayed pending behind it. Its commit is an ancestor of `23c89ec79`. It was cancelled on the
  owner's instruction.
- **Publish.** `0.3.20-zgx.20261210.1` (sha256 `0ef22660…`) went to
  `crew-zgx-production-releases` at 20:43Z, after `comet-production`'s gate was approved on the
  owner's instruction. It replaced `0.3.20-zgx.20261207.1` (`crew-zgx-production-20261207-1`,
  run 47763743099, `47a617f04`) in production's manifest.
- **What it changes** since `0.3.20-zgx.20261207.1`:
  - #281 retires Crew 0.2's workflows, import tools, compat store and docs.
  - #282 clears stale model options and ignores a cross-provider `crewAccountId`.
  - #283 keeps chat creation tools available in Antigravity.
  - #284 and #285 make a message sent to a chat on a stopped Boat devbox wake the box
    ([crew-devboxes.md](crew-devboxes.md), "Wake on send").
- **Not checked live.** Wake on send hasn't run outside its tests yet:
  - The owner's devboxes run only the canary's channel.
  - The canary's engine still ran `0.3.20-zgx.20261207.3`: it restarts only once no chat is
    running, and the owner chose to restart it later.
  - The owner's `Crew.app` finds the release within the hour and installs it on quit.

### Second release of 2026-12-10: Board routing

The owner approved production for Board routing once its staging and canary checks passed, and then
production's `Crew.app` from the canary's commit ([board-routing.md](board-routing.md), "Rollout").

- **Edge.** `crew-zgx-edge-production-20261210-1` on `main` `4b5ef5635` (#289), run 48652473495, live
  at 21:34Z as version `bc34cf0b`. The `comet-production` gate was approved on the owner's
  instruction.
  - It's the commit staging's Edge and the canary run. `main`'s tip also had #290, whose Edge change
    (removing the GCS feed reader) no Edge had run.
  - The deploy also made production's manifest uncached (#272).
  - `TYPESAFE_API_KEY` came next, from Infisical `production` `/services/gantry` (version
    `12de6f40`).
- **Build.** `crew-zgx-production-20261210-2` on `4b5ef5635`, which canary
  `crew-zgx-canary-20261210-2` (run 48634391370) shipped first. Run 48652473745 built, signed and
  notarized `Crew.app`.
- **Publish.** `0.3.20-zgx.20261210.2` (sha256 `32ddf8a8…`) went to `crew-zgx-production-releases`
  at 22:18Z, after `comet-production`'s gate was approved on the owner's instruction. It replaced
  `0.3.20-zgx.20261210.1` in production's manifest.
- **What it changes** since `0.3.20-zgx.20261210.1`: #286 and #289 send each Agent Board message only
  to the chats it's about.
- **On the owner's Mac**, at the owner's request to set routing up there too:
  - The app's 22:50Z update check staged the release, and a relaunch at 22:53Z installed it.
  - The engine stayed on `0.3.20-zgx.20261207.1`. The app restarts the engine it started only while
    no chat is working, and it counted Cloud chats too, which run on their own machines. This change
    makes it count only the Mac's own chats (`apps/zgx/ui/screens/engine/update.luau`).
  - "Restart to update"'s own call (`StopEngine`) moved the engine at 22:57Z, with nothing running
    on the Mac.
- **Agent Board was on** there all along, signed in through `gcloud`, which corrects an earlier note.
  It had written no state only because no chat on the Mac had run a turn.
  - The new engine decided the 28 unread in four seconds: the 19 more than a day old stayed on the
    Board, and 9 went to no chat, with no call.
  - Every open chat in production's Crew is a Cloud chat, and routing reaches only the desktop's own
    ([board-routing.md](board-routing.md), "Not yet").
- **The canary.** Its engine moved to `0.3.20-zgx.20261210.2` at 21:27Z, when the owner restarted it.
  So wake on send (the release above) can now be checked live there.

### Release of 2026-12-11: Board messages for Cloud chats

On 2026-12-11 the owner approved production for #295, after a canary check
([board-routing.md](board-routing.md), "Rollout"). The same approval covered the Edge (#296) and the
`harness` pool's zgx.15 ("Crew updates since", `0.3.20-zgx.15`).

- **Canary check.** The owner restarted the canary onto `0.3.20-zgx.20261211.1` (`67e622554`). Its
  engine came up at about 03:58Z with Agent Board ready, and it re-routed none of the 28 unread
  messages it had already decided. It logged no Board warnings.
- **Build.** `crew-zgx-production-20261211-1` on `67e622554`, the canary's commit. Run 48710060500
  built, signed and notarized `Crew.app` by 04:45:55Z.
- **Publish.** `0.3.20-zgx.20261211.1` replaced `0.3.20-zgx.20261210.2` in production's manifest at
  04:47Z, after `comet-production`'s gate was approved on the owner's instruction.
- **What it changes** since `0.3.20-zgx.20261210.2`:
  - #295 makes the person's Cloud chats routing candidates and hands their messages over in the
    chat's doc.
  - #294 lets the app restart its engine when only other devices' chats are working.
  - #290 deletes Crew 0.2's last leftovers.
- **On the owner's Mac:**
  - The app's update check staged the release at 05:22Z, and a relaunch at 05:22:26Z installed it.
  - The engine moved with the app at 05:22:33Z, as #294 intends: every open chat there is a Cloud
    chat.
  - Agent Board came up ready, with 29 unread. The old engine had decided all of them, the last
    (#205, at 04:19Z) to no chat, since Cloud chats weren't candidates yet. A decided message isn't
    scored again, so the first hand-off waits for the next message about one of them.

### Release of 2026-12-13 with Codex Persistent

All five tags name `7e5970354` (#299). Both desktop feeds replaced `0.3.20-zgx.20261211.1`
with `0.3.31-zgx.20261213.1`. The desktop offers Persistent for Codex models that advertise
it, including GPT-6.3-Astra. Crew uses the desktop engine's catalog for Cloud chats.
Running a Persistent turn in a sandbox also requires an updated host.

| Tag | Run | Result (UTC) |
| --- | --- | --- |
| `crew-zgx-edge-staging-20261213-1` | [49132988374](https://github.com/Ashler-AI/comet/actions/runs/49132988374) | Worker `70c5c4ee-9a6a-4dd6-beb0-a36bacdd7fb8` at 16:17 |
| `crew-zgx-edge-production-20261213-1` | [49133155021](https://github.com/Ashler-AI/comet/actions/runs/49133155021) | Worker `a3f67983-d1de-42be-9155-35e9fc4a3e01` at 16:20 |
| `crew-zgx-linux-0.3.31-zgx.1` | [49132988561](https://github.com/Ashler-AI/comet/actions/runs/49132988561) | Archive verified. This release did not roll out to the live Scaffold pools. |
| `crew-zgx-canary-20261213-1` | [49132988225](https://github.com/Ashler-AI/comet/actions/runs/49132988225) | Canary feed published at 17:04 |
| `crew-zgx-production-20261213-1` | [49133155138](https://github.com/Ashler-AI/comet/actions/runs/49133155138) | Production feed published at 17:11 |

Both Edge health checks reported the expected Scaffold environment. Anonymous requests to
the manifests returned 401. Each publisher read back its new manifest. The downloaded apps
matched the release commit and passed signature, Gatekeeper and stapled ticket checks.

| Archive | SHA-256 |
| --- | --- |
| Canary app | `8ed70d09c2efe2bb46089c6c23421b28ef5611c2e3c5546b69e6663d60b38cfb` |
| Production app | `42e4344d3e7789372b369e37fe8ab343e52416c240935fcddfd77c111150cb08` |
| Linux `0.3.31-zgx.1` | `775e001e05e2c738df501ffc4e604e4ed6f3f6f809372d6c562096cec9b99f48` |

## Retiring Crew 0.2

*Added 2026-12-04, at the owner's request to get rid of the code that isn't zgx; completed
2026-12-07, except for what R1–R6 missed, found on 2026-12-10: Crew Canary 0.2's own backend (R7,
deleted that day), Platform's code for Crew 0.2's staging migration (R8), and comet's own last 0.2
code and branches (R9).*

`main` has none of Crew 0.2's code. Its code now lives solely at annotated tag `archive/crew-0.2`
(`042946f19e8825cb9f23c8ffd8416945ae514973`); `release/0.2` and `main`'s three refusing workflow
placeholders (`release.yml`, `deploy.yml`, `testflight.yml`) were removed once nothing ran what they
built:

| # | What ran Crew 0.2 | Retired by | Gate |
| --- | --- | --- | --- |
| R1 | Production's Crew.app 0.2.160 on the owner's Mac. The canary's agents also started its `Crew Engine mcp --computer-use`, a local MCP server the owner added. | Production's zgx Crew.app ("The desktop app"), and cua-driver's MCP server for computer use | Done 2026-12-04 ("First release"). |
| R2 | Crew Staging.app (0.2.160) and Crew Canary.app (0.2.138) on the Mac, and the devboxes' Crew Staging engines (`crew-devbox-staging.service`) | Their chats are in the canary since 2026-12-02. Remove the apps, and stop and disable the devbox units while idle. Keep `~/.crew-staging`: the canary's imported chats work in its worktrees. | Done 2026-12-04: the apps and their older 0.1 and 0.2 copies are in the Trash (named `… (retired 2026-12-04)`), and both devboxes' units are stopped and disabled. On 2026-12-10 the Mac's two LaunchAgents that still called Crew Staging were unloaded and set aside in `~/.local/share/crew-retired-launchagents/2026-12-10` (`ai.crew.compliance-status.4d77005f`, failing every 30 minutes since the app went, and the unloaded `com.ashler.crew.monitor.bb6e58cc.bf5280dd`). |
| R3 | Colleagues' production sessions on E2B (Crew 0.2.152 from `chat2`), the default region until Z7 | Z7 moved new sessions to `harness` on 2026-12-04. On 2026-12-07 the owner approved cutting off 0.2 E2B early and moving E2B (`default`) onto Crew zgx (`0.3.20-zgx.14` + `crew-zgx-edge-production`). | Done 2026-12-07: Platform PR #21867 (`d21537a533cd`), `scaffold-sandbox-images.yml` run `47875816421` (template `scaffold-ashler-platform-e2b-6590-a832fab37a1f`, Argo `8183c54d1d7b`, rolled out `17:51:35Z`); stopped all 84 live pre-cutover 0.2 E2B sessions (`81` paused, `3` ready; `1` already-stopped `2026-09-01` non-Crew session had stale D1 status). |
| R4 | iOS: TestFlight's Crew Staging mobile builds are 0.2's, on Crew 0.2's staging Edge | Cut over to `main`'s 0.3 port (`crew-zgx-ios.yml`, hitting `crew-zgx-edge-staging`) | Done 2026-12-07: uploaded `Crew Staging` (`ai.ashler.crew.staging`) build 45 to TestFlight (`crew-zgx-ios.yml` run `47870614215` on `47a617f04`, IPA sha256 `d18f09ba13566b6cdce53cd2a1f0464fb4cf0b7968acc2a3e8d05b71615b3b2d`, `CrewEdgeOrigin` `https://crew-zgx-edge-staging.cgoggins.workers.dev`). |
| R5 | Crew 0.2's Edges: `comet-staging.internal.ashler.com`, `crew.internal.ashler.com` and the legacy `comet.internal.ashler.com`, plus Platform's E2B 0.2 inputs and local `Crew 0.2.app` | Delete each Worker after its cutover completes; bump Platform's Crew variables to `0.3.20-zgx.14`; move `Crew 0.2.app` to Trash. | Done 2026-12-07: deleted `ashler-comet-edge-staging` after build 45 upload, then deleted `ashler-crew-edge-production` and `ashler-comet-edge-production` after E2B cutover and stopping all 84 live pre-cutover sessions; updated Platform repo and `staging` env variables `SCAFFOLD_ASHLER_COMET_VERSION=0.3.20-zgx.14` (`35443d09…`); moved `/Applications/Crew 0.2.app` to Trash (`Crew 0.2 (retired 2026-12-07).app`). The deleted Edges' R2 buckets outlived them until R7. |
| R6 | `release/0.2`, `main`'s refusing workflows, 0.2 profile import / store compat code, 0.2 migration docs, and stale 0.2 PRs | Tag the branch's head, delete the branch and workflows, remove remaining 0.2-only code/docs, and close open 0.2 PRs (`#1`, `#110`, `#114`, `#125`, `#143`, `#150`) | Done 2026-12-07: tagged `release/0.2` head (`042946f19`) as `archive/crew-0.2` and deleted `release/0.2`; removed `.github/workflows/{release,deploy,testflight}.yml`, `scripts/crew/import-crew-profile*`, RPC/engine Crew 0.2 import paths, `crew_store.rs`, `crew_import_rehearsal.rs`, `crew_profile_probe.rs`, and `docs/crew/zgx-{migration-evaluation,upgrade-plan}.md`; closed PRs `#1`, `#110`, `#114`, `#125`, `#143`, `#150`. |
| R7 | Crew Canary 0.2's own backend, still deployed after its app went (R2) though idle (the newest of its 29 sessions was from 2026-11-02, none running): Helm releases `scaffold-upstream-canary` and `scaffold-crew-runner-canary` in `scaffold-staging` (3 pods, the runner's 200 GiB PVC `data-scaffold-crew-runner-canary-0`), namespace `scaffold-upstream-canary`, Workers `crew-upstream-canary`, `scaffold-control-plane-upstream-canary`, `scaffold-agent-auth-upstream-canary` and `scaffold-agent-auth-v2-upstream-canary`, D1 `scaffold-upstream-canary-{metadata,agent-auth}`, R2 `crew-upstream-canary-{blobs,releases}`; and R5's Edges' buckets `ashler-comet-{production,staging}-blobs` | The owner chose on 2026-12-10 to retire the compute and delete all of its data. | Done 2026-12-10: `helm uninstall --keep-history` of both releases; deleted the PVC (its GCE disk now 404s), the lane's three secrets in `scaffold-staging` (`crew-upstream-canary-{edge,runtime,worker-secrets}`), the namespace, the four Workers and the two D1 databases; emptied and deleted the four buckets (`crew-upstream-canary-blobs` 1,153 objects / 290 MB, `-releases` empty, `ashler-comet-production-blobs` 3,950 / 24.9 MB, `ashler-comet-staging-blobs` 5,636 / 1.89 GB). The lane's `/health` URLs answer 404; both zgx Edges and staging's Scaffold pods stayed healthy. Left: its E2B template. |
| R8 | Platform's machinery for moving staging's Crew 0.2 sessions off `comet-staging.internal.ashler.com`, dead since R5 deleted that Edge: the control plane's migration routes, admission and terminal readback, the E2B provider's migration runtime and ingress fencing, the Edge bridge's activation-proof listener, `SCAFFOLD_CREW_MIGRATION_FENCING` in the chart, `SCAFFOLD_CREW_SESSION_CREATION_FROZEN` in `deploy-worker.sh`, and crew-web's fallback to 0.2's link schemes (`nativeOpenSchemes`) | Platform PR #23120 (`czhen/retire-crew-migration`, +187/−4,579). Production, where fencing was off, behaves as before: both control-plane Workers set both link-scheme variables, so the fallback never ran. The Durable Objects' migration data stays as inert data, and the ingress claim/release and `original-epoch-history` routes stay as no-ops. | Merged 2026-12-10 18:50Z (`a365f7fa3a5c`). Its chart change reached production by 19:00Z, because `ashler-apps-platform` pins production's `scaffold` app to `master`: the provider's pods are Ready on the same image, without `SCAFFOLD_CREW_MIGRATION_FENCING`. The Worker and the provider and edge-bridge images take it with their next deploys. The `scaffold-staging` lane has kept its own copy of the migration code since it split from `master` on 2026-11-24, so it needs reconciling first. |
| R9 | Comet's last pieces of 0.2: the guards' refusals of 0.2's ports (27954–27958) and Edges (`OTHER_EDGES`), which no longer exist; the `crew-upstream-canary` and `crew-staging` link schemes in the engine's, client's and web page's parsers; the Edge release feed's fallback to 0.2's GCS bucket (`COMET_RELEASES_GCS_BUCKET`, `GCP_RELEASE_SERVICE_ACCOUNT_*`); tests and docs still written in 0.2's names; 237 branches from 0.2's era on origin (their tips have no `apps/zgx`); and 0.2's canary in Platform's `devbox` and `grokbot-crew-setup` skills | Delete the code; tag every branch tip, then delete the branches; fix the skills. Kept, because they still guard or serve something: the refusal of other installs' data folders (`~/.crew` and `~/.crew-staging` are still on the Mac), the `comet` and `comet-staging` schemes (the iOS app's links, and those Crew 0.2's apps made), `marker_crew_uploads` (the canary's imported chats), and the Edge's `/install.sh` and `LEGACY_LANES` answers. | Done 2026-12-10: comet #290 (`45fc8bc3d`); annotated tag `archive/crew-0.2-branches` (`69f278efc`) on an empty-tree commit (`c73b23f9b`) whose 233 parents are the branches' tips, its message listing all 237 names and how to bring one back (`git push origin <sha>:refs/heads/<name>`); then deleted the branches. All but nine were the agents'; five, from July–August, were a colleague's (Wing), and one was the retired `cursor-sdk-update` workflow's. Platform PR #23149 (skills only, Greptile 5/5) merged at 19:47Z (`44977e242e46`). The devboxes had nothing left: `bx_vc229sxz` and `bx_uy93v6ps` run only `crew-devbox-zgx-canary` and `crew-devbox-disk-reclaim`. |

## The checks at Z6, on production

- Create a session from the web UI, from Slack and from Board. Each becomes ready and answers,
  and its crew-web view streams.
- A routed lint or typecheck reaches a Lizard box.
- Pause and resume one, including across a harness pod roll. Its paused view reads the Edge's
  tail.
- One Board task finishes on its first attempt.
- *(Historical, pre-cutover)* A Crew 0.2 session on E2B resumed on `crew.internal.ashler.com` until
  R3/R5 retired E2B 0.2 on 2026-12-07.
- If a session stays `starting`, read its runner's logs on the harness pod, as on staging
  (zgx-thin-port.md, "Scaffold sandboxes").

## Not in this plan

- **iOS in production.** `Crew Staging` TestFlight moved to `main` on 2026-12-07 (R4); production
  iOS remains out of scope.
- **Crew's production Edge in place.** Replaced by `crew-zgx-edge-production`.
