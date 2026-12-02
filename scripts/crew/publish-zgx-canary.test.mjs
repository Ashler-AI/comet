// node --test scripts/crew/publish-zgx-canary.test.mjs
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { chmodSync, mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { test } from "node:test";
import { BUCKET, MANIFEST, checkRelease, compareVersions, publish } from "./publish-zgx-canary.mjs";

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
const TARBALL = `crew-zgx-canary-${VERSION}-macos-arm64-app.tar.gz`;

function feed({ version = VERSION, sha = null, extra = null } = {}) {
  const dir = mkdtempSync(path.join(tmpdir(), "feed-test-"));
  writeFileSync(path.join(dir, TARBALL), "app bytes");
  const sha256 = sha ?? createHash("sha256").update("app bytes").digest("hex");
  writeFileSync(path.join(dir, MANIFEST), JSON.stringify({ version, files: { [TARBALL]: { sha256 } } }) + "\n");
  if (extra) writeFileSync(path.join(dir, extra), "x");
  return dir;
}

test("only the packager's release passes", () => {
  assert.equal(checkRelease(feed(), VERSION).tarball, TARBALL);
  assert.throws(() => checkRelease(feed(), "0.3.20"), /canary's version/);
  assert.throws(() => checkRelease(feed({ version: "0.3.20-zgx.20261130.1" }), VERSION), /manifest says/);
  assert.throws(() => checkRelease(feed({ sha: "0".repeat(64) }), VERSION), /SHA-256/);
  assert.throws(() => checkRelease(feed({ extra: "install.sh" }), VERSION), /holds/);
});

/** A wrangler stand-in: a bucket in a directory, and a log of calls. */
function fakeWrangler(publishedVersion) {
  const dir = mkdtempSync(path.join(tmpdir(), "fake-wrangler-"));
  const store = path.join(dir, "store.json");
  const objects = {};
  if (publishedVersion) objects[`${BUCKET}/releases/${MANIFEST}`] = JSON.stringify({ version: publishedVersion, files: {} });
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
  publish(dir, VERSION, wrangler.bin);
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
  publish(feed(), VERSION, first.bin);
  assert.equal(first.log().filter((line) => line.startsWith("put")).length, 2);
  for (const was of [VERSION, "0.3.20-zgx.20261201.1"]) {
    const wrangler = fakeWrangler(was);
    assert.throws(() => publish(feed(), VERSION, wrangler.bin), /isn't newer/);
    assert.deepEqual(wrangler.log(), [`get ${BUCKET}/releases/${MANIFEST}`]);
  }
});
