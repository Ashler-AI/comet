export type ReleaseFeedEnv = {
  /** Crew zgx's feed (docs/crew/zgx-thin-port.md, "Updates"): each Edge's own
   * bucket (wrangler.crew-zgx-staging.jsonc for the canary's,
   * wrangler.crew-zgx-production.jsonc for production's Crew.app's), whose
   * objects are `releases/<file>`. Unbound, the feed is unavailable. */
  RELEASES?: R2Bucket;
};

// The names that move with each release, and so are never cached: each
// flavour's manifest (scripts/crew/publish-zgx-app.mjs), and /install.sh's.
const LATEST_ALIAS_RE = /^(?:desktop-zgx-(?:canary|production)-manifest\.json|install\.sh)$/;

const errorResponse = (error: string, status: number, method: "GET" | "HEAD"): Response =>
  new Response(method === "HEAD" ? null : JSON.stringify({ error }), {
    status,
    headers: { "content-type": "application/json", "cache-control": "private, no-store" }
  });

// The router authenticates the caller. /api/releases (the app's updater,
// crates/update/src/crew.rs) and /releases serve these same bytes.
export const fetchReleaseObject = async (
  env: ReleaseFeedEnv,
  file: string,
  method: "GET" | "HEAD"
): Promise<Response> => {
  if (!/^[A-Za-z0-9._-]{1,200}$/.test(file) || file.includes("..")) {
    return errorResponse("bad_request", 400, method);
  }
  if (!env.RELEASES) return errorResponse("release_feed_unavailable", 503, method);
  return fetchR2ReleaseObject(env.RELEASES, file, method);
};

// A manifest moves with each release; an artifact's name is its version's.
const cacheControl = (file: string): string =>
  LATEST_ALIAS_RE.test(file) ? "private, no-store" : "private, max-age=31536000, immutable";

/** `file`'s bytes and headers from the feed's bucket (the router has
 * authenticated the caller). */
const fetchR2ReleaseObject = async (
  bucket: R2Bucket,
  file: string,
  method: "GET" | "HEAD"
): Promise<Response> => {
  const key = `releases/${file}`;
  let object: R2Object | R2ObjectBody | null;
  try {
    object = method === "HEAD" ? await bucket.head(key) : await bucket.get(key);
  } catch {
    return errorResponse("release_fetch_failed", 502, method);
  }
  if (!object) return errorResponse("not_found", 404, method);
  const headers = new Headers({
    "content-type": file.endsWith(".json")
      ? "application/json"
      : file.endsWith(".txt") || file.endsWith("SHA256SUMS")
        ? "text/plain; charset=utf-8"
        : "application/octet-stream",
    "content-length": String(object.size),
    etag: object.httpEtag,
    "last-modified": object.uploaded.toUTCString(),
    "cache-control": cacheControl(file)
  });
  const body = method === "GET" && "body" in object ? object.body : null;
  return new Response(body, { status: 200, headers });
};
