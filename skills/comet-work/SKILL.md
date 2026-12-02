---
name: comet-work
description: How Crew on zgx (main) is built and released to staging, and where Crew 0.2 (release/0.2) ships from.
---

# Crew release lifecycle

`main` is Crew on zgx since 2026-12-02: upstream Zeron 0.3 (the zgx app and its engine) with
Crew ported onto it, formerly the `crew/zgx-thin-port` branch. Its state, plans and run records
are in [docs/crew/zgx-thin-port.md](../../docs/crew/zgx-thin-port.md) and
[docs/crew/zgx-upgrade-plan.md](../../docs/crew/zgx-upgrade-plan.md).

Crew 0.2 (the GPUI app, production Scaffold's runtime, Crew's Edges, the iOS client) ships from
`release/0.2` with that branch's own copy of this skill. Land 0.2 fixes there by PR, and dispatch
its workflows with `--ref release/0.2`. `release.yml`, `deploy.yml` and `testflight.yml` on `main`
are placeholders: GitHub dispatches a workflow only when its file is on the default branch, and
then runs the dispatched ref's own copy.

## Before landing

- Run builds and tests through `scripts/crew/clean-env`. Agent shells inherit the running Crew's
  data folder, IPC port and tokens, and a test engine started with them can reach that Crew.
- Run the narrow checks for the change. The repository has no CI test workflows. For the zgx app's
  Luau UI tests and the engine, follow docs/crew/zgx-thin-port.md ("Development loop").
- Use the repository's reviewed merge controls. A push or a merge publishes nothing; only the
  tags below build, and each build names the exact commit it came from.

## Staging builds from main

Each is started by pushing a tag on a commit of `main`:

| Build | Tag | What it does |
| --- | --- | --- |
| Desktop: Crew zgx Canary | `crew-zgx-canary-YYYYMMDD-N` | `crew-zgx-canary.yml` builds, signs and notarizes the app, then publishes it to Crew zgx's private feed. Installed canaries stage it within the hour and install it on quit. |
| Scaffold runtime (Linux) | `crew-zgx-linux-<workspace version>-zgx.<n>` | `crew-zgx-linux.yml` builds `comet-<version>-linux-x86_64.tar.gz` and its `scaffold-manifest.json`, crew-web included from this commit's `apps/web`. The archive is the run's artifact, which staging's `harness-zgx` overlay image takes (Platform). |
| Edge | `crew-zgx-edge-staging-YYYYMMDD-N` | `crew-zgx-edge-staging.yml` deploys the zgx staging Edge, `crew-zgx-edge-staging`, its own Worker. |

Canary tags must sort newer than every earlier one (`N` increases within a day). Check the run,
then the result where it lands: the canary's About page, the archive's checker in the run, or the
Edge's health.

## Production

Nothing on `main` builds for production yet. Production Scaffold sandboxes (colleagues' daily
sessions), Crew's production and staging Edges, and the iOS client still run Crew 0.2 from
`release/0.2`. [docs/crew/zgx-production.md](../../docs/crew/zgx-production.md) is the path
there, step by step. Every production step needs the owner's explicit approval; the production
zgx Edge deploys only from a `crew-zgx-edge-production-*` tag, after `comet-production`'s
reviewers approve the run.
