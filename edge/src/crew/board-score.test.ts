import { afterEach, expect, it, vi } from "vitest";
import type { Verified } from "./auth";
import { AUTH_USER_HEADER, type Env } from "../env";
import {
  BOARD_SCORE_MAX_CHATS,
  type BoardBudgetState,
  applyBoardBudget,
  boardScore,
  boardScoreQuestions,
  parseBoardBudgetChange,
  parseBoardBudgetState,
  parseBoardScoreRequest,
  utcDay
} from "./board-score";

const owner: Verified = {
  kind: "user", userId: "owner", email: "owner@example.com", projectScope: "ashler-staging", orgId: "ashler-staging",
  deploymentId: "ashler-staging", capabilities: ["session.read", "session.chat"], credential: "scaffold"
};
const message = { from: "rs", kind: "update", priority: "normal", subject: "PR #15620 is on staging", body: "Browser sends work again." };
const chats = [
  { id: "chat-a", card: "\"Fix crew-web browser send\" · ashler-platform · fix/browser-send · PRs: #15620" },
  { id: "chat-b", card: "\"Lizard runner boot\" · ashler-platform · lizard/boot" }
];

/** Registry rooms that keep the budget as RegistryRoom's `/board-budget` does. */
function rooms(fail = false, kept?: BoardBudgetState) {
  const stored = new Map<string, string>();
  if (kept) stored.set("reg1/ashler-staging/owner", JSON.stringify(kept));
  const calls: Array<{ room: string; user: string | null; body: unknown }> = [];
  const namespace = {
    idFromName: (name: string) => name,
    get: (room: string) => ({
      fetch: async (request: Request) => {
        const body = await request.json();
        calls.push({ room, user: request.headers.get(AUTH_USER_HEADER), body });
        if (fail) return new Response("down", { status: 500 });
        const change = parseBoardBudgetChange(body);
        if (!change) return Response.json({ error: "bad_request" }, { status: 400 });
        const next = applyBoardBudget(parseBoardBudgetState(stored.get(room)), change);
        stored.set(room, JSON.stringify(next.state));
        return Response.json({ allowed: next.allowed, used: next.state.used, day: next.state.day });
      }
    })
  };
  const state = () => parseBoardBudgetState(stored.get("reg1/ashler-staging/owner"));
  const used = () => state()?.used ?? 0;
  return { namespace: namespace as unknown as DurableObjectNamespace, calls, used, state };
}

const config = (registry: ReturnType<typeof rooms>, extra: Partial<Env> = {}) =>
  ({ TYPESAFE_API_KEY: "ts-test-key", REGISTRY_ROOMS: registry.namespace, ...extra }) as unknown as Env;

const post = (body: unknown, method = "POST") =>
  new Request("https://edge.example/board/score", {
    method, ...(method === "POST" ? { body: typeof body === "string" ? body : JSON.stringify(body) } : {})
  });

/** TypeSafe's System One, answering with `reply` for each request body. */
const typesafe = (reply: (body: { model: string; state: unknown; questions: Record<string, unknown> }) => Response) => {
  const fetchMock = vi.fn(async (_input: string | URL | Request, init?: RequestInit) => reply(JSON.parse(String(init?.body))));
  vi.stubGlobal("fetch", fetchMock);
  return fetchMock;
};

afterEach(() => { vi.unstubAllGlobals(); });

it("scores every chat and the human decision in one call and charges the owner what TypeSafe reports", async () => {
  const registry = rooms();
  const fetchMock = typesafe(() => Response.json({
    model: "jev-1.14.0",
    answers: { chat_0: { type: "noul", noul: 0.82 }, chat_1: { type: "noul", noul: 0.04 }, human_decision: { type: "noul", noul: 0.1 } },
    usage: { input_tokens: 700, output_tokens: 3 }
  }));
  const response = await boardScore(post({ message, chats }), config(registry), owner);
  expect(response.status).toBe(200);
  expect(await response.json()).toEqual({
    model: "jev-1.14.0", scores: { "chat-a": 0.82, "chat-b": 0.04 }, humanDecision: 0.1, usage: { inputTokens: 700 }
  });
  expect(fetchMock).toHaveBeenCalledTimes(1);
  const [url, init] = fetchMock.mock.calls[0]!;
  expect(url).toBe("https://api.typesafe.ai/v1/systemone");
  expect(new Headers(init?.headers).get("authorization")).toBe("Bearer ts-test-key");
  const sent = JSON.parse(String(init?.body));
  expect(sent.model).toBe("jev-latest");
  expect(sent.state).toEqual({ board_message: message });
  expect(Object.keys(sent.questions)).toEqual(["chat_0", "chat_1", "human_decision"]);
  expect(sent.questions.chat_0.instructions).toContain(chats[0]!.card);
  expect(registry.used()).toBe(700);
  expect(registry.calls.every((call) => call.user === "owner" && call.room === "reg1/ashler-staging/owner")).toBe(true);
});

it("settles on the day the charge went to, even when that's past midnight", async () => {
  // The room's day is already ahead of the Worker's clock: the charge goes to
  // the room's day, so the settle must too.
  const registry = rooms(false, { day: "2999-01-01", used: 100 });
  typesafe(() => Response.json({ answers: {}, usage: { input_tokens: 700 } }));
  expect((await boardScore(post({ message, chats }), config(registry), owner)).status).toBe(200);
  expect(registry.state()).toEqual({ day: "2999-01-01", used: 800 });
});

it("takes the largest request the engine sends, in any script", async () => {
  const registry = rooms();
  typesafe(() => Response.json({ answers: {}, usage: { input_tokens: 1 } }));
  const wide = Array.from({ length: BOARD_SCORE_MAX_CHATS }, (_, i) => ({ id: `chat-${i}`, card: "🙂".repeat(1_100) }));
  const big = { message: { ...message, body: "🙂".repeat(6_000) }, chats: wide };
  expect((await boardScore(post(big), config(registry), owner)).status).toBe(200);
});

it("refuses once the day's budget is spent, without asking TypeSafe", async () => {
  const registry = rooms();
  const fetchMock = typesafe(() => Response.json({ answers: {}, usage: { input_tokens: 1 } }));
  const response = await boardScore(post({ message, chats }), config(registry, { BOARD_ROUTING_DAILY_TOKENS: "100" }), owner);
  expect(response.status).toBe(429);
  expect(await response.json()).toEqual({ error: "board_routing_budget_exhausted" });
  expect(fetchMock).not.toHaveBeenCalled();
  expect(registry.used()).toBe(0);
  // A blank setting is the default budget, not a zero one.
  typesafe(() => Response.json({ answers: {}, usage: { input_tokens: 1 } }));
  const blank = await boardScore(post({ message, chats }), config(registry, { BOARD_ROUTING_DAILY_TOKENS: " " }), owner);
  expect(blank.status).toBe(200);
});

it("gives the charge back when TypeSafe fails, and asks for a retry when the budget can't be reached", async () => {
  for (const reply of [() => new Response("overloaded", { status: 529 }), () => { throw new TypeError("network"); }]) {
    const registry = rooms();
    typesafe(reply);
    const response = await boardScore(post({ message, chats }), config(registry), owner);
    expect(response.status).toBe(502);
    expect(registry.used()).toBe(0);
  }
  const fetchMock = typesafe(() => Response.json({ answers: {} }));
  const response = await boardScore(post({ message, chats }), config(rooms(true)), owner);
  expect(response.status).toBe(503);
  expect(await response.json()).toEqual({ error: "board_routing_retry" });
  expect(fetchMock).not.toHaveBeenCalled();
});

it("is unavailable without a key, and only for a person's own chat credential", async () => {
  const fetchMock = typesafe(() => Response.json({ answers: {} }));
  const registry = rooms();
  expect((await boardScore(post({ message, chats }), config(registry, { TYPESAFE_API_KEY: " " }), owner)).status).toBe(503);
  expect((await boardScore(post({ message, chats }), config(registry), { ...owner, credential: "device" })).status).toBe(403);
  expect((await boardScore(post({ message, chats }), config(registry), { ...owner, capabilities: ["session.read"] })).status).toBe(403);
  expect((await boardScore(post(undefined, "GET"), config(registry), owner)).status).toBe(405);
  expect(fetchMock).not.toHaveBeenCalled();
  expect(registry.calls).toEqual([]);
});

it("keeps only valid scores, clamped, and uses the estimate when TypeSafe reports no usage", async () => {
  const registry = rooms();
  typesafe(() => Response.json({ answers: { chat_0: { noul: 1.4 }, chat_1: { noul: "high" }, human_decision: {} } }));
  const response = await boardScore(post({ message, chats }), config(registry), owner);
  const body = await response.json() as { scores: unknown; humanDecision: unknown; usage: { inputTokens: number } };
  expect(body.scores).toEqual({ "chat-a": 1 });
  expect(body.humanDecision).toBeNull();
  expect(body.usage.inputTokens).toBeGreaterThan(0);
  expect(registry.used()).toBe(body.usage.inputTokens);
});

it("rejects malformed requests before charging anything", async () => {
  const registry = rooms();
  const fetchMock = typesafe(() => Response.json({ answers: {} }));
  const many = Array.from({ length: BOARD_SCORE_MAX_CHATS + 1 }, (_, i) => ({ id: `chat-${i}`, card: `chat ${i}` }));
  for (const body of [
    "not json",
    { message, chats: [] },
    { message, chats: many },
    { message, chats: [chats[0], chats[0]] },
    { message, chats: [{ id: "../x", card: "x" }] },
    { message, chats: [{ id: "chat-a", card: "   " }] },
    { message: { ...message, body: 5 }, chats },
    { message: { ...message, subject: " ", body: "" }, chats },
    { chats }
  ]) {
    expect((await boardScore(post(body), config(registry), owner)).status).toBe(400);
  }
  // Read no further than the cap.
  const huge = await boardScore(post("x".repeat(512 * 1024 + 1)), config(registry), owner);
  expect(huge.status).toBe(413);
  expect(await huge.json()).toEqual({ error: "too_large" });
  expect(fetchMock).not.toHaveBeenCalled();
  expect(registry.calls).toEqual([]);
});

it("clips long fields to the caps and asks one question per chat", () => {
  const parsed = parseBoardScoreRequest({
    message: { ...message, body: "b".repeat(10_000), subject: "s".repeat(1_000) },
    chats: [{ id: "chat-a", card: `  ${"c".repeat(5_000)}  ` }]
  })!;
  expect(parsed.message.body).toHaveLength(6_000);
  expect(parsed.message.subject).toHaveLength(300);
  expect(parsed.chats[0]!.card).toHaveLength(1_200);
  expect(Object.keys(boardScoreQuestions(parsed.chats))).toEqual(["chat_0", "human_decision"]);
  // Never half of a surrogate pair.
  expect(parseBoardScoreRequest({ message, chats: [{ id: "x", card: "🙂".repeat(1_300) }] })!.chats[0]!.card).toBe("🙂".repeat(1_200));
});

it("keeps a UTC day's budget: refuses past the limit, settles past it, starts over each day", () => {
  const day = "2026-12-10";
  let budget = applyBoardBudget(undefined, { day, tokens: 600, limit: 1_000 });
  expect(budget).toEqual({ state: { day, used: 600 }, allowed: true });
  budget = applyBoardBudget(budget.state, { day, tokens: 500, limit: 1_000 });
  expect(budget).toEqual({ state: { day, used: 600 }, allowed: false });
  budget = applyBoardBudget(budget.state, { day, tokens: 500, limit: 1_000, settle: true });
  expect(budget).toEqual({ state: { day, used: 1_100 }, allowed: true });
  expect(applyBoardBudget(budget.state, { day, tokens: -5_000, limit: 1_000, settle: true }).state.used).toBe(0);
  const next = applyBoardBudget(budget.state, { day: "2026-12-11", tokens: 900, limit: 1_000 });
  expect(next).toEqual({ state: { day: "2026-12-11", used: 900 }, allowed: true });
  // The day never goes back: a late charge counts toward the new day, and a
  // late settle (its day's count is gone) changes nothing.
  expect(applyBoardBudget(next.state, { day, tokens: 50, limit: 1_000 })).toEqual({ state: { day: "2026-12-11", used: 950 }, allowed: true });
  expect(applyBoardBudget(next.state, { day, tokens: 200, limit: 1_000 })).toEqual({ state: { day: "2026-12-11", used: 900 }, allowed: false });
  expect(applyBoardBudget(next.state, { day, tokens: -900, limit: 1_000, settle: true })).toEqual({ state: { day: "2026-12-11", used: 900 }, allowed: true });
  expect(parseBoardBudgetChange({ day: "12/10", tokens: 1, limit: 1 })).toBeUndefined();
  expect(parseBoardBudgetChange({ day, tokens: 1.5, limit: 1 })).toBeUndefined();
  expect(parseBoardBudgetState("{bad")).toBeUndefined();
  expect(utcDay(new Date("2026-12-10T23:59:59-08:00"))).toBe("2026-12-11");
});
