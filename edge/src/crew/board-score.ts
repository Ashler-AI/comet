/**
 * Board routing (docs/crew/board-routing.md): which of a person's Crew chats
 * should see an Agent Board message. The desktop engine sends one message and
 * a short summary of each of up to BOARD_SCORE_MAX_CHATS chats, most active
 * first; this asks TypeSafe's Jev (System One) one yes/no question per chat
 * and answers a probability per chat. The TypeSafe key never leaves the Edge.
 *
 *   POST /board/score → { model, scores: { [chatId]: 0..1 }, humanDecision: 0..1, usage: { inputTokens } }
 *
 * Every call is charged against the person's daily input-token budget, kept
 * in their registry room (`/board-budget`, internal only). What the engine
 * does with each answer:
 *   503 board_routing_unavailable       no TYPESAFE_API_KEY: deliver as before routing
 *   429 board_routing_budget_exhausted  spent for the UTC day: deliver nothing new
 *   502 board_routing_upstream, 503 board_routing_retry: try again later
 */
import type { Verified } from "./auth";
import { AUTH_USER_HEADER, type Env } from "../env";

export const BOARD_SCORE_PATH = "/board/score";
/** Most chats one message is scored against. */
export const BOARD_SCORE_MAX_CHATS = 100;
/** Input tokens one person's routing may use per UTC day unless BOARD_ROUTING_DAILY_TOKENS says otherwise. */
export const BOARD_ROUTING_DEFAULT_DAILY_TOKENS = 2_000_000;
export const BOARD_BUDGET_KEY = "boardRoutingBudget";

const MAX_REQUEST_CHARS = 256 * 1024;
const MAX_CARD_CHARS = 1_200;
const MAX_SUBJECT_CHARS = 300;
const MAX_BODY_CHARS = 6_000;
const MAX_LABEL_CHARS = 128;
const UPSTREAM_TIMEOUT_MS = 15_000;
const CHAT_ID_RE = /^[A-Za-z0-9_-]{1,128}$/;

export interface BoardScoreMessage {
  from: string;
  kind: string;
  priority: string;
  subject: string;
  body: string;
}

export interface BoardScoreChat {
  id: string;
  card: string;
}

export interface BoardScoreRequest {
  message: BoardScoreMessage;
  chats: BoardScoreChat[];
}

export interface BoardBudgetState {
  day: string;
  used: number;
}

export interface BoardBudgetChange {
  day: string;
  tokens: number;
  limit: number;
  /** Record tokens already spent even past the limit (settling an estimate). */
  settle?: boolean;
}

const json = (value: unknown, status = 200): Response =>
  new Response(JSON.stringify(value), {
    status,
    headers: { "content-type": "application/json", "cache-control": "no-store" }
  });

/** At most `max` code points, never half of a surrogate pair. */
const clip = (value: string, max: number): string => {
  if (value.length <= max) return value;
  return Array.from(value).slice(0, max).join("");
};

const text = (value: unknown, max: number): string | undefined =>
  typeof value === "string" ? clip(value, max) : undefined;

/** The request, or undefined for anything malformed or over the caps. */
export function parseBoardScoreRequest(raw: unknown): BoardScoreRequest | undefined {
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) return;
  const { message, chats } = raw as { message?: unknown; chats?: unknown };
  if (!message || typeof message !== "object" || Array.isArray(message) || !Array.isArray(chats)) return;
  const m = message as Record<string, unknown>;
  const fields = {
    from: text(m.from, MAX_LABEL_CHARS),
    kind: text(m.kind, MAX_LABEL_CHARS),
    priority: text(m.priority, MAX_LABEL_CHARS),
    subject: text(m.subject, MAX_SUBJECT_CHARS),
    body: text(m.body, MAX_BODY_CHARS)
  };
  if (Object.values(fields).some((value) => value === undefined)) return;
  if (!fields.subject!.trim() && !fields.body!.trim()) return;
  if (chats.length === 0 || chats.length > BOARD_SCORE_MAX_CHATS) return;
  const seen = new Set<string>();
  const parsed: BoardScoreChat[] = [];
  for (const chat of chats) {
    if (!chat || typeof chat !== "object" || Array.isArray(chat)) return;
    const { id, card } = chat as Record<string, unknown>;
    if (typeof id !== "string" || !CHAT_ID_RE.test(id) || seen.has(id)) return;
    if (typeof card !== "string" || !card.trim()) return;
    seen.add(id);
    parsed.push({ id, card: clip(card.trim(), MAX_CARD_CHARS) });
  }
  return { message: fields as BoardScoreMessage, chats: parsed };
}

const chatQuestion = (card: string) => ({
  type: "noul",
  instructions:
    `Chat: ${card}\n` +
    "This chat's coding agent is working on the task its summary describes. " +
    "Is the Agent Board message in the state about that same specific work?",
  criteria: {
    true:
      "Yes: the message is about the same specific work item as this chat (the same PR, incident, service " +
      "change, customer or experiment), so the agent would act on it.",
    false:
      "No: the message is about different work; or it overlaps only by broad area (staging, infrastructure, " +
      "reviews, the same repository); or the chat's summary is too vague to tell what it works on."
  }
});

const HUMAN_DECISION_QUESTION = {
  type: "noul",
  instructions:
    "Does this Agent Board message mainly ask a person for a decision only a human can make " +
    "(approve or re-approve a PR, grant permission, pick an option)?"
};

/** One question per chat, keyed by position (`chat_0`…), plus `human_decision`. */
export function boardScoreQuestions(chats: readonly BoardScoreChat[]): Record<string, unknown> {
  const questions: Record<string, unknown> = {};
  chats.forEach((chat, index) => {
    questions[`chat_${index}`] = chatQuestion(chat.card);
  });
  questions.human_decision = HUMAN_DECISION_QUESTION;
  return questions;
}

/** A charge the budget takes before the call, settled to the real count after. Errs high. */
export const estimateTokens = (state: unknown, questions: unknown): number =>
  Math.ceil((JSON.stringify(state).length + JSON.stringify(questions).length) / 3);

/** The budget after `change`, and whether a new charge fits. Days are UTC. */
export function applyBoardBudget(
  state: BoardBudgetState | undefined,
  change: BoardBudgetChange
): { state: BoardBudgetState; allowed: boolean } {
  const used = state && state.day === change.day ? state.used : 0;
  if (!change.settle && change.tokens > 0 && used + change.tokens > change.limit) {
    return { state: { day: change.day, used }, allowed: false };
  }
  return { state: { day: change.day, used: Math.max(0, used + change.tokens) }, allowed: true };
}

/** The stored budget, or undefined when there is none or it can't be read (a fresh day). */
export function parseBoardBudgetState(raw: string | undefined): BoardBudgetState | undefined {
  if (raw === undefined) return;
  try {
    const value = JSON.parse(raw) as { day?: unknown; used?: unknown } | null;
    return value && typeof value.day === "string" && Number.isSafeInteger(value.used)
      ? { day: value.day, used: value.used as number }
      : undefined;
  } catch {
    return undefined;
  }
}

/** A `/board-budget` body, or undefined. */
export function parseBoardBudgetChange(raw: unknown): BoardBudgetChange | undefined {
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) return;
  const { day, tokens, limit, settle } = raw as Record<string, unknown>;
  if (typeof day !== "string" || !/^\d{4}-\d{2}-\d{2}$/.test(day)) return;
  if (!Number.isSafeInteger(tokens) || !Number.isSafeInteger(limit) || (limit as number) < 0) return;
  if (settle !== undefined && typeof settle !== "boolean") return;
  return { day, tokens: tokens as number, limit: limit as number, ...(settle ? { settle: true } : {}) };
}

export const utcDay = (now = new Date()): string => now.toISOString().slice(0, 10);

const dailyLimit = (env: Env): number => {
  // Blank reads as unset (Number("") would be a 0 budget).
  const raw = env.BOARD_ROUTING_DAILY_TOKENS?.trim();
  const configured = raw ? Number(raw) : Number.NaN;
  return Number.isSafeInteger(configured) && configured >= 0 ? configured : BOARD_ROUTING_DEFAULT_DAILY_TOKENS;
};

/** Charge (or settle) the caller's budget in their own registry room. */
async function chargeBudget(env: Env, auth: Verified, change: BoardBudgetChange): Promise<boolean> {
  const room = env.REGISTRY_ROOMS.get(env.REGISTRY_ROOMS.idFromName(`reg1/${auth.projectScope}/${auth.userId}`));
  const response = await room.fetch(new Request("https://registry.internal/board-budget", {
    method: "POST",
    headers: { [AUTH_USER_HEADER]: auth.userId, "content-type": "application/json" },
    body: JSON.stringify(change)
  }));
  if (!response.ok) throw new Error(`board budget ${response.status}`);
  const body = await response.json() as { allowed?: unknown };
  return body.allowed === true;
}

const probability = (answer: unknown): number | undefined => {
  const value = (answer as { noul?: unknown } | undefined)?.noul;
  return typeof value === "number" && Number.isFinite(value) ? Math.min(1, Math.max(0, value)) : undefined;
};

export async function boardScore(request: Request, env: Env, auth: Verified): Promise<Response> {
  if (request.method !== "POST") return json({ error: "method_not_allowed" }, 405);
  if (auth.credential === "device" || !auth.capabilities.includes("session.chat")) {
    return json({ error: "forbidden" }, 403);
  }
  const key = env.TYPESAFE_API_KEY?.trim();
  if (!key) return json({ error: "board_routing_unavailable" }, 503);

  let parsed: BoardScoreRequest | undefined;
  try {
    const body = await request.text();
    if (body.length > MAX_REQUEST_CHARS) return json({ error: "too_large" }, 413);
    parsed = parseBoardScoreRequest(JSON.parse(body));
  } catch {
    parsed = undefined;
  }
  if (!parsed) return json({ error: "bad_request" }, 400);

  const state = { board_message: parsed.message };
  const questions = boardScoreQuestions(parsed.chats);
  const estimate = estimateTokens(state, questions);
  const day = utcDay();
  const limit = dailyLimit(env);
  try {
    if (!await chargeBudget(env, auth, { day, tokens: estimate, limit })) {
      return json({ error: "board_routing_budget_exhausted" }, 429);
    }
  } catch {
    return json({ error: "board_routing_retry" }, 503);
  }
  const settle = (tokens: number) =>
    chargeBudget(env, auth, { day, tokens, limit, settle: true }).catch(() => false);

  let answer: { model?: unknown; answers?: Record<string, unknown>; usage?: { input_tokens?: unknown } };
  try {
    const base = (env.TYPESAFE_BASE_URL?.trim() || "https://api.typesafe.ai").replace(/\/+$/, "");
    const response = await fetch(`${base}/v1/systemone`, {
      method: "POST",
      headers: { authorization: `Bearer ${key}`, "content-type": "application/json" },
      body: JSON.stringify({ model: env.TYPESAFE_MODEL?.trim() || "jev-latest", state, questions }),
      signal: AbortSignal.timeout(UPSTREAM_TIMEOUT_MS)
    });
    if (!response.ok) {
      await settle(-estimate);
      return json({ error: "board_routing_upstream", status: response.status }, 502);
    }
    answer = await response.json() as typeof answer;
  } catch {
    await settle(-estimate);
    return json({ error: "board_routing_upstream" }, 502);
  }

  const reported = answer.usage?.input_tokens;
  const inputTokens = Number.isSafeInteger(reported) && (reported as number) >= 0 ? reported as number : estimate;
  if (inputTokens !== estimate) await settle(inputTokens - estimate);

  const answers = answer.answers && typeof answer.answers === "object" ? answer.answers : {};
  const scores: Record<string, number> = {};
  parsed.chats.forEach((chat, index) => {
    const p = probability(answers[`chat_${index}`]);
    if (p !== undefined) scores[chat.id] = p;
  });
  return json({
    model: typeof answer.model === "string" ? answer.model : null,
    scores,
    humanDecision: probability(answers.human_decision) ?? null,
    usage: { inputTokens }
  });
}
