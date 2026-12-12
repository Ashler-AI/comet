#!/usr/bin/env node
// Crew zgx's staging Edge deploy guard: the staging lane of
// scripts/crew-zgx-edge-guard.mjs, kept under its old name for the staging
// deploy (.github/workflows/crew-zgx-edge-staging.yml) and its tests.
//
//   node scripts/crew-zgx-staging-guard.mjs [config]

import { guard, parseJsonc, problems as laneProblems } from "./crew-zgx-edge-guard.mjs";

export { parseJsonc };

/** What's wrong with `config` as the staging Edge (none: it may be deployed). */
export const problems = (config) => laneProblems(config, "staging");

if (import.meta.url === `file://${process.argv[1]}`) {
  guard("staging", process.argv[2]);
}
