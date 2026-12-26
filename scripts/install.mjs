#!/usr/bin/env node
import { execFileSync } from "node:child_process";
import { createHash, randomBytes } from "node:crypto";
import fs, {
  closeSync,
  copyFileSync,
  existsSync,
  linkSync,
  openSync,
  readFileSync,
  readSync,
  renameSync,
  statSync,
  unlinkSync,
  writeFileSync,
} from "node:fs";
import { homedir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const { COPYFILE_EXCL } = fs.constants;

const messageOf = (error) => String(error?.message ?? error);

const LOCKED_CODES = new Set(["EPERM", "EBUSY", "EACCES"]);
const errorCodeOf = (error) => (typeof error?.code === "string" ? error.code : undefined);
const isLockedCode = (code) => LOCKED_CODES.has(code);
const lockUsedMessage = (code, error) =>
  "destination is locked/in use by a running process or exclusive handle (" +
  code +
  (error ? ": " + messageOf(error) : "") +
  ")";

function removeName(path) { unlinkSync(path); }

const defaultIsPidAlive = (pid) => {
  const n = Number(pid);
  if (!Number.isInteger(n) || n <= 0) return false;
  try {
    process.kill(n, 0);
    return true;
  } catch (error) {
    return errorCodeOf(error) === "EPERM";
  }
};

function readLockState(path) {
  try {
    const lines = readFileSync(path, "utf8").split(/\r?\n/);
    const token = lines[0];
    const pid = lines[1];
    if (!token || !/^[0-9]+$/.test(pid ?? "")) return undefined;
    return { token, pid };
  } catch {
    return undefined;
  }
}

function identityOf(path) {
  try {
    const stat = statSync(path);
    return stat.dev + ":" + stat.ino + ":" + stat.size + ":" + stat.mtimeMs;
  } catch {
    return undefined;
  }
}

function restoreName(from, to) {
  if (!existsSync(to)) {
    try { renameSync(from, to); } catch {}
  }
}

const sleep = (ms) => new Promise((done) => setTimeout(done, ms));

function reclaimStaleLock(lockPath, holder, token, hooks) {
  const claimPath = uniquePath(lockPath + ".claimed");
  try {
    renameSync(lockPath, claimPath);
  } catch (error) {
    if (errorCodeOf(error) === "ENOENT") return false;
    throw error;
  }
  try {
    const claim = readLockState(claimPath);
    if (!claim || claim.token !== holder.token || claim.pid !== holder.pid) {
      restoreName(claimPath, lockPath);
      return false;
    }
    try {
      hooks.writeLockFile(lockPath, token + "\n" + process.pid + "\n");
      return true;
    } catch (error) {
      if (errorCodeOf(error) === "EEXIST") return false;
      restoreName(claimPath, lockPath);
      throw error;
    }
  } finally {
    if (existsSync(claimPath)) {
      try { removeName(claimPath); } catch {}
    }
  }
}

async function acquireInstallLock(lockPath, timeoutMs, pollMs, hooks) {
  const token = randomBytes(16).toString("hex");
  const deadline = Date.now() + timeoutMs;
  for (;;) {
    try {
      hooks.writeLockFile(lockPath, token + "\n" + process.pid + "\n");
      return { lockPath, token, pid: String(process.pid) };
    } catch (error) {
      if (errorCodeOf(error) !== "EEXIST") throw error;
      const holder = readLockState(lockPath);
      if (holder) {
        const alive = hooks.isPidAlive(holder.pid);
        if (!alive && reclaimStaleLock(lockPath, holder, token, hooks)) {
          return { lockPath, token, pid: String(process.pid), reclaimed: true };
        }
      }
      if (Date.now() >= deadline) {
        const lockError = new Error(
          "install lock timeout: " + lockPath + " held by pid " +
            (holder?.pid ?? "unknown") + " token " + (holder?.token ?? "unknown"),
        );
        lockError.code = "ELOCKTIMEOUT";
        lockError.lockPath = lockPath;
        lockError.holderPid = holder?.pid;
        lockError.holderToken = holder?.token;
        throw lockError;
      }
      await sleep(pollMs);
    }
  }
}

function releaseInstallLock(lock, hooks) {
  if (!lock) return;
  const claimPath = uniquePath(lock.lockPath + ".claimed");
  try {
    renameSync(lock.lockPath, claimPath);
  } catch {
    return;
  }
  try {
    if (hooks.onLockClaimed) hooks.onLockClaimed(lock.lockPath, claimPath, lock);
    const state = readLockState(claimPath);
    if (!state || state.token !== lock.token || state.pid !== lock.pid) {
      restoreName(claimPath, lock.lockPath);
      return;
    }
    removeName(claimPath);
  } catch {
    if (existsSync(claimPath)) restoreName(claimPath, lock.lockPath);
  }
}

export function sha256File(file) {
  const hash = createHash("sha256");
  const fd = openSync(file, "r");
  try {
    const chunk = Buffer.alloc(64 * 1024);
    let read = 0;
    while ((read = readSync(fd, chunk, 0, chunk.length, null)) > 0) {
      hash.update(chunk.subarray(0, read));
    }
  } finally {
    closeSync(fd);
  }
  return hash.digest("hex");
}

export function binNameFromManifest(manifest) {
  const block = (manifest.split(/^\[\[bin\]\]$/m)[1] ?? "");
  return block.match(/^\s*name\s*=\s*"([^"]+)"/m)?.[1];
}

const uniquePath = (prefix) => {
  for (let attempt = 0; attempt < 100; attempt += 1) {
    const candidate = prefix + "-" + process.pid + "-" + randomBytes(8).toString("hex");
    if (!existsSync(candidate)) return candidate;
  }
  throw new Error("could not allocate a unique path for " + prefix);
};

export async function install(options = {}) {
  const source = options.source ? resolve(options.source) : undefined;
  const dest = options.dest ? resolve(options.dest) : undefined;
  const copyFile =
    options.copyFile ?? options.copy ?? ((from, to) => copyFileSync(from, to, COPYFILE_EXCL));
  const hashFile = options.hashFile ?? options.hash ?? sha256File;
  const renameFile = options.renameFile ?? options.rename ?? renameSync;
  const placeFile = options.place ?? options.link ?? linkSync;
  const lockTimeoutMs = Number.isFinite(options.lockTimeoutMs)
    ? Math.max(0, options.lockTimeoutMs)
    : 10000;
  const lockPollMs = Number.isFinite(options.lockPollMs)
    ? Math.max(1, options.lockPollMs)
    : 25;
  const base = { source, dest };
  const hooks = {
    isPidAlive: options.isPidAlive ?? defaultIsPidAlive,
    writeLockFile:
      options.writeLockFile ??
      ((lockPath, content) => writeFileSync(lockPath, content, { flag: "wx" })),
    onLockClaimed: options.onLockClaimed,
    beforeBackupRename: options.beforeBackupRename,
    beforeRemoveStaged: options.beforeRemoveStaged,
  };

  if (!source || !existsSync(source)) {
    return { ...base, ok: false, error: "no built binary at " + source, errorCode: "ENOENT" };
  }
  if (!dest) {
    return { ...base, ok: false, error: "no destination given", errorCode: "EINVAL" };
  }
  if (!existsSync(dirname(dest))) {
    return {
      ...base,
      ok: false,
      error: "destination directory does not exist: " + dirname(dest),
      errorCode: "ENOENT",
    };
  }

  const lockPath = dest + ".install.lock";
  let lock;
  try {
    lock = await acquireInstallLock(lockPath, lockTimeoutMs, lockPollMs, hooks);
  } catch (error) {
    const code = errorCodeOf(error);
    const locked = code === "ELOCKTIMEOUT" || isLockedCode(code);
    return {
      ...base,
      ok: false,
      error: messageOf(error),
      ...(code ? { errorCode: code } : {}),
      ...(locked ? { locked: true } : {}),
      ...(code === "ELOCKTIMEOUT"
        ? {
            lockPath: error.lockPath ?? lockPath,
            holderPid: error.holderPid,
            holderToken: error.holderToken,
          }
        : {}),
    };
  }
  try {
    const result = await installWithLock({
      source, dest, copyFile, hashFile, renameFile, placeFile, base, hooks,
    });
    return lock.reclaimed ? { ...result, reclaimedLock: true } : result;
  } finally {
    releaseInstallLock(lock, hooks);
  }
}

async function installWithLock({ source, dest, copyFile, hashFile, renameFile, placeFile, base, hooks }) {
  const placeNoReplace = async (from, to) => {
    await placeFile(from, to);
    if (existsSync(from)) removeName(from);
  };
  const cleanupStaged = (staging) => {
    if (!staging || !existsSync(staging)) return undefined;
    try {
      if (hooks.beforeRemoveStaged) hooks.beforeRemoveStaged(staging);
      removeName(staging);
      return undefined;
    } catch (error) {
      return messageOf(error);
    }
  };

  let sourceHash;
  let sourceSize;
  let staging;
  try {
    sourceHash = await hashFile(source);
    sourceSize = statSync(source).size;
    staging = uniquePath(dest + ".staging");
    await copyFile(source, staging);
    if (!existsSync(staging)) throw new Error("staged copy was not created at " + staging);
    const stagedHash = await hashFile(staging);
    const stagedSize = statSync(staging).size;
    if (stagedHash !== sourceHash || stagedSize !== sourceSize) {
      throw new Error(
        "staged copy failed verification (hash " + stagedHash + " != " + sourceHash +
          ", size " + stagedSize + " != " + sourceSize + ")",
      );
    }
  } catch (error) {
    const code = errorCodeOf(error);
    const locked = isLockedCode(code);
    let detail = messageOf(error);
    if (locked) detail += "; " + lockUsedMessage(code, error);
    return {
      ...base,
      ok: false,
      hash: sourceHash,
      size: sourceSize,
      staging,
      failed: staging && existsSync(staging) ? staging : undefined,
      ...(locked ? { locked: true } : {}),
      ...(code ? { errorCode: code } : {}),
      error: detail,
    };
  }

  const previous = dest + ".prev";
  let archivedBackup;
  let backupPath;
  let destMoved = false;
  try {
    if (existsSync(previous)) {
      archivedBackup = uniquePath(dest + ".prev.archived");
      await renameFile(previous, archivedBackup);
    }
    if (existsSync(dest)) {
      const before = identityOf(dest);
      backupPath = existsSync(previous) ? uniquePath(dest + ".backup") : previous;
      if (hooks.beforeBackupRename) await hooks.beforeBackupRename(dest, backupPath);
      await renameFile(dest, backupPath);
      destMoved = true;
      if (before !== undefined && identityOf(backupPath) !== before) {
        restoreName(backupPath, dest);
        const error = new Error(
          "destination changed during install: interloper at " + dest + " was not overwritten",
        );
        error.code = "EINTERLOPER";
        throw error;
      }
    }
  } catch (error) {
    let archivedRestored = false;
    if (
      archivedBackup &&
      existsSync(archivedBackup) &&
      !existsSync(previous) &&
      !destMoved
    ) {
      try {
        await renameFile(archivedBackup, previous);
        archivedBackup = undefined;
        archivedRestored = true;
      } catch {
      }
    }
    const code = errorCodeOf(error);
    const locked = isLockedCode(code);
    const backupPreserved =
      backupPath && existsSync(backupPath) ? backupPath : undefined;
    const archivedPreserved =
      archivedBackup && existsSync(archivedBackup) ? archivedBackup : undefined;
    let detail = "backup move failed: " + messageOf(error);
    if (locked) detail += "; " + lockUsedMessage(code, error);
    if (backupPreserved) detail += "; previous binary preserved at " + backupPreserved;
    if (archivedRestored) detail += "; previous backup preserved at " + previous;
    else if (archivedPreserved) detail += "; previous backup preserved at " + archivedPreserved;
    if (!destMoved && existsSync(dest)) detail += "; previous binary intact at " + dest;
    return {
      ...base,
      ok: false,
      hash: sourceHash,
      size: sourceSize,
      staging,
      failed: staging,
      backup: backupPreserved,
      archivedBackup: archivedPreserved,
      ...(locked ? { locked: true } : {}),
      ...(code ? { errorCode: code } : {}),
      error: detail,
    };
  }

  let placed = false;
  const cleanupWarnings = [];
  try {
    await placeFile(staging, dest);
    placed = true;
    const destHash = await hashFile(dest);
    const destSize = statSync(dest).size;
    if (destHash !== sourceHash || destSize !== sourceSize) {
      throw new Error(
        "installed bytes failed verification (hash " + destHash + " != " + sourceHash +
          ", size " + destSize + " != " + sourceSize + ")",
      );
    }
    const warning = cleanupStaged(staging);
    if (warning) cleanupWarnings.push(warning);
    return {
      ...base,
      ok: true,
      hash: sourceHash,
      size: sourceSize,
      staging,
      backup: backupPath,
      archivedBackup,
      ...(cleanupWarnings.length ? { cleanupWarning: cleanupWarnings.join("; ") } : {}),
    };
  } catch (error) {
    let failedPath;
    let rolledBack = false;
    let rollbackError;
    let rollbackCode;
    try {
      if (placed && existsSync(dest)) {
        const candidate = uniquePath(dest + ".failed");
        await renameFile(dest, candidate);
        failedPath = candidate;
      } else if (staging && existsSync(staging)) {
        failedPath = staging;
      }
      if (backupPath && existsSync(backupPath) && !existsSync(dest)) {
        await placeNoReplace(backupPath, dest);
        rolledBack = true;
      }
    } catch (rollbackFailure) {
      rollbackError = messageOf(rollbackFailure);
      rollbackCode = errorCodeOf(rollbackFailure);
    }
    const backupPreserved =
      backupPath && !rolledBack && existsSync(backupPath) ? backupPath : undefined;
    const failedPreserved =
      failedPath ??
      (staging && existsSync(staging)
        ? staging
        : placed && existsSync(dest)
          ? dest
          : staging);
    const code = errorCodeOf(error);
    const locked = isLockedCode(code) || isLockedCode(rollbackCode);
    let detail;
    if (code === "EEXIST" && !placed) {
      detail =
        "destination appeared during install and was not overwritten (EEXIST): " +
        dest +
        " (" +
        messageOf(error) +
        ")";
    } else if (isLockedCode(code)) {
      detail = "placement failed: " + lockUsedMessage(code, error);
    } else {
      detail = messageOf(error);
    }
    if (isLockedCode(rollbackCode)) {
      detail += "; rollback failed: " + lockUsedMessage(rollbackCode, rollbackError);
    }
    if (rolledBack) detail += "; previous binary restored at " + dest;
    else if (backupPreserved) detail += "; previous binary preserved at " + backupPreserved;
    else if (!placed && code === "EEXIST" && existsSync(dest)) {
      detail += "; destination left untouched at " + dest;
    }
    return {
      ...base,
      ok: false,
      hash: sourceHash,
      size: sourceSize,
      staging,
      failed: failedPreserved,
      backup: backupPreserved,
      archivedBackup,
      rolledBack,
      rollbackError,
      ...(locked ? { locked: true } : {}),
      ...(code ?? rollbackCode ? { errorCode: code ?? rollbackCode } : {}),
      error: detail,
    };
  }
}

export const installBinary = install;
export default install;

export async function main(argv = process.argv.slice(2)) {
  const root = join(dirname(fileURLToPath(import.meta.url)), "..");
  const value = (flag) => {
    const at = argv.indexOf(flag);
    return at === -1 ? undefined : argv[at + 1];
  };

  let manifest;
  try {
    manifest = readFileSync(join(root, "Cargo.toml"), "utf8");
  } catch (error) {
    console.log("FAIL install: could not read Cargo.toml: " + messageOf(error));
    return 1;
  }
  const binName = binNameFromManifest(manifest);
  if (!binName) {
    console.log("FAIL install: Cargo.toml declares no [[bin]] name");
    return 1;
  }

  const source = resolve(value("--source") ?? join(root, "target", "dist", binName + ".exe"));
  const dest = resolve(value("--dest") ?? join(homedir(), ".local", "bin", binName + ".exe"));
  if (!existsSync(source)) {
    console.log("FAIL install: no built binary at " + source + " \u2014 run cargo build --profile dist");
    return 1;
  }

  let stamp;
  try {
    stamp = execFileSync(source, ["--version"], { encoding: "utf8" }).trim();
  } catch (error) {
    console.log("FAIL install: could not read version stamp from " + source + ": " + messageOf(error));
    return 1;
  }
  if (/-dirty\)$/.test(stamp)) {
    console.log("FAIL install: refusing to install a dirty build: " + stamp);
    return 1;
  }

  const result = await install({ source, dest });
  if (!result.ok) {
    let detail = result.error ?? "install failed";
    if (result.rolledBack) detail += "; restored the previous binary at " + dest;
    else if (result.backup) detail += "; previous binary kept at " + result.backup;
    if (result.archivedBackup) detail += "; previous backup kept at " + result.archivedBackup;
    if (result.failed) detail += "; failed file preserved at " + result.failed;
    if (result.rollbackError) detail += "; rollback failed: " + result.rollbackError;
    console.log("FAIL install: " + detail);
    if (result.locked && result.errorCode === "ELOCKTIMEOUT") {
      console.log(
        "note: another install holds the install lock" +
          (result.lockPath ? " at " + result.lockPath : "") +
          (result.holderPid ? " (holder pid " + result.holderPid + ")" : "") +
          "; wait for it to finish, then retry; this run killed nothing",
      );
    } else if (result.locked) {
      console.log("note: stop the running process or release the exclusive handle on the destination, then retry; this run killed nothing");
    } else {
      console.log("note: a running process keeps the previous image until the client reloads; this run killed nothing");
    }
    return 1;
  }

  if (result.archivedBackup) console.log("kept the previous backup at " + result.archivedBackup);
  if (result.backup) console.log("kept the previous binary at " + result.backup);
  console.log("PASS install: " + dest + " now holds " + stamp + " (" + result.size + " bytes)");
  console.log("note: a running process keeps the previous image until the client reloads; this run killed nothing");
  return 0;
}

const entry = process.argv[1] ? pathToFileURL(resolve(process.argv[1])).href : undefined;
if (entry === import.meta.url) {
  process.exitCode = await main();
}
