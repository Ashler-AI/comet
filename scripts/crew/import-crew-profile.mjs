#!/usr/bin/env node
// Bring a Crew 0.2 desktop's chats into the Crew zgx app on the same Mac, once
// (docs/crew/zgx-upgrade-plan.md, "One-time import"). Crew's own folder is only
// read; everything is written under the zgx app's data folder.
//
//   node scripts/crew/import-crew-profile.mjs snapshot [--crew ~/.crew-staging] [--into ~/.crew-zgx-canary] [--name <name>]
//       A consistent copy of Crew's signed-in profile (SQLite's VACUUM INTO over a
//       read-only connection) and an APFS clone of its uploads, in
//       <into>/imports/<name>/, with crew-source.json (Crew's device id and the
//       uploads folder its transcripts name).
//   node scripts/crew/import-crew-profile.mjs sessions <copy> [--home <agent home>] [--from <home>]
//       Clone the saved agent sessions this Mac's Crew chats resume from (Claude
//       Code, Codex, OMP, Antigravity) into the zgx engine's agent home
//       (<data>/home), so those chats continue there. From a later copy, a
//       session file that only grew in Crew is cloned again; one written here
//       is kept.
//   node scripts/crew/import-crew-profile.mjs status <copy> [--port 27959]
//   node scripts/crew/import-crew-profile.mjs import <copy> [--port 27959]
//       Ask the zgx engine serving <data> what the copy brings, or import it
//       (CrewImportStatus / ImportCrewProfile, crates/engine/src/local_import.rs).
//       A later copy also refreshes the chats an earlier one brought.
//   node scripts/crew/import-crew-profile.mjs refresh [--crew …] [--into …] [--port 27959] [--home <agent home>]
//   (status, import and refresh: `--created-before <RFC 3339>` and `--skip-archived yes` limit them
//   to the chats made before that time and still in use.)
//       All of it at once, for the moment Crew stops being used: a new copy,
//       its sessions, its import; then the older copies' stores are let go
//       (their uploads stay: transcripts read from them).

import { spawnSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, statSync, writeFileSync } from "node:fs";
import { homedir, tmpdir } from "node:os";
import path from "node:path";

export const IMPORTS_DIR = "imports";
export const CREW_SOURCE_FILE = "crew-source.json";
const REGISTRY_DOC_ID = "registry1";

const home = homedir();
const expand = (p) => (p.startsWith("~/") ? path.join(home, p.slice(2)) : path.resolve(p));

/** A zgx data folder this may write into: `.crew-zgx-…` (the thin port's own). */
export function checkInto(into) {
  if (!/^\.crew-zgx-[a-z0-9-]+$/.test(path.basename(into))) {
    throw new Error(`${into} isn't a Crew zgx data folder (.crew-zgx-…)`);
  }
}

/** A Crew 0.2 data folder this may read: `.crew` or `.crew-…`, never a zgx one. */
export function checkCrew(crew) {
  const base = path.basename(crew);
  if (!/^\.crew(-[a-z0-9-]+)?$/.test(base) || base.startsWith(".crew-zgx-")) {
    throw new Error(`${crew} isn't a Crew 0.2 data folder (.crew, .crew-staging, …)`);
  }
}

/** `crew-staging-20261130T1720` for ~/.crew-staging at that minute (UTC). */
export function copyName(crew, now = new Date()) {
  const stamp = now.toISOString().replace(/[-:]/g, "").slice(0, 13);
  return `${path.basename(crew).replace(/^\./, "")}-${stamp}`;
}

const run = (cmd, args, options = {}) => {
  const result = spawnSync(cmd, args, { encoding: "utf8", maxBuffer: 1 << 30, ...options });
  if (result.status !== 0) {
    throw new Error(`${cmd} ${args.slice(0, 2).join(" ")}: ${(result.stderr || result.error?.message || "").trim()}`);
  }
  return result.stdout;
};
const sqlQuote = (text) => `'${String(text).replaceAll("'", "''")}'`;
/** APFS clone (copy-on-write) of a file or folder, so no data is copied; a
 * plain copy where the disk can't clone (CI's Linux). */
const clone = (from, to) => {
  mkdirSync(path.dirname(to), { recursive: true });
  const cloned = process.platform === "darwin" && spawnSync("cp", ["-c", "-R", "-p", from, to]).status === 0;
  if (!cloned) run("cp", ["-R", "-p", from, to]);
};

/** Crew's signed-in profile folder: the one under profiles/scaffold/. */
export function crewProfile(crew, key) {
  const root = path.join(crew, "profiles", "scaffold");
  const keys = readdirSync(root).filter((name) => existsSync(path.join(root, name, "docs.sqlite3")));
  if (key) {
    if (!keys.includes(key)) throw new Error(`no profile ${key} in ${root}`);
    return path.join(root, key);
  }
  if (keys.length !== 1) throw new Error(`${root} has ${keys.length} profiles; name one with --profile`);
  return path.join(root, keys[0]);
}

/** A consistent copy of `db` at `to`, reading it only. A live Crew engine keeps
 * its WAL index, so a read-only connection reads a snapshot while it writes;
 * a stopped one may not, and then its files are cloned and copied from. */
export function copyDatabase(db, to) {
  const readOnly = spawnSync("sqlite3", [`file:${db}?mode=ro`, `VACUUM INTO ${sqlQuote(to)}`], { encoding: "utf8" });
  if (readOnly.status === 0) return "read-only connection";
  rmSync(to, { force: true });
  const scratch = mkdtempSync(path.join(tmpdir(), "crew-db-"));
  try {
    for (const suffix of ["", "-wal", "-shm"]) {
      if (existsSync(db + suffix)) clone(db + suffix, path.join(scratch, "docs.sqlite3" + suffix));
    }
    run("sqlite3", [path.join(scratch, "docs.sqlite3"), `VACUUM INTO ${sqlQuote(to)}`]);
    return "clone of a stopped store";
  } finally {
    rmSync(scratch, { recursive: true, force: true });
  }
}

export function snapshot({ crew, into, name, profile }) {
  checkCrew(crew);
  checkInto(into);
  const source = crewProfile(crew, profile);
  const deviceId = readFileSync(path.join(crew, "device-id"), "utf8").trim();
  if (!deviceId) throw new Error(`${crew}/device-id is empty`);
  const copy = path.join(into, IMPORTS_DIR, name ?? copyName(crew));
  if (existsSync(copy)) throw new Error(`${copy} exists; name another with --name`);
  mkdirSync(copy, { recursive: true });
  const how = copyDatabase(path.join(source, "docs.sqlite3"), path.join(copy, "docs.sqlite3"));
  const check = run("sqlite3", [path.join(copy, "docs.sqlite3"), "PRAGMA quick_check; SELECT count(*) FROM snapshots;"]).trim().split("\n");
  if (check[0] !== "ok") throw new Error(`the copy fails its check: ${check.join(" ")}`);
  if (existsSync(path.join(source, "uploads"))) clone(path.join(source, "uploads"), path.join(copy, "uploads"));
  const description = {
    deviceId,
    uploadsRoot: path.join(source, "uploads"),
    profileRoot: source,
    crewData: crew,
    takenAt: new Date().toISOString(),
  };
  writeFileSync(path.join(copy, CREW_SOURCE_FILE), JSON.stringify(description, null, 2) + "\n");
  return { copy, how, docs: Number(check[1]), ...description };
}

/** The copy's registry rows (Crew 0.2 keeps the registry whole, as JSON). */
export function registryRows(copy) {
  const raw = run("sqlite3", [path.join(copy, "docs.sqlite3"), `SELECT CAST(bytes AS TEXT) FROM snapshots WHERE doc_id = ${sqlQuote(REGISTRY_DOC_ID)}`]);
  if (!raw.trim()) throw new Error("the copy has no registry");
  return JSON.parse(raw).rows ?? [];
}

/** The saved agent sessions of the chats Crew ran on this Mac. */
export function agentSessions(rows, crewDevice) {
  const sessions = [];
  for (const row of rows) {
    const fields = row.fields ?? {};
    if (row.kind !== "chats" || row.deleted || fields.deviceId !== crewDevice) continue;
    const sessionId = fields.harnessSessionId;
    if (typeof sessionId !== "string" || !/^[A-Za-z0-9._-]{1,128}$/.test(sessionId)) continue;
    const harness = fields.harnessSessionHarness ?? fields.config?.harness;
    sessions.push({ chatId: row.id, harness, sessionId, cwd: fields.harnessSessionCwd ?? fields.cwd ?? null });
  }
  return sessions;
}

/** Claude Code keeps a session per folder: the folder's path, every other
 * character a `-`. */
export const claudeProjectDir = (cwd) => cwd.replace(/[^A-Za-z0-9]/g, "-");

const listDir = (dir) => {
  try {
    return readdirSync(dir, { withFileTypes: true });
  } catch {
    return [];
  }
};
const walk = (dir, match, found = [], depth = 0) => {
  for (const entry of listDir(dir)) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory() && depth < 4) walk(full, match, found, depth + 1);
    else if (entry.isFile() && match(entry.name)) found.push(full);
  }
  return found;
};

/** Where one saved session lives, as [file or folder, path relative to the
 * agent home it belongs under]. Empty when it isn't found. */
export function sessionFiles(session, { from, antigravityHomes }) {
  const { harness, sessionId: id, cwd } = session;
  const under = (root, rel) => (existsSync(path.join(root, rel)) ? [[path.join(root, rel), rel]] : []);
  if (harness === "claude-code") {
    const projects = path.join(from, ".claude", "projects");
    let dir = cwd ? claudeProjectDir(cwd) : null;
    if (!dir || !existsSync(path.join(projects, dir, `${id}.jsonl`))) {
      dir = listDir(projects).find((entry) => entry.isDirectory() && existsSync(path.join(projects, entry.name, `${id}.jsonl`)))?.name;
    }
    if (!dir) return [];
    return [...under(from, path.join(".claude", "projects", dir, `${id}.jsonl`)), ...under(from, path.join(".claude", "projects", dir, id))];
  }
  if (harness === "codex") {
    const codex = path.join(from, ".codex");
    return ["sessions", "archived_sessions"].flatMap((folder) =>
      walk(path.join(codex, folder), (name) => name.startsWith("rollout-") && name.includes(id) && /\.jsonl(\.zst)?$/.test(name))
        .map((file) => [file, path.relative(from, file)]));
  }
  if (harness === "omp") {
    const sessions = path.join(from, ".omp", "agent", "sessions");
    const found = [];
    for (const dir of listDir(sessions).filter((entry) => entry.isDirectory())) {
      for (const entry of listDir(path.join(sessions, dir.name))) {
        if (!entry.name.endsWith(`_${id}.jsonl`) && !(entry.isDirectory() && entry.name.endsWith(`_${id}`))) continue;
        const file = path.join(sessions, dir.name, entry.name);
        found.push([file, path.relative(from, file)]);
      }
    }
    return found;
  }
  if (harness === "antigravity") {
    for (const gemini of antigravityHomes) {
      const acp = path.join(gemini, "antigravity-acp");
      const found = [
        ...listDir(path.join(acp, "conversations"))
          .filter((entry) => entry.isFile() && (entry.name === `${id}.db` || entry.name === `${id}.meta`))
          .map((entry) => path.join(acp, "conversations", entry.name)),
        ...(existsSync(path.join(acp, "brain", id)) ? [path.join(acp, "brain", id)] : []),
      ];
      if (found.length) return found.map((file) => [file, path.join(".gemini", path.relative(gemini, file))]);
    }
  }
  return [];
}

/** Whether `copy` holds the first bytes of `source` and `source` has more:
 * a session journal (append-only JSONL) that grew where it came from, while
 * the copy here wasn't written to. */
export function grewFrom(copy, source) {
  const ours = readFileSync(copy);
  const theirs = readFileSync(source);
  return ours.length < theirs.length && theirs.subarray(0, ours.length).equals(ours);
}

/** A session's file or folder into `target`, file by file: one not there is
 * cloned; one that only grew at its source (a later copy, Crew used
 * meanwhile) is cloned again; any other is kept (written here). */
function carry(file, target, tally) {
  // A host whose agents run in this same home (a devbox's) has it in place.
  if (path.resolve(file) === path.resolve(target)) {
    tally.kept = true;
    return;
  }
  if (statSync(file).isDirectory()) {
    for (const entry of readdirSync(file)) carry(path.join(file, entry), path.join(target, entry), tally);
    return;
  }
  if (!existsSync(target)) {
    clone(file, target);
    tally.carried = true;
  } else if (grewFrom(target, file)) {
    rmSync(target);
    clone(file, target);
    tally.refreshed = true;
  } else {
    tally.kept = true;
  }
}

/** Clone each referenced session into `toHome` (see `carry`). */
export function carrySessions(copy, { toHome, from = home }) {
  const description = JSON.parse(readFileSync(path.join(copy, CREW_SOURCE_FILE), "utf8"));
  const antigravityHomes = [
    path.join(description.profileRoot ?? "", "managed-homes", "antigravity"),
    path.join(from, ".gemini"),
  ];
  const counts = {};
  for (const session of agentSessions(registryRows(copy), description.deviceId)) {
    const count = (counts[session.harness] ??= { sessions: 0, carried: 0, refreshed: 0, kept: 0, missing: 0 });
    count.sessions += 1;
    const files = sessionFiles(session, { from, antigravityHomes });
    if (!files.length) {
      count.missing += 1;
      continue;
    }
    const tally = { carried: false, refreshed: false, kept: false };
    for (const [file, rel] of files) carry(file, path.join(toHome, rel), tally);
    // (A session counts once: carried, else refreshed, else kept.)
    if (tally.carried) count.carried += 1;
    else if (tally.refreshed) count.refreshed += 1;
    else count.kept += 1;
  }
  return counts;
}

/** One call to the zgx engine serving `data` (its ipc-token), streaming items
 * to `onItem`; resolves with the unary answer, or the last item. */
export async function call(data, port, method, params, onItem = () => {}) {
  const token = readFileSync(path.join(data, "ipc-token"), "utf8").trim();
  const socket = new WebSocket(`ws://127.0.0.1:${port}`, { headers: { authorization: `Bearer ${token}` } });
  return await new Promise((resolve, reject) => {
    let last;
    socket.addEventListener("open", () => socket.send(JSON.stringify({ id: 1, method, params })));
    socket.addEventListener("error", () => reject(new Error(`no zgx engine on port ${port}`)));
    socket.addEventListener("message", ({ data: text }) => {
      for (const line of String(text).split("\n").filter(Boolean)) {
        const frame = JSON.parse(line);
        if (frame.id !== 1) continue;
        if ("err" in frame) return socket.close(), reject(new Error(frame.err));
        if ("ok" in frame) return socket.close(), resolve(frame.ok);
        if ("item" in frame) onItem((last = frame.item));
        if (frame.done) return socket.close(), resolve(last);
      }
    });
  });
}

const dataOf = (copy) => path.dirname(path.dirname(copy));

/** Import `copy` into the engine serving `data`, printing progress. */
async function importCopy(data, port, copy, selection = {}) {
  return await call(data, port, "ImportCrewProfile", { source: copy, ...selection }, (item) => {
    if (item.kind === "start") console.error(`importing ${item.chats} chats and ${item.spaces} projects`);
    else if (item.kind === "chat" && (item.index + 1) % 50 === 0) console.error(`  ${item.index + 1}/${item.total}`);
  });
}

/** The stores of copies older than `keep` (their uploads stay). */
export function pruneCopies(into, keep) {
  const imports = path.join(into, IMPORTS_DIR);
  const pruned = [];
  for (const name of readdirSync(imports)) {
    const store = path.join(imports, name, "docs.sqlite3");
    if (path.join(imports, name) === keep || !existsSync(path.join(imports, name, CREW_SOURCE_FILE)) || !existsSync(store)) continue;
    for (const suffix of ["", "-wal", "-shm"]) rmSync(store + suffix, { force: true });
    pruned.push(name);
  }
  return pruned;
}

async function main(argv) {
  const [command, ...rest] = argv;
  const flags = {};
  const positional = [];
  for (let i = 0; i < rest.length; i++) {
    if (rest[i].startsWith("--")) flags[rest[i].slice(2)] = rest[++i];
    else positional.push(rest[i]);
  }
  // Of only the chats made before a time, and only unarchived ones
  // (the engine's CrewSelection): `--created-before <RFC 3339> --skip-archived yes`.
  const selection = {
    ...(flags["created-before"] ? { createdBefore: new Date(flags["created-before"]).toISOString() } : {}),
    ...(flags["skip-archived"] === "yes" ? { skipArchived: true } : {}),
  };
  if (command === "refresh") {
    const into = expand(flags.into ?? "~/.crew-zgx-canary");
    const port = Number(flags.port ?? 27959);
    const made = snapshot({ crew: expand(flags.crew ?? "~/.crew-staging"), into, profile: flags.profile });
    // The home the zgx engine runs its agents in: the app's own by default; a
    // devbox's headless engine uses the real home, where the sessions are.
    const agentHome = expand(flags.home ?? path.join(into, "home"));
    const sessions = path.resolve(agentHome) === path.resolve(home)
      ? { inPlace: agentHome }
      : carrySessions(made.copy, { toHome: agentHome, from: home });
    const summary = await importCopy(into, port, made.copy, selection);
    const pruned = summary?.errors?.length === 0 ? pruneCopies(into, made.copy) : [];
    console.log(JSON.stringify({ copy: made.copy, sessions, import: summary, pruned }, null, 2));
    if (summary?.errors?.length) process.exitCode = 1;
    return;
  }
  if (command === "snapshot") {
    const made = snapshot({
      crew: expand(flags.crew ?? "~/.crew-staging"),
      into: expand(flags.into ?? "~/.crew-zgx-canary"),
      name: flags.name,
      profile: flags.profile,
    });
    console.log(JSON.stringify(made, null, 2));
    return;
  }
  const copy = positional[0] && path.resolve(positional[0]);
  if (!copy || !existsSync(path.join(copy, CREW_SOURCE_FILE))) throw new Error("name a copy made by `snapshot`");
  const data = dataOf(copy);
  checkInto(data);
  const port = Number(flags.port ?? 27959);
  if (command === "sessions") {
    const toHome = expand(flags.home ?? path.join(data, "home"));
    if (!statSync(toHome).isDirectory()) throw new Error(`${toHome} isn't a folder`);
    console.log(JSON.stringify(carrySessions(copy, { toHome, from: expand(flags.from ?? "~/") }), null, 2));
  } else if (command === "status") {
    console.log(JSON.stringify(await call(data, port, "CrewImportStatus", { source: copy, ...selection })));
  } else if (command === "import") {
    const summary = await importCopy(data, port, copy, selection);
    console.log(JSON.stringify(summary, null, 2));
    if (summary?.errors?.length) process.exitCode = 1;
  } else {
    throw new Error("usage: import-crew-profile.mjs snapshot|sessions|status|import|refresh …");
  }
}

if (import.meta.url === `file://${process.argv[1]}`) {
  main(process.argv.slice(2)).catch((error) => {
    console.error(`import-crew-profile: ${error.message}`);
    process.exit(1);
  });
}
