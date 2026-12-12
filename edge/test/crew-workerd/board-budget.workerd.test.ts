import { env } from "cloudflare:test";
import { expect, it } from "vitest";
import { AUTHORITY_HEADER, type SocketAuthority } from "../../src/crew/authority";
import { AUTH_USER_HEADER } from "../../src/env";

const host: SocketAuthority = {
  credential: "device", token: "test-boundary", userId: "owner", projectId: "canary", deploymentId: "canary",
  sessionId: "one", sandboxId: "box", lifecycleEpoch: 2, deviceId: "comet-scaffold-box-e2",
  writable: true, capabilities: ["session.read", "session.chat"]
};
const room = () => env.REGISTRY_ROOMS.get(env.REGISTRY_ROOMS.idFromName(crypto.randomUUID()));
const charge = (stub: DurableObjectStub, body: unknown, authority?: SocketAuthority) =>
  stub.fetch("https://registry.internal/board-budget", {
    method: "POST",
    headers: { [AUTH_USER_HEADER]: "owner", ...(authority ? { [AUTHORITY_HEADER]: JSON.stringify(authority) } : {}) },
    body: JSON.stringify(body)
  });

it("keeps the owner's Board routing budget in their registry room", async () => {
  const stub = room();
  const day = "2026-12-10";
  expect(await (await charge(stub, { day, tokens: 600, limit: 1_000 })).json()).toEqual({ allowed: true, used: 600, day });
  expect(await (await charge(stub, { day, tokens: 500, limit: 1_000 })).json()).toEqual({ allowed: false, used: 600, day });
  expect(await (await charge(stub, { day, tokens: -100, limit: 1_000, settle: true })).json()).toEqual({ allowed: true, used: 500, day });
  const next = "2026-12-11";
  expect(await (await charge(stub, { day: next, tokens: 900, limit: 1_000 })).json()).toEqual({ allowed: true, used: 900, day: next });
  // A charge begun before midnight lands on the new day; its settle is dropped.
  expect(await (await charge(stub, { day, tokens: 50, limit: 1_000 })).json()).toEqual({ allowed: true, used: 950, day: next });
  expect(await (await charge(stub, { day, tokens: -50, limit: 1_000, settle: true })).json()).toEqual({ allowed: true, used: 950, day: next });
  expect((await charge(stub, { day, tokens: "many", limit: 1_000 })).status).toBe(400);
});

it("keeps the budget through a registry reset", async () => {
  const stub = room();
  const day = "2026-12-10";
  expect(await (await charge(stub, { day, tokens: 900, limit: 1_000 })).json()).toEqual({ allowed: true, used: 900, day });
  const reset = await stub.fetch("https://registry.internal/reset", { method: "POST", headers: { [AUTH_USER_HEADER]: "owner" } });
  expect(await reset.json()).toEqual({ ok: true });
  expect(await (await charge(stub, { day, tokens: 200, limit: 1_000 })).json()).toEqual({ allowed: false, used: 900, day });
});

it("never lets a sandbox host's device credential touch the budget", async () => {
  const stub = room();
  expect((await charge(stub, { day: "2026-12-10", tokens: 1, limit: 1_000 }, host)).status).toBe(403);
  expect(await (await charge(stub, { day: "2026-12-10", tokens: 1, limit: 1_000 })).json()).toEqual({ allowed: true, used: 1, day: "2026-12-10" });
});
