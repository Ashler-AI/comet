# Crew on zgx in production

*Plan, 2026-12-02. `main` is Crew on zgx since that day (#255). The owner's direction was to
plan production, build the parts that touch nothing in production, and wait for their approval
before each production deploy. The Platform facts below were read from ashler-platform `master`
`e6f6ee9` and `scaffold-staging` `15d7fb8`.*

## Where production is

- **Desktop: only the owner.** The owner runs Crew zgx Canary, and production Crew.app 0.2.148
  sits idle. Nothing here needs a production desktop build.
- **Scaffold: colleagues, daily.**
  - Production sandboxes are E2B, running Crew 0.2.152 from the `chat2` template.
  - The template is built from three GitHub variables in Platform's `staging` environment:
    `SCAFFOLD_ASHLER_COMET_VERSION`, `COMET_RELEASES_GCS_BUCKET` and
    `SCAFFOLD_ASHLER_COMET_LINUX_SHA256` (`.github/workflows/scaffold-sandbox-images.yml`). The
    build reads `gs://<bucket>/releases/<v>/` (`internal/scaffold/scripts/build-images.sh`) and
    accepts a `-zgx.n` version.
  - The sandboxes sync through Crew 0.2's production Edge (`ashler-crew-edge-production`,
    `crew.internal.ashler.com`) and are viewed in the archive's own crew-web.
  - A production harness tier exists (2–6 pods, `scaffold-runner-pool.yaml`), but only sessions
    that ask for the `harness` region use it.
- **iOS** (Crew Staging mobile) and Crew's Edges are Crew 0.2, built from `release/0.2`.

## The approach: a second generation beside 0.2

This repeats how Crew 0.2 went native in production on 2026-11-16 (`release/0.2`
`docs/production-native-cutover.md`):
- **Two origins.** The new runtime gets an Edge of its own, on a separate origin.
- **Only new sessions move.** New sessions go to the new generation. Existing ones keep
  resuming on their own Edge and binary until they end. No session is migrated.

For zgx:
- **The Edge.** `crew-zgx-edge-production` is its own Worker, with its own Durable Objects and
  buckets, no routes, and production Scaffold's authority (`ashler-production`). Platform's
  Worker reaches it through a service binding, as staging's does (`CREW_ZGX_EDGE`).
- **Where its sessions run.** A production `harness-zgx` region, as staging's lane has run
  since 2026-11-28 (Board, Slack and web sessions, 10 of 10 alert rounds done on its first day).
- **The alternative: E2B.** Running zgx on production E2B would need:
  - the archive published to the production bucket;
  - a second provider deployment, because the provider runs one template
    (`SCAFFOLD_PROVIDER_REGION`).

  zgx has never run on E2B, so this plan takes the harness region.
- **Rollback.** New sessions go back to the default region. zgx sessions made meanwhile keep
  their Edge until they end.

## Steps and gates

| # | Step | What it touches | Gate |
| --- | --- | --- | --- |
| Z0 | Production Edge config (`edge/wrangler.crew-zgx-production.jsonc`), its guard lane (`edge/scripts/crew-zgx-edge-guard.mjs production`) and its deploy (`.github/workflows/crew-zgx-edge-production.yml`) | Nothing | Done in this change |
| Z1 | Deploy `crew-zgx-edge-production`: push a `crew-zgx-edge-production-YYYYMMDD-N` tag on a `main` commit; `comet-production`'s reviewers approve the run | A new Worker with no traffic | Owner approval |
| Z2 | Publish the zgx Linux archive as an immutable production candidate, `releases/<v>/` in Crew's production release bucket, as 0.2's `release.yml` does. Today `crew-zgx-linux.yml` only keeps it as a run artifact. | New objects; nothing reads them yet | Owner approval for the bucket write |
| Z3 | A production zgx session image, built from the Z2 archive. Staging's overlay image says it's never a production base. | A new image | Platform PR to master |
| Z4 | Platform Worker. A region→Edge map for production; master's single `SCAFFOLD_CREW_ZGX_EDGE_URL` (#19115) and scaffold-staging's region map are different designs to reconcile, and scaffold-staging's map only works when `SCAFFOLD_ENV` is staging. The production `CREW_ZGX_EDGE` binding. `harness-zgx` in `SCAFFOLD_SANDBOX_PROVIDER_REGIONS` and `SCAFFOLD_REMOTE_CODE_REGIONS`. The default region is unchanged. | Worker code and configuration; no routing moves | Platform PRs to master; owner approval to deploy |
| Z5 | A production `harness-zgx` Helm release: production scope, path prefix, `crewRunner.edgeUrl` = the Z1 Edge, its allowlist, and its own pods | New pods with no sessions | Owner approval |
| Z6 | Owner-only soak: sessions that ask for `harness-zgx` | The owner's sessions only | Checks below |
| Z7 | New sessions default to `harness-zgx`: Scaffold's own (Board, Slack, web) first, as staging did with `SCAFFOLD_CREW_SCAFFOLD_SESSIONS_REGION`, at a quiet time | Colleagues' new sessions | Owner approval; roll back by unsetting it |
| Z8 | Retire Crew 0.2's production Edge after the last 0.2 session ends; decide iOS (below) | 0.2's Worker | Owner approval |

Z0 is the only step built so far. Z2's publish workflow can be built next without running it.

## The checks at Z6, on production

- Create a session from the web UI, from Slack and from Board. Each becomes ready and answers,
  and its crew-web view streams.
- Pause and resume one; its paused view reads the Edge's tail.
- One Board task finishes on its first attempt.
- A Crew 0.2 session created before the switch still resumes on `crew.internal.ashler.com`.
- If a session stays `starting`, read its runner's logs on the harness pod, as on staging
  (zgx-thin-port.md, "Scaffold sandboxes").

## Not in this plan

- **iOS** talks to Crew 0.2's Edges and needs Crew's controller RPCs on zgx (upgrade plan, D)
  before it can follow. Until then it stays on `release/0.2`.
- **A production desktop build.** The only desktop user runs the canary.
- **Crew's production Edge in place** (upgrade plan, C). The second-generation approach doesn't
  need it.
