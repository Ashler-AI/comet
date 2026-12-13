/**
 * Crew build (docs/crew/zgx-thin-port.md): crew/router.ts answers first, with
 * Scaffold identities and scoped device grants in place of WorkOS, and hands
 * on only authorized, trusted requests. Of the routes below, this build keeps
 * /preview, /chat2, /registry, /device and /blob. WorkOS and /auth/*, the
 * user directory, usernames, cards, onboarding, plugin keys, the vault,
 * Cloud, runners, /admin, billing, the hosted model list, the public
 * install surface and caller-device proof (device-link.ts) stay in the tree
 * unrouted; the legacy session and workspace lanes answer 410.
 */
import { crewRoute } from "./crew/router";
import { AuthGrant } from "./crew/auth-routes";
import { chatRoute } from "./chat-route";
import { deviceParam, forward, isRegistryRowsSafeToRetry } from "./forward";
import type { Env } from "./env";
import { SessionRoom } from "./session-room";
import { previewRoute } from "./preview-route";
import { PreviewRoom } from "./preview-room";
import { DeviceRoom } from "./device-room";
import { RegistryRoom } from "./registry-room";
import { ChatRoom } from "./chat-room";
import { CloudAccount } from "./cloud/cloud-account";
import { CloudIndex } from "./cloud/cloud-index";
import { DeleteWorkflow, ProvisionWorkflow, SleepWorkflow, WakeWorkflow } from "./cloud/workflows";
import { runCloudCron } from "./cloud/billing";
import { handleAttachmentBlob, handleToolSidecarBlob } from "./attachment-blobs";
import { runnerChatGate, runnerDeviceGate } from "./runner-access";
import type { RunnerDrop } from "./runner-revocation";
import { UserDirectory } from "./user-directory";
import { captureWorkerError, runErrorRetentionCron, withEdgeFetchErrorHandling } from "./errors";

export { AuthGrant, SessionRoom, DeviceRoom, RegistryRoom, ChatRoom, PreviewRoom, CloudAccount, CloudIndex, UserDirectory };
export { ProvisionWorkflow, WakeWorkflow, SleepWorkflow, DeleteWorkflow };

const ID_RE = /^[A-Za-z0-9_-]{1,128}$/;

const safeDecode = (segment: string): string | undefined => {
  try {
    return decodeURIComponent(segment);
  } catch {
    return undefined;
  }
};
const PART_RE = /^[A-Za-z0-9._:#~-]{1,200}$/;
const MAX_TOOL_BLOB_BYTES = 1024 * 1024;

const json = (value: unknown, status = 200): Response =>
  new Response(JSON.stringify(value), {
    status,
    headers: { "content-type": "application/json" }
  });

const routeFetch = async (request: Request, env: Env): Promise<Response> => {
    // Crew: authenticate, authorize and answer Crew's own routes; only a
    // trusted request for the room routing below comes back.
    const crew = await crewRoute(request, env);
    if (crew instanceof Response) return crew;
    const { auth } = crew;
    request = crew.request;
    const url = new URL(request.url);
    const parts = url.pathname.split("/").filter(Boolean);

    const preview = previewRoute(request, env, auth);
    if (preview) return preview;

    // ── session rooms: the legacy Loro lanes, retired (crew/router.ts: 410) ──

    let chatRunner: RunnerDrop | undefined;
    if (parts[0] === "chat2" && parts[1] && ID_RE.test(parts[1])) {
      const admission = await runnerChatGate(env, auth, parts[1]);
      if (admission.refused) return admission.refused;
      if (admission.epoch !== undefined && auth.deviceId) chatRunner = { device: auth.deviceId, epoch: admission.epoch };
    }
    // Crew: no org header, so a chat room never asks the registry who hosts
    // it (`/chat-host`); only the relay layer, off in this build, would.
    const chatResponse = chatRoute(request, env, auth.userId, undefined, chatRunner);
    if (chatResponse) return chatResponse;

    // ── workspace rooms: the legacy Loro workspace doc, retired (crew/router.ts: 410)

    if (parts[0] === "registry" && parts[1] && ID_RE.test(parts[1])) {
      const orgId = parts[1];
      // Crew: the org is the Scaffold project (a device credential carries no org claim).
      if ((auth.credential === "device" ? auth.projectScope : auth.orgId) !== orgId) return json({ error: "forbidden" }, 403);
      const room = `reg1/${orgId}/${auth.userId}`;
      if (parts[2] === "ws") {
        if (request.headers.get("upgrade")?.toLowerCase() !== "websocket") {
          return json({ error: "expected websocket" }, 426);
        }
        return forward(
          env.REGISTRY_ROOMS,
          room,
          request,
          auth,
          "/ws",
          `?${deviceParam(url).replace(/^&/, "")}`
        );
      }
      if (parts[2] === "stats" && request.method === "GET") {
        return forward(env.REGISTRY_ROOMS, room, request, auth, "/stats", "");
      }
      if (parts[2] === "rows" && request.method === "GET") {
        // `beat=1` mutates device presence and runner polls increment persisted
        // full-view recovery attempts inside RegistryRoom, so neither may retry
        // automatically or advertise client-side replay on a lost response.
        return forward(env.REGISTRY_ROOMS, room, request, auth, "/rows", url.search, undefined, undefined, undefined, {
          safeToRetry: isRegistryRowsSafeToRetry(url, auth)
        });
      }
      if (parts[2] === "push" && request.method === "POST") {
        return forward(env.REGISTRY_ROOMS, room, request, auth, "/push", url.search);
      }
      if (parts[2] === "push-target" && (request.method === "POST" || request.method === "DELETE")) {
        return forward(env.REGISTRY_ROOMS, room, request, auth, "/push-target", url.search);
      }
      if (parts[2] === "reset" && request.method === "POST") {
        return forward(env.REGISTRY_ROOMS, room, request, auth, "/reset", "");
      }
    }

    if (parts[0] === "device" && parts[1] && ID_RE.test(parts[1])) {
      const deviceId = parts[1];
      let runnerEpoch: number | undefined;
      if (parts[2] === "ws" || parts[2] === "nudge") {
        const admission = await runnerDeviceGate(env, auth, deviceId);
        if (admission.refused) return admission.refused;
        runnerEpoch = admission.epoch;
      }
      if (parts[2] === "ws") {
        if (request.headers.get("upgrade")?.toLowerCase() !== "websocket") {
          return json({ error: "expected websocket" }, 426);
        }
        // Crew: dialDeviceRoom's caller-device proof needs plugin keys, which
        // stay unrouted here, so no client dial is stamped (`fromDevice`).
        const role = url.searchParams.get("role") === "host" ? "host" : "client";
        const connId = url.searchParams.get("connId") ?? crypto.randomUUID();
        const nudgeAck = role === "host" && url.searchParams.get("nudgeAck") === "1" ? "&nudgeAck=1" : "";
        return forward(
          env.DEVICE_ROOMS,
          `d2/${deviceId}`,
          request,
          auth,
          "/ws",
          `?role=${role}&connId=${encodeURIComponent(connId)}${nudgeAck}`,
          undefined,
          undefined,
          runnerEpoch
        );
      }
      if (parts[2] === "sidecar" && parts[3] && /^[a-z0-9-]{1,64}$/.test(parts[3])) {
        return forward(env.DEVICE_ROOMS, `d2/${deviceId}`, request, auth, `/sidecar/${parts[3]}`, "");
      }
      if (parts[2] === "status") {
        return forward(env.DEVICE_ROOMS, `d2/${deviceId}`, request, auth, "/status", "");
      }
      if (parts[2] === "nudge" && request.method === "POST") {
        // (Crew: no Cloud machines to wake; the nudge queues as for any host.)
        return forward(env.DEVICE_ROOMS, `d2/${deviceId}`, request, auth, "/nudge", "");
      }
    }

    if (parts[0] === "blob" && parts.length === 4 && parts[2] === "attachments" && ID_RE.test(parts[1]) && ID_RE.test(parts[3])) {
      return handleAttachmentBlob(request, env, auth, parts[1], parts[3]);
    }

    if (parts[0] === "blob" && parts.length === 3 && ID_RE.test(parts[1])) {
      const partId = safeDecode(parts[2]);
      if (partId === undefined || !PART_RE.test(partId)) {
        return json({ error: "bad part id" }, 400);
      }
      return handleToolSidecarBlob(request, env, auth, parts[1], partId, MAX_TOOL_BLOB_BYTES);
    }

    // ── retired attachment mirror (clients ≤0.1.62): crew/router.ts answers
    //    410, never acknowledging bytes it discards ──────────────────────────

    return json({ error: "not_found" }, 404);
};

export default {
  async fetch(request: Request, env: Env, ctx: ExecutionContext): Promise<Response> {
    const url = new URL(request.url);
    return withEdgeFetchErrorHandling(request, env, ctx, url, () => routeFetch(request, env));
  },

  scheduled(controller: ScheduledController, env: Env, ctx: ExecutionContext): void {
    ctx.waitUntil(
      Promise.all([
        runCloudCron(env, controller.scheduledTime).catch((err) => {
          console.error("edge: cloud cron failed", String(err));
          return captureWorkerError(env, err, { handler: "scheduled", path: "cron:cloud" });
        }),
        runErrorRetentionCron(env, controller.scheduledTime).catch((err) => {
          console.error("edge: error retention cron failed", String(err));
          return captureWorkerError(env, err, { handler: "scheduled", path: "cron:error-retention" });
        })
      ])
    );
  }
} satisfies ExportedHandler<Env>;
