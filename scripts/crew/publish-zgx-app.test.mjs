// node --test scripts/crew/publish-zgx-app.test.mjs
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { chmodSync, mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { test } from "node:test";
import { FEEDS, checkRelease, compareVersions, feedOf, publish } from "./publish-zgx-app.mjs";

const CANARY = FEEDS.canary;
const { bucket: BUCKET, manifest: MANIFEST } = CANARY;

test("versions order as crates/update orders them", () => {
  for (const [newer, older] of [
    ["0.3.20-zgx.20261130.2", "0.3.20-zgx.20261130.1"],
    ["0.3.20-zgx.20261130.10", "0.3.20-zgx.20261130.9"],
    ["0.3.20-zgx.20261201.1", "0.3.20-zgx.20261130.12"],
    ["0.3.21-zgx.20261201.1", "0.3.20-zgx.20261215.1"],
    ["0.3.20", "0.3.20-zgx.20261130.1"],
    ["0.3.20-zgx.20261130.1.1", "0.3.20-zgx.20261130.1"],
  ]) {
    assert.equal(compareVersions(newer, older), 1, `${newer} > ${older}`);
    assert.equal(compareVersions(older, newer), -1, `${older} < ${newer}`);
  }
  assert.equal(compareVersions("0.3.20-zgx.20261130.1", "0.3.20-zgx.20261130.1"), 0);
  assert.throws(() => compareVersions("canary", "0.3.20"));
});

const VERSION = "0.3.20-zgx.20261130.2";
const tarballOf = (of, version = VERSION) => `${of.prefix}-${version}-macos-arm64-app.tar.gz`;
const TARBALL = tarballOf(CANARY);

/** A packager's feed directory for `of`. */
function feed({ of = CANARY, version = VERSION, sha = null, extra = null } = {}) {
  const dir = mkdtempSync(path.join(tmpdir(), "feed-test-"));
  const tarball = tarballOf(of, version);
  writeFileSync(path.join(dir, tarball), "app bytes");
  const sha256 = sha ?? createHash("sha256").update("app bytes").digest("hex");
  writeFileSync(path.join(dir, of.manifest), JSON.stringify({ version, files: { [tarball]: { sha256 } } }) + "\n");
  if (extra) writeFileSync(path.join(dir, extra), "x");
  return dir;
}

test("only the packager's release passes", () => {
  assert.equal(checkRelease(CANARY, feed(), VERSION).tarball, TARBALL);
  assert.throws(() => checkRelease(CANARY, feed(), "0.3.20"), /release's version/);
  assert.throws(() => checkRelease(CANARY, feed({ version: "0.3.20-zgx.20261130.1" }), VERSION), /manifest says/);
  assert.throws(() => checkRelease(CANARY, feed({ sha: "0".repeat(64) }), VERSION), /SHA-256/);
  assert.throws(() => checkRelease(CANARY, feed({ extra: "install.sh" }), VERSION), /holds/);
});

test("each flavour's feed is its Edge's bucket, with the packager's and the updater's names", () => {
  assert.equal(feedOf("canary"), CANARY);
  assert.equal(feedOf("production"), FEEDS.production);
  for (const other of ["staging", "toString", "__proto__", ""]) assert.throws(() => feedOf(other), /no feed/);
  const read = (file) => readFileSync(new URL(file, import.meta.url), "utf8");
  const releases = (config) => read(config).match(/"binding": "RELEASES", "bucket_name": "([^"]+)"/)?.[1];
  assert.equal(releases("../../edge/wrangler.crew-zgx-staging.jsonc"), FEEDS.canary.bucket);
  assert.equal(releases("../../edge/wrangler.crew-zgx-production.jsonc"), FEEDS.production.bucket);
  const packager = read("./package-zgx-app");
  const updater = read("../../crates/update/src/crew.rs");
  for (const of of Object.values(FEEDS)) {
    assert.ok(packager.includes(`FEED_MANIFEST="${of.manifest}"`) && packager.includes(`FEED_PREFIX="${of.prefix}"`), of.prefix);
    assert.ok(updater.includes(`"${of.manifest}"`) && updater.includes(`"${of.prefix}"`), of.prefix);
  }
});

test("a production release checks as production's, and never as the canary's", () => {
  const production = FEEDS.production;
  const dir = feed({ of: production });
  assert.equal(checkRelease(production, dir, VERSION).tarball, tarballOf(production));
  assert.throws(() => checkRelease(CANARY, dir, VERSION));
  assert.throws(() => checkRelease(production, feed(), VERSION));
});

/** A wrangler stand-in: a bucket in a directory, and a log of calls. */
function fakeWrangler(publishedVersion, of = CANARY) {
  const dir = mkdtempSync(path.join(tmpdir(), "fake-wrangler-"));
  const store = path.join(dir, "store.json");
  const objects = {};
  if (publishedVersion) objects[`${of.bucket}/releases/${of.manifest}`] = JSON.stringify({ version: publishedVersion, files: {} });
  writeFileSync(store, JSON.stringify(objects));
  const bin = path.join(dir, "wrangler");
  writeFileSync(bin, `#!/usr/bin/env node
const fs = require("node:fs");
const store = ${JSON.stringify(store)};
const objects = JSON.parse(fs.readFileSync(store, "utf8"));
const [, , r2, object, verb, key, ...rest] = process.argv;
const flag = (name) => rest[rest.indexOf(name) + 1];
if (r2 !== "r2" || object !== "object" || !rest.includes("--remote")) { console.error("bad call"); process.exit(2); }
fs.appendFileSync(store + ".log", verb + " " + key + "\\n");
if (verb === "get") {
  if (!(key in objects)) { console.error("The specified key does not exist."); process.exit(1); }
  fs.writeFileSync(flag("--file"), objects[key]);
} else if (verb === "put") {
  objects[key] = fs.readFileSync(flag("--file"), "utf8");
  fs.writeFileSync(store, JSON.stringify(objects));
}
`);
  chmodSync(bin, 0o755);
  return { bin, log: () => readFileSync(`${store}.log`, "utf8").trim().split("\n"), objects: () => JSON.parse(readFileSync(store, "utf8")) };
}

test("a newer release goes up app first, manifest last, and reads back", () => {
  const dir = feed();
  const wrangler = fakeWrangler("0.3.20-zgx.20261130.1");
  publish(CANARY, dir, VERSION, wrangler.bin);
  assert.deepEqual(wrangler.log(), [
    `get ${BUCKET}/releases/${MANIFEST}`,
    `put ${BUCKET}/releases/${TARBALL}`,
    `put ${BUCKET}/releases/${MANIFEST}`,
    `get ${BUCKET}/releases/${MANIFEST}`,
  ]);
  assert.equal(wrangler.objects()[`${BUCKET}/releases/${MANIFEST}`], readFileSync(path.join(dir, MANIFEST), "utf8"));
});

test("the first release publishes; an older or the same one is refused untouched", () => {
  const first = fakeWrangler(null);
  publish(CANARY, feed(), VERSION, first.bin);
  assert.equal(first.log().filter((line) => line.startsWith("put")).length, 2);
  for (const was of [VERSION, "0.3.20-zgx.20261201.1"]) {
    const wrangler = fakeWrangler(was);
    assert.throws(() => publish(CANARY, feed(), VERSION, wrangler.bin), /isn't newer/);
    assert.deepEqual(wrangler.log(), [`get ${BUCKET}/releases/${MANIFEST}`]);
  }
});

test("production publishes to its own bucket only, after its own last release", () => {
  const production = FEEDS.production;
  const wrangler = fakeWrangler("0.3.20-zgx.20261130.1", production);
  publish(production, feed({ of: production }), VERSION, wrangler.bin);
  const tarball = tarballOf(production);
  assert.deepEqual(wrangler.log(), [
    `get ${production.bucket}/releases/${production.manifest}`,
    `put ${production.bucket}/releases/${tarball}`,
    `put ${production.bucket}/releases/${production.manifest}`,
    `get ${production.bucket}/releases/${production.manifest}`,
  ]);
  assert.ok(Object.keys(wrangler.objects()).every((key) => key.startsWith(`${production.bucket}/`)));
  // Its first release needs nothing in its bucket yet.
  const fresh = fakeWrangler(null, production);
  publish(production, feed({ of: production }), VERSION, fresh.bin);
  assert.equal(fresh.log().filter((line) => line.startsWith("put")).length, 2);
});
