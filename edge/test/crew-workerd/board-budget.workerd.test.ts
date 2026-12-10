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
  expect(await (await charge(stub, { day, tokens: 600, limit: 1_000 })).json()).toEqual({ allowed: true, used: 600 });
  expect(await (await charge(stub, { day, tokens: 500, limit: 1_000 })).json()).toEqual({ allowed: false, used: 600 });
  expect(await (await charge(stub, { day, tokens: -100, limit: 1_000, settle: true })).json()).toEqual({ allowed: true, used: 500 });
  expect(await (await charge(stub, { day: "2026-12-11", tokens: 900, limit: 1_000 })).json()).toEqual({ allowed: true, used: 900 });
  expect((await charge(stub, { day, tokens: "many", limit: 1_000 })).status).toBe(400);
});

it("never lets a sandbox host's device credential touch the budget", async () => {
  const stub = room();
  expect((await charge(stub, { day: "2026-12-10", tokens: 1, limit: 1_000 }, host)).status).toBe(403);
  expect(await (await charge(stub, { day: "2026-12-10", tokens: 1, limit: 1_000 })).json()).toEqual({ allowed: true, used: 1 });
});
