#!/usr/bin/env node
// Publish a Crew zgx app's release to its flavour's private feed
// (docs/crew/zgx-thin-port.md, "Updates"): the app tarball, then the manifest
// that names it, into that feed's own R2 bucket, which only its Edge serves (to
// the signed in, as /api/releases/<file>), and which the installed app updates
// itself from (crates/update `crew`):
//
//   canary      Crew zgx Canary.app: crew-zgx-edge-staging's bucket
//   production  production's Crew.app: crew-zgx-edge-production's bucket
//
// Run by .github/workflows/crew-zgx-canary.yml's publish job with its
// environment's Cloudflare token (comet-staging's for the canary, comet-
// production's for production), which can write other buckets in Crew's
// account. So this script names each feed's one bucket itself, publishes only
// what the packager wrote (the manifest and the one tarball it names, checksum
// and version matching), and refuses a release that isn't newer than the one
// already published.
//
//   node scripts/crew/publish-zgx-app.mjs <canary|production> <feed dir> <version> <wrangler>

import { createHash } from "node:crypto";
import { spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, readdirSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";

/** Each flavour's feed: its bucket (its Edge's `RELEASES`), and the names the
 * packager (scripts/crew/package-zgx-app) and the updater use in it. */
export const FEEDS = Object.freeze({
  canary: Object.freeze({
    bucket: "crew-zgx-staging-releases",
    manifest: "desktop-zgx-canary-manifest.json",
    prefix: "crew-zgx-canary",
  }),
  production: Object.freeze({
    bucket: "crew-zgx-production-releases",
    manifest: "desktop-zgx-production-manifest.json",
    prefix: "crew-zgx-production",
  }),
});
const RELEASE_RE = /^\d+\.\d+\.\d+-zgx(\.[1-9]\d*)+$/;

/** `flavor`'s feed; throws for anything else. */
export function feedOf(flavor) {
  if (!Object.hasOwn(FEEDS, flavor)) throw new Error(`no feed for ${JSON.stringify(flavor)}: canary or production`);
  return FEEDS[flavor];
}

/** A version as crates/update reads it: dotted numbers, then semver's
 * prerelease identifiers (`0.3.20-zgx.20261130.1`). Null when it isn't one. */
export function parseVersion(text) {
  const value = String(text).trim().replace(/^v/, "");
  const dash = value.indexOf("-");
  const core = (dash < 0 ? value : value.slice(0, dash)).split(".");
  if (!core.every((part) => /^\d+$/.test(part))) return null;
  if (dash < 0) return { core: core.map(Number), pre: [] };
  const pre = value.slice(dash + 1).split(".");
  if (!pre.every((id) => /^[0-9A-Za-z-]+$/.test(id))) return null;
  return { core: core.map(Number), pre: pre.map((id) => (/^\d+$/.test(id) ? Number(id) : id.toLowerCase())) };
}

const compareLists = (a, b, compareItem) => {
  for (let i = 0; i < Math.min(a.length, b.length); i++) {
    const order = compareItem(a[i], b[i]);
    if (order !== 0) return order;
  }
  return Math.sign(a.length - b.length);
};

// Numeric identifiers sort below alphanumeric ones (semver 11.4.3).
const compareIds = (a, b) =>
  typeof a === typeof b ? (a < b ? -1 : a > b ? 1 : 0) : typeof a === "number" ? -1 : 1;

/** crates/update's order (`version_newer`): -1, 0 or 1. A release outranks
 * its prereleases. Throws on anything that isn't a version. */
export function compareVersions(a, b) {
  const [x, y] = [parseVersion(a), parseVersion(b)];
  if (!x || !y) throw new Error(`not comparable: ${JSON.stringify(a)} and ${JSON.stringify(b)}`);
  const core = compareLists(x.core, y.core, (p, q) => Math.sign(p - q));
  if (core !== 0) return core;
  if (!x.pre.length || !y.pre.length) return Math.sign(y.pre.length - x.pre.length);
  return compareLists(x.pre, y.pre, compareIds);
}

/** The release of `feed` in `dir`, checked: the manifest and exactly the
 * tarball it names, its SHA-256 and version the packager's. */
export function checkRelease(feed, dir, version) {
  if (!RELEASE_RE.test(version)) throw new Error(`${version} isn't a release's version (<workspace>-zgx.<date>.<n>)`);
  const manifestText = readFileSync(path.join(dir, feed.manifest), "utf8");
  const manifest = JSON.parse(manifestText);
  const tarball = `${feed.prefix}-${version}-macos-arm64-app.tar.gz`;
  if (manifest.version !== version) throw new Error(`the manifest says ${manifest.version}, not ${version}`);
  const files = Object.keys(manifest.files ?? {});
  if (files.length !== 1 || files[0] !== tarball) throw new Error(`the manifest lists ${JSON.stringify(files)}, not ${tarball}`);
  const present = readdirSync(dir).sort();
  if (JSON.stringify(present) !== JSON.stringify([tarball, feed.manifest].sort())) {
    throw new Error(`the feed directory holds ${JSON.stringify(present)}`);
  }
  const sha256 = createHash("sha256").update(readFileSync(path.join(dir, tarball))).digest("hex");
  if (manifest.files[tarball]?.sha256 !== sha256) throw new Error(`${tarball}'s SHA-256 is ${sha256}, not the manifest's`);
  return { manifest: manifestText, tarball };
}

function wrangler(bin, args) {
  const run = spawnSync(bin, ["r2", "object", ...args, "--remote"], { encoding: "utf8" });
  return { ok: run.status === 0, output: `${run.stdout ?? ""}${run.stderr ?? ""}` };
}

/** `feed`'s published manifest, or null before its first release. */
function published(feed, bin, scratch) {
  const file = path.join(scratch, "published.json");
  const got = wrangler(bin, ["get", `${feed.bucket}/releases/${feed.manifest}`, "--file", file]);
  if (got.ok) return readFileSync(file, "utf8");
  if (/does not exist|not found|NoSuchKey|10007/i.test(got.output)) return null;
  throw new Error(`reading the published manifest failed:\n${got.output}`);
}

function put(feed, bin, file, key, contentType) {
  const done = wrangler(bin, ["put", `${feed.bucket}/releases/${key}`, "--file", file, "--content-type", contentType]);
  if (!done.ok) throw new Error(`uploading ${key} failed:\n${done.output}`);
}

export function publish(feed, dir, version, bin) {
  const { manifest, tarball } = checkRelease(feed, dir, version);
  const scratch = mkdtempSync(path.join(tmpdir(), "crew-zgx-feed-"));
  try {
    const current = published(feed, bin, scratch);
    if (current !== null) {
      const was = JSON.parse(current).version;
      if (compareVersions(version, was) <= 0) throw new Error(`${version} isn't newer than the published ${was}`);
      console.log(`replacing ${was}`);
    }
    // The app first: the manifest names only what is already there.
    put(feed, bin, path.join(dir, tarball), tarball, "application/octet-stream");
    put(feed, bin, path.join(dir, feed.manifest), feed.manifest, "application/json");
    if (published(feed, bin, scratch) !== manifest) throw new Error("the published manifest doesn't read back as written");
    console.log(`published ${version}: ${feed.bucket}/releases/${tarball}, then ${feed.manifest}`);
  } finally {
    rmSync(scratch, { recursive: true, force: true });
  }
}

if (import.meta.url === `file://${process.argv[1]}`) {
  const [flavor, dir, version, bin] = process.argv.slice(2);
  if (!flavor || !dir || !version || !bin) {
    console.error("usage: node scripts/crew/publish-zgx-app.mjs <canary|production> <feed dir> <version> <wrangler>");
    process.exit(2);
  }
  try {
    publish(feedOf(flavor), dir, version, bin);
  } catch (error) {
    console.error(`publish-zgx-app: ${error.message}`);
    process.exit(1);
  }
}
