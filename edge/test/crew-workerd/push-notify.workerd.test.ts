import { env } from "cloudflare:test";
import { expect, it } from "vitest";
import { AUTHORITY_HEADER, type SocketAuthority } from "../../src/crew/authority";
import { AUTH_USER_HEADER } from "../../src/env";
import type { Op } from "../../src/registry-core";

let tick = 1;
const hlc = () => `${String(tick++).padStart(13, "0")}-000000-mac`;

const authority = (overrides: Partial<SocketAuthority> = {}): SocketAuthority => ({
  credential: "scaffold",
  token: "test-token",
  userId: "owner",
  projectId: "canary",
  deploymentId: "canary",
  writable: true,
  capabilities: ["session.read", "session.chat"],
  ...overrides
});

const headers = (auth?: SocketAuthority) => ({
  [AUTH_USER_HEADER]: "owner",
  ...(auth ? { [AUTHORITY_HEADER]: JSON.stringify(auth) } : {})
});

const room = () => env.REGISTRY_ROOMS.get(env.REGISTRY_ROOMS.idFromName(crypto.randomUUID()));

async function push(stub: DurableObjectStub, ops: Op[], auth?: SocketAuthority) {
  const response = await stub.fetch("https://registry/push?device=mac", {
    method: "POST",
    headers: headers(auth),
    body: JSON.stringify({ batch: crypto.randomUUID(), ops })
  });
  expect(response.status).toBe(200);
}

async function stats(stub: DurableObjectStub) {
  const response = await stub.fetch("https://registry/stats", { headers: headers() });
  return response.json<{ pushLog: Array<{ chatId: string; category: string; device: string; result: string }> }>();
}

it("logs notifications only when Crew authority scope matches deployment", async () => {
  const stub = room();
  expect(
    (
      await stub.fetch("https://registry/push-target?device=ios-1", {
        method: "POST",
        headers: headers(),
        body: JSON.stringify({ token: "ab".repeat(32), environment: "production" })
      })
    ).status
  ).toBe(200);

  const valid = authority();
  await push(
    stub,
    [
      { kind: "chats", id: "c1", op: "upsert", hlc: hlc(), set: { title: "Crew chat" } },
      { kind: "sessions", id: "c1", op: "upsert", hlc: hlc(), set: { chatId: "c1", deviceId: "mac", status: "working", updatedAt: Date.now() } }
    ],
    valid
  );

  // Mismatched project or deployment authority must stay silent.
  await push(
    stub,
    [{ kind: "sessions", id: "c1", op: "upsert", hlc: hlc(), set: { chatId: "c1", deviceId: "mac", status: "idle", lastCompletedTurn: "t1", updatedAt: Date.now() } }],
    authority({ projectId: "other-project" })
  );
  await push(
    stub,
    [{ kind: "sessions", id: "c1", op: "upsert", hlc: hlc(), set: { chatId: "c1", deviceId: "mac", status: "awaitingInput", updatedAt: Date.now() } }],
    authority({ deploymentId: "other-deployment" })
  );
  expect((await stats(stub)).pushLog).toEqual([]);

  // Matching authority triggers notification logging.
  await push(
    stub,
    [{ kind: "sessions", id: "c1", op: "upsert", hlc: hlc(), set: { chatId: "c1", deviceId: "mac", status: "idle", lastCompletedTurn: "t2", updatedAt: Date.now() } }],
    valid
  );
  expect((await stats(stub)).pushLog.map((e) => [e.chatId, e.category, e.device, e.result])).toEqual([
    ["c1", "done", "ios-1", "not configured"]
  ]);
});
