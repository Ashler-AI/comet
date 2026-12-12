// Crew zgx's production Edge deploy guard (scripts/crew-zgx-edge-guard.mjs,
// production lane): the checked-in config deploys only crew-zgx's own
// production Worker, and every way of reaching Crew 0.2's production Edge,
// the staging lane or another authority is refused.
import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import { parseJsonc, problems } from "../../scripts/crew-zgx-edge-guard.mjs";

const read = (file: string) => parseJsonc(readFileSync(new URL(`../../${file}`, import.meta.url), "utf8"));
const production = () => read("wrangler.crew-zgx-production.jsonc");

describe("crew-zgx production deploy guard", () => {
  it("passes the checked-in config", () => {
    expect(problems(production(), "production")).toEqual([]);
  });

  it("keeps each lane's config to its own lane", () => {
    expect(problems(read("wrangler.crew-zgx-staging.jsonc"), "staging")).toEqual([]);
    expect(problems(read("wrangler.crew-zgx-staging.jsonc"), "production")).not.toEqual([]);
    expect(problems(production(), "staging")).not.toEqual([]);
    expect(problems(production(), "canary")).not.toEqual([]);
  });

  it.each([
    ["Crew 0.2's production Edge's name", (c: any) => { c.name = "ashler-crew-edge-production"; }],
    ["the staging lane's name", (c: any) => { c.name = "crew-zgx-edge-staging"; }],
    ["Crew 0.2's production domain", (c: any) => { c.routes = [{ pattern: "crew.internal.ashler.com", custom_domain: true }]; }],
    ["an account of its own", (c: any) => { c.account_id = "upstream"; }],
    ["Crew 0.2's Durable Objects", (c: any) => { c.durable_objects.bindings[2].script_name = "ashler-crew-edge-production"; }],
    ["Crew 0.2's production bucket", (c: any) => { c.r2_buckets[0].bucket_name = "ashler-comet-production-blobs"; }],
    ["the staging lane's bucket", (c: any) => { c.r2_buckets[0].bucket_name = "crew-zgx-staging-blobs"; }],
    ["the staging lane's migrations", (c: any) => { c.migrations[0].tag = "crew-zgx-staging-v1"; }],
    ["upstream's migrations", (c: any) => { c.migrations.push({ tag: "v7" }); }],
    ["staging's Scaffold", (c: any) => { c.vars.SCAFFOLD_CONTROL_PLANE_URL = "https://scaffold-staging.internal.ashler.com"; }],
    ["staging's deployment", (c: any) => { c.vars.SCAFFOLD_DEPLOYMENT_ID = "ashler-staging"; }],
    ["staging's project", (c: any) => { c.vars.SCAFFOLD_PROJECT_SCOPE = "ashler-staging"; }],
    ["fewer capabilities", (c: any) => { c.vars.SCAFFOLD_REQUIRED_CAPABILITIES = "session.read"; }],
    ["the staging environment's name", (c: any) => { c.vars.ENVIRONMENT = "crew-zgx-staging"; }],
    ["dev auth", (c: any) => { c.vars.AUTH_MODE = "dev"; }],
    ["a service binding", (c: any) => { c.services = [{ binding: "VAULT", service: "zeron-vault" }]; }],
    ["a cron", (c: any) => { c.triggers.crons = ["0 * * * *"]; }],
  ])("refuses %s", (_name, change) => {
    const c = production();
    change(c);
    expect(problems(c, "production")).not.toEqual([]);
  });
});
