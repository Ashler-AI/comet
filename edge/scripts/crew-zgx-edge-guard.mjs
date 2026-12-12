#!/usr/bin/env node
// Crew zgx's Edge deploy guard (docs/crew/zgx-thin-port.md, "Staging Edge";
// docs/crew/zgx-production.md): a deploy's Cloudflare token can replace any
// Worker in Crew's account, so before `wrangler deploy` this checks that a
// lane's config can only make or update that lane's own Worker. It shares
// nothing with Crew 0.2's Edges or with the other lane, and names exactly
// the lane's Scaffold authority. Any surprise fails it.
//
//   node scripts/crew-zgx-edge-guard.mjs <staging|production> [config]

import { readFileSync } from "node:fs";

const CAPABILITIES =
  "session.read session.sync.write session.chat session.control session.annotate session.files session.environment";

/** Each lane's Worker, storage and authority. Never rename a Worker or a migration prefix. */
export const LANES = {
  staging: {
    config: "wrangler.crew-zgx-staging.jsonc",
    name: "crew-zgx-edge-staging",
    environment: "crew-zgx-staging",
    buckets: { BLOBS: "crew-zgx-staging-blobs", RELEASES: "crew-zgx-staging-releases" },
    migrationPrefix: "crew-zgx-staging-",
    authority: {
      SCAFFOLD_CONTROL_PLANE_URL: "https://scaffold-staging.internal.ashler.com",
      SCAFFOLD_PROJECT_SCOPE: "ashler-staging",
      SCAFFOLD_DEPLOYMENT_ID: "ashler-staging",
    },
    apns: {
      APNS_TOPIC: "ai.ashler.crew.staging",
      APNS_TEAM_ID: "825LYXGJR6",
    },
  },
  production: {
    config: "wrangler.crew-zgx-production.jsonc",
    name: "crew-zgx-edge-production",
    environment: "crew-zgx-production",
    buckets: { BLOBS: "crew-zgx-production-blobs", RELEASES: "crew-zgx-production-releases" },
    migrationPrefix: "crew-zgx-production-",
    authority: {
      SCAFFOLD_CONTROL_PLANE_URL: "https://scaffold.internal.ashler.com",
      SCAFFOLD_PROJECT_SCOPE: "ashler-production",
      SCAFFOLD_DEPLOYMENT_ID: "ashler-production",
    },
  },
};

const BINDINGS = {
  AUTH_GRANTS: "AuthGrant",
  NATIVE_GRANT_EPOCHS: "AuthGrant",
  DEVICE_ROOMS: "DeviceRoom",
  PREVIEW_ROOMS: "PreviewRoom",
  REGISTRY_ROOMS: "RegistryRoom",
  CHAT_ROOMS: "ChatRoom",
};
const ALLOWED_KEYS = new Set([
  "$schema", "name", "main", "compatibility_date", "compatibility_flags", "workers_dev",
  "preview_urls", "routes", "triggers", "alias", "rules", "durable_objects", "migrations",
  "r2_buckets", "vars", "observability",
]);

/** JSONC as JSON: comments and trailing commas out, strings kept whole. */
export function parseJsonc(text) {
  let out = "";
  for (let i = 0; i < text.length; i++) {
    const c = text[i];
    if (c === '"') {
      let j = i + 1;
      while (j < text.length && text[j] !== '"') j += text[j] === "\\" ? 2 : 1;
      out += text.slice(i, j + 1);
      i = j;
    } else if (c === "/" && text[i + 1] === "/") {
      while (i < text.length && text[i] !== "\n") i++;
      out += "\n";
    } else if (c === "/" && text[i + 1] === "*") {
      i = text.indexOf("*/", i + 2) + 1;
      if (i === 0) throw new Error("unterminated comment");
    } else {
      out += c;
    }
  }
  return JSON.parse(out.replace(/,(\s*[}\]])/g, "$1"));
}

/** What's wrong with `config` as `laneName`'s Edge (none: it may be deployed). */
export function problems(config, laneName) {
  const lane = LANES[laneName];
  if (!lane) return [`unknown lane ${JSON.stringify(laneName)}`];
  const wrong = [];
  const check = (ok, why) => {
    if (!ok) wrong.push(why);
  };
  for (const key of Object.keys(config)) check(ALLOWED_KEYS.has(key), `unexpected key "${key}"`);
  check(config.name === lane.name, `name is ${JSON.stringify(config.name)}, not "${lane.name}"`);
  check(!("account_id" in config), "names an account (the deploy's CLOUDFLARE_ACCOUNT_ID is Crew's)");
  check(config.workers_dev === true, "not on workers.dev");
  check(Array.isArray(config.routes) && config.routes.length === 0, "has routes");
  check(!("route" in config), "has a route");
  check(
    config.triggers && Array.isArray(config.triggers.crons) && config.triggers.crons.length === 0,
    "has crons",
  );
  const bindings = config.durable_objects?.bindings ?? [];
  check(bindings.length === Object.keys(BINDINGS).length, "Durable Object bindings changed");
  for (const binding of bindings) {
    check(BINDINGS[binding.name] === binding.class_name, `unexpected Durable Object ${binding.name}`);
    check(!("script_name" in binding), `${binding.name} names another Worker's Durable Objects`);
    check(!("environment" in binding), `${binding.name} names another environment`);
  }
  const migrations = config.migrations ?? [];
  check(migrations.length > 0, "no migrations");
  for (const migration of migrations) {
    check(
      typeof migration.tag === "string" && migration.tag.startsWith(lane.migrationPrefix),
      `migration ${JSON.stringify(migration.tag)} isn't crew-zgx ${laneName}'s`,
    );
  }
  const buckets = config.r2_buckets ?? [];
  const named = Object.entries(lane.buckets);
  check(
    buckets.length === named.length &&
      named.every(([binding, name]) => buckets.some((b) => b.binding === binding && b.bucket_name === name)),
    `buckets aren't exactly ${named.map(([binding, name]) => `${binding} → ${name}`).join(", ")}`,
  );
  for (const bucket of buckets) check(!("jurisdiction" in bucket), "a bucket names a jurisdiction");
  check(config.vars?.AUTH_MODE === "scaffold", "AUTH_MODE isn't scaffold");
  check(config.vars?.ENVIRONMENT === lane.environment, `ENVIRONMENT isn't ${lane.environment}`);
  for (const [key, value] of Object.entries(lane.authority)) {
    check(config.vars?.[key] === value, `${key} isn't ${laneName}'s (${value})`);
  }
  if (lane.apns) {
    for (const [key, value] of Object.entries(lane.apns)) {
      check(config.vars?.[key] === value, `${key} isn't ${laneName}'s (${value})`);
    }
  }
  check(
    config.vars?.SCAFFOLD_REQUIRED_CAPABILITIES === CAPABILITIES,
    "SCAFFOLD_REQUIRED_CAPABILITIES changed",
  );
  return wrong;
}

/** Exit non-zero, naming each problem, unless `path` deploys only `laneName`'s Worker. */
export function guard(laneName, path) {
  const lane = LANES[laneName];
  if (!lane) {
    console.error(`crew-zgx edge guard: unknown lane ${JSON.stringify(laneName)} (staging or production)`);
    process.exit(2);
  }
  const file = path ?? new URL(`../${lane.config}`, import.meta.url).pathname;
  const wrong = problems(parseJsonc(readFileSync(file, "utf8")), laneName);
  if (wrong.length) {
    console.error(`crew-zgx ${laneName} guard: refusing to deploy ${file}:`);
    for (const why of wrong) console.error(`  - ${why}`);
    process.exit(1);
  }
  console.log(`crew-zgx ${laneName} guard: ${file} deploys only ${lane.name}`);
}

if (import.meta.url === `file://${process.argv[1]}`) {
  guard(process.argv[2], process.argv[3]);
}
