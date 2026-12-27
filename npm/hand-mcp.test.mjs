import test from 'node:test';
import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { once } from 'node:events';
import { cpSync, existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, symlinkSync, unlinkSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { homedir, tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { acquireLock, bundledObscuraExe, cleanupProvision, defaultObscuraCacheEnv, deriveLockTimeoutMs, extractPinnedZip, OBSCURA_PREFETCH, obscuraCacheLeaf, obscuraCacheRoot, prefetchObscura, provision, provisionLockPath, recoverStaleLock, releaseLock, runPrefetchCli, shouldProvision, tryAcquireLock, verifyCache, verifyObscuraLeaf } from './bin/hand-mcp.js';

const HERE = dirname(fileURLToPath(import.meta.url));
const TAR = join(process.env.SystemRoot || 'C:\\Windows', 'System32', 'tar.exe');
const EXE_CONTENT = Buffer.from('fake-exe-bytes-v1\n');
const DATA_CONTENT = Buffer.from('data-v1\n');
const INNER_CONTENT = Buffer.from('inner-v1\n');

function sha256(bytes) {
  return createHash('sha256').update(bytes).digest('hex');
}

function snapshotTree(dir) {
  const out = {};
  const stack = [dir];
  while (stack.length) {
    const current = stack.pop();
    for (const entry of readdirSync(current, { withFileTypes: true })) {
      const full = join(current, entry.name);
      if (entry.isDirectory()) stack.push(full);
      else if (entry.isFile()) out[full.slice(dir.length + 1).replaceAll('\\', '/')] = readFileSync(full, 'utf8');
    }
  }
  return out;
}

function versionedFor(cacheRoot, manifest) {
  return join(cacheRoot, `${manifest.browser.version}-${manifest.browser.asset.sha256.slice(0, 8)}`);
}

async function fixture(t, options = {}) {
  const base = mkdtempSync(join(HERE, '.tmp-hand-mcp-'));
  let server = null;
  t.after(async () => {
    try { server?.closeAllConnections?.(); } catch {}
    server?.close();
    rmSync(base, { recursive: true, force: true });
  });
  const srcDir = join(base, 'src');
  const innerDir = join(srcDir, 'chrome-headless-shell-win64');
  mkdirSync(join(innerDir, 'locales'), { recursive: true });
  writeFileSync(join(innerDir, 'chrome-headless-shell.exe'), EXE_CONTENT);
  writeFileSync(join(innerDir, 'data.pak'), DATA_CONTENT);
  writeFileSync(join(innerDir, 'locales', 'en-US.pak'), INNER_CONTENT);
  const files = [
    { name: 'chrome-headless-shell-win64/chrome-headless-shell.exe', sha256: sha256(EXE_CONTENT), size: EXE_CONTENT.length },
    { name: 'chrome-headless-shell-win64/data.pak', sha256: sha256(DATA_CONTENT), size: DATA_CONTENT.length },
    { name: 'chrome-headless-shell-win64/locales/en-US.pak', sha256: sha256(INNER_CONTENT), size: INNER_CONTENT.length },
  ];
  const zipPath = join(base, 'fixture.zip');
  const zipResult = spawnSync(TAR, ['-a', '-cf', zipPath, '-C', srcDir, 'chrome-headless-shell-win64'], { encoding: 'utf8' });
  assert.equal(zipResult.status, 0, `tar fixture creation failed: ${zipResult.stderr}`);
  const zipBytes = readFileSync(zipPath);
  const state = { hits: 0 };
  server = createServer((req, res) => {
    state.hits++;
    const respond = () => {
      if (options.status && options.status !== 200) {
        res.writeHead(options.status, { 'content-type': 'text/plain' });
        res.end('fixture error');
        return;
      }
      res.writeHead(200, { 'content-type': 'application/zip', 'content-length': zipBytes.length });
      res.end(zipBytes);
    };
    if (options.delayMs) setTimeout(respond, options.delayMs);
    else respond();
  });
  await new Promise((resolvePromise) => server.listen(0, '127.0.0.1', resolvePromise));
  const url = `http://127.0.0.1:${server.address().port}/fixture.zip`;
  const manifestFor = (urlOverride) => ({
    browser: {
      version: '0.0.0-test',
      root: 'chrome-headless-shell-win64',
      asset: { name: 'fixture.zip', url: urlOverride || url, sha256: sha256(zipBytes), size: zipBytes.length },
      files,
    },
  });
  const populate = (cacheRoot, manifest, mutate) => {
    const versioned = versionedFor(cacheRoot, manifest);
    cpSync(srcDir, versioned, { recursive: true });
    if (mutate) mutate(versioned);
    return versioned;
  };
  return { base, srcDir, manifestFor, populate, state, url };
}

const quiet = { log: () => {}, lockPollMs: 20, lockTimeoutMs: 8000 };

test('two concurrent provisioners end with one verified tree and no residue', async (t) => {
  const f = await fixture(t, { delayMs: 300 });
  const cacheRoot = join(f.base, 'cache');
  const manifest = f.manifestFor();
  const opts = { cacheRoot, manifest, ...quiet };
  const [a, b] = await Promise.all([provision(opts), provision(opts)]);
  assert.equal(a.target, b.target);
  assert.equal(readFileSync(a.target, 'utf8'), EXE_CONTENT.toString());
  const check = await verifyCache(a.versioned, manifest.browser);
  assert.equal(check.ok, true, check.errors.join('; '));
  const entries = readdirSync(cacheRoot);
  assert.deepEqual(entries, [a.versioned.split(/[\\/]/).pop()]);
  assert.equal(f.state.hits, 1);
});

test('corrupt cache is refused by name and left untouched', async (t) => {
  const f = await fixture(t);
  const manifest = f.manifestFor();

  const cacheRoot = join(f.base, 'cache-corrupt');
  const versioned = f.populate(cacheRoot, manifest, (dir) => {
    const exePath = join(dir, 'chrome-headless-shell-win64', 'chrome-headless-shell.exe');
    writeFileSync(exePath, Buffer.from('Xake-exe-bytes-v1\n'));
  });
  const before = snapshotTree(versioned);
  await assert.rejects(
    provision({ cacheRoot, manifest, ...quiet }),
    /chrome-headless-shell\.exe.*sha256 mismatch expected [0-9a-f]{64}, actual [0-9a-f]{64}/,
  );
  assert.deepEqual(snapshotTree(versioned), before);

  const missingRoot = join(f.base, 'cache-missing');
  const missingVersioned = f.populate(missingRoot, manifest, (dir) => {
    unlinkSync(join(dir, 'chrome-headless-shell-win64', 'data.pak'));
  });
  const missingBefore = snapshotTree(missingVersioned);
  await assert.rejects(
    provision({ cacheRoot: missingRoot, manifest, ...quiet }),
    /data\.pak: missing file/,
  );
  assert.deepEqual(snapshotTree(missingVersioned), missingBefore);

  const extraRoot = join(f.base, 'cache-extra');
  const extraVersioned = f.populate(extraRoot, manifest, (dir) => {
    writeFileSync(join(dir, 'chrome-headless-shell-win64', 'extra.txt'), 'extra\n');
  });
  const extraBefore = snapshotTree(extraVersioned);
  await assert.rejects(
    provision({ cacheRoot: extraRoot, manifest, ...quiet }),
    /extra file chrome-headless-shell-win64\/extra\.txt/,
  );
  assert.deepEqual(snapshotTree(extraVersioned), extraBefore);
});

test('offline verified cache reuses with zero network', async (t) => {
  const f = await fixture(t);
  const manifest = f.manifestFor('http://127.0.0.1:1/unreachable.zip');
  const cacheRoot = join(f.base, 'cache');
  f.populate(cacheRoot, manifest);
  const result = await provision({ cacheRoot, manifest, ...quiet });
  assert.equal(result.reused, true);
  assert.equal(f.state.hits, 0);
});

test('manifest without a files list fails closed', async (t) => {
  const f = await fixture(t);
  const manifest = f.manifestFor();
  delete manifest.browser.files;
  const cacheRoot = join(f.base, 'cache');
  const versioned = f.populate(cacheRoot, manifest);
  const before = snapshotTree(versioned);
  await assert.rejects(
    provision({ cacheRoot, manifest, ...quiet }),
    /has no browser\.files list/,
  );
  assert.deepEqual(snapshotTree(versioned), before);
});

test('unowned legacy staging survives success and failure; failure cleans only own paths', async (t) => {
  const f = await fixture(t);
  const manifest = f.manifestFor();
  const cacheRoot = join(f.base, 'cache');
  const legacy = join(cacheRoot, `.stage-${manifest.browser.asset.sha256.slice(0, 8)}`);
  mkdirSync(join(legacy, 'nested'), { recursive: true });
  writeFileSync(join(legacy, 'keep.txt'), 'legacy-keep\n');
  writeFileSync(join(legacy, 'nested', 'keep2.txt'), 'legacy-keep-2\n');
  await provision({ cacheRoot, manifest, ...quiet });
  assert.equal(readFileSync(join(legacy, 'keep.txt'), 'utf8'), 'legacy-keep\n');
  assert.equal(readFileSync(join(legacy, 'nested', 'keep2.txt'), 'utf8'), 'legacy-keep-2\n');
  const staged = readdirSync(cacheRoot).filter((name) => name.startsWith('.stage-'));
  assert.deepEqual(staged, [`.stage-${manifest.browser.asset.sha256.slice(0, 8)}`]);

  const bad = await fixture(t, { status: 404 });
  const badManifest = bad.manifestFor();
  const badRoot = join(bad.base, 'cache');
  const badLegacy = join(badRoot, `.stage-${badManifest.browser.asset.sha256.slice(0, 8)}`);
  mkdirSync(badLegacy, { recursive: true });
  writeFileSync(join(badLegacy, 'keep.txt'), 'bad-legacy-keep\n');
  await assert.rejects(provision({ cacheRoot: badRoot, manifest: badManifest, ...quiet }), /HTTP 404/);
  assert.equal(readFileSync(join(badLegacy, 'keep.txt'), 'utf8'), 'bad-legacy-keep\n');
  assert.deepEqual(readdirSync(badRoot), [`.stage-${badManifest.browser.asset.sha256.slice(0, 8)}`]);
});

test('lock ownership: foreign lock is not stolen, own lock is released on success and failure', async (t) => {
  const f = await fixture(t);
  const manifest = f.manifestFor();
  const cacheRoot = join(f.base, 'cache');
  mkdirSync(cacheRoot, { recursive: true });
  const versioned = versionedFor(cacheRoot, manifest);
  const lockPath = provisionLockPath(cacheRoot, versioned);
  assert.equal(tryAcquireLock(lockPath, 'owner-token'), true);
  assert.equal(tryAcquireLock(lockPath, 'other-token'), false);
  assert.equal(releaseLock(lockPath, 'other-token'), false);
  assert.match(readFileSync(lockPath, 'utf8'), /^owner-token\n/);
  await assert.rejects(
    provision({ cacheRoot, manifest, log: () => {}, lockPollMs: 20, lockTimeoutMs: 200 }),
    /timed out after 200ms waiting for provisioning lock/,
  );
  assert.match(readFileSync(lockPath, 'utf8'), /^owner-token\n/);
  assert.equal(existsSync(versioned), false);
  assert.equal(releaseLock(lockPath, 'owner-token'), true);
  assert.equal(existsSync(lockPath), false);

  await provision({ cacheRoot, manifest, ...quiet });
  assert.equal(existsSync(lockPath), false);

  const badRoot = join(f.base, 'cache-bad');
  const badManifest = f.manifestFor('http://127.0.0.1:1/nope.zip');
  await assert.rejects(provision({ cacheRoot: badRoot, manifest: badManifest, ...quiet }));
  assert.equal(existsSync(provisionLockPath(badRoot, versionedFor(badRoot, badManifest))), false);
  assert.deepEqual(readdirSync(badRoot), []);
});


test('stale lock held by a dead pid is reclaimed and provisioning finishes quickly', async (t) => {
  const f = await fixture(t);
  const manifest = f.manifestFor();
  const cacheRoot = join(f.base, 'cache');
  mkdirSync(cacheRoot, { recursive: true });
  const versioned = versionedFor(cacheRoot, manifest);
  const lockPath = provisionLockPath(cacheRoot, versioned);
  const child = spawn(process.execPath, ['-e', ''], { stdio: 'ignore' });
  const deadPid = child.pid;
  await once(child, 'exit');
  assert.throws(() => process.kill(deadPid, 0), (error) => error.code === 'ESRCH');
  writeFileSync(lockPath, `stale-token\n${deadPid}\n`);
  const start = Date.now();
  await provision({ cacheRoot, manifest, ...quiet, lockTimeoutMs: 5000 });
  const elapsed = Date.now() - start;
  assert.ok(elapsed < 1000, `stale lock recovery took ${elapsed}ms (expected < 1000ms)`);
  assert.equal(existsSync(lockPath), false);
  assert.equal(existsSync(versioned), true);
  assert.equal(readdirSync(cacheRoot).some((name) => name.includes('.stale-')), false);
});

test('acquireLock keeps live holders blocked and reclaims only via isAlive seam', async (t) => {
  const base = mkdtempSync(join(HERE, '.tmp-hand-mcp-'));
  t.after(() => rmSync(base, { recursive: true, force: true }));
  const lockPath = join(base, 'seam.lock');
  const content = `foreign-token\n${process.pid}\n`;
  writeFileSync(lockPath, content);
  await assert.rejects(
    acquireLock(lockPath, { token: 'me', pollMs: 10, timeoutMs: 120, isAlive: () => true }),
    /timed out after 120ms waiting for provisioning lock/,
  );
  assert.equal(readFileSync(lockPath, 'utf8'), content);
  const got = await acquireLock(lockPath, { token: 'me', pollMs: 10, timeoutMs: 1000, isAlive: () => false });
  assert.equal(got.acquired, true);
  assert.equal(got.token, 'me');
  assert.equal(releaseLock(lockPath, 'me'), true);
  assert.equal(existsSync(lockPath), false);
});

test('deriveLockTimeoutMs: env wins, size derives banded, legacy stands', (t) => {
  const saved = process.env.HAND_PROVISION_LOCK_TIMEOUT_MS;
  t.after(() => {
    if (saved === undefined) delete process.env.HAND_PROVISION_LOCK_TIMEOUT_MS;
    else process.env.HAND_PROVISION_LOCK_TIMEOUT_MS = saved;
  });
  delete process.env.HAND_PROVISION_LOCK_TIMEOUT_MS;
  assert.equal(deriveLockTimeoutMs(undefined), 1800000, 'no signal keeps the legacy default');
  assert.equal(deriveLockTimeoutMs(1024), 60000, 'tiny asset floors at 60s');
  assert.equal(deriveLockTimeoutMs(100 * 1024 * 600), 600000, '600KiB at 100KiB/s floor = 600s');
  assert.equal(deriveLockTimeoutMs(1024 * 1024 * 1024 * 100), 3600000, 'huge asset caps at 3600s');
  process.env.HAND_PROVISION_LOCK_TIMEOUT_MS = '45000';
  assert.equal(deriveLockTimeoutMs(1024 * 1024 * 1024), 45000, 'env beats size derivation');
  process.env.HAND_PROVISION_LOCK_TIMEOUT_MS = 'not-a-number';
  assert.throws(() => deriveLockTimeoutMs(1024), /HAND_PROVISION_LOCK_TIMEOUT_MS must be a positive number/);
  process.env.HAND_PROVISION_LOCK_TIMEOUT_MS = '0';
  assert.throws(() => deriveLockTimeoutMs(1024), /HAND_PROVISION_LOCK_TIMEOUT_MS must be a positive number/);
});

test('acquireLock without explicit timeout names the env-derived budget', async (t) => {
  const saved = process.env.HAND_PROVISION_LOCK_TIMEOUT_MS;
  t.after(() => {
    if (saved === undefined) delete process.env.HAND_PROVISION_LOCK_TIMEOUT_MS;
    else process.env.HAND_PROVISION_LOCK_TIMEOUT_MS = saved;
  });
  const base = mkdtempSync(join(HERE, '.tmp-hand-mcp-'));
  t.after(() => rmSync(base, { recursive: true, force: true }));
  const lockPath = join(base, 'env.lock');
  writeFileSync(lockPath, `foreign-token\n${process.pid}\n`);
  process.env.HAND_PROVISION_LOCK_TIMEOUT_MS = '120';
  await assert.rejects(
    acquireLock(lockPath, { token: 'me', pollMs: 10, isAlive: () => true }),
    /timed out after 120ms waiting for provisioning lock/,
  );
});

test('releaseLock refuses forged token and pid lines', (t) => {
  const base = mkdtempSync(join(HERE, '.tmp-hand-mcp-'));
  t.after(() => rmSync(base, { recursive: true, force: true }));
  const lockPath = join(base, 'forged.lock');
  const forged = [
    `owner-token\n99999999\n`,
    `owner-token\nnot-a-pid\n`,
    `owner-token\n`,
    `garbage\n${process.pid}\n`,
  ];
  for (const content of forged) {
    writeFileSync(lockPath, content);
    assert.equal(releaseLock(lockPath, 'owner-token'), false);
    assert.equal(readFileSync(lockPath, 'utf8'), content);
  }
});

test('verifyCache rejects symlink and empty-directory extras and accepts a clean tree', async (t) => {
  const f = await fixture(t);
  const manifest = f.manifestFor();
  const cacheRoot = join(f.base, 'cache-unsafe');
  const versioned = f.populate(cacheRoot, manifest);
  assert.equal((await verifyCache(versioned, manifest.browser)).ok, true);
  const linkPath = join(versioned, 'chrome-headless-shell-win64', 'extra-link.exe');
  symlinkSync(join(versioned, 'chrome-headless-shell-win64', 'chrome-headless-shell.exe'), linkPath, 'file');
  const linkCheck = await verifyCache(versioned, manifest.browser);
  assert.equal(linkCheck.ok, false);
  assert.ok(linkCheck.errors.some((e) => /unsafe extra chrome-headless-shell-win64\/extra-link\.exe/.test(e)), linkCheck.errors.join('; '));
  unlinkSync(linkPath);
  assert.equal((await verifyCache(versioned, manifest.browser)).ok, true);

  const emptyRoot = join(f.base, 'cache-empty');
  const emptyVersioned = f.populate(emptyRoot, manifest, (dir) => mkdirSync(join(dir, 'chrome-headless-shell-win64', 'emptydir')));
  const emptyCheck = await verifyCache(emptyVersioned, manifest.browser);
  assert.equal(emptyCheck.ok, false);
  assert.ok(emptyCheck.errors.some((e) => /extra directory chrome-headless-shell-win64\/emptydir/.test(e)), emptyCheck.errors.join('; '));
});

test('verifyCache ignores runtime log droppings but still rejects other extras', async (t) => {
  const f = await fixture(t);
  const manifest = f.manifestFor();
  const cacheRoot = join(f.base, 'cache-log');
  const versioned = f.populate(cacheRoot, manifest, (dir) => {
    writeFileSync(join(dir, 'chrome-headless-shell-win64', 'debug.log'), 'runtime log\n');
  });
  assert.equal((await verifyCache(versioned, manifest.browser)).ok, true);
  writeFileSync(join(versioned, 'chrome-headless-shell-win64', 'extra.txt'), 'extra\n');
  const check = await verifyCache(versioned, manifest.browser);
  assert.equal(check.ok, false);
  assert.ok(check.errors.some((e) => /extra file chrome-headless-shell-win64\/extra\.txt/.test(e)), check.errors.join('; '));
});

test('shouldProvision only on explicit HAND_BROWSER=chromium; no obscura-absent fall-through', () => {
  assert.equal(shouldProvision({}, null), false);
  assert.equal(shouldProvision({}, 'obscura.exe'), false);
  assert.equal(shouldProvision({ GLADIUS_OBSCURA_EXE: 'obscura.exe' }, null), false);
  assert.equal(shouldProvision({ GLADIUS_OBSCURA_CACHE: 'cache' }, null), false);
  assert.equal(shouldProvision({ HAND_BROWSER: 'chromium' }, null), true);
  assert.equal(shouldProvision({ HAND_BROWSER: ' Chromium ' }, null), true);
  assert.equal(shouldProvision({ HAND_BROWSER: 'obscura' }, null), false);
  assert.equal(shouldProvision({ HAND_BROWSER: 'chromium', GLADIUS_OBSCURA_EXE: 'obscura.exe' }, null), true);
  assert.equal(shouldProvision({ GLADIUS_CHROMIUM: 'chrome.exe' }, null), false);
  assert.equal(shouldProvision({ GLADIUS_CHROMIUM: 'chrome.exe', HAND_BROWSER: 'chromium' }, null), false);
  assert.equal(shouldProvision({ HAND_BROWSER: 'chromium', HAND_SKIP_PROVISION: '1' }, null), false);
});

test('cleanupProvision isolates step failures and never masks a primary error', (t) => {
  const base = mkdtempSync(join(HERE, '.tmp-hand-mcp-'));
  t.after(() => rmSync(base, { recursive: true, force: true }));
  const lockPath = join(base, 'bad.lock');
  writeFileSync(lockPath, 'malformed\n');
  const warnings = [];
  const state = { staging: null, zip: null, lock: { lockPath, token: 'owner-token' } };
  const failures = cleanupProvision(state, (message) => warnings.push(message));
  assert.equal(failures.length, 1);
  assert.equal(failures[0].step, 'lock');
  assert.match(warnings.join('\n'), /cleanup warning: failed to clean lock/);
  assert.equal(existsSync(lockPath), true);

  const primary = new Error('primary failure from download');
  let caught = null;
  try {
    try {
      throw primary;
    } finally {
      cleanupProvision(state, () => {});
    }
  } catch (error) {
    caught = error;
  }
  assert.equal(caught, primary);
});

test('manifest version/root traversal is rejected before any network or filesystem effect', async (t) => {
  const f = await fixture(t);
  const cacheRoot = join(f.base, 'cache-traversal');
  for (const version of ['../evil', 'a/b', 'a\\b', '.hidden', '..', 'a\0b']) {
    const manifest = f.manifestFor();
    manifest.browser.version = version;
    await assert.rejects(provision({ cacheRoot, manifest, ...quiet }), /invalid browser\.version/);
  }
  let i = 0;
  for (const root of ['../evil', 'a/../b', '/abs', 'C:\\abs', 'a\\..\\b', '..']) {
    const manifest = f.manifestFor();
    manifest.browser.root = root;
    await assert.rejects(provision({ cacheRoot: join(f.base, `cache-root-${i++}`), manifest, ...quiet }), /invalid browser\.root/);
  }
  assert.equal(f.state.hits, 0);
  assert.equal(existsSync(cacheRoot), false);
  assert.equal(existsSync(join(f.base, 'evil')), false);
});

test('manifest validation accepts real version and root values', async (t) => {
  const f = await fixture(t);
  const manifest = f.manifestFor();
  manifest.browser.version = '141.0.7390.65';
  manifest.browser.root = 'chrome-headless-shell-win64';
  const result = await provision({ cacheRoot: join(f.base, 'cache-real'), manifest, ...quiet });
  assert.equal(result.reused, false);
  assert.equal(f.state.hits, 1);
  assert.equal((await verifyCache(result.versioned, manifest.browser)).ok, true);
});
test('asset.sha256 traversal and non-hex values are rejected before network or filesystem effects', async (t) => {
  const f = await fixture(t);
  const badValues = [
    '/../../x',
    'zzzzzzzz' + '0'.repeat(56),
    'abc123',
    'g'.repeat(64),
    'a'.repeat(63) + ' ',
    'a'.repeat(65),
  ];
  let i = 0;
  for (const bad of badValues) {
    const manifest = f.manifestFor();
    manifest.browser.asset.sha256 = bad;
    const cacheRoot = join(f.base, `cache-sha-${i++}`);
    await assert.rejects(provision({ cacheRoot, manifest, ...quiet }), /invalid asset\.sha256/);
    assert.equal(existsSync(cacheRoot), false, `cache root created for sha256 ${JSON.stringify(bad)}`);
  }
  assert.equal(f.state.hits, 0);
  assert.equal(existsSync(join(f.base, 'x')), false);
});

test('malformed, empty, and out-of-range-pid locks are reclaimed quickly by acquireLock', async (t) => {
  const base = mkdtempSync(join(HERE, '.tmp-hand-mcp-'));
  t.after(() => rmSync(base, { recursive: true, force: true }));
  const variants = [
    ['empty', ''],
    ['garbage', 'not-a-lock\n'],
    ['missing-pid', 'some-token\n'],
    ['non-numeric-pid', 'some-token\nnot-a-pid\n'],
    ['huge-pid', `some-token\n${'9'.repeat(30)}\n`],
    ['unsafe-pid', 'some-token\n9007199254740993\n'],
  ];
  for (const [name, content] of variants) {
    const lockPath = join(base, `${name}.lock`);
    writeFileSync(lockPath, content);
    const start = Date.now();
    const got = await acquireLock(lockPath, { token: `me-${name}`, pollMs: 10, timeoutMs: 1000 });
    const elapsed = Date.now() - start;
    assert.equal(got.acquired, true, `${name}: expected fast reclaim`);
    assert.ok(elapsed < 1000, `${name}: reclaim took ${elapsed}ms`);
    assert.match(readFileSync(lockPath, 'utf8'), new RegExp(`^me-${name}\\n`));
    assert.equal(releaseLock(lockPath, `me-${name}`), true, `${name}: release own reclaimed lock`);
    assert.equal(existsSync(lockPath), false);
  }
});

test('releaseLock does not delete a successor lock swapped in after the ownership read', (t) => {
  const base = mkdtempSync(join(HERE, '.tmp-hand-mcp-'));
  t.after(() => rmSync(base, { recursive: true, force: true }));
  const lockPath = join(base, 'release-race.lock');
  writeFileSync(lockPath, `owner-token\n${process.pid}\n`);
  const successor = `successor-token\n${process.pid}\n`;
  let hookCalls = 0;
  const released = releaseLock(lockPath, 'owner-token', {
    afterRead: () => {
      hookCalls++;
      writeFileSync(lockPath, successor);
    },
  });
  assert.equal(hookCalls, 1);
  assert.equal(released, false);
  assert.equal(readFileSync(lockPath, 'utf8'), successor);
  assert.deepEqual(readdirSync(base).filter((name) => name.includes('.release-')), []);
});

test('recoverStaleLock snapshot mismatch with competing lock leaves no orphan claim and does not clobber competitor', (t) => {
  const base = mkdtempSync(join(HERE, '.tmp-hand-mcp-'));
  t.after(() => rmSync(base, { recursive: true, force: true }));
  const lockPath = join(base, 'stale-mismatch.lock');
  writeFileSync(lockPath, 'stale-token\n424242\n');
  const successor = `successor-token\n${process.pid}\n`;
  let hookCalls = 0;
  const result = recoverStaleLock(lockPath, {
    isAlive: () => false,
    afterRename: (claimedLockPath, claimPath) => {
      hookCalls++;
      writeFileSync(claimPath, 'mutated-token\n424243\n');
      writeFileSync(claimedLockPath, successor);
    },
  });
  assert.equal(hookCalls, 1);
  assert.equal(result, false);
  assert.equal(readFileSync(lockPath, 'utf8'), successor);
  assert.deepEqual(readdirSync(base).filter((name) => name.includes('.stale-')), []);
});

test('recoverStaleLock restore after snapshot mismatch does not clobber a fresh lock created before restore', (t) => {
  const base = mkdtempSync(join(HERE, '.tmp-hand-mcp-'));
  t.after(() => rmSync(base, { recursive: true, force: true }));
  const lockPath = join(base, 'stale-restore-race.lock');
  writeFileSync(lockPath, 'stale-token\n424242\n');
  const successor = `successor-token\n${process.pid}\n`;
  let restoreCalls = 0;
  const result = recoverStaleLock(lockPath, {
    isAlive: () => false,
    afterRename: (_claimedLockPath, claimPath) => {
      writeFileSync(claimPath, 'mutated-token\n424243\n');
    },
    beforeRestore: (claimedLockPath) => {
      restoreCalls++;
      writeFileSync(claimedLockPath, successor);
    },
  });
  assert.equal(restoreCalls, 1);
  assert.equal(result, false);
  assert.equal(readFileSync(lockPath, 'utf8'), successor);
  assert.deepEqual(readdirSync(base).filter((name) => name.includes('.stale-')), []);
});

test('verifyCache refuses a versioned directory replaced by a directory symlink/junction', async (t) => {
  const f = await fixture(t);
  const manifest = f.manifestFor();
  const cacheRoot = join(f.base, 'cache-root-link');
  mkdirSync(cacheRoot, { recursive: true });
  const realDir = join(f.base, 'real-tree');
  cpSync(f.srcDir, realDir, { recursive: true });
  const versioned = versionedFor(cacheRoot, manifest);
  symlinkSync(realDir, versioned, process.platform === 'win32' ? 'junction' : 'dir');
  const check = await verifyCache(versioned, manifest.browser);
  assert.equal(check.ok, false, check.errors.join('; '));
  assert.ok(check.errors.some((e) => /symbolic link|junction|symlink/i.test(e)), check.errors.join('; '));
});

test('verifyCache reports a directory symlink inside the tree as unsafe', async (t) => {
  const f = await fixture(t);
  const manifest = f.manifestFor();
  const cacheRoot = join(f.base, 'cache-dirlink-inside');
  const versioned = f.populate(cacheRoot, manifest);
  const linkPath = join(versioned, 'chrome-headless-shell-win64', 'linkdir');
  symlinkSync(join(f.srcDir, 'chrome-headless-shell-win64', 'locales'), linkPath, process.platform === 'win32' ? 'junction' : 'dir');
  const check = await verifyCache(versioned, manifest.browser);
  assert.equal(check.ok, false);
  assert.ok(check.errors.some((e) => /unsafe extra chrome-headless-shell-win64\/linkdir/.test(e)), check.errors.join('; '));
  const fifoPath = join(versioned, 'chrome-headless-shell-win64', 'extra-fifo');
  const mk = process.platform === 'win32' ? { error: new Error('mkfifo not attempted on win32'), status: null } : spawnSync('mkfifo', [fifoPath], { encoding: 'utf8' });
  if (mk.error || mk.status !== 0) {
    t.diagnostic(`FIFO not reproduced on ${process.platform}: mkfifo unavailable (${mk.error ? mk.error.message : `exit ${mk.status}`})`);
  } else {
    const fifoCheck = await verifyCache(versioned, manifest.browser);
    assert.ok(fifoCheck.errors.some((e) => /unsafe extra .*extra-fifo/.test(e)), fifoCheck.errors.join('; '));
  }
});

test('provision does not report success when lock cleanup fails after a foreign lock replacement', async (t) => {
  const f = await fixture(t);
  const manifest = f.manifestFor();
  const cacheRoot = join(f.base, 'cache-lock-cleanup');
  const versioned = versionedFor(cacheRoot, manifest);
  const lockPath = provisionLockPath(cacheRoot, versioned);
  const foreign = `foreign-token\n${process.pid}\n`;
  let swapped = false;
  const fetchImpl = async (url) => {
    const response = await fetch(url);
    if (!swapped) {
      swapped = true;
      writeFileSync(lockPath, foreign);
    }
    return response;
  };
  await assert.rejects(
    provision({ cacheRoot, manifest, ...quiet, fetchImpl }),
    (error) => {
      assert.match(error.message, /lock cleanup failed|cleanup.*lock|lock.*cleanup/i);
      assert.match(error.message, /\.lock/);
      return true;
    },
  );
  assert.equal(swapped, true);
  assert.equal(readFileSync(lockPath, 'utf8'), foreign);
  assert.equal(existsSync(join(versioned, 'chrome-headless-shell-win64', 'chrome-headless-shell.exe')), true);
});

test('bundledObscuraExe selects the bundled browser only when the caller chose nothing', () => {
  assert.match(bundledObscuraExe({}, true), /obscura\.exe$/);
  assert.match(bundledObscuraExe({ GLADIUS_CDP_URL: 'ws://127.0.0.1:9/' }, true), /obscura\.exe$/);
  assert.equal(bundledObscuraExe({}, false), null);
  assert.equal(bundledObscuraExe({ HAND_BROWSER: 'chromium' }, true), null);
  assert.equal(bundledObscuraExe({ HAND_BROWSER: ' Chromium ' }, true), null);
  assert.equal(bundledObscuraExe({ GLADIUS_CHROMIUM: 'chrome.exe' }, true), null);
  assert.equal(bundledObscuraExe({ GLADIUS_OBSCURA_EXE: 'obscura.exe' }, true), null);
  assert.equal(bundledObscuraExe({ GLADIUS_OBSCURA_CACHE: 'cache' }, true), null);
});

test('defaultObscuraCacheEnv injects only when every explicit signal is absent', () => {
  const local = 'C:\\Users\\tester\\AppData\\Local';
  assert.equal(defaultObscuraCacheEnv({ LOCALAPPDATA: local }), join(local, 'gladius', 'obscura'), 'unset-all injects the LOCALAPPDATA default');
  assert.equal(defaultObscuraCacheEnv({ LOCALAPPDATA: local, GLADIUS_OBSCURA_CACHE: 'cache' }), null, 'explicit cache wins unchanged');
  assert.equal(defaultObscuraCacheEnv({ LOCALAPPDATA: local, HAND_BROWSER: 'chromium' }), null, 'HAND_BROWSER=chromium blocks injection');
  assert.equal(defaultObscuraCacheEnv({ LOCALAPPDATA: local, HAND_BROWSER: 'obscura' }), null, 'HAND_BROWSER=obscura already opted in');
  assert.equal(defaultObscuraCacheEnv({ LOCALAPPDATA: local, GLADIUS_CDP_URL: 'ws://127.0.0.1:9/' }), null, 'CDP attach wins');
  assert.equal(defaultObscuraCacheEnv({ LOCALAPPDATA: local, GLADIUS_OBSCURA_EXE: 'obscura.exe' }), null, 'explicit or bundled exe wins');
});

test('defaultObscuraCacheEnv trims whitespace signals and falls back to homedir AppData Local', () => {
  const local = 'C:\\Users\\tester\\AppData\\Local';
  assert.equal(defaultObscuraCacheEnv({ LOCALAPPDATA: local, GLADIUS_OBSCURA_CACHE: '  ', HAND_BROWSER: ' ', GLADIUS_CDP_URL: '', GLADIUS_OBSCURA_EXE: '  ' }), join(local, 'gladius', 'obscura'), 'whitespace-only signals count as unset');
  assert.equal(defaultObscuraCacheEnv({}), join(homedir(), 'AppData', 'Local', 'gladius', 'obscura'), 'missing LOCALAPPDATA falls back to homedir shape');
  assert.equal(defaultObscuraCacheEnv({ LOCALAPPDATA: '  ' }), join(homedir(), 'AppData', 'Local', 'gladius', 'obscura'), 'blank LOCALAPPDATA falls back to homedir shape');
});

const SKILLS_CLI = join(HERE, 'bin', 'hand-mcp.js');
const PKG_SKILLS = join(HERE, '..', 'skills');
const REPO_ROOT = join(HERE, '..');

function packageSkillIds() {
  return readdirSync(PKG_SKILLS, { withFileTypes: true })
    .filter((entry) => entry.isDirectory() && existsSync(join(PKG_SKILLS, entry.name, 'SKILL.md')))
    .map((entry) => entry.name)
    .sort();
}

function runSkillsCli(home, args, options = {}) {
  const env = { ...process.env, HOME: home, USERPROFILE: home, ...(options.env || {}) };
  const res = spawnSync(process.execPath, [options.cli || SKILLS_CLI, ...args], {
    cwd: options.cwd || HERE,
    env,
    encoding: 'utf8',
  });
  if (typeof res.stdout === 'string') res.stdout = res.stdout.replaceAll('\r\n', '\n');
  if (typeof res.stderr === 'string') res.stderr = res.stderr.replaceAll('\r\n', '\n');
  return res;
}

function hostSkillFiles(root) {
  const out = [];
  for (const name of ['.agents', '.opencode', '.claude']) {
    const dir = join(root, name);
    if (!existsSync(dir)) continue;
    for (const rel of Object.keys(snapshotTree(dir))) out.push(`${name}/${rel}`);
  }
  return out.sort();
}

function skillsTemp(t, prefix) {
  const dir = mkdtempSync(join(tmpdir(), prefix));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  return dir;
}

test('skills install --dry-run prints the full target matrix and writes nothing', (t) => {
  const home = skillsTemp(t, 'hand-skills-home-');
  const res = runSkillsCli(home, ['skills', 'install', '--dry-run']);
  assert.equal(res.status, 0, res.stderr);
  const ids = packageSkillIds();
  assert.ok(ids.includes('hand-driving') && ids.includes('routing'), `packaged skills: ${ids.join(', ')}`);
  for (const name of ['agents', 'opencode', 'claude', 'codex', 'cursor', 'gemini', 'all']) {
    assert.match(res.stdout, new RegExp(`^matrix: ${name} -> `, 'm'), `matrix missing ${name}:\n${res.stdout}`);
  }
  assert.ok(res.stdout.includes(join(home, '.agents', 'skills')), 'agents dir in matrix');
  assert.ok(res.stdout.includes(join(home, '.config', 'opencode', 'skills')), 'opencode dir in matrix');
  assert.ok(res.stdout.includes(join(home, '.claude', 'skills')), 'claude dir in matrix');
  assert.match(res.stdout, /^mode: dry-run \(no writes\)$/m);
  for (const id of ids) {
    assert.ok(res.stdout.split('\n').some((line) => line.startsWith('would-install: ') && line.endsWith(join(id, 'SKILL.md'))), `no would-install line for ${id}\n${res.stdout}`);
  }
  assert.deepEqual(readdirSync(home), [], 'dry-run wrote into HOME');

  const forcedDry = runSkillsCli(home, ['skills', 'install', '--dry-run', '--force']);
  assert.equal(forcedDry.status, 0, forcedDry.stderr);
  assert.match(forcedDry.stdout, /^mode: dry-run \(no writes\)$/m);
  assert.deepEqual(readdirSync(home), [], '--dry-run --force wrote into HOME');
});

test('skills install without --force prints the plan and writes nothing', (t) => {
  const home = skillsTemp(t, 'hand-skills-home-');
  const res = runSkillsCli(home, ['skills', 'install']);
  assert.equal(res.status, 0, res.stderr);
  assert.match(res.stdout, /^mode: plan \(no writes; pass --force to install\)$/m);
  assert.match(res.stdout, /^would-install: /m);
  assert.ok(res.stdout.includes(join(home, '.config', 'opencode', 'skills')));
  assert.deepEqual(readdirSync(home), [], 'plan mode wrote into HOME');
});

test('skills install --target agents --force writes only ~/.agents/skills byte-identical and is idempotent', (t) => {
  const home = skillsTemp(t, 'hand-skills-home-');
  const ids = packageSkillIds();
  const first = runSkillsCli(home, ['skills', 'install', '--target', 'agents', '--force']);
  assert.equal(first.status, 0, first.stderr);
  assert.deepEqual(readdirSync(home), ['.agents']);
  assert.deepEqual(readdirSync(join(home, '.agents', 'skills')).sort(), ids);
  for (const id of ids) {
    const dest = join(home, '.agents', 'skills', id, 'SKILL.md');
    assert.deepEqual(readFileSync(dest), readFileSync(join(PKG_SKILLS, id, 'SKILL.md')), `${id} bytes differ`);
    assert.ok(first.stdout.includes(`installed: ${dest}`), `missing installed line for ${id}\n${first.stdout}`);
  }
  assert.equal(existsSync(join(home, '.config')), false);
  assert.equal(existsSync(join(home, '.claude')), false);

  const second = runSkillsCli(home, ['skills', 'install', '--target', 'agents', '--force']);
  assert.equal(second.status, 0, second.stderr);
  assert.doesNotMatch(second.stdout, /^(installed|updated):/m);
  for (const id of ids) {
    const dest = join(home, '.agents', 'skills', id, 'SKILL.md');
    assert.ok(second.stdout.includes(`unchanged: ${dest}`), `missing unchanged line for ${id}\n${second.stdout}`);
    assert.deepEqual(readFileSync(dest), readFileSync(join(PKG_SKILLS, id, 'SKILL.md')));
  }
  assert.match(second.stdout, new RegExp(`^summary: unchanged=${ids.length}$`, 'm'));
});

test('skills install --target opencode writes ~/.config/opencode/skills and falls back to USERPROFILE', (t) => {
  const home = skillsTemp(t, 'hand-skills-home-');
  const ids = packageSkillIds();
  const res = runSkillsCli(home, ['skills', 'install', '--target', 'opencode', '--force'], { env: { HOME: '' } });
  assert.equal(res.status, 0, res.stderr);
  assert.deepEqual(readdirSync(home), ['.config']);
  for (const id of ids) {
    assert.deepEqual(readFileSync(join(home, '.config', 'opencode', 'skills', id, 'SKILL.md')), readFileSync(join(PKG_SKILLS, id, 'SKILL.md')));
  }
  assert.equal(existsSync(join(home, '.agents')), false);
  assert.equal(existsSync(join(home, '.claude')), false);
});

test('skills install --force overwrites tampered files; plan mode leaves them alone', (t) => {
  const home = skillsTemp(t, 'hand-skills-home-');
  const id = packageSkillIds()[0];
  const dest = join(home, '.agents', 'skills', id, 'SKILL.md');
  const original = readFileSync(join(PKG_SKILLS, id, 'SKILL.md'));
  assert.equal(runSkillsCli(home, ['skills', 'install', '--target', 'agents', '--force']).status, 0);
  writeFileSync(dest, 'tampered\n');

  const plan = runSkillsCli(home, ['skills', 'install', '--target', 'agents']);
  assert.equal(plan.status, 0, plan.stderr);
  assert.ok(plan.stdout.includes(`would-overwrite: ${dest}`), `missing would-overwrite line\n${plan.stdout}`);
  assert.equal(readFileSync(dest, 'utf8'), 'tampered\n');

  const forced = runSkillsCli(home, ['skills', 'install', '--target', 'agents', '--force']);
  assert.equal(forced.status, 0, forced.stderr);
  assert.ok(forced.stdout.includes(`updated: ${dest}`), `missing updated line\n${forced.stdout}`);
  assert.deepEqual(readFileSync(dest), original);
});

test('skills install --project writes under cwd and refuses the package/repo directory', (t) => {
  const home = skillsTemp(t, 'hand-skills-home-');
  const project = skillsTemp(t, 'hand-skills-project-');
  const ids = packageSkillIds();
  const res = runSkillsCli(home, ['skills', 'install', '--project', '--force'], { cwd: project });
  assert.equal(res.status, 0, res.stderr);
  assert.deepEqual(readdirSync(home), [], 'project mode wrote into HOME');
  for (const id of ids) {
    for (const rel of [['.agents', 'skills'], ['.opencode', 'skills'], ['.claude', 'skills']]) {
      assert.deepEqual(readFileSync(join(project, ...rel, id, 'SKILL.md')), readFileSync(join(PKG_SKILLS, id, 'SKILL.md')));
    }
  }
  assert.match(res.stdout, /^matrix: opencode -> .*opencode[\\/]skills$/m);
  assert.match(res.stdout, /^summary: installed=\d+$/m);

  const skillsBefore = snapshotTree(PKG_SKILLS);
  const hostBefore = { npm: hostSkillFiles(HERE), repo: hostSkillFiles(REPO_ROOT) };
  for (const [label, cwd] of [['npm package dir', HERE], ['repo root', REPO_ROOT]]) {
    const refused = runSkillsCli(home, ['skills', 'install', '--project', '--force', '--target', 'agents'], { cwd });
    assert.equal(refused.status, 1, `${label}: expected refusal, stdout=${refused.stdout} stderr=${refused.stderr}`);
    assert.match(refused.stderr, /refusing to write into the package\/repo directory/);
  }
  assert.deepEqual(hostSkillFiles(HERE), hostBefore.npm, 'npm package dir gained host skill files');
  assert.deepEqual(hostSkillFiles(REPO_ROOT), hostBefore.repo, 'repo root gained host skill files');
  assert.deepEqual(snapshotTree(PKG_SKILLS), skillsBefore, 'package skills changed');
  assert.deepEqual(readdirSync(home), [], 'refusals wrote into HOME');
});

test('skills command is Node-only and works from an installed package layout without hand.exe', (t) => {
  const base = skillsTemp(t, 'hand-skills-pkg-');
  const home = join(base, 'home');
  const pkg = join(base, 'package');
  mkdirSync(join(pkg, 'bin'), { recursive: true });
  cpSync(SKILLS_CLI, join(pkg, 'bin', 'hand-mcp.js'));
  cpSync(PKG_SKILLS, join(pkg, 'skills'), { recursive: true });
  mkdirSync(home, { recursive: true });
  const ids = packageSkillIds();
  const res = runSkillsCli(home, ['skills', 'install', '--target', 'claude', '--force'], { cli: join(pkg, 'bin', 'hand-mcp.js'), cwd: base });
  assert.equal(res.status, 0, res.stderr);
  assert.equal(existsSync(join(pkg, 'hand.exe')), false);
  assert.deepEqual(readdirSync(home), ['.claude']);
  for (const id of ids) {
    assert.deepEqual(readFileSync(join(home, '.claude', 'skills', id, 'SKILL.md')), readFileSync(join(PKG_SKILLS, id, 'SKILL.md')));
  }
  assert.equal(existsSync(join(pkg, '.claude')), false, 'wrote into the installed package dir');
});

test('unknown subcommands list skills; unknown skills targets are refused', (t) => {
  const home = skillsTemp(t, 'hand-skills-home-');
  const unknown = runSkillsCli(home, ['bogus']);
  assert.equal(unknown.status, 2);
  assert.match(unknown.stderr, /unknown subcommand: bogus/);
  assert.match(unknown.stderr, /subcommands: mcp \(default\), provision, skills, doctor, version/);
  assert.deepEqual(readdirSync(home), []);

  const noSub = runSkillsCli(home, ['skills']);
  assert.equal(noSub.status, 2);
  assert.match(noSub.stderr, /usage: hand-mcp skills install/);

  const badTarget = runSkillsCli(home, ['skills', 'install', '--target', 'bogus', '--force']);
  assert.equal(badTarget.status, 1);
  assert.match(badTarget.stderr, /unknown skills target "bogus"; valid targets: agents, opencode, claude, codex, cursor, gemini, all/);
  assert.deepEqual(readdirSync(home), []);

  const badFlag = runSkillsCli(home, ['skills', 'install', '--nope']);
  assert.equal(badFlag.status, 2);
  assert.match(badFlag.stderr, /unknown option for skills install: --nope/);
});
// --- Obscura postinstall prefetch (offline fixtures only) ---

const CRC_TABLE = (() => {
  const table = new Uint32Array(256);
  for (let i = 0; i < 256; i++) {
    let c = i;
    for (let k = 0; k < 8; k++) c = (c & 1) ? (0xedb88320 ^ (c >>> 1)) : (c >>> 1);
    table[i] = c >>> 0;
  }
  return table;
})();

function crc32(bytes) {
  let c = 0xffffffff;
  for (const byte of bytes) c = CRC_TABLE[(c ^ byte) & 0xff] ^ (c >>> 8);
  return (c ^ 0xffffffff) >>> 0;
}

function makeStoredZip(entries) {
  const chunks = [];
  const central = [];
  let offset = 0;
  for (const { name, bytes } of entries) {
    const nameBuf = Buffer.from(name, 'utf8');
    const crc = crc32(bytes);
    const local = Buffer.alloc(30);
    local.writeUInt32LE(0x04034b50, 0);
    local.writeUInt16LE(20, 4);
    local.writeUInt32LE(crc, 14);
    local.writeUInt32LE(bytes.length, 18);
    local.writeUInt32LE(bytes.length, 22);
    local.writeUInt16LE(nameBuf.length, 26);
    chunks.push(local, nameBuf, bytes);
    const dir = Buffer.alloc(46);
    dir.writeUInt32LE(0x02014b50, 0);
    dir.writeUInt16LE(20, 4);
    dir.writeUInt16LE(20, 6);
    dir.writeUInt32LE(crc, 16);
    dir.writeUInt32LE(bytes.length, 20);
    dir.writeUInt32LE(bytes.length, 24);
    dir.writeUInt16LE(nameBuf.length, 28);
    dir.writeUInt32LE(offset, 42);
    central.push(dir, nameBuf);
    offset += local.length + nameBuf.length + bytes.length;
  }
  const cd = Buffer.concat(central);
  const eocd = Buffer.alloc(22);
  eocd.writeUInt32LE(0x06054b50, 0);
  eocd.writeUInt16LE(entries.length, 8);
  eocd.writeUInt16LE(entries.length, 10);
  eocd.writeUInt32LE(cd.length, 12);
  eocd.writeUInt32LE(offset, 16);
  return Buffer.concat([...chunks, cd, eocd]);
}

function obscuraFixture(t, options = {}) {
  const base = mkdtempSync(join(HERE, '.tmp-hand-mcp-'));
  let server = null;
  t.after(async () => {
    try { server?.closeAllConnections?.(); } catch {}
    server?.close();
    rmSync(base, { recursive: true, force: true });
  });
  const srcDir = join(base, 'src');
  mkdirSync(srcDir, { recursive: true });
  const fileEntries = options.entries || OBSCURA_PREFETCH.files.map((pin, i) => ({
    name: pin.name,
    bytes: Buffer.from(`obscura-test-${i}-${pin.name}\n`),
  }));
  for (const entry of fileEntries) writeFileSync(join(srcDir, entry.name), entry.bytes);
  const zipBytes = options.zipBytes || makeStoredZip(fileEntries);
  const pins = {
    version: OBSCURA_PREFETCH.version,
    short8: OBSCURA_PREFETCH.short8,
    leafName: OBSCURA_PREFETCH.leafName,
    url: 'http://127.0.0.1:1/unused.zip',
    size: zipBytes.length,
    sha256: sha256(zipBytes),
    files: fileEntries.map((entry) => ({ name: entry.name, sha256: sha256(entry.bytes), size: entry.bytes.length })),
  };
  const state = { hits: 0 };
  server = createServer((req, res) => {
    state.hits++;
    if (options.status && options.status !== 200) {
      res.writeHead(options.status, { 'content-type': 'text/plain' });
      res.end('fixture error');
      return;
    }
    const body = options.serveBytes || zipBytes;
    res.writeHead(200, { 'content-type': 'application/zip', 'content-length': body.length });
    res.end(body);
  });
  return new Promise((resolvePromise) => {
    server.listen(0, '127.0.0.1', () => {
      pins.url = `http://127.0.0.1:${server.address().port}/obscura.zip`;
      resolvePromise({ base, srcDir, zipBytes, pins, state });
    });
  });
}

function runPrefetchSubprocess(env, extra = {}) {
  return spawnSync(process.execPath, [join(HERE, 'bin', 'hand-mcp.js'), 'prefetch'], {
    cwd: extra.cwd || HERE,
    env: { ...process.env, ...env },
    encoding: 'utf8',
  });
}

test('obscuraCacheRoot and obscuraCacheLeaf mirror Rust cache resolution', () => {
  const local = 'C:\\Users\\tester\\AppData\\Local';
  assert.equal(obscuraCacheRoot({ LOCALAPPDATA: local }), join(local, 'gladius', 'obscura'));
  assert.equal(obscuraCacheRoot({ GLADIUS_OBSCURA_CACHE: '  D:\\cache\\obscura  ', LOCALAPPDATA: local }), 'D:\\cache\\obscura');
  assert.equal(obscuraCacheRoot({ GLADIUS_OBSCURA_CACHE: '  ', LOCALAPPDATA: '  ' }), null);
  assert.equal(obscuraCacheRoot({}), null);
  assert.equal(obscuraCacheLeaf({ GLADIUS_OBSCURA_CACHE: 'D:\\cache\\obscura' }), join('D:\\cache\\obscura', '0.2.7-be983b66'));
  assert.equal(OBSCURA_PREFETCH.leafName, '0.2.7-be983b66');
  assert.equal(OBSCURA_PREFETCH.size, 72427564);
  assert.equal(OBSCURA_PREFETCH.sha256, 'be983b663552e11faf8c1e07696578bad622dbeb48afb9f59036032ca8e97fb3');
  assert.equal(OBSCURA_PREFETCH.files.length, 4);
});

test('HAND_SKIP_PROVISION=1 skips prefetch entirely with no filesystem or network effect', async (t) => {
  const f = await obscuraFixture(t);
  const cacheRoot = join(f.base, 'cache');
  const fetchImpl = async () => { throw new Error('network must not be touched'); };
  const env = { HAND_SKIP_PROVISION: '1', GLADIUS_OBSCURA_CACHE: cacheRoot };
  const result = await prefetchObscura({ env, pins: f.pins, fetchImpl });
  assert.equal(result.status, 'skipped');
  assert.match(result.reason, /HAND_SKIP_PROVISION=1/);
  assert.equal(existsSync(cacheRoot), false);
  assert.equal(f.state.hits, 0);

  const cli = runPrefetchSubprocess({ ...env, LOCALAPPDATA: join(f.base, 'localappdata') });
  assert.equal(cli.status, 0, cli.stderr);
  assert.match(cli.stderr, /hand-mcp: obscura prefetch skipped: HAND_SKIP_PROVISION=1/);
  assert.equal(existsSync(cacheRoot), false);
  assert.equal(existsSync(join(f.base, 'localappdata')), false);
});

test('prefetchObscura skips explicit CDP attach and explicit exe override', async (t) => {
  const f = await obscuraFixture(t);
  for (const [key, value] of [['GLADIUS_CDP_URL', 'ws://127.0.0.1:9/'], ['GLADIUS_OBSCURA_EXE', 'C:\\obscura.exe']]) {
    const root = join(f.base, key);
    const result = await prefetchObscura({
      env: { [key]: value, GLADIUS_OBSCURA_CACHE: root },
      pins: f.pins,
      fetchImpl: async () => { throw new Error('network must not be touched'); },
    });
    assert.equal(result.status, 'skipped');
    assert.equal(existsSync(root), false);
  }
  assert.equal(f.state.hits, 0);
});

test('prefetchObscura publishes the exact Rust leaf, is idempotent offline, and reuses verified files', async (t) => {
  const f = await obscuraFixture(t);
  const cacheRoot = join(f.base, 'cache');
  const env = { GLADIUS_OBSCURA_CACHE: cacheRoot };
  const first = await prefetchObscura({ env, pins: f.pins, ...quiet, log: () => {} });
  assert.equal(first.status, 'provisioned');
  assert.equal(first.leaf, join(cacheRoot, '0.2.7-be983b66'));
  assert.deepEqual(readdirSync(cacheRoot), ['0.2.7-be983b66']);
  assert.deepEqual((await verifyObscuraLeaf(first.leaf, f.pins)).ok, true);
  for (const entry of f.pins.files) {
    assert.deepEqual(readFileSync(join(first.leaf, entry.name)), readFileSync(join(f.srcDir, entry.name)));
  }
  assert.equal(f.state.hits, 1);

  const second = await prefetchObscura({
    env,
    pins: f.pins,
    fetchImpl: async () => { throw new Error('network must not be touched'); },
    log: () => {},
  });
  assert.equal(second.status, 'reused');
  assert.equal(f.state.hits, 1);
  assert.deepEqual(readdirSync(cacheRoot), ['0.2.7-be983b66']);
});

test('prefetchObscura cleans its own temp paths on download failure', async (t) => {
  const f = await obscuraFixture(t, { status: 404 });
  const cacheRoot = join(f.base, 'cache');
  await assert.rejects(
    prefetchObscura({ env: { GLADIUS_OBSCURA_CACHE: cacheRoot }, pins: f.pins, ...quiet, log: () => {} }),
    /HTTP 404/,
  );
  assert.deepEqual(readdirSync(cacheRoot), []);
});

test('runPrefetchCli is non-fatal on HTTP failure with a one-line diagnostic', async (t) => {
  const f = await obscuraFixture(t, { status: 404 });
  const cacheRoot = join(f.base, 'cache');
  const diagnostics = [];
  const code = await runPrefetchCli([], {
    env: { GLADIUS_OBSCURA_CACHE: cacheRoot },
    pins: f.pins,
    ...quiet,
    log: () => {},
    error: (line) => diagnostics.push(line),
  });
  assert.equal(code, 0);
  assert.equal(diagnostics.length, 1, diagnostics.join('\n'));
  assert.match(diagnostics[0], /^hand-mcp: obscura prefetch skipped: .*HTTP 404/);
  assert.deepEqual(readdirSync(cacheRoot), []);
  assert.equal(f.state.hits, 1);
});

test('extractPinnedZip rejects traversal, unexpected entries, duplicates, and hash drift', async (t) => {
  const f = await obscuraFixture(t);
  const dest = join(f.base, 'staging');
  mkdirSync(dest, { recursive: true });
  const traversalZip = join(f.base, 'traversal.zip');
  writeFileSync(traversalZip, makeStoredZip([
    { name: '../evil.exe', bytes: Buffer.from('evil') },
    ...f.pins.files.map((pin) => ({ name: pin.name, bytes: readFileSync(join(f.srcDir, pin.name)) })),
  ]));
  await assert.rejects(extractPinnedZip(traversalZip, dest, f.pins), /unexpected zip entry "\.\.\/evil\.exe"/);
  assert.deepEqual(readdirSync(dest), []);
  assert.equal(existsSync(join(f.base, 'evil.exe')), false);

  const dupZip = join(f.base, 'dup.zip');
  const good = f.pins.files.map((pin) => ({ name: pin.name, bytes: readFileSync(join(f.srcDir, pin.name)) }));
  writeFileSync(dupZip, makeStoredZip([...good, good[0]]));
  await assert.rejects(extractPinnedZip(dupZip, dest, f.pins), /duplicate zip entry/);
  assert.deepEqual(readdirSync(dest), []);

  const driftZip = join(f.base, 'drift.zip');
  const drifted = good.map((entry, i) => i === 0 ? { ...entry, bytes: Buffer.from('tampered') } : entry);
  writeFileSync(driftZip, makeStoredZip(drifted));
  await assert.rejects(extractPinnedZip(driftZip, dest, f.pins), /sha256 mismatch|pinned size/);
  assert.deepEqual(readdirSync(dest), []);
});

test('extractPinnedZip handles a deflate-compressed zip from tar.exe and prefetch refuses to overwrite a corrupt leaf', async (t) => {
  const f = await obscuraFixture(t);
  const deflateZip = join(f.base, 'deflate.zip');
  const names = f.pins.files.map((pin) => pin.name);
  const tarResult = spawnSync(TAR, ['-a', '-cf', deflateZip, '-C', f.srcDir, ...names], { encoding: 'utf8' });
  assert.equal(tarResult.status, 0, `tar fixture creation failed: ${tarResult.stderr}`);
  const zipBytes = readFileSync(deflateZip);
  const pins = { ...f.pins, size: zipBytes.length, sha256: sha256(zipBytes) };
  const serveDeflate = createServer((_req, res) => {
    res.writeHead(200, { 'content-type': 'application/zip', 'content-length': zipBytes.length });
    res.end(zipBytes);
  });
  await new Promise((resolvePromise) => serveDeflate.listen(0, '127.0.0.1', resolvePromise));
  t.after(() => { serveDeflate.closeAllConnections?.(); serveDeflate.close(); });
  const cacheRoot = join(f.base, 'cache');
  const env = { GLADIUS_OBSCURA_CACHE: cacheRoot };
  const first = await prefetchObscura({
    env,
    pins: { ...pins, url: `http://127.0.0.1:${serveDeflate.address().port}/obscura.zip` },
    ...quiet,
    log: () => {},
  });
  assert.equal(first.status, 'provisioned');
  assert.equal((await verifyObscuraLeaf(first.leaf, pins)).ok, true);

  writeFileSync(join(first.leaf, pins.files[0].name), Buffer.from('corrupt'));
  const before = snapshotTree(first.leaf);
  await assert.rejects(
    prefetchObscura({
      env,
      pins: { ...pins, url: `http://127.0.0.1:${serveDeflate.address().port}/obscura.zip` },
      ...quiet,
      log: () => {},
    }),
    /refusing to overwrite existing obscura cache leaf/,
  );
  assert.deepEqual(snapshotTree(first.leaf), before);
  assert.deepEqual(readdirSync(cacheRoot), ['0.2.7-be983b66']);
});
