import test from "node:test";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import {
  copyFileSync,
  existsSync,
  linkSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  readdirSync,
  renameSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { install, sha256File } from "../install.mjs";

const scriptsDir = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const installerPath = join(scriptsDir, "install.mjs");

function fixture(t) {
  const dir = mkdtempSync(join(scriptsDir, ".tmp-install-test-"));
  t.after(() => {
    rmSync(dir, { recursive: true, force: true });
    assert.equal(existsSync(dir), false);
  });
  const source = join(dir, "hand.exe");
  const dest = join(dir, "bin", "hand.exe");
  return { dir, source, dest };
}

function put(path, data) {
  mkdirSync(dirname(path), { recursive: true });
  writeFileSync(path, data);
}

const bytes = (text) => Buffer.from(text, "utf8");
const read = (path) => readFileSync(path);
const hashOf = (path) => createHash("sha256").update(readFileSync(path)).digest("hex");

function archivedPrev(dir, dest) {
  const names = readdirSync(dirname(dest)).filter((name) => name.startsWith("hand.exe.prev.archived-"));
  assert.equal(names.length, 1, "expected one archived backup in " + dir);
  return join(dirname(dest), names[0]);
}

test("happy path: dest receives source bytes and old dest is kept at dest.prev", async (t) => {
  const { dir, source, dest } = fixture(t);
  put(source, bytes("new-binary-bytes"));
  put(dest, bytes("old-binary-bytes"));

  const result = await install({ source, dest });

  assert.equal(result.ok, true, result.error);
  assert.deepEqual(read(dest), bytes("new-binary-bytes"));
  assert.deepEqual(read(dest + ".prev"), bytes("old-binary-bytes"));
  assert.equal(hashOf(dest), hashOf(source));
  assert.equal(result.hash, sha256File(source));
  assert.equal(readdirSync(dirname(dest)).some((name) => name.includes(".staging-")), false);
});

test("existing backup preserved: pre-existing dest.prev is archived, never deleted", async (t) => {
  const { dir, source, dest } = fixture(t);
  put(source, bytes("v3"));
  put(dest, bytes("v2"));
  put(dest + ".prev", bytes("sentinel-prev"));
  const unownedStaging = dest + ".staging-999999-deadbeef";
  put(unownedStaging, bytes("unowned-sentinel"));

  const result = await install({ source, dest });

  assert.equal(result.ok, true, result.error);
  assert.deepEqual(read(dest), bytes("v3"));
  assert.deepEqual(read(dest + ".prev"), bytes("v2"));
  assert.deepEqual(read(archivedPrev(dir, dest)), bytes("sentinel-prev"));
  assert.deepEqual(read(unownedStaging), bytes("unowned-sentinel"));
});

test("corrupt stage: staged bytes fail verification before dest is touched", async (t) => {
  const { source, dest } = fixture(t);
  put(source, bytes("good-bytes"));
  put(dest, bytes("original-bytes"));

  const result = await install({
    source,
    dest,
    copy: (from, staging) => {
      writeFileSync(staging, bytes("corrupt-bytes"));
    },
  });

  assert.equal(result.ok, false);
  assert.match(result.error, /staged copy failed verification/);
  assert.deepEqual(read(dest), bytes("original-bytes"));
  assert.equal(existsSync(dest + ".prev"), false);
  assert.ok(result.failed && existsSync(result.failed), "failed staging preserved");
  assert.deepEqual(read(result.failed), bytes("corrupt-bytes"));
});

test("injected copy failure: original dest intact, partial stage preserved", async (t) => {
  const { source, dest } = fixture(t);
  put(source, bytes("good-bytes"));
  put(dest, bytes("original-bytes"));

  const result = await install({
    source,
    dest,
    copy: (from, staging) => {
      writeFileSync(staging, bytes("partial"));
      throw new Error("injected copy failure");
    },
  });

  assert.equal(result.ok, false);
  assert.match(result.error, /injected copy failure/);
  assert.deepEqual(read(dest), bytes("original-bytes"));
  assert.equal(existsSync(dest + ".prev"), false);
  assert.ok(result.failed && existsSync(result.failed));
  assert.deepEqual(read(result.failed), bytes("partial"));
});

test("rollback on verify failure: backup restored, failed file and prior backup preserved", async (t) => {
  const { dir, source, dest } = fixture(t);
  put(source, bytes("new-bytes"));
  put(dest, bytes("original-bytes"));
  put(dest + ".prev", bytes("sentinel-prev"));

  const result = await install({
    source,
    dest,
    hash: (path) => (resolve(path) === dest ? "0".repeat(64) : sha256File(path)),
  });

  assert.equal(result.ok, false);
  assert.equal(result.rolledBack, true);
  assert.deepEqual(read(dest), bytes("original-bytes"));
  assert.ok(result.failed && existsSync(result.failed), "failed placed file preserved");
  assert.deepEqual(read(result.failed), bytes("new-bytes"));
  assert.deepEqual(read(archivedPrev(dir, dest)), bytes("sentinel-prev"));
});

test("rollback on placement link failure: backup restored, staging preserved", async (t) => {
  const { source, dest } = fixture(t);
  put(source, bytes("new-bytes"));
  put(dest, bytes("original-bytes"));

  const result = await install({
    source,
    dest,
    link: (from, to) => {
      if (resolve(to) === dest && resolve(from).includes(".staging-")) throw new Error("injected placement failure");
      return linkSync(from, to);
    },
  });

  assert.equal(result.ok, false);
  assert.equal(result.rolledBack, true);
  assert.deepEqual(read(dest), bytes("original-bytes"));
  assert.ok(result.failed && existsSync(result.failed), "failed staging preserved");
  assert.deepEqual(read(result.failed), bytes("new-bytes"));
});

test("fresh install verify failure: no dest left, failed file preserved, unowned sentinel untouched", async (t) => {
  const { source, dest } = fixture(t);
  put(source, bytes("fresh-bytes"));
  mkdirSync(dirname(dest), { recursive: true });
  const unownedStaging = dest + ".staging-424242-cafe";
  writeFileSync(unownedStaging, bytes("unowned-sentinel"));

  const result = await install({
    source,
    dest,
    hash: (path) => (resolve(path) === dest ? "0".repeat(64) : sha256File(path)),
  });

  assert.equal(result.ok, false);
  assert.equal(existsSync(dest), false);
  assert.ok(result.failed && existsSync(result.failed));
  assert.deepEqual(read(result.failed), bytes("fresh-bytes"));
  assert.deepEqual(read(unownedStaging), bytes("unowned-sentinel"));
});

test("fresh install happy path: dest created, no backup", async (t) => {
  const { source, dest } = fixture(t);
  put(source, bytes("fresh-bytes"));
  mkdirSync(dirname(dest), { recursive: true });

  const result = await install({ source, dest });

  assert.equal(result.ok, true, result.error);
  assert.deepEqual(read(dest), bytes("fresh-bytes"));
  assert.equal(existsSync(dest + ".prev"), false);
});


test("F2 interloper dest at placement: EEXIST typed, interloper untouched, backup preserved, staging preserved", async (t) => {
  const { source, dest } = fixture(t);
  put(source, bytes("new-bytes"));
  put(dest, bytes("original-bytes"));
  let interloped = false;

  const result = await install({
    source,
    dest,
    link: (from, to) => {
      if (!interloped && resolve(to) === dest && resolve(from).includes(".staging-")) {
        interloped = true;
        writeFileSync(dest, bytes("interloper-bytes"));
      }
      return linkSync(from, to);
    },
  });

  assert.equal(interloped, true, "interloper injection ran at placement");
  assert.equal(result.ok, false);
  assert.equal(result.errorCode, "EEXIST");
  assert.match(result.error, /not overwritten/);
  assert.match(result.error, /EEXIST/);
  assert.equal(result.rolledBack, false);
  assert.deepEqual(read(dest), bytes("interloper-bytes"));
  assert.equal(result.backup, dest + ".prev");
  assert.deepEqual(read(result.backup), bytes("original-bytes"));
  assert.ok(result.staging && existsSync(result.staging), "staging preserved");
  assert.deepEqual(read(result.staging), bytes("new-bytes"));
  assert.ok(result.failed && existsSync(result.failed), "failed staging preserved");
  assert.equal(readdirSync(dirname(dest)).some((name) => name.includes(".install.lock")), false);
});

test("F3 concurrent installs serialize on lock: deterministic final state, recoverable chain once each, no leftovers", async (t) => {
  const { dir, source, dest } = fixture(t);
  const sourceA = join(dir, "a.exe");
  const sourceB = join(dir, "b.exe");
  put(sourceA, bytes("source-a-bytes"));
  put(sourceB, bytes("source-b-bytes"));
  put(dest, bytes("original-bytes"));

  const results = await Promise.all([
    install({ source: sourceA, dest }),
    install({ source: sourceB, dest }),
  ]);

  assert.equal(results[0].ok, true, results[0].error);
  assert.equal(results[1].ok, true, results[1].error);
  assert.deepEqual(read(dest), bytes("source-b-bytes"));
  assert.deepEqual(read(dest + ".prev"), bytes("source-a-bytes"));
  const archived = archivedPrev(dir, dest);
  assert.deepEqual(read(archived), bytes("original-bytes"));
  const chain = [read(dest), read(dest + ".prev"), read(archived)].map((b) => b.toString("utf8")).sort();
  assert.deepEqual(chain, ["original-bytes", "source-a-bytes", "source-b-bytes"]);
  const names = readdirSync(dirname(dest));
  assert.equal(names.some((name) => name.includes(".staging-") || name.includes(".install.lock") || name.includes(".failed-") || name.includes(".backup-")), false, names.join(","));
});

test("F3 lock timeout: typed error naming lock path and a genuinely LIVE holder, dest untouched, foreign lock untouched", async (t) => {
  const { source, dest } = fixture(t);
  put(source, bytes("new-bytes"));
  put(dest, bytes("original-bytes"));
  const lockPath = dest + ".install.lock";
  const livePid = String(process.pid);
  put(lockPath, bytes("holder-token\n" + livePid + "\n"));
  let probes = 0;

  const result = await install({
    source,
    dest,
    lockTimeoutMs: 150,
    lockPollMs: 10,
    isPidAlive: (pid) => {
      probes += 1;
      assert.equal(pid, livePid);
      return true;
    },
  });

  assert.ok(probes >= 1, "live holder pid was probed");
  assert.equal(result.ok, false);
  assert.equal(result.errorCode, "ELOCKTIMEOUT");
  assert.equal(result.locked, true);
  assert.equal(result.lockPath, lockPath);
  assert.equal(result.holderPid, livePid);
  assert.equal(result.holderToken, "holder-token");
  assert.ok(result.error.includes(lockPath), result.error);
  assert.ok(result.error.includes(livePid), result.error);
  assert.deepEqual(read(dest), bytes("original-bytes"));
  assert.equal(existsSync(dest + ".prev"), false);
  assert.deepEqual(read(lockPath), bytes("holder-token\n" + livePid + "\n"));
  assert.equal(readdirSync(dirname(dest)).some((name) => name.includes(".staging-")), false);
});

test("F5 locked backup move (injected EBUSY; Node in-process handles share delete so a real rename-denying handle cannot be held here): typed locked, dest intact, staging preserved", async (t) => {
  const { source, dest } = fixture(t);
  put(source, bytes("new-bytes"));
  put(dest, bytes("original-bytes"));

  const result = await install({
    source,
    dest,
    rename: (from, to) => {
      if (resolve(from) === dest) {
        const error = new Error("EBUSY: resource busy or locked, rename '" + from + "' -> '" + to + "'");
        error.code = "EBUSY";
        throw error;
      }
      return renameSync(from, to);
    },
  });

  assert.equal(result.ok, false);
  assert.equal(result.locked, true);
  assert.equal(result.errorCode, "EBUSY");
  assert.match(result.error, /locked\/in use/);
  assert.match(result.error, /EBUSY/);
  assert.match(result.error, /previous binary intact at/);
  assert.deepEqual(read(dest), bytes("original-bytes"));
  assert.equal(existsSync(dest + ".prev"), false);
  assert.ok(result.failed && existsSync(result.failed), "staging preserved");
  assert.deepEqual(read(result.failed), bytes("new-bytes"));
  assert.equal(readdirSync(dirname(dest)).some((name) => name.includes(".install.lock")), false);
});

test("F5 locked placement (injected EBUSY via link seam): typed locked, backup restored, staging preserved", async (t) => {
  const { source, dest } = fixture(t);
  put(source, bytes("new-bytes"));
  put(dest, bytes("original-bytes"));

  const result = await install({
    source,
    dest,
    link: (from, to) => {
      if (resolve(to) === dest && resolve(from).includes(".staging-")) {
        const error = new Error("EBUSY: resource busy or locked");
        error.code = "EBUSY";
        throw error;
      }
      return linkSync(from, to);
    },
  });

  assert.equal(result.ok, false);
  assert.equal(result.locked, true);
  assert.equal(result.errorCode, "EBUSY");
  assert.match(result.error, /locked\/in use/);
  assert.equal(result.rolledBack, true);
  assert.deepEqual(read(dest), bytes("original-bytes"));
  assert.equal(existsSync(dest + ".prev"), false);
  assert.ok(result.failed && existsSync(result.failed), "staging preserved");
  assert.deepEqual(read(result.failed), bytes("new-bytes"));
});

test("F3 stale lock reclaim: dead holder reclaimed, install succeeds instead of ELOCKTIMEOUT", async (t) => {
  const { source, dest } = fixture(t);
  put(source, bytes("new-bytes"));
  put(dest, bytes("original-bytes"));
  const lockPath = dest + ".install.lock";
  put(lockPath, bytes("dead-token\n999999\n"));
  let probes = 0;

  const result = await install({
    source,
    dest,
    lockTimeoutMs: 100,
    lockPollMs: 5,
    isPidAlive: (pid) => {
      probes += 1;
      assert.equal(pid, "999999");
      return false;
    },
  });

  assert.ok(probes >= 1, "dead holder pid was probed for liveness");
  assert.notEqual(result.errorCode, "ELOCKTIMEOUT");
  assert.equal(result.ok, true, result.error);
  assert.equal(result.reclaimedLock, true);
  assert.deepEqual(read(dest), bytes("new-bytes"));
  assert.deepEqual(read(dest + ".prev"), bytes("original-bytes"));
  assert.equal(existsSync(lockPath), false, "install lock released after reclaim");
  assert.equal(
    readdirSync(dirname(dest)).some((name) => name.includes(".claimed-")),
    false,
    "stale claim cleaned up",
  );
});

test("F2a release TOCTOU: successor lock swapped in after our claim survives; our claimed lock removed", async (t) => {
  const { source, dest } = fixture(t);
  put(source, bytes("new-bytes"));
  mkdirSync(dirname(dest), { recursive: true });
  const lockPath = dest + ".install.lock";
  const successor = "successor-token\n" + process.pid + "\n";
  let claimedPath;

  const result = await install({
    source,
    dest,
    onLockClaimed: (lp, cp, lock) => {
      claimedPath = cp;
      assert.equal(lp, lockPath);
      assert.equal(lock.pid, String(process.pid));
      writeFileSync(lp, successor, { flag: "wx" });
    },
  });

  assert.equal(result.ok, true, result.error);
  assert.equal(readFileSync(lockPath, "utf8"), successor, "successor lock survives release");
  assert.ok(claimedPath, "release claim path was observed");
  assert.equal(existsSync(claimedPath), false, "our claimed lock was removed");
});

test("F2a release compares pid as well as token: foreign pid lock with our token is preserved", async (t) => {
  const { source, dest } = fixture(t);
  put(source, bytes("new-bytes"));
  mkdirSync(dirname(dest), { recursive: true });
  const lockPath = dest + ".install.lock";
  let rewrote = false;

  const result = await install({
    source,
    dest,
    onLockClaimed: (lp, cp, lock) => {
      rewrote = true;
      writeFileSync(cp, lock.token + "\n" + (Number(lock.pid) + 1) + "\n");
    },
  });

  assert.equal(result.ok, true, result.error);
  assert.equal(rewrote, true, "foreign-pid injection ran");
  assert.equal(existsSync(lockPath), true, "foreign-pid lock was preserved, not removed");
});

test("F2b interloper in existsSync->backup-rename window: detected, restored to dest, not silently clobbered", async (t) => {
  const { source, dest } = fixture(t);
  put(source, bytes("new-bytes"));
  put(dest, bytes("original-bytes"));
  let injected = false;

  const result = await install({
    source,
    dest,
    beforeBackupRename: () => {
      if (injected) return;
      injected = true;
      writeFileSync(dest, bytes("interloper-bytes"));
    },
  });

  assert.equal(injected, true, "interloper injection ran in the check->rename window");
  assert.equal(result.ok, false);
  assert.equal(result.errorCode, "EINTERLOPER");
  assert.deepEqual(read(dest), bytes("interloper-bytes"), "interloper restored at dest");
  assert.equal(existsSync(dest + ".prev"), false, "interloper not left in the backup slot");
  assert.equal(
    readdirSync(dirname(dest)).some((name) => name.includes(".install.lock")),
    false,
    "install lock released",
  );
});

test("F2c post-link cleanup failure: verified success with cleanup warning and no silent new bytes", async (t) => {
  const { source, dest } = fixture(t);
  put(source, bytes("new-bytes"));
  put(dest, bytes("original-bytes"));
  let hookRan = false;

  const result = await install({
    source,
    dest,
    beforeRemoveStaged: (staging) => {
      hookRan = true;
      assert.ok(staging.includes(".staging-"), staging);
      const error = new Error("injected post-link cleanup failure");
      error.code = "EACCES";
      throw error;
    },
  });

  assert.equal(hookRan, true, "post-link cleanup seam was invoked");
  assert.equal(result.ok, true, result.error);
  assert.match(result.cleanupWarning, /injected post-link cleanup failure/);
  assert.deepEqual(read(dest), bytes("new-bytes"));
  assert.deepEqual(read(dest + ".prev"), bytes("original-bytes"));
  assert.ok(existsSync(result.staging), "staging preserved and disclosed on cleanup warning");
});

test("F5 typed copy failure: EACCES at stage copy propagates errorCode and locked", async (t) => {
  const { source, dest } = fixture(t);
  put(source, bytes("new-bytes"));
  put(dest, bytes("original-bytes"));

  const result = await install({
    source,
    dest,
    copy: () => {
      const error = new Error("EACCES: permission denied, copy 'src' -> 'stage'");
      error.code = "EACCES";
      throw error;
    },
  });

  assert.equal(result.ok, false);
  assert.equal(result.errorCode, "EACCES");
  assert.equal(result.locked, true);
  assert.match(result.error, /locked\/in use/);
  assert.deepEqual(read(dest), bytes("original-bytes"));
});

test("F5 typed hash failure: EPERM at source hash propagates errorCode and locked", async (t) => {
  const { source, dest } = fixture(t);
  put(source, bytes("new-bytes"));
  put(dest, bytes("original-bytes"));

  const result = await install({
    source,
    dest,
    hash: (path) => {
      if (resolve(path) === source) {
        const error = new Error("EPERM: operation not permitted, open 'source'");
        error.code = "EPERM";
        throw error;
      }
      return sha256File(path);
    },
  });

  assert.equal(result.ok, false);
  assert.equal(result.errorCode, "EPERM");
  assert.equal(result.locked, true);
  assert.match(result.error, /locked\/in use/);
  assert.deepEqual(read(dest), bytes("original-bytes"));
});

test("F5 untyped-by-lock copy failure: ENOENT propagates errorCode without locked", async (t) => {
  const { source, dest } = fixture(t);
  put(source, bytes("new-bytes"));
  put(dest, bytes("original-bytes"));

  const result = await install({
    source,
    dest,
    copy: () => {
      const error = new Error("ENOENT: no such file or directory, copy 'src' -> 'stage'");
      error.code = "ENOENT";
      throw error;
    },
  });

  assert.equal(result.ok, false);
  assert.equal(result.errorCode, "ENOENT");
  assert.equal(result.locked, undefined);
  assert.deepEqual(read(dest), bytes("original-bytes"));
});

test("F5 typed lock-acquire failure: EACCES from lock write is errorCode + locked", async (t) => {
  const { source, dest } = fixture(t);
  put(source, bytes("new-bytes"));
  mkdirSync(dirname(dest), { recursive: true });

  const result = await install({
    source,
    dest,
    writeLockFile: () => {
      const error = new Error("EACCES: permission denied, open 'lock'");
      error.code = "EACCES";
      throw error;
    },
  });

  assert.equal(result.ok, false);
  assert.equal(result.errorCode, "EACCES");
  assert.equal(result.locked, true);
  assert.match(result.error, /EACCES/);
  assert.equal(existsSync(dest), false);
});

test("installer source unlinkSync only via removeName for owned staging/backup/lock/claim names; kill only used as signal-0 probe", () => {
  const text = readFileSync(installerPath, "utf8");
  assert.equal(/rmSync|taskkill/i.test(text), false);
  const killLines = text.split("\n").filter((line) => /\.kill\s*\(|process\.kill/i.test(line));
  for (const line of killLines) {
    assert.match(line, /,\s*0\s*\)/, "process.kill must be a signal-0 liveness probe: " + line);
  }
  const unlinkLines = text.split("\n").filter((line) => line.includes("unlinkSync("));
  assert.equal(unlinkLines.length, 1, "single justified unlinkSync location");
  assert.match(unlinkLines[0], /function removeName\(path\) \{ unlinkSync\(path\); \}/);
  const removeCalls = text
    .split("\n")
    .filter((line) => /removeName\(/.test(line) && !line.startsWith("function removeName"))
    .map((line) => line.trim());
  assert.deepEqual(removeCalls.sort(), [
    "if (existsSync(from)) removeName(from);",
    "removeName(claimPath);",
    "removeName(staging);",
    "try { removeName(claimPath); } catch {}",
  ]);
});

test("CLI: copy of node executable installs as --source", (t) => {
  const { dir, source, dest } = fixture(t);
  copyFileSync(process.execPath, source);
  put(dest, bytes("previous-cli-bytes"));

  const run = spawnSync(process.execPath, [installerPath, "--source", source, "--dest", dest], {
    cwd: scriptsDir,
    encoding: "utf8",
  });

  assert.equal(run.status, 0, run.stdout + run.stderr);
  assert.match(run.stdout, /kept the previous binary at /);
  assert.match(run.stdout, /PASS install: .* \(\d+ bytes\)/);
  assert.match(run.stdout, /note: a running process keeps the previous image/);
  assert.equal(readFileSync(dest).length, readFileSync(source).length);
  assert.equal(hashOf(dest), hashOf(source));
  assert.deepEqual(read(dest + ".prev"), bytes("previous-cli-bytes"));
});

test("CLI: missing source fails without touching dest", (t) => {
  const { source, dest } = fixture(t);
  put(dest, bytes("untouched"));

  const run = spawnSync(process.execPath, [installerPath, "--source", source, "--dest", dest], {
    cwd: scriptsDir,
    encoding: "utf8",
  });

  assert.equal(run.status, 1);
  assert.match(run.stdout, /FAIL install: no built binary at /);
  assert.deepEqual(read(dest), bytes("untouched"));
});
