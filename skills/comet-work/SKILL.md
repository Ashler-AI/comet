---
name: comet-work
description: How Crew on zgx (main) is built and released to staging and production.
---

# Crew release lifecycle

`main` is Crew on zgx since 2026-12-02: upstream Zeron 0.3 (the zgx app and its engine) with
Crew ported onto it, formerly the `crew/zgx-thin-port` branch. Its state, plans and run records
are in [docs/crew/zgx-thin-port.md](../../docs/crew/zgx-thin-port.md).

Crew 0.2 has been retired (archived at tag `archive/crew-0.2`); `main` is the sole Crew line.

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
| Scaffold runtime (Linux) | `crew-zgx-linux-<workspace version>-zgx.<n>` | `crew-zgx-linux.yml` builds `comet-<version>-linux-x86_64.tar.gz` and its `scaffold-manifest.json`, crew-web included from this commit's `apps/web`. The archive is the run's artifact. Platform publishes it unchanged to a release bucket's `releases/<version>/` for Scaffold's `harness` pool (staging's and production's since 2026-12-02), and the devboxes' `zgx-canary` channel installs it (docs/crew/crew-devboxes.md). |
| Edge | `crew-zgx-edge-staging-YYYYMMDD-N` | `crew-zgx-edge-staging.yml` deploys the zgx staging Edge, `crew-zgx-edge-staging`, its own Worker. |

Canary tags must sort newer than every earlier one (`N` increases within a day). Check the run,
then the result where it lands: the canary's About page, the archive's checker in the run, or the
Edge's health.

## Production

[docs/crew/zgx-production.md](../../docs/crew/zgx-production.md) is the path, step by step, with
its run record. Production Scaffold's `harness` pool and E2B (`default`) region both run a zgx
archive through `crew-zgx-edge-production`, and `crew-zgx-ios.yml` builds the 0.3 Crew Staging iOS
archive from `main` (#265). Every production
step needs the owner's explicit approval. The production zgx Edge deploys only from a
`crew-zgx-edge-production-*` tag on `main`, after `comet-production`'s reviewers approve the run.

Production's desktop app is main's too: `Crew.app` (`ai.ashler.crew.zgx-production`, on production
Scaffold). A `crew-zgx-production-YYYYMMDD-N` tag on a commit that a canary tag already names builds
it with `crew-zgx-canary.yml`, which publishes it to production's feed once `comet-production`'s
reviewers approve (zgx-production.md, "The desktop app").
