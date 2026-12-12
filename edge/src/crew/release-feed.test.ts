import { describe, expect, it, vi } from "vitest";
import { fetchReleaseObject } from "./release-feed";

// Crew zgx's feeds (wrangler.crew-zgx-staging.jsonc and
// wrangler.crew-zgx-production.jsonc bind RELEASES): each from its Edge's own
// R2 bucket.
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

  it("serves the manifest uncached and the app as immutable", async () => {
    const releases = bucket({ "releases/desktop-zgx-canary-manifest.json": manifest, [`releases/${tarball}`]: "app bytes" });
    const feed = { RELEASES: releases as unknown as R2Bucket };

    const listed = await fetchReleaseObject(feed, "desktop-zgx-canary-manifest.json", "GET");
    expect(listed.status).toBe(200);
    expect(await listed.text()).toBe(manifest);
    expect(listed.headers.get("content-type")).toBe("application/json");
    expect(listed.headers.get("cache-control")).toBe("private, no-store");

    const app = await fetchReleaseObject(feed, tarball, "GET");
    expect(await app.text()).toBe("app bytes");
    expect(app.headers.get("content-type")).toBe("application/octet-stream");
    expect(app.headers.get("content-length")).toBe("9");
    expect(app.headers.get("etag")).toBe(`"etag-releases/${tarball}"`);
    expect(app.headers.get("cache-control")).toBe("private, max-age=31536000, immutable");

    expect(releases.get).toHaveBeenCalledWith(`releases/${tarball}`);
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

  it("never caches install.sh, which moves too", async () => {
    const feed = { RELEASES: bucket({ "releases/install.sh": "#!/bin/sh" }) as unknown as R2Bucket };
    const script = await fetchReleaseObject(feed, "install.sh", "GET");
    expect(script.status).toBe(200);
    expect(script.headers.get("cache-control")).toBe("private, no-store");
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
    expect(missing.headers.get("cache-control")).toBe("private, no-store");
  });

  it.each(["", "../blobs", "releases/x", "a b", "..", "%2e%2e", "file?alt=json", "a".repeat(201)])(
    "refuses the name %s before reading the bucket",
    async (file) => {
      const releases = bucket({});
      const feed = { RELEASES: releases as unknown as R2Bucket };
      expect((await fetchReleaseObject(feed, file, "GET")).status).toBe(400);
      expect(releases.get).not.toHaveBeenCalled();
    }
  );

  it("is unavailable without its bucket, and when a bucket read fails", async () => {
    const unbound = await fetchReleaseObject({}, "desktop-zgx-canary-manifest.json", "GET");
    expect(unbound.status).toBe(503);
    expect(await unbound.json()).toEqual({ error: "release_feed_unavailable" });
    const feed = { RELEASES: { get: async () => { throw new Error("r2 down"); } } as unknown as R2Bucket };
    const response = await fetchReleaseObject(feed, tarball, "GET");
    expect(response.status).toBe(502);
    expect(await response.json()).toEqual({ error: "release_fetch_failed" });
  });
});
