import { afterEach, describe, expect, it, vi } from "vitest";
import { exportPKCS8, generateKeyPair } from "jose";
import { fetchReleaseObject, type ReleaseFeedEnv } from "./release-feed";

const env: ReleaseFeedEnv = {
  COMET_RELEASES_GCS_BUCKET: "private-releases",
  GCP_RELEASE_SERVICE_ACCOUNT_EMAIL: "release-reader@example.invalid",
  GCP_RELEASE_SERVICE_ACCOUNT_PRIVATE_KEY: "unused"
};

afterEach(() => vi.unstubAllGlobals());

describe("authenticated private GCS release feed", () => {
  it("proxies the legacy staging manifest, archive and signature with fresh server credentials", async () => {
    const files = [
      "desktop-staging-manifest.json",
      "comet-staging-0.2.114-macos-arm64-app.tar.gz",
      "comet-staging-0.2.114-macos-arm64-app.tar.gz.sig"
    ];
    const manifest = JSON.stringify({
      version: "0.2.114",
      files: { [files[1]]: { sha256: "a".repeat(64) } }
    });
    const bodies = [manifest, "archive bytes", "signature bytes"];
    let fetched = 0;
    const upstream = vi.fn(async () => new Response(bodies[fetched++], {
      headers: { "content-type": "application/octet-stream", etag: '"digest"' }
    }));
    vi.stubGlobal("fetch", upstream);
    let issued = 0;
    const accessToken = vi.fn(async () => `server-token-${++issued}`);

    for (const [index, file] of files.entries()) {
      const response = await fetchReleaseObject(env, file, "GET", accessToken);
      expect(await response.text()).toBe(bodies[index]);
      expect(response.headers.get("etag")).toBe('"digest"');
      expect(response.headers.get("cache-control")).toBe(index === 0
        ? "private, no-store"
        : "private, max-age=31536000, immutable");
      expect(upstream).toHaveBeenNthCalledWith(index + 1,
        `https://storage.googleapis.com/download/storage/v1/b/private-releases/o/releases%2F${file}?alt=media`,
        { method: "GET", headers: { authorization: `Bearer server-token-${index + 1}` }, redirect: "manual" }
      );
    }
    expect(accessToken).toHaveBeenCalledTimes(3);
  });

  it.each([
    "manifest.json", "SHA256SUMS", "latest.txt", "install.sh",
    "desktop-manifest.json", "desktop-SHA256SUMS", "desktop-latest.txt",
    "desktop-staging-manifest.json", "desktop-staging-SHA256SUMS", "desktop-staging-latest.txt",
    "scaffold-manifest.json", "scaffold-SHA256SUMS", "scaffold-latest.txt"
  ])("never caches the moving %s alias", async (file) => {
    vi.stubGlobal("fetch", vi.fn(async () => new Response("release bytes")));
    const response = await fetchReleaseObject(env, file, "GET", async () => "token");
    expect(response.headers.get("cache-control")).toBe("private, no-store");
  });

  it("preserves HEAD metadata without returning a body or upstream private headers", async () => {
    const upstream = vi.fn(async () => new Response(null, { headers: {
      "content-type": "application/gzip", "content-length": "123",
      "content-disposition": 'attachment; filename="comet.tar.gz"',
      etag: '"digest"', "last-modified": "Tue, 20 Oct 2026 00:00:00 GMT",
      "set-cookie": "upstream-private=value", "x-goog-meta-private": "private"
    } }));
    vi.stubGlobal("fetch", upstream);
    const response = await fetchReleaseObject(env, "comet-0.2.114-linux-x86_64.tar.gz", "HEAD", async () => "token");
    expect(upstream).toHaveBeenCalledWith(expect.any(String), expect.objectContaining({ method: "HEAD" }));
    expect(await response.text()).toBe("");
    expect(response.headers.get("content-length")).toBe("123");
    expect(response.headers.get("content-disposition")).toBe('attachment; filename="comet.tar.gz"');
    expect(response.headers.get("last-modified")).toBe("Tue, 20 Oct 2026 00:00:00 GMT");
    expect(response.headers.get("set-cookie")).toBeNull();
    expect(response.headers.get("x-goog-meta-private")).toBeNull();
  });

  it.each([302, 401, 403, 404, 500])("fails closed on upstream %s without redirect or fallback", async (status) => {
    const upstream = vi.fn(async () => new Response("private upstream details", {
      status, headers: { location: "https://public.invalid/release" }
    }));
    vi.stubGlobal("fetch", upstream);
    const response = await fetchReleaseObject(env, "desktop-staging-manifest.json", "GET", async () => "token");
    expect(response.status).toBe(status === 404 ? 404 : 502);
    expect(await response.json()).toEqual({ error: status === 404 ? "not_found" : "release_fetch_failed" });
    expect(response.headers.get("cache-control")).toBe("private, no-store");
    expect(response.headers.get("location")).toBeNull();
    expect(upstream).toHaveBeenCalledTimes(1);
  });

  it("fails closed when bindings, credentials or storage are unavailable", async () => {
    const upstream = vi.fn(async () => { throw new Error("private network detail"); });
    vi.stubGlobal("fetch", upstream);
    expect((await fetchReleaseObject({}, "manifest.json", "GET")).status).toBe(503);
    expect((await fetchReleaseObject({ COMET_RELEASES_GCS_BUCKET: "private-releases" }, "manifest.json", "GET")).status).toBe(503);
    expect(upstream).not.toHaveBeenCalled();
    const failedToken = await fetchReleaseObject(env, "manifest.json", "GET", async () => { throw new Error("private credential detail"); });
    expect(await failedToken.json()).toEqual({ error: "release_feed_unavailable" });
    expect(upstream).not.toHaveBeenCalled();
    const failedStorage = await fetchReleaseObject(env, "manifest.json", "HEAD", async () => "token");
    expect(failedStorage.status).toBe(502);
    expect(await failedStorage.text()).toBe("");
    expect(upstream).toHaveBeenCalledTimes(1);
  });

  it.each(["", "../secret", "nested/file", "..", "%2e%2e", "file?alt=json", "a".repeat(201)])("rejects invalid object name %s before obtaining credentials", async (file) => {
    const upstream = vi.fn();
    const accessToken = vi.fn(async () => "token");
    vi.stubGlobal("fetch", upstream);
    expect((await fetchReleaseObject(env, file, "GET", accessToken)).status).toBe(400);
    expect(accessToken).not.toHaveBeenCalled();
    expect(upstream).not.toHaveBeenCalled();
  });

  it("exchanges a signed read-only service-account assertion using the legacy escaped PEM binding", async () => {
    const key = await generateKeyPair("RS256", { extractable: true, modulusLength: 2048 });
    const pem = (await exportPKCS8(key.privateKey)).replaceAll("\n", "\\n");
    let assertion = "";
    const upstream = vi.fn(async (input: string, init?: RequestInit) => {
      if (input === "https://oauth2.googleapis.com/token") {
        expect(init?.method).toBe("POST");
        expect(init?.redirect).toBe("manual");
        const body = new URLSearchParams(init?.body as URLSearchParams);
        expect(body.get("grant_type")).toBe("urn:ietf:params:oauth:grant-type:jwt-bearer");
        assertion = body.get("assertion") ?? "";
        return Response.json({ access_token: "server-only-token" });
      }
      expect(new Headers(init?.headers).get("authorization")).toBe("Bearer server-only-token");
      return new Response("manifest bytes");
    });
    vi.stubGlobal("fetch", upstream);
    const response = await fetchReleaseObject({ ...env, GCP_RELEASE_SERVICE_ACCOUNT_PRIVATE_KEY: pem }, "desktop-staging-manifest.json", "GET");
    expect(response.status).toBe(200);
    const [header, claims, signature] = assertion.split(".");
    const decode = (part: string) => Uint8Array.from(atob(part.replaceAll("-", "+").replaceAll("_", "/")), c => c.charCodeAt(0));
    expect(JSON.parse(new TextDecoder().decode(decode(header)))).toEqual({ alg: "RS256", typ: "JWT" });
    const payload = JSON.parse(new TextDecoder().decode(decode(claims)));
    expect(payload).toMatchObject({
      iss: env.GCP_RELEASE_SERVICE_ACCOUNT_EMAIL,
      aud: "https://oauth2.googleapis.com/token",
      scope: "https://www.googleapis.com/auth/devstorage.read_only"
    });
    expect(payload.exp - payload.iat).toBe(3600);
    expect(await crypto.subtle.verify("RSASSA-PKCS1-v1_5", key.publicKey,
      decode(signature), new TextEncoder().encode(`${header}.${claims}`))).toBe(true);
    expect(upstream).toHaveBeenCalledTimes(2);
  });
});

// Crew zgx's own feeds (wrangler.crew-zgx-staging.jsonc and
// wrangler.crew-zgx-production.jsonc bind RELEASES): the same files and
// headers, from its R2 bucket, never from Google.
describe("Crew zgx's R2 release feed", () => {
  const uploaded = new Date("2026-11-30T12:00:00Z");
  const bucket = (objects: Record<string, string>) => {
    const meta = (key: string) => ({ key, size: objects[key].length, httpEtag: `"etag-${key}"`, uploaded });
    return {
      get: vi.fn(async (key: string) => key in objects ? { ...meta(key), body: new Response(objects[key]).body } : null),
      head: vi.fn(async (key: string) => key in objects ? meta(key) : null)
    };
  };
  const tarball = "crew-zgx-canary-0.3.20-zgx.20261130.1-macos-arm64-app.tar.gz";
  const manifest = JSON.stringify({ version: "0.3.20-zgx.20261130.1", files: { [tarball]: { sha256: "b".repeat(64) } } });

  it("serves the manifest uncached and the app as immutable, without asking Google", async () => {
    const upstream = vi.fn();
    vi.stubGlobal("fetch", upstream);
    const releases = bucket({ "releases/desktop-zgx-canary-manifest.json": manifest, [`releases/${tarball}`]: "app bytes" });
    const feed = { ...env, RELEASES: releases as unknown as R2Bucket };
    const token = vi.fn(async () => "unused");

    const listed = await fetchReleaseObject(feed, "desktop-zgx-canary-manifest.json", "GET", token);
    expect(listed.status).toBe(200);
    expect(await listed.text()).toBe(manifest);
    expect(listed.headers.get("content-type")).toBe("application/json");
    expect(listed.headers.get("cache-control")).toBe("private, no-store");

    const app = await fetchReleaseObject(feed, tarball, "GET", token);
    expect(await app.text()).toBe("app bytes");
    expect(app.headers.get("content-type")).toBe("application/octet-stream");
    expect(app.headers.get("content-length")).toBe("9");
    expect(app.headers.get("etag")).toBe(`"etag-releases/${tarball}"`);
    expect(app.headers.get("cache-control")).toBe("private, max-age=31536000, immutable");

    expect(releases.get).toHaveBeenCalledWith(`releases/${tarball}`);
    expect(upstream).not.toHaveBeenCalled();
    expect(token).not.toHaveBeenCalled();
  });

  // Production's Crew.app's feed (wrangler.crew-zgx-production.jsonc binds
  // its own bucket): its manifest moves with each release too.
  it("serves production's manifest uncached and its app as immutable", async () => {
    const production = "crew-zgx-production-0.3.20-zgx.20261205.1-macos-arm64-app.tar.gz";
    const releases = bucket({
      "releases/desktop-zgx-production-manifest.json": manifest,
      [`releases/${production}`]: "app bytes"
    });
    const feed = { RELEASES: releases as unknown as R2Bucket };
    const listed = await fetchReleaseObject(feed, "desktop-zgx-production-manifest.json", "GET");
    expect(listed.status).toBe(200);
    expect(listed.headers.get("cache-control")).toBe("private, no-store");
    const app = await fetchReleaseObject(feed, production, "GET");
    expect(app.headers.get("cache-control")).toBe("private, max-age=31536000, immutable");
  });

  it("answers HEAD from metadata alone, and 404 for what isn't there", async () => {
    const releases = bucket({ [`releases/${tarball}`]: "app bytes" });
    const feed = { RELEASES: releases as unknown as R2Bucket };
    const head = await fetchReleaseObject(feed, tarball, "HEAD");
    expect(head.status).toBe(200);
    expect(await head.text()).toBe("");
    expect(head.headers.get("content-length")).toBe("9");
    expect(releases.get).not.toHaveBeenCalled();
    const missing = await fetchReleaseObject(feed, "desktop-zgx-canary-manifest.json", "GET");
    expect(missing.status).toBe(404);
    expect(await missing.json()).toEqual({ error: "not_found" });
  });

  it("still refuses names outside the feed's alphabet before reading the bucket", async () => {
    const releases = bucket({});
    const feed = { RELEASES: releases as unknown as R2Bucket };
    for (const file of ["../blobs", "releases/x", "a b"]) {
      expect((await fetchReleaseObject(feed, file, "GET")).status).toBe(400);
    }
    expect(releases.get).not.toHaveBeenCalled();
  });

  it("is unavailable, not Google's, when a bucket read fails", async () => {
    const feed = { RELEASES: { get: async () => { throw new Error("r2 down"); } } as unknown as R2Bucket };
    const response = await fetchReleaseObject(feed, tarball, "GET");
    expect(response.status).toBe(502);
  });
});
