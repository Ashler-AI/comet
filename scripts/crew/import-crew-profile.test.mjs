// node --test scripts/crew/import-crew-profile.test.mjs
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { test } from "node:test";
import {
  agentSessions,
  carrySessions,
  checkCrew,
  checkInto,
  claudeProjectDir,
  copyName,
  pruneCopies,
  sessionFiles,
  snapshot,
} from "./import-crew-profile.mjs";

const hasSqlite = spawnSync("sqlite3", ["-version"]).status === 0;
const write = (file, text = "x") => {
  mkdirSync(path.dirname(file), { recursive: true });
  writeFileSync(file, text);
};

test("it writes only into a zgx data folder, and reads only a Crew 0.2 one", () => {
  checkInto("/Users/a/.crew-zgx-canary");
  checkInto("/Users/a/.crew-zgx-dev");
  for (const into of ["/Users/a/.crew-staging", "/Users/a/.crew", "/Users/a/.zeron", "/Users/a/.crew-zgx-"]) {
    assert.throws(() => checkInto(into), /isn't a Crew zgx data folder/, into);
  }
  checkCrew("/Users/a/.crew-staging");
  checkCrew("/Users/a/.crew");
  for (const crew of ["/Users/a/.crew-zgx-canary", "/Users/a/.zeron", "/Users/a/crew"]) {
    assert.throws(() => checkCrew(crew), /isn't a Crew 0.2 data folder/, crew);
  }
});

test("a copy is named for its Crew and the minute it was taken", () => {
  assert.equal(copyName("/Users/a/.crew-staging", new Date("2026-11-30T17:20:59Z")), "crew-staging-20261130T1720");
});

test("only this Mac's chats with a saved session are carried", () => {
  const chat = (id, fields, deleted = false) => ({ kind: "chats", id, deleted, fields });
  const rows = [
    chat("a", { deviceId: "mac", harnessSessionId: "s-a", harnessSessionHarness: "codex", harnessSessionCwd: "/w" }),
    chat("b", { deviceId: "mac", harnessSessionId: "s-b", config: { harness: "claude-code" }, cwd: "/x" }),
    chat("c", { deviceId: "devbox", harnessSessionId: "s-c" }),
    chat("d", { deviceId: "mac", harnessSessionId: "" }),
    chat("e", { deviceId: "mac", harnessSessionId: "../../etc" }),
    chat("f", { deviceId: "mac", harnessSessionId: "s-f" }, true),
    { kind: "spaces", id: "p", fields: { deviceId: "mac" } },
  ];
  assert.deepEqual(agentSessions(rows, "mac"), [
    { chatId: "a", harness: "codex", sessionId: "s-a", cwd: "/w" },
    { chatId: "b", harness: "claude-code", sessionId: "s-b", cwd: "/x" },
  ]);
});

test("each harness's saved session is found where it keeps them", () => {
  const from = mkdtempSync(path.join(tmpdir(), "crew-home-"));
  const managed = mkdtempSync(path.join(tmpdir(), "crew-managed-"));
  assert.equal(claudeProjectDir("/Users/a/.crew-staging/worktrees/x"), "-Users-a--crew-staging-worktrees-x");
  write(path.join(from, ".claude/projects/-w-repo/c1.jsonl"));
  write(path.join(from, ".claude/projects/-w-repo/c1/subagents/agent-1.jsonl"));
  write(path.join(from, ".claude/projects/-elsewhere/c2.jsonl"));
  write(path.join(from, ".codex/sessions/2026/11/02/rollout-2026-11-02T14-27-20-x1.jsonl.zst"));
  write(path.join(from, ".codex/archived_sessions/rollout-2026-10-01T00-00-00-x2.jsonl"));
  write(path.join(from, ".omp/agent/sessions/-repo/2026-10-26T19-39-49-565Z_o1.jsonl"));
  write(path.join(from, ".omp/agent/sessions/-repo/2026-10-26T19-39-49-565Z_o1/artifact.txt"));
  write(path.join(from, ".omp/agent/sessions/-repo/.2026-10-26T19-39-49-565Z_o1.jsonl.lock.os"));
  write(path.join(managed, "antigravity-acp/conversations/g1.db"));
  write(path.join(managed, "antigravity-acp/conversations/g1.meta"));
  write(path.join(managed, "antigravity-acp/brain/g1/task.md"));
  const options = { from, antigravityHomes: [managed, path.join(from, ".gemini")] };
  const rel = (session) => sessionFiles(session, options).map(([, relative]) => relative).sort();

  assert.deepEqual(rel({ harness: "claude-code", sessionId: "c1", cwd: "/w/repo" }), [
    ".claude/projects/-w-repo/c1",
    ".claude/projects/-w-repo/c1.jsonl",
  ]);
  assert.deepEqual(rel({ harness: "claude-code", sessionId: "c2", cwd: "/moved" }), [".claude/projects/-elsewhere/c2.jsonl"]);
  assert.deepEqual(rel({ harness: "codex", sessionId: "x1" }), [".codex/sessions/2026/11/02/rollout-2026-11-02T14-27-20-x1.jsonl.zst"]);
  assert.deepEqual(rel({ harness: "codex", sessionId: "x2" }), [".codex/archived_sessions/rollout-2026-10-01T00-00-00-x2.jsonl"]);
  assert.deepEqual(rel({ harness: "omp", sessionId: "o1" }), [
    ".omp/agent/sessions/-repo/2026-10-26T19-39-49-565Z_o1",
    ".omp/agent/sessions/-repo/2026-10-26T19-39-49-565Z_o1.jsonl",
  ]);
  assert.deepEqual(rel({ harness: "antigravity", sessionId: "g1" }), [
    ".gemini/antigravity-acp/brain/g1",
    ".gemini/antigravity-acp/conversations/g1.db",
    ".gemini/antigravity-acp/conversations/g1.meta",
  ]);
  assert.deepEqual(rel({ harness: "claude-code", sessionId: "gone", cwd: "/w/repo" }), []);
});

test("a snapshot copies the store and uploads, reading Crew only; sessions keep what's written here and follow what grew", { skip: !hasSqlite }, () => {
  const root = mkdtempSync(path.join(tmpdir(), "crew-import-"));
  const crew = path.join(root, ".crew-staging");
  const profile = path.join(crew, "profiles/scaffold/k1");
  mkdirSync(profile, { recursive: true });
  write(path.join(crew, "device-id"), "crew-mac\n");
  write(path.join(profile, "uploads/ab12cd34-shot.png"), "png");
  const registry = JSON.stringify({
    v: 1,
    rows: [
      { kind: "chats", id: "a", fields: { deviceId: "crew-mac", harnessSessionId: "c1", harnessSessionHarness: "claude-code", harnessSessionCwd: "/w/repo" } },
      { kind: "chats", id: "b", fields: { deviceId: "crew-mac", harnessSessionId: "c3", harnessSessionHarness: "claude-code", harnessSessionCwd: "/w/repo" } },
    ],
  });
  const db = path.join(profile, "docs.sqlite3");
  const made = spawnSync("sqlite3", [db, `PRAGMA journal_mode=WAL; CREATE TABLE snapshots (doc_id TEXT PRIMARY KEY, bytes BLOB NOT NULL, saved_at INTEGER NOT NULL); INSERT INTO snapshots VALUES ('registry1', CAST('${registry.replaceAll("'", "''")}' AS BLOB), 1), ('a', x'01', 1);`]);
  assert.equal(made.status, 0, String(made.stderr));
  const before = readFileSync(db);

  const into = path.join(root, ".crew-zgx-canary");
  const result = snapshot({ crew, into, name: "crew-staging-test" });
  const copy = path.join(into, "imports/crew-staging-test");
  assert.equal(result.copy, copy);
  assert.equal(result.docs, 2);
  assert.deepEqual(readFileSync(db), before, "Crew's store is unchanged");
  assert.equal(readFileSync(path.join(copy, "uploads/ab12cd34-shot.png"), "utf8"), "png");
  const description = JSON.parse(readFileSync(path.join(copy, "crew-source.json"), "utf8"));
  assert.equal(description.deviceId, "crew-mac");
  assert.equal(description.uploadsRoot, path.join(profile, "uploads"));
  assert.throws(() => snapshot({ crew, into, name: "crew-staging-test" }), /exists/);

  const from = path.join(root, "home");
  write(path.join(from, ".claude/projects/-w-repo/c1.jsonl"), "crew's");
  write(path.join(from, ".claude/projects/-w-repo/c3.jsonl"), "crew's");
  const toHome = path.join(into, "home");
  write(path.join(toHome, ".claude/projects/-w-repo/c3.jsonl"), "zgx's own");
  assert.deepEqual(carrySessions(copy, { toHome, from }), { "claude-code": { sessions: 2, carried: 1, refreshed: 0, kept: 1, missing: 0 } });
  assert.equal(readFileSync(path.join(toHome, ".claude/projects/-w-repo/c1.jsonl"), "utf8"), "crew's");
  assert.equal(readFileSync(path.join(toHome, ".claude/projects/-w-repo/c3.jsonl"), "utf8"), "zgx's own");
  assert.ok(existsSync(path.join(from, ".claude/projects/-w-repo/c1.jsonl")), "the original stays");

  // Crew goes on: c1 grows there (untouched here), c3 too (written here).
  write(path.join(from, ".claude/projects/-w-repo/c1.jsonl"), "crew's\nmore");
  write(path.join(from, ".claude/projects/-w-repo/c3.jsonl"), "crew's\nmore");
  assert.deepEqual(carrySessions(copy, { toHome, from }), { "claude-code": { sessions: 2, carried: 0, refreshed: 1, kept: 1, missing: 0 } });
  assert.equal(readFileSync(path.join(toHome, ".claude/projects/-w-repo/c1.jsonl"), "utf8"), "crew's\nmore");
  assert.equal(readFileSync(path.join(toHome, ".claude/projects/-w-repo/c3.jsonl"), "utf8"), "zgx's own");
  // A devbox's engine runs its agents in the real home: its sessions are in
  // place, and carrying them onto themselves keeps them as they are.
  assert.deepEqual(carrySessions(copy, { toHome: from, from }), { "claude-code": { sessions: 2, carried: 0, refreshed: 0, kept: 2, missing: 0 } });
  assert.equal(readFileSync(path.join(from, ".claude/projects/-w-repo/c1.jsonl"), "utf8"), "crew's\nmore");
});

test("a refresh lets go of older copies' stores, keeping their uploads and the new copy", () => {
  const into = mkdtempSync(path.join(tmpdir(), "crew-prune-"));
  for (const name of ["crew-staging-1", "crew-staging-2"]) {
    write(path.join(into, "imports", name, "crew-source.json"), "{}");
    write(path.join(into, "imports", name, "docs.sqlite3"), "db");
    write(path.join(into, "imports", name, "uploads", "ab12cd34-shot.png"), "png");
  }
  write(path.join(into, "imports", "something-else", "docs.sqlite3"), "not a copy");
  const keep = path.join(into, "imports", "crew-staging-2");
  assert.deepEqual(pruneCopies(into, keep), ["crew-staging-1"]);
  assert.ok(!existsSync(path.join(into, "imports/crew-staging-1/docs.sqlite3")));
  assert.ok(existsSync(path.join(into, "imports/crew-staging-1/uploads/ab12cd34-shot.png")), "its uploads stay");
  assert.ok(existsSync(path.join(keep, "docs.sqlite3")), "the new copy stays");
  assert.ok(existsSync(path.join(into, "imports/something-else/docs.sqlite3")), "not a Crew copy: left alone");
});
