#!/usr/bin/env node
import { spawn, spawnSync } from 'node:child_process';
import { once } from 'node:events';
import { createHash, randomUUID } from 'node:crypto';
import { closeSync, createReadStream, createWriteStream, existsSync, fstatSync, lstatSync, mkdirSync, mkdtempSync, openSync, readFileSync, readdirSync, readSync, realpathSync, renameSync, rmSync, statSync, unlinkSync, writeFileSync } from 'node:fs';
import { readFile } from 'node:fs/promises';
import { homedir } from 'node:os';
import { basename, dirname, isAbsolute, join, relative, resolve, sep } from 'node:path';
import { fileURLToPath } from 'node:url';
import { createInflateRaw } from 'node:zlib';

const here = dirname(fileURLToPath(import.meta.url));
const exe = join(here, '..', 'hand.exe');
const manifestPath = join(here, '..', 'chromium-manifest.json');
const bundledObscuraDir = join(here, '..');
const BUNDLED_OBSCURA_FILES = ['obscura.exe', 'obscura-worker.exe', 'vcruntime140.dll', 'vcruntime140_1.dll'];
const defaultLog = (message) => console.error(`hand-mcp: ${message}`);

function fail(message) {
  console.error(`hand-mcp: ${message}`);
  process.exit(1);
}

export function bundledObscuraReady(dir = bundledObscuraDir) {
  return BUNDLED_OBSCURA_FILES.every((name) => existsSync(join(dir, name)));
}

export function bundledObscuraExe(env = process.env, ready = bundledObscuraReady()) {
  if (!ready) return null;
  if ((env.HAND_BROWSER || '').trim().toLowerCase() === 'chromium') return null;
  if ((env.GLADIUS_CHROMIUM || '').trim()) return null;
  if ((env.GLADIUS_OBSCURA_EXE || '').trim()) return null;
  if ((env.GLADIUS_OBSCURA_CACHE || '').trim()) return null;
  return join(bundledObscuraDir, 'obscura.exe');
}

// Zero-env npm default (Pine C): when the caller chose nothing, point Rust at
// its default Obscura cache root so Rust provisions Obscura itself. The wrapper
// downloads nothing here; any explicit signal (checked post bundled injection) wins.
export function defaultObscuraCacheEnv(env = process.env) {
  if ((env.GLADIUS_OBSCURA_CACHE || '').trim()) return null;
  if ((env.HAND_BROWSER || '').trim()) return null;
  if ((env.GLADIUS_CDP_URL || '').trim()) return null;
  if ((env.GLADIUS_OBSCURA_EXE || '').trim()) return null;
  const local = env.LOCALAPPDATA;
  if (local && local.trim()) return join(local.trim(), 'gladius', 'obscura');
  return join(homedir(), 'AppData', 'Local', 'gladius', 'obscura');
}

export function cacheRoot(override) {
  const value = override || process.env.GLADIUS_CHROMIUM_CACHE;
  if (value && value.trim()) return value.trim();
  const local = process.env.LOCALAPPDATA;
  if (local && local.trim()) return join(local.trim(), 'gladius', 'chromium');
  return join(homedir(), 'AppData', 'Local', 'gladius', 'chromium');
}

const sleep = (ms) => new Promise((done) => setTimeout(done, ms));

export async function hashFile(filePath) {
  const hash = createHash('sha256');
  for await (const chunk of createReadStream(filePath)) hash.update(chunk);
  return hash.digest('hex');
}

function walkFiles(rootDir) {
  const files = new Map();
  const dirs = [];
  const unsafe = [];
  const stack = [rootDir];
  while (stack.length) {
    const dir = stack.pop();
    for (const entry of readdirSync(dir, { withFileTypes: true })) {
      const full = join(dir, entry.name);
      const rel = full.slice(rootDir.length + 1).replaceAll('\\', '/');
      if (entry.isSymbolicLink()) {
        unsafe.push(rel);
      } else if (entry.isDirectory()) {
        dirs.push(rel);
        stack.push(full);
      } else if (entry.isFile()) {
        files.set(rel, full);
      } else {
        unsafe.push(rel);
      }
    }
  }
  return { files, dirs, unsafe };
}

export async function verifyCache(versionedDir, browser) {
  const files = browser && browser.files;
  if (!Array.isArray(files) || !files.length) {
    return { ok: false, errors: [`manifest has no browser.files list; refusing to trust cached tree at ${versionedDir}`] };
  }
  let rootStat;
  try {
    rootStat = lstatSync(versionedDir);
  } catch {
    return { ok: false, errors: [`cache directory missing: ${versionedDir}`] };
  }
  if (rootStat.isSymbolicLink()) {
    return { ok: false, errors: [`cache path is a symbolic link: ${versionedDir}; refusing to follow it`] };
  }
  if (!rootStat.isDirectory()) {
    return { ok: false, errors: [`cache path is not a directory: ${versionedDir}`] };
  }
  const errors = [];
  const expected = new Map();
  for (const entry of files) {
    if (!entry || typeof entry.name !== 'string' || !entry.name || typeof entry.sha256 !== 'string' || !Number.isFinite(Number(entry.size))) {
      errors.push(`manifest has an invalid browser.files entry: ${JSON.stringify(entry)}`);
      continue;
    }
    expected.set(entry.name.replaceAll('\\', '/'), { sha256: entry.sha256.toLowerCase(), size: Number(entry.size) });
  }
  const expectedDirs = new Set();
  for (const name of expected.keys()) {
    let parent = name.includes('/') ? name.slice(0, name.lastIndexOf('/')) : '';
    while (parent) {
      expectedDirs.add(parent);
      const slash = parent.lastIndexOf('/');
      parent = slash === -1 ? '' : parent.slice(0, slash);
    }
  }
  const actual = walkFiles(versionedDir);
  for (const rel of actual.unsafe) errors.push(`unsafe extra ${rel} in ${versionedDir} is not a regular file or directory; refusing to follow it`);
  for (const rel of actual.dirs) {
    if (!expectedDirs.has(rel)) errors.push(`extra directory ${rel} in ${versionedDir} is not an ancestor of any pinned manifest file`);
  }
  for (const rel of actual.files.keys()) {
    if (expected.has(rel)) continue;
    // Chromium writes runtime logs (e.g. debug.log) beside the exe; inert, never executed.
    if (/\.log$/i.test(rel)) continue;
    errors.push(`extra file ${rel} in ${versionedDir} is not in the pinned manifest`);
  }
  for (const name of [...expected.keys()].sort()) {
    const want = expected.get(name);
    const full = actual.files.get(name);
    if (!full) {
      errors.push(`${name}: missing file, expected sha256 ${want.sha256} size ${want.size} bytes, actual missing`);
      continue;
    }
    const actualSize = statSync(full).size;
    if (actualSize !== want.size) {
      errors.push(`${name}: size mismatch expected ${want.size} bytes, actual ${actualSize} bytes (expected sha256 ${want.sha256})`);
      continue;
    }
    const actualHash = await hashFile(full);
    if (actualHash !== want.sha256) {
      errors.push(`${name}: sha256 mismatch expected ${want.sha256}, actual ${actualHash} (size ${actualSize} bytes)`);
    }
  }
  return { ok: errors.length === 0, errors };
}

function formatErrors(errors) {
  const shown = errors.slice(0, 3).join('; ');
  return errors.length > 3 ? `${shown}; and ${errors.length - 3} more` : shown;
}

export function provisionLockPath(root, versionedDir) {
  return join(root, `.${basename(versionedDir)}.lock`);
}

export function tryAcquireLock(lockPath, token) {
  mkdirSync(dirname(lockPath), { recursive: true });
  try {
    writeFileSync(lockPath, `${token}\n${process.pid}\n`, { flag: 'wx' });
    return true;
  } catch (error) {
    if (error.code === 'EEXIST') return false;
    throw error;
  }
}

function readLockState(lockPath) {
  let raw;
  try {
    raw = readFileSync(lockPath);
  } catch {
    return null;
  }
  const lines = raw.toString('utf8').split(/\r?\n/);
  if (lines.length < 2 || lines.length > 3) return null;
  if (lines.length === 3 && lines[2] !== '') return null;
  if (!lines[0] || !/^[1-9][0-9]*$/.test(lines[1])) return null;
  const pid = Number(lines[1]);
  if (!Number.isSafeInteger(pid) || pid <= 0) return null;
  return { raw, token: lines[0], pid };
}

function isPidAlive(pid) {
  if (!Number.isSafeInteger(pid) || pid <= 0) return false;
  try {
    process.kill(pid, 0);
    return true;
  } catch (error) {
    if (error.code === 'ESRCH' || error.code === 'ERR_OUT_OF_RANGE' || error.code === 'EINVAL') return false;
    if (error.code === 'EPERM') return true;
    return true;
  }
}

function restoreClaimedLock(claimPath, lockPath, options = {}) {
  try {
    if (existsSync(lockPath)) {
      try { unlinkSync(claimPath); } catch {}
      return false;
    }
    if (options.beforeRestore) options.beforeRestore(lockPath, claimPath);
    if (existsSync(lockPath)) {
      try { unlinkSync(claimPath); } catch {}
      return false;
    }
    try {
      renameSync(claimPath, lockPath);
      return true;
    } catch {
      if (existsSync(lockPath)) {
        try { unlinkSync(claimPath); } catch {}
      }
      return false;
    }
  } catch {
    return false;
  }
}

function ensureClaimCleaned(claimPath, lockPath) {
  try {
    if (!existsSync(claimPath)) return;
    if (!existsSync(lockPath)) {
      try {
        renameSync(claimPath, lockPath);
        return;
      } catch {
        try { unlinkSync(claimPath); } catch {}
        return;
      }
    }
    try { unlinkSync(claimPath); } catch {}
  } catch {}
}

export function recoverStaleLock(lockPath, options = {}) {
  const isAlive = options.isAlive || isPidAlive;
  let snapshot;
  try {
    snapshot = readFileSync(lockPath);
  } catch {
    return false;
  }
  const state = readLockState(lockPath);
  if (state) {
    let alive;
    try {
      alive = isAlive(state.pid);
    } catch {
      return false;
    }
    if (alive) return false;
  }
  const claimPath = `${lockPath}.stale-${randomUUID()}`;
  try {
    renameSync(lockPath, claimPath);
  } catch {
    return false;
  }
  if (options.afterRename) {
    try {
      options.afterRename(lockPath, claimPath);
    } catch {
      restoreClaimedLock(claimPath, lockPath, options);
      ensureClaimCleaned(claimPath, lockPath);
      return false;
    }
  }
  try {
    let claimed;
    try {
      claimed = readFileSync(claimPath);
    } catch {
      restoreClaimedLock(claimPath, lockPath, options);
      return false;
    }
    if (Buffer.compare(claimed, snapshot) !== 0) {
      restoreClaimedLock(claimPath, lockPath, options);
      return false;
    }
    unlinkSync(claimPath);
    return true;
  } catch {
    restoreClaimedLock(claimPath, lockPath, options);
    return false;
  } finally {
    ensureClaimCleaned(claimPath, lockPath);
  }
}

export function releaseLock(lockPath, token, options = {}) {
  let state;
  try {
    state = readLockState(lockPath);
  } catch {
    return false;
  }
  if (!state || state.token !== token || state.pid !== process.pid) return false;
  if (options.afterRead) {
    try {
      options.afterRead(lockPath);
    } catch {
      return false;
    }
  }
  const claimPath = `${lockPath}.release-${randomUUID()}`;
  try {
    renameSync(lockPath, claimPath);
  } catch {
    return false;
  }
  try {
    const claimed = readLockState(claimPath);
    if (!claimed || claimed.token !== token || claimed.pid !== process.pid) {
      restoreClaimedLock(claimPath, lockPath, options);
      return false;
    }
    unlinkSync(claimPath);
    return true;
  } catch {
    restoreClaimedLock(claimPath, lockPath, options);
    return false;
  } finally {
    ensureClaimCleaned(claimPath, lockPath);
  }
}

// C127/K36: provision-lock timeout derivation. Precedence: explicit
// caller timeout (acquireLock options) > HAND_PROVISION_LOCK_TIMEOUT_MS
// env > asset-size derivation at a 100 KiB/s floor throughput, banded
// 60s..3600s. No size signal keeps the legacy 1800000ms.
export function deriveLockTimeoutMs(expectedBytes) {
  const envRaw = process.env.HAND_PROVISION_LOCK_TIMEOUT_MS;
  if (envRaw !== undefined) {
    const env = Number(envRaw);
    if (!Number.isFinite(env) || env <= 0) {
      throw new Error(`HAND_PROVISION_LOCK_TIMEOUT_MS must be a positive number, got ${JSON.stringify(envRaw)}`);
    }
    return Math.floor(env);
  }
  if (!Number.isFinite(expectedBytes) || expectedBytes <= 0) return 1800000;
  return Math.min(3600000, Math.max(60000, Math.floor((expectedBytes / (100 * 1024)) * 1000)));
}

export async function acquireLock(lockPath, options = {}) {
  const token = options.token || randomUUID();
  const pollMs = options.pollMs ?? 250;
  const timeoutMs = options.timeoutMs ?? deriveLockTimeoutMs(options.expectedBytes);
  const deadline = Date.now() + timeoutMs;
  const isAlive = options.isAlive || isPidAlive;
  for (;;) {
    if (tryAcquireLock(lockPath, token)) return { acquired: true, token, lockPath };
    if (recoverStaleLock(lockPath, { isAlive }) && tryAcquireLock(lockPath, token)) {
      return { acquired: true, token, lockPath };
    }
    if (options.onPoll) {
      const result = await options.onPoll();
      if (result !== undefined) return { acquired: false, token, lockPath, result };
    }
    const remaining = deadline - Date.now();
    if (remaining <= 0) {
      throw new Error(`timed out after ${timeoutMs}ms waiting for provisioning lock ${lockPath} held by another process; refusing to touch its staging, zip, lock, or cache`);
    }
    // C127: poll from remaining — sparse while the budget is large,
    // tightening to the caller's pollMs floor near the deadline.
    const derivedPollMs = Math.min(5000, Math.max(pollMs, Math.floor(remaining / 100)));
    await sleep(Math.min(derivedPollMs, remaining));
  }
}

export async function downloadVerifiedZip(url, zipPath, expectedSize, expectedHash, options = {}) {
  const fetchImpl = options.fetchImpl || fetch;
  const log = options.log || defaultLog;
  const response = await fetchImpl(url);
  if (!response.ok) throw new Error(`HTTP ${response.status} ${response.statusText}`);
  if (!response.body) throw new Error('response has no body');
  const declared = Number(response.headers.get('content-length'));
  if (declared && declared !== expectedSize) {
    throw new Error(`size mismatch: server declared ${declared} bytes, manifest expects ${expectedSize} bytes`);
  }
  const hash = createHash('sha256');
  const writer = createWriteStream(zipPath);
  let writeError = null;
  writer.on('error', (error) => { writeError = error; });
  try {
    let received = 0;
    let nextPercent = 10;
    for await (const chunk of response.body) {
      if (writeError) throw writeError;
      received += chunk.length;
      if (received > expectedSize) {
        throw new Error(`size mismatch: expected ${expectedSize} bytes, received more than ${expectedSize} bytes`);
      }
      hash.update(chunk);
      if (!writer.write(chunk)) await once(writer, 'drain');
      const percent = Math.floor((received * 100) / expectedSize);
      if (percent >= nextPercent) {
        log(`download ${percent}% (${received}/${expectedSize} bytes)`);
        nextPercent = Math.floor(percent / 10) * 10 + 10;
      }
    }
    await new Promise((resolvePromise, rejectPromise) => writer.end((error) => error ? rejectPromise(error) : resolvePromise()));
    if (writeError) throw writeError;
    if (received !== expectedSize) {
      throw new Error(`size mismatch: expected ${expectedSize} bytes, received ${received} bytes`);
    }
    const actual = hash.digest('hex');
    if (actual !== expectedHash) {
      throw new Error(`sha256 mismatch: expected ${expectedHash}, got ${actual}`);
    }
    log(`sha256 verified ${actual} (${received} bytes)`);
  } catch (error) {
    writer.destroy();
    if (!writer.closed) await once(writer, 'close').catch(() => {});
    throw error;
  }
}

export function cleanupProvision(state, log = defaultLog) {
  const errors = [];
  const steps = [
    ['staging', () => { if (state.staging) rmSync(state.staging, { recursive: true, force: true }); }],
    ['zip', () => { if (state.zip) rmSync(state.zip, { force: true }); }],
    ['lock', () => {
      if (!state.lock) return;
      if (!releaseLock(state.lock.lockPath, state.lock.token)) throw new Error('lock was not owned by this provisioner or is already gone');
    }],
  ];
  for (const [name, run] of steps) {
    try {
      run();
    } catch (error) {
      errors.push({ step: name, error });
    }
  }
  if (errors.length) {
    try {
      for (const { step, error } of errors) log(`cleanup warning: failed to clean ${step}: ${error.message}`);
    } catch {}
  }
  return errors;
}

function isValidPathSegment(segment) {
  return typeof segment === 'string' && segment.length > 0 && segment !== '.' && segment !== '..' &&
    !segment.includes('/') && !segment.includes('\\') && !segment.includes('\0') && !segment.startsWith('.');
}

function isValidBrowserRoot(root) {
  if (typeof root !== 'string' || !root || root.includes('\0')) return false;
  if (/^[\\/]/.test(root) || /^[A-Za-z]:/.test(root)) return false;
  return root.split(/[\\/]+/).every(isValidPathSegment);
}

// The zip holds chrome-headless-shell-win64/ at its root, so it must be extracted INTO the
// versioned directory: that is the path find_chromium() checks. All output
// below is stderr — stdout belongs to the MCP protocol.
export async function provision(options = {}) {
  const log = options.log || defaultLog;
  let manifest = options.manifest;
  if (!manifest) {
    const sourcePath = options.manifestPath || manifestPath;
    try {
      manifest = JSON.parse(await readFile(sourcePath, 'utf8'));
    } catch (error) {
      throw new Error(`chromium manifest missing or unreadable at ${sourcePath}: ${error.message}`);
    }
  }
  const browser = manifest && manifest.browser;
  const asset = browser && browser.asset;
  if (!browser || !browser.version || !asset || !asset.url || !asset.sha256 || !Number.isFinite(Number(asset.size))) {
    throw new Error(`chromium manifest lacks browser.version or asset.url/sha256/size`);
  }
  if (!isValidPathSegment(browser.version)) {
    throw new Error(`invalid browser.version in manifest: ${JSON.stringify(browser.version)}; refusing filesystem and network effects`);
  }
  const innerRoot = browser.root || 'chrome-headless-shell-win64';
  if (!isValidBrowserRoot(innerRoot)) {
    throw new Error(`invalid browser.root in manifest: ${JSON.stringify(browser.root)}; refusing filesystem and network effects`);
  }
  if (typeof asset.sha256 !== 'string' || !/^[0-9a-f]{64}$/i.test(asset.sha256)) {
    throw new Error(`invalid asset.sha256 in manifest: ${JSON.stringify(asset.sha256)}; refusing filesystem and network effects`);
  }
  const expectedSize = Number(asset.size);
  const expectedHash = String(asset.sha256).toLowerCase();
  const sha8 = expectedHash.slice(0, 8);
  const root = options.cacheRoot || options.root || cacheRoot();
  const versioned = join(root, `${browser.version}-${sha8}`);
  const exeName = innerRoot.includes('headless-shell') ? 'chrome-headless-shell.exe' : 'chrome.exe';
  const target = join(versioned, innerRoot, exeName);

  if (existsSync(versioned)) {
    const check = await verifyCache(versioned, browser);
    if (check.ok) {
      log(`chromium already provisioned at ${target}`);
      return { target, versioned, reused: true };
    }
    throw new Error(`cached chromium at ${versioned} failed verification; refusing to reuse or delete it: ${formatErrors(check.errors)}`);
  }

  mkdirSync(root, { recursive: true });
  const lockPath = provisionLockPath(root, versioned);
  let lock = null;
  let zip = null;
  let staging = null;
  let seenVersionedSig = null;
  let primaryError = null;
  try {
    const obtained = await acquireLock(lockPath, {
      token: options.lockToken,
      pollMs: options.lockPollMs,
      timeoutMs: options.lockTimeoutMs,
      expectedBytes: expectedSize,
      isAlive: options.lockIsAlive,
      onPoll: async () => {
        if (!existsSync(versioned)) return undefined;
        const sig = String(statSync(versioned).mtimeMs);
        if (sig === seenVersionedSig) return undefined;
        seenVersionedSig = sig;
        const check = await verifyCache(versioned, browser);
        if (check.ok) return { target, versioned, reused: true };
        if (!existsSync(lockPath)) {
          throw new Error(`cached chromium at ${versioned} failed verification; refusing to reuse or delete it: ${formatErrors(check.errors)}`);
        }
        return undefined;
      },
    });
    if (!obtained.acquired) {
      log(`chromium already provisioned at ${target}`);
      return obtained.result;
    }
    lock = obtained;

    if (existsSync(versioned)) {
      const check = await verifyCache(versioned, browser);
      if (check.ok) {
        log(`chromium already provisioned at ${target}`);
        return { target, versioned, reused: true };
      }
      throw new Error(`cached chromium at ${versioned} failed verification; refusing to reuse or delete it: ${formatErrors(check.errors)}`);
    }

    zip = join(root, `.tmp-${sha8}-${process.pid}-${randomUUID().slice(0, 8)}.zip`);
    staging = mkdtempSync(join(root, `.stage-${sha8}-`));
    log(`downloading Chrome for Testing ${browser.version} from ${asset.url} (${expectedSize} bytes)`);
    try {
      await downloadVerifiedZip(asset.url, zip, expectedSize, expectedHash, { fetchImpl: options.fetchImpl, log });
    } catch (error) {
      throw new Error(`chromium provisioning failed from ${asset.url}: ${error.message}. The engine can also use an existing binary via GLADIUS_CHROMIUM.`);
    }

    const tar = options.tarPath || join(process.env.SystemRoot || 'C:\\Windows', 'System32', 'tar.exe');
    const extraction = spawnSync(tar, ['-xf', zip, '-C', staging], { stdio: ['ignore', 'inherit', 'inherit'] });
    if (extraction.error || extraction.status !== 0) {
      throw new Error(`tar extraction failed: ${extraction.error ? extraction.error.message : 'exit ' + extraction.status}`);
    }
    if (!existsSync(join(staging, innerRoot, exeName))) {
      throw new Error(`extraction did not produce ${innerRoot}/${exeName} under ${staging}`);
    }
    const stagedCheck = await verifyCache(staging, browser);
    if (!stagedCheck.ok) {
      throw new Error(`extracted chromium failed verification; refusing to provision it: ${formatErrors(stagedCheck.errors)}`);
    }
    if (existsSync(versioned)) {
      const existing = await verifyCache(versioned, browser);
      if (!existing.ok) {
        throw new Error(`cache directory ${versioned} exists but failed verification; refusing to overwrite or delete it: ${formatErrors(existing.errors)}`);
      }
      log(`chromium already provisioned at ${target}`);
      return { target, versioned, reused: true };
    }
    renameSync(staging, versioned);
    staging = null;
    log(`extracted Chrome for Testing ${browser.version} into ${versioned}`);
    return { target, versioned, reused: false };
  } catch (error) {
    primaryError = error;
    throw error;
  } finally {
    const cleanupErrors = cleanupProvision({ staging, zip, lock }, log);
    if (cleanupErrors.length && !primaryError) {
      const lockError = cleanupErrors.find(({ step }) => step === 'lock');
      if (lockError) {
        throw new Error(`lock cleanup failed for ${lockPath}: ${lockError.error.message}; a leftover provisioning lock may block future provisioning: ${lockPath}`);
      }
      const firstCleanupError = cleanupErrors[0];
      throw new Error(`provision cleanup failed: ${firstCleanupError.step} cleanup failed: ${firstCleanupError.error.message}`);
    }
  }
}

export function shouldProvision(env = process.env, bundledObscuraPath = null) {
  if (env.HAND_SKIP_PROVISION === '1') return false;
  if ((env.GLADIUS_CHROMIUM || '').trim()) return false;
  if ((env.HAND_BROWSER || '').trim().toLowerCase() === 'chromium') return true;
  // Rust is the single Obscura provisioner (Fix A prime): an absent Obscura
  // signal must not silently download Chromium in mcp mode. The Rust launch
  // path provisions Obscura or fails typed; Chromium here is opt-in only.
  // bundledObscuraPath is retained for caller compatibility, no longer consulted.
  return false;
}

// Pinned Obscura v0.2.7 set, mirrored from crates/browser-engine/src/browser.rs
// and npm/obscura-manifest.json. Prefetch publishes into the exact leaf
// find_verified_obscura() reads; Rust keeps its own first-launch fallback.
export const OBSCURA_PREFETCH = Object.freeze({
  version: '0.2.7',
  short8: 'be983b66',
  leafName: '0.2.7-be983b66',
  url: 'https://github.com/h4ckf0r0day/obscura/releases/download/v0.2.7/obscura-x86_64-windows.zip',
  size: 72427564,
  sha256: 'be983b663552e11faf8c1e07696578bad622dbeb48afb9f59036032ca8e97fb3',
  files: Object.freeze([
    { name: 'obscura-worker.exe', sha256: 'c00afa8372820e114c0736e8e8d949e0884da28ec8718e9d422057951f2bc110', size: 73161728 },
    { name: 'obscura.exe', sha256: '34555bac6fd0e0bbeccea052bf94894896a11cc81d4bf45eee7e4deb56238dea', size: 79393280 },
    { name: 'vcruntime140.dll', sha256: 'd1f4225df2cd877dbf130d5668a021dce3f94118455ff5ec952061c30afc9ce7', size: 178616 },
    { name: 'vcruntime140_1.dll', sha256: 'a7146c08f89fe5b04541ab507cdb59ff7b44534d4ba3c668a426c6450a03434e', size: 50112 },
  ]),
});

// Cache root exactly as Rust obscura_cache_root() / find_verified_obscura() resolve it.
export function obscuraCacheRoot(env = process.env) {
  const override = (env.GLADIUS_OBSCURA_CACHE || '').trim();
  if (override) return override;
  const local = (env.LOCALAPPDATA || '').trim();
  return local ? join(local, 'gladius', 'obscura') : null;
}

export function obscuraCacheLeaf(env = process.env, pins = OBSCURA_PREFETCH) {
  const root = obscuraCacheRoot(env);
  return root ? join(root, pins.leafName) : null;
}

export async function verifyObscuraLeaf(dir, pins = OBSCURA_PREFETCH) {
  let stat;
  try {
    stat = lstatSync(dir);
  } catch {
    return { ok: false, errors: [`obscura cache leaf missing: ${dir}`] };
  }
  if (stat.isSymbolicLink()) return { ok: false, errors: [`obscura cache leaf is a symbolic link: ${dir}`] };
  if (!stat.isDirectory()) return { ok: false, errors: [`obscura cache leaf is not a directory: ${dir}`] };
  const errors = [];
  for (const pin of pins.files) {
    const full = join(dir, pin.name);
    let fileStat;
    try {
      fileStat = lstatSync(full);
    } catch {
      errors.push(`${pin.name}: missing`);
      continue;
    }
    if (fileStat.isSymbolicLink() || !fileStat.isFile()) {
      errors.push(`${pin.name}: not a regular file`);
      continue;
    }
    if (fileStat.size !== pin.size) {
      errors.push(`${pin.name}: size mismatch expected ${pin.size}, got ${fileStat.size}`);
      continue;
    }
    const actual = await hashFile(full);
    if (actual !== pin.sha256) errors.push(`${pin.name}: sha256 mismatch expected ${pin.sha256}, got ${actual}`);
  }
  return { ok: errors.length === 0, errors };
}

function readZipRange(fd, offset, length) {
  const buf = Buffer.allocUnsafe(length);
  let got = 0;
  while (got < length) {
    const n = readSync(fd, buf, got, length - got, offset + got);
    if (n <= 0) throw new Error(`unexpected end of zip at offset ${offset + got}`);
    got += n;
  }
  return buf;
}

// Traversal-safe central-directory read: only the exact pinned entry names,
// stored or deflated, no duplicates, no extras, local header agrees with central.
async function readPinnedZipEntries(zipPath, pins) {
  const fd = openSync(zipPath, 'r');
  try {
    const fileSize = fstatSync(fd).size;
    const tailLen = Math.min(fileSize, 65557);
    const tail = readZipRange(fd, fileSize - tailLen, tailLen);
    let eocd = -1;
    for (let i = tail.length - 22; i >= 0; i--) {
      if (tail.readUInt32LE(i) !== 0x06054b50) continue;
      if (i + 22 + tail.readUInt16LE(i + 20) === tail.length) { eocd = i; break; }
    }
    if (eocd < 0) throw new Error('zip end-of-central-directory record missing');
    const count = tail.readUInt16LE(eocd + 10);
    const cdSize = tail.readUInt32LE(eocd + 12);
    const cdOffset = tail.readUInt32LE(eocd + 16);
    if (count === 0xffff || cdSize === 0xffffffff || cdOffset === 0xffffffff) {
      throw new Error('zip64 archives are not supported by the pinned prefetch');
    }
    if (cdOffset + cdSize > fileSize) throw new Error('zip central directory extends past end of file');
    const cd = readZipRange(fd, cdOffset, cdSize);
    const byName = new Map(pins.files.map((pin) => [Buffer.from(pin.name, 'utf8').toString('hex'), pin]));
    const entries = [];
    let pos = 0;
    for (let i = 0; i < count; i++) {
      if (pos + 46 > cd.length || cd.readUInt32LE(pos) !== 0x02014b50) throw new Error(`zip central directory entry ${i} is malformed`);
      const flags = cd.readUInt16LE(pos + 8);
      const method = cd.readUInt16LE(pos + 10);
      const compSize = cd.readUInt32LE(pos + 20);
      const uncompSize = cd.readUInt32LE(pos + 24);
      const nameLen = cd.readUInt16LE(pos + 28);
      const extraLen = cd.readUInt16LE(pos + 30);
      const commentLen = cd.readUInt16LE(pos + 32);
      const localOffset = cd.readUInt32LE(pos + 42);
      if (pos + 46 + nameLen + extraLen + commentLen > cd.length) throw new Error(`zip central directory entry ${i} is truncated`);
      if (flags & 0x0041) throw new Error(`zip entry ${i} is encrypted`);
      if (compSize === 0xffffffff || uncompSize === 0xffffffff || localOffset === 0xffffffff) throw new Error(`zip entry ${i} requires zip64`);
      const name = cd.subarray(pos + 46, pos + 46 + nameLen);
      const pin = byName.get(name.toString('hex'));
      if (!pin) throw new Error(`unexpected zip entry ${JSON.stringify(name.toString('utf8'))} (not one of the ${pins.files.length} pinned obscura files)`);
      if (entries.some((entry) => entry.name === pin.name)) throw new Error(`duplicate zip entry ${pin.name}`);
      if (method !== 0 && method !== 8) throw new Error(`zip entry ${pin.name} has unsupported compression method ${method}`);
      if (uncompSize !== pin.size) throw new Error(`zip entry ${pin.name} is ${uncompSize} bytes, pinned size is ${pin.size}`);
      if (localOffset + 30 > fileSize) throw new Error(`zip entry ${pin.name} local header is out of bounds`);
      const local = readZipRange(fd, localOffset, 30);
      if (local.readUInt32LE(0) !== 0x04034b50) throw new Error(`zip entry ${pin.name} has a malformed local header`);
      const localMethod = local.readUInt16LE(8);
      const localComp = local.readUInt32LE(18);
      const localUncomp = local.readUInt32LE(22);
      const localNameLen = local.readUInt16LE(26);
      const localExtraLen = local.readUInt16LE(28);
      const localName = readZipRange(fd, localOffset + 30, localNameLen);
      if (localMethod !== method || Buffer.compare(localName, name) !== 0) throw new Error(`zip entry ${pin.name} local header disagrees with central directory`);
      if ((flags & 0x0008) === 0 && (localComp !== compSize || localUncomp !== uncompSize)) {
        throw new Error(`zip entry ${pin.name} sizes disagree between local and central headers`);
      }
      const dataStart = localOffset + 30 + localNameLen + localExtraLen;
      if (dataStart + compSize > cdOffset) throw new Error(`zip entry ${pin.name} extends past central directory`);
      entries.push({ name: pin.name, pin, method, compSize, dataStart });
      pos += 46 + nameLen + extraLen + commentLen;
    }
    if (entries.length !== pins.files.length) throw new Error(`zip holds ${entries.length} entries, expected exactly ${pins.files.length} pinned obscura files`);
    return entries;
  } finally {
    closeSync(fd);
  }
}

async function extractPinnedZipEntry(zipPath, entry, destDir) {
  const outPath = join(destDir, entry.name);
  const hash = createHash('sha256');
  let received = 0;
  const input = createReadStream(zipPath, { start: entry.dataStart, end: entry.dataStart + entry.compSize - 1 });
  const inflate = entry.method === 8 ? createInflateRaw() : null;
  const writer = createWriteStream(outPath, { flags: 'wx' });
  let writeError = null;
  writer.on('error', (error) => { writeError = error; });
  try {
    for await (const chunk of inflate ? input.pipe(inflate) : input) {
      if (writeError) throw writeError;
      received += chunk.length;
      if (received > entry.pin.size) throw new Error(`${entry.name}: extracted size exceeds pinned size ${entry.pin.size}`);
      hash.update(chunk);
      if (!writer.write(chunk)) await once(writer, 'drain');
    }
    await new Promise((resolvePromise, rejectPromise) => writer.end((error) => error ? rejectPromise(error) : resolvePromise()));
    if (writeError) throw writeError;
    if (received !== entry.pin.size) throw new Error(`${entry.name}: extracted size ${received} != pinned size ${entry.pin.size}`);
    const actual = hash.digest('hex');
    if (actual !== entry.pin.sha256) throw new Error(`${entry.name}: sha256 ${actual} != pinned sha256 ${entry.pin.sha256}`);
  } catch (error) {
    writer.destroy();
    if (!writer.closed) await once(writer, 'close').catch(() => {});
    if (inflate) inflate.destroy();
    input.destroy();
    try { unlinkSync(outPath); } catch {}
    throw error;
  }
}

export async function extractPinnedZip(zipPath, destDir, pins = OBSCURA_PREFETCH) {
  const entries = await readPinnedZipEntries(zipPath, pins);
  for (const entry of entries) await extractPinnedZipEntry(zipPath, entry, destDir);
  return entries.map((entry) => entry.name);
}

// Idempotent, SHA-256 verified prefetch into the Rust cache leaf. Never writes
// into the package directory; never overwrites a corrupt pre-existing leaf.
export async function prefetchObscura(options = {}) {
  const env = options.env || process.env;
  const pins = options.pins || OBSCURA_PREFETCH;
  const log = options.log || (() => {});
  if (env.HAND_SKIP_PROVISION === '1') return { status: 'skipped', reason: 'HAND_SKIP_PROVISION=1' };
  if ((env.GLADIUS_CDP_URL || '').trim()) return { status: 'skipped', reason: 'GLADIUS_CDP_URL is set' };
  if ((env.GLADIUS_OBSCURA_EXE || '').trim()) return { status: 'skipped', reason: 'GLADIUS_OBSCURA_EXE is set' };
  const root = options.cacheRoot || obscuraCacheRoot(env);
  if (!root) return { status: 'skipped', reason: 'obscura cache root unresolved: LOCALAPPDATA and GLADIUS_OBSCURA_CACHE are unset' };
  const leaf = join(root, pins.leafName);
  if ((await verifyObscuraLeaf(leaf, pins)).ok) return { status: 'reused', root, leaf };
  mkdirSync(root, { recursive: true });
  const lockPath = provisionLockPath(root, leaf);
  let lock = null;
  let zip = null;
  let staging = null;
  try {
    const obtained = await acquireLock(lockPath, {
      token: options.lockToken,
      pollMs: options.lockPollMs,
      timeoutMs: options.lockTimeoutMs ?? 180000,
      isAlive: options.lockIsAlive,
    });
    if (!obtained.acquired) return { status: 'skipped', reason: 'provisioning lock already held' };
    lock = obtained;
    if ((await verifyObscuraLeaf(leaf, pins)).ok) return { status: 'reused', root, leaf };
    zip = join(root, `.obscura-${pins.short8}-${process.pid}-${randomUUID().slice(0, 8)}.zip`);
    staging = mkdtempSync(join(root, `.obscura-stage-${pins.short8}-${process.pid}-`));
    await downloadVerifiedZip(options.url || pins.url, zip, pins.size, pins.sha256, {
      fetchImpl: options.fetchImpl,
      log: () => {},
    });
    await extractPinnedZip(zip, staging, pins);
    const staged = await verifyObscuraLeaf(staging, pins);
    if (!staged.ok) throw new Error(`staged obscura failed verification: ${formatErrors(staged.errors)}`);
    const published = await verifyObscuraLeaf(leaf, pins);
    if (published.ok) return { status: 'reused', root, leaf };
    if (existsSync(leaf)) {
      const leafStat = lstatSync(leaf);
      if (leafStat.isSymbolicLink() || !leafStat.isDirectory() || readdirSync(leaf).length > 0) {
        throw new Error(`refusing to overwrite existing obscura cache leaf ${leaf}: failed verification (${formatErrors(published.errors)})`);
      }
      rmSync(leaf, { recursive: false, force: true });
    }
    renameSync(staging, leaf);
    staging = null;
    log(`obscura ${pins.version} prefetched into ${leaf}`);
    return { status: 'provisioned', root, leaf };
  } finally {
    cleanupProvision({ staging, zip, lock }, () => {});
  }
}

export async function runPrefetchCli(args = [], options = {}) {
  const error = options.error || ((line) => console.error(line));
  try {
    const result = await prefetchObscura({
      ...options,
      log: options.log || ((line) => console.error(`hand-mcp: ${line}`)),
    });
    if (result.status === 'skipped') error(`hand-mcp: obscura prefetch skipped: ${result.reason}`);
    return 0;
  } catch (err) {
    error(`hand-mcp: obscura prefetch skipped: ${err.message}`);
    return 0;
  }
}

export const SKILL_TARGET_ALIASES = Object.freeze({
  agents: 'agents',
  opencode: 'opencode',
  claude: 'claude',
  codex: 'agents',
  cursor: 'agents',
  gemini: 'agents',
});
export const SKILL_TARGET_NAMES = Object.freeze(['agents', 'opencode', 'claude', 'codex', 'cursor', 'gemini', 'all']);

// HOME first (temp-HOME tests and POSIX shells), then USERPROFILE on Windows.
export function resolveHome(env = process.env) {
  const home = (env.HOME || '').trim() || (env.USERPROFILE || '').trim();
  return home || homedir();
}

// Installed/npx packages carry their own skills/ next to bin/. A dev checkout
// has not staged npm/skills yet (prepack does), so fall back to the repo's
// skills/ only when packageRoot is the npm/ dir of a hand checkout.
export function skillsSourceDir(packageRoot = join(here, '..')) {
  const packaged = join(packageRoot, 'skills');
  if (existsSync(packaged)) return packaged;
  const repoRoot = resolve(packageRoot, '..');
  const checkout = join(repoRoot, 'skills');
  if (existsSync(join(repoRoot, 'Cargo.toml')) && existsSync(checkout)) return checkout;
  return packaged;
}

function packagedSkills(dir) {
  if (!existsSync(dir)) return null;
  const out = [];
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    if (!entry.isDirectory()) continue;
    if (!/^[A-Za-z0-9][A-Za-z0-9._-]*$/.test(entry.name)) continue;
    const file = join(dir, entry.name, 'SKILL.md');
    if (existsSync(file)) out.push({ id: entry.name, file });
  }
  return out.sort((a, b) => a.id.localeCompare(b.id));
}

// ~/.agents/skills is the shared user dir read by codex, cursor, gemini and
// opencode; each alias resolves to that same directory so "all" dedupes it.
export function skillsTargetDirs(name, options = {}) {
  const project = Boolean(options.project);
  const base = resolve(project ? (options.cwd || process.cwd()) : resolveHome(options.env || process.env));
  const dirs = {
    agents: join(base, '.agents', 'skills'),
    opencode: project ? join(base, '.opencode', 'skills') : join(base, '.config', 'opencode', 'skills'),
    claude: join(base, '.claude', 'skills'),
  };
  if (name === 'all') {
    return [
      { key: 'agents', dir: dirs.agents },
      { key: 'opencode', dir: dirs.opencode },
      { key: 'claude', dir: dirs.claude },
    ];
  }
  const canonical = SKILL_TARGET_ALIASES[name];
  if (!canonical) return null;
  return [{ key: canonical, dir: dirs[canonical] }];
}

function isWithin(child, parent) {
  const fold = (value) => (process.platform === 'win32' ? resolve(value).toLowerCase() : resolve(value));
  const rel = relative(fold(parent), fold(child));
  if (rel === '') return true;
  if (isAbsolute(rel)) return false;
  return rel !== '..' && !rel.startsWith(`..${sep}`) && !rel.startsWith('../');
}

export function forbiddenSkillRoots(packageRoot = join(here, '..')) {
  const roots = [resolve(packageRoot)];
  const repoRoot = resolve(packageRoot, '..');
  if (existsSync(join(repoRoot, 'Cargo.toml')) && existsSync(join(repoRoot, 'skills'))) roots.push(repoRoot);
  return roots;
}

export function runSkillsInstall(options = {}) {
  const log = options.log || (() => {});
  const packageRoot = options.packageRoot || join(here, '..');
  const sourceDir = skillsSourceDir(packageRoot);
  const skills = packagedSkills(sourceDir);
  if (!skills) throw new Error(`no packaged skills directory at ${sourceDir}; reinstall hand-mcp`);
  if (!skills.length) throw new Error(`no skills/<id>/SKILL.md under ${sourceDir}; reinstall hand-mcp`);
  const target = options.target || 'all';
  const env = options.env || process.env;
  const cwd = options.cwd || process.cwd();
  const project = Boolean(options.project);
  const dryRun = Boolean(options.dryRun);
  const write = Boolean(options.force) && !dryRun;
  const selected = skillsTargetDirs(target, { project, cwd, env });
  if (!selected) throw new Error(`unknown skills target ${JSON.stringify(target)}; valid targets: ${SKILL_TARGET_NAMES.join(', ')}`);

  log(`skills: source ${sourceDir} (${skills.length} skill${skills.length === 1 ? '' : 's'}: ${skills.map((s) => s.id).join(', ')})`);
  for (const name of SKILL_TARGET_NAMES) {
    const dirs = skillsTargetDirs(name, { project, cwd, env }).map((t) => t.dir);
    const alias = SKILL_TARGET_ALIASES[name] && SKILL_TARGET_ALIASES[name] !== name ? ` (alias of ${SKILL_TARGET_ALIASES[name]})` : '';
    log(`matrix: ${name} -> ${dirs.join(', ')}${alias}`);
  }
  log(`mode: ${dryRun ? 'dry-run (no writes)' : write ? 'install (--force)' : 'plan (no writes; pass --force to install)'}`);
  log(`target: ${target} -> ${selected.map((t) => t.dir).join(', ')}`);

  const forbidden = forbiddenSkillRoots(packageRoot);
  const entries = [];
  for (const { dir } of selected) {
    for (const skill of skills) {
      const dest = join(dir, skill.id, 'SKILL.md');
      for (const root of forbidden) {
        if (isWithin(dest, root)) throw new Error(`refusing to write into the package/repo directory: ${dest}`);
      }
      const bytes = readFileSync(skill.file);
      const state = !existsSync(dest) ? 'create' : Buffer.compare(readFileSync(dest), bytes) === 0 ? 'unchanged' : 'overwrite';
      entries.push({ dest, bytes, state });
    }
  }
  const counts = {};
  for (const entry of entries) {
    let action;
    if (entry.state === 'unchanged') action = 'unchanged';
    else if (entry.state === 'overwrite') {
      if (write) {
        writeFileSync(entry.dest, entry.bytes);
        action = 'updated';
      } else action = 'would-overwrite';
    } else if (write) {
      mkdirSync(dirname(entry.dest), { recursive: true });
      writeFileSync(entry.dest, entry.bytes);
      action = 'installed';
    } else action = 'would-install';
    counts[action] = (counts[action] || 0) + 1;
    log(`${action}: ${entry.dest}`);
  }
  const summary = Object.entries(counts).sort(([a], [b]) => a.localeCompare(b)).map(([k, v]) => `${k}=${v}`).join(' ');
  log(`summary: ${summary}`);
  return { sourceDir, skills: skills.map((s) => s.id), selected, counts };
}

export function parseSkillsArgs(args) {
  const options = { target: 'all', project: false, dryRun: false, force: false, help: false };
  let sub = null;
  for (let i = 0; i < args.length; i++) {
    const arg = args[i];
    if (arg === '--project') options.project = true;
    else if (arg === '--dry-run') options.dryRun = true;
    else if (arg === '--force') options.force = true;
    else if (arg === '--help' || arg === '-h') options.help = true;
    else if (arg === '--target') {
      const value = args[++i];
      if (!value || value.startsWith('--')) throw new Error(`--target needs a value: ${SKILL_TARGET_NAMES.join(', ')}`);
      options.target = value;
    } else if (arg.startsWith('--target=')) {
      options.target = arg.slice('--target='.length);
    } else if (arg.startsWith('-')) throw new Error(`unknown option for skills install: ${arg}`);
    else if (sub === null) sub = arg;
    else throw new Error(`unexpected argument: ${arg}`);
  }
  return { sub, options };
}

const SKILLS_USAGE = 'usage: hand-mcp skills install [--target agents|opencode|claude|codex|cursor|gemini|all] [--project] [--dry-run] [--force]';

export function runSkillsCli(args, options = {}) {
  const log = options.log || ((line) => console.log(line));
  const error = options.error || ((line) => console.error(line));
  let parsed;
  try {
    parsed = parseSkillsArgs(args);
  } catch (e) {
    error(`hand-mcp: ${e.message}`);
    error(`hand-mcp: ${SKILLS_USAGE}`);
    return 2;
  }
  if (parsed.options.help) {
    log(SKILLS_USAGE);
    return 0;
  }
  if (parsed.sub !== 'install') {
    error(`hand-mcp: unknown skills subcommand: ${parsed.sub ?? '(none)'}`);
    error(`hand-mcp: ${SKILLS_USAGE}`);
    return 2;
  }
  try {
    runSkillsInstall({
      ...parsed.options,
      log,
      env: options.env || process.env,
      cwd: options.cwd || process.cwd(),
      packageRoot: options.packageRoot,
    });
    return 0;
  } catch (e) {
    error(`hand-mcp: ${e.message}`);
    return 1;
  }
}

// Subcommands that run in-process or pass straight through to hand.exe.
const EXE_SUBCOMMANDS = new Set(['mcp', 'provision', 'doctor', 'version', '--version', '-V', '--help', '-h']);

async function main() {
  const args = process.argv.slice(2);
  // skills and prefetch are Node-only: neither needs hand.exe.
  if (args[0] === 'skills') {
    process.exit(runSkillsCli(args.slice(1)));
  }
  if (args[0] === 'prefetch') {
    process.exit(await runPrefetchCli(args.slice(1)));
  }
  if (args.length && !EXE_SUBCOMMANDS.has(args[0])) {
    console.error(`hand-mcp: unknown subcommand: ${args[0]}`);
    console.error('hand-mcp: subcommands: mcp (default), provision, skills, doctor, version, prefetch');
    process.exit(2);
  }
  if (!existsSync(exe)) {
    console.error(`hand-mcp: bundled binary missing at ${exe} — reinstall the package`);
    process.exit(1);
  }
  if (args[0] === 'provision') {
    try {
      await provision();
    } catch (error) {
      fail(error.message);
    }
    process.exit(0);
  }

  const mcpMode = !args.length || args[0] === 'mcp';
  const bundledObscura = mcpMode ? bundledObscuraExe() : null;
  if (bundledObscura) process.env.GLADIUS_OBSCURA_EXE = bundledObscura;
  if (mcpMode) {
    const obscuraCache = defaultObscuraCacheEnv(process.env);
    if (obscuraCache) process.env.GLADIUS_OBSCURA_CACHE = obscuraCache;
  }
  if (mcpMode && shouldProvision(process.env, bundledObscura)) {
    try {
      await provision();
    } catch (error) {
      fail(error.message);
    }
  }

  const child = spawn(exe, args.length ? args : ['mcp'], { stdio: 'inherit' });

  child.on('error', (error) => {
    console.error(`hand-mcp: could not start the bundled binary: ${error.message}`);
    process.exit(1);
  });
  child.on('exit', (code, signal) => {
    if (signal) {
      console.error(`hand-mcp: terminated by ${signal}`);
      process.exit(1);
    }
    process.exit(code ?? 1);
  });

  for (const signal of ['SIGINT', 'SIGTERM']) {
    process.on(signal, () => child.kill(signal));
  }
}

function isDirectCli() {
  if (!process.argv[1]) return false;
  try {
    return realpathSync(resolve(process.argv[1])).toLowerCase() === realpathSync(fileURLToPath(import.meta.url)).toLowerCase();
  } catch {
    return false;
  }
}

if (isDirectCli()) await main();