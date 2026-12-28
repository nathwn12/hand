#!/usr/bin/env node
// Usage:
//   node npm/release.mjs              # all three, in order: initial, publish, trust
//   node npm/release.mjs --initial    # npm login only (visible window; passkey)
//   node npm/release.mjs --publish    # gate, build, pack, handshake, publish, registry read-back
//                                     # --publish runs npm login itself when the session is absent
//   node npm/release.mjs --trust      # bind GitHub Actions as npm trusted publisher
//   node npm/release.mjs --release    # one-command pipeline: web login if needed, web trust bind if needed,
//                                     # tag vX.Y.Z if needed, watch the CI publish, verify the registry receipt
//   node npm/release.mjs --release --dry-run  # read-only plan: print what would run, change nothing
//   node npm/release.mjs --check      # read-only artifact proof (preflight, build, pack, version, handshake, data: navigation, loopback navigation [BLOCKING prod-ladder rung], desktop_do file verbs + list_windows, protocol rules)
//                                     # --bin <path> checks an installed launcher or executable instead of the packed tarball
//   node npm/release.mjs --status     # read-only npm user, registry, tag and trust state
//   node npm/release.mjs --decide      # CI: emit workflow outputs from registry and tag identity
//   node npm/release.mjs <mode> --visible  # visible passkey window; parent waits for its exit marker
// The release decision is a human-owned vX.Y.Z tag. A merge to main publishes
// nothing. Before any build, --decide and --publish require that tag to match
// npm/package.json and Cargo.toml and to name a commit ancestral to main. A
// version already on the registry is a skip only when its gitHead is that tagged
// commit; a version held by another commit is refused. workflow_dispatch reruns
// the decision only at the tagged commit, so it can never publish other bytes.
// --check is
// read-only, so it proves a candidate commit in any worktree, not only main.
import { execFileSync, spawn } from 'node:child_process';
import { createHash } from 'node:crypto';
import { createServer } from 'node:http';
import { appendFileSync, existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, statSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const here = dirname(fileURLToPath(import.meta.url));
const repo = resolve(here, '..');
const pkg = JSON.parse(readFileSync(join(here, 'package.json'), 'utf8'));
// Windows: prefer System32 bsdtar. Git's GNU tar reads `C:\...` archive
// paths as remote hosts ("Cannot connect to C") when usr/bin precedes
// System32 on PATH, which is how the pre-push hook shell resolves tar.
const TAR = process.platform === 'win32'
  ? (() => { const p = join(process.env.SystemRoot || 'C:\\Windows', 'System32', 'tar.exe'); return existsSync(p) ? p : 'tar'; })()
  : 'tar';
const WORKFLOW = 'release.yml';
// Today's value is the fallback; a copied lane reads owner/repo from its own
// package.json.repository, so porting this script needs no edit here.
const GITHUB_REPO = (() => {
  const url = typeof pkg.repository === 'string' ? pkg.repository : pkg.repository?.url;
  const match = /(?:github\.com\/|github:)([^/]+)\/([^/#]+)/i.exec(url ?? '');
  return match ? `${match[1]}/${match[2].replace(/\.git$/i, '')}` : 'nathwn12/hand';
})();

// npm's own registry client uses `?write=true` for read-after-write: the public
// registry revalidates its cache before replying. `npm view --prefer-online`
// reads a cached packument and can miss a just-published version for minutes.
const REGISTRY = 'https://registry.npmjs.org';
const READ_ATTEMPTS = 72;
const READ_DELAY_MS = 5000;

// Closed history, not a rule. hand-mcp@0.3.0 was published from 2065697...
// while the immutable v0.3.0 tag already dereferenced 8ae5914... . Both stay
// where they are. No other version or commit pair matches this exception.
export const HISTORICAL_RELEASE_IDENTITY = Object.freeze({
  '0.3.0': Object.freeze({
    tagCommit: '8ae5914f249d500f498255d070b704dfffab7daa',
    sourceCommit: '2065697ad7231f3a4604e3568eb58c1e35b7b7b8',
  }),
});

const argv = process.argv.slice(2);
// --bin points --check at an already-installed artifact: a JS launcher (run
// with node) or a native executable. It is check-only; publish always proves
// the exact artifact it is about to upload.
let binOverride = null;
const binIndex = argv.indexOf('--bin');
if (binIndex >= 0) {
  const value = argv[binIndex + 1];
  if (!value || value.startsWith('--')) usage('--bin needs a path');
  binOverride = resolve(process.cwd(), value);
  argv.splice(binIndex, 2);
}
const KNOWN = new Set(['--initial', '--publish', '--trust', '--check', '--status', '--decide', '--release', '--dry-run', '--visible', '--ci', '--local-ci', '--skip-build', '--bin']);
const unknown = argv.filter((a) => !KNOWN.has(a));
if (unknown.length) usage(`unknown flag: ${unknown.join(' ')}`);
const ci = argv.includes('--ci');
const skipBuild = argv.includes('--skip-build');
const visible = argv.includes('--visible');
const check = argv.includes('--check');
const status = argv.includes('--status');
const decideRequested = argv.includes('--decide');
const releaseRequested = argv.includes('--release');
const dryRun = argv.includes('--dry-run');
if (binOverride && !check) usage('--bin belongs to --check only');
const chosen = ['--initial', '--publish', '--trust'].filter((f) => argv.includes(f));
const singleModes = [check, status, decideRequested].filter(Boolean);
if (singleModes.length > 1) usage('choose one mode: --check, --status and --decide are exclusive');
if (releaseRequested && (singleModes.length || chosen.length || ci)) usage('--release is exclusive: pick it alone');
if (dryRun && !releaseRequested) usage('--dry-run belongs to --release only');
if (dryRun && visible) usage('--dry-run changes nothing, so it needs no passkey window');
if ((check || status || decideRequested) && (chosen.length || ci)) usage('choose one mode: --check, --status and --decide are read-only');
if (ci && !(chosen.length === 1 && chosen[0] === '--publish')) usage('--ci belongs to --publish only');
if (ci && process.env.GITHUB_ACTIONS !== 'true' && !argv.includes('--local-ci')) {
  fail('ci', '--ci refuses outside GitHub Actions (GITHUB_ACTIONS is not true); pass --local-ci only for an explicit local override');
}
if (visible && (check || status || decideRequested || ci)) usage('--visible belongs to --initial, --publish, --trust or --release only');
const modes = singleModes.length ? [] : ['--initial', '--publish', '--trust'].filter((f) => !chosen.length || chosen.includes(f));

function usage(line) {
  console.error(`FAIL usage: ${line}`);
  console.error('  node npm/release.mjs [--initial | --publish | --trust | --check | --status | --decide | --release [--dry-run]] [--skip-build] [--visible] [--bin <path>]');
  console.error('  --bin is check-only: prove an installed launcher or executable instead of the packed tarball');
  console.error('  no flags = initial, publish, trust in that order');
  console.error('  --visible opens a passkey window for initial, publish or trust');
  process.exit(64);
}
function run(cmd, args, opts = {}) {
  return execFileSync(cmd, args, { cwd: repo, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'], ...opts }).trim();
}
function npmInvocation(args) {
  return process.platform === 'win32'
    ? [process.env.ComSpec || 'cmd.exe', ['/d', '/c', 'npm', ...args]]
    : ['npm', args];
}
function npmOut(args, opts = {}) {
  const [cmd, full] = npmInvocation(args);
  return run(cmd, full, opts);
}
function npmExec(args, opts = {}) {
  const [cmd, full] = npmInvocation(args);
  return execFileSync(cmd, full, opts);
}
function fail(step, message, code = 1) {
  console.error(`FAIL ${step}: ${message}`);
  process.exit(code);
}
function step(name, fn) {
  try { return fn(); } catch (e) { fail(name, (e.stderr || e.message || String(e)).trim()); }
}
function npmUser() {
  try { return npmOut(['whoami'], { cwd: here }).split(/\r?\n/)[0].trim(); } catch { return null; }
}
function interpretVersionDocument(text, name, version) {
  let doc;
  try { doc = JSON.parse(text); } catch { return { status: 'unavailable', reason: 'registry JSON is unreadable' }; }
  const record = Array.isArray(doc) ? doc[0] : doc;
  if (!record || record.version !== version) return { status: 'absent', reason: `no record for ${name}@${version}` };
  const gitHead = typeof record.gitHead === 'string' ? record.gitHead.toLowerCase() : null;
  if (!gitHead || !/^[0-9a-f]{7,40}$/.test(gitHead)) {
    return { status: 'unavailable', reason: `${name}@${version} has no usable gitHead` };
  }
  return { status: 'present', gitHead, version: record.version };
}

// Three states, never two: "npm is down" must not become "version is free".
// `view` is injected so offline fixtures can drive the parse without a network.
export function registryVersion(view, name, version) {
  let text;
  try {
    text = view(['view', `${name}@${version}`, '--json', '--prefer-online']);
  } catch (error) {
    const detail = `${error?.stderr ?? ''}\n${error?.message ?? ''}`;
    const absent = /E404|No matching version found|is not in this registry|version not found/i.test(detail);
    return absent
      ? { status: 'absent', reason: detail.trim() }
      : { status: 'unavailable', reason: detail.trim() };
  }
  return interpretVersionDocument(text, name, version);
}

export function versionReadUrl(name, version, registry = REGISTRY) {
  return `${registry.replace(/\/+$/, '')}/${encodeURIComponent(name)}/${encodeURIComponent(version)}?write=true`;
}

// Authoritative read of one version. `?write=true` is the registry's
// read-after-write control; `cache-control: no-cache` stops a local or edge
// cache serving a stale copy. `fetchImpl` is injected so the read-back can be
// tested without a publish or a network.
export async function authoritativeVersion(fetchImpl, name, version, registry = REGISTRY) {
  let response;
  try {
    response = await fetchImpl(versionReadUrl(name, version, registry), {
      headers: { accept: 'application/json', 'cache-control': 'no-cache' },
    });
  } catch (error) {
    return { status: 'unavailable', reason: String(error?.message ?? error).trim() };
  }
  if (response.status === 404) return { status: 'absent', reason: 'registry returned 404' };
  if (!response.ok) return { status: 'unavailable', reason: `registry HTTP ${response.status}` };
  let text;
  try { text = await response.text(); } catch (error) {
    return { status: 'unavailable', reason: `registry body unreadable: ${String(error?.message ?? error).trim()}` };
  }
  return interpretVersionDocument(text, name, version);
}

const short = (sha) => (typeof sha === 'string' ? sha.slice(0, 8) : '(missing)');

// After publish there are three outcomes, not two. `verified` alone may tag;
// `conflict` is a real identity failure and `pending` (not visible or unreadable)
// is a resumable state: never republish, never tag an unverified SHA.
export function classifyPublishedVersion({ observed, expected }) {
  if (observed?.status === 'present') {
    return observed.gitHead === expected
      ? { kind: 'verified', gitHead: observed.gitHead }
      : { kind: 'conflict', gitHead: observed.gitHead, expected,
          reason: `registry shows ${observed.version} from ${short(observed.gitHead)}, not ${short(expected)}; refusing to tag` };
  }
  return { kind: 'pending', status: observed?.status ?? 'unavailable', reason: observed?.reason ?? 'no read-back' };
}

// Bounded eventual consistency. Terminal verdicts stop the loop; only `pending`
// waits, and the caller controls both delay and clock so fixtures stay instant.
export async function waitForPublishedVersion({
  read, expected, attempts = READ_ATTEMPTS, delayMs = READ_DELAY_MS,
  sleep = (ms) => new Promise((resolveSleep) => setTimeout(resolveSleep, ms)),
}) {
  let last;
  for (let attempt = 1; attempt <= attempts; attempt += 1) {
    last = await read();
    const verdict = classifyPublishedVersion({ observed: last, expected });
    if (verdict.kind !== 'pending') return { ...verdict, reads: attempt };
    if (attempt < attempts) await sleep(delayMs);
  }
  return {
    kind: 'pending', reads: attempts, status: last?.status,
    reason: `not visible after ${attempts} authoritative reads (${(attempts * delayMs) / 1000}s): ${last?.reason ?? 'no read-back'}`,
  };
}

// An annotated tag needs its ^{} dereference, not the tag object id. An exact
// ls-remote pattern hides the ^{} line, so ask for the ref family and filter.
export function remoteTagCommit(lsRemote, tag) {
  let text;
  try {
    text = lsRemote(['ls-remote', '--tags', 'origin', `refs/tags/${tag}*`]);
  } catch (error) {
    return { status: 'unavailable', reason: String(error?.stderr ?? error?.message ?? error).trim() };
  }
  const cols = text.split(/\r?\n/).filter(Boolean).map((line) => line.split(/\s+/));
  const ref = `refs/tags/${tag}`;
  const deref = cols.find((c) => c[1] === `${ref}^{}`) ?? cols.find((c) => c[1] === ref);
  return deref && /^[0-9a-f]{40}$/i.test(deref[0])
    ? { status: 'present', commit: deref[0].toLowerCase() }
    : { status: 'absent', reason: `no remote tag ${tag}` };
}

function cargoManifestVersion() {
  const cargo = readFileSync(join(repo, 'Cargo.toml'), 'utf8');
  return (cargo.match(/^version\s*=\s*"([^"]+)"/m) || [])[1] ?? null;
}

function cargoLockVersion() {
  const lock = readFileSync(join(repo, 'Cargo.lock'), 'utf8');
  const m = lock.match(/\[\[package\]\]\s+name\s*=\s*"hand"\s+version\s*=\s*"([^"]+)"/);
  return m ? m[1] : null;
}

// Fail-closed gate for the tag-only lane: every fact is injected so the rule
// is testable without git or a registry. Anything absent or mismatched fails,
// and a failure is emitted before a build or a publish is allowed.
export function tagReleaseDecision({ tag, version, cargoVersion, lockVersion, tagCommit, onMain, head, registry }) {
  const fail = (reason) => ({ action: 'fail', version, sourceCommit: '', reason });
  if (typeof tag !== 'string' || !/^v\d+\.\d+\.\d+$/.test(tag)) return fail(`release tag ${JSON.stringify(tag)} is not vX.Y.Z`);
  const tagged = tag.slice(1);
  if (tagged !== version) return fail(`tag ${tag} names ${tagged}, but npm/package.json is ${version}`);
  if (tagged !== cargoVersion) return fail(`tag ${tag} names ${tagged}, but Cargo.toml is ${cargoVersion}`);
  if (tagged !== lockVersion) return fail(`tag ${tag} names ${tagged}, but Cargo.lock hand version is ${lockVersion}`);
  if (!tagCommit || !/^[0-9a-f]{40}$/i.test(tagCommit)) return fail(`tag ${tag} has no resolvable commit`);
  const commit = tagCommit.toLowerCase();
  if (!head || head.toLowerCase() !== commit) {
    return fail(`tag ${tag} names ${short(commit)}, but this checkout is ${short(head)}; refusing to publish from a different commit`);
  }
  if (onMain !== true) return fail(`tag ${tag} commit ${short(commit)} is not an ancestor of main`);
  if (registry.status === 'unavailable') return fail(`registry lookup failed: ${registry.reason}`);
  if (registry.status === 'present') {
    if (String(registry.gitHead ?? '').toLowerCase() !== commit) {
      return fail(`version ${version} is already published from ${short(registry.gitHead)}, not tagged commit ${short(commit)}; refusing to publish or retag`);
    }
    return { action: 'skip', version, sourceCommit: commit, reason: `v${version} is already published from tagged commit ${short(commit)}` };
  }
  return { action: 'publish', version, sourceCommit: commit, reason: `v${version} is absent from the registry` };
}

// A tag push names the ref; a dispatch re-run uses the current package version.
export function releaseTagFromRef(ref, version) {
  const tag = typeof ref === 'string' && ref.startsWith('refs/tags/')
    ? ref.slice('refs/tags/'.length)
    : `v${version}`;
  if (!/^v\d+\.\d+\.\d+$/.test(tag)) fail('identity', `release ref ${JSON.stringify(ref)} is not a vX.Y.Z tag`);
  return tag;
}

// Collect the injected facts for tagReleaseDecision.
function tagContext(headOverride) {
  const ref = process.env.GITHUB_REF ?? '';
  const tag = releaseTagFromRef(ref, pkg.version);
  const head = headOverride ?? step('identity', () => run('git', ['rev-parse', 'HEAD'])).toLowerCase();
  const lookup = step('identity', () => remoteTagCommit((args) => run('git', args), tag));
  let onMain = false;
  if (lookup.status === 'present') {
    step('fetch', () => run('git', ['fetch', '--no-tags', 'origin', '+refs/heads/main:refs/remotes/origin/main']));
    try {
      run('git', ['merge-base', '--is-ancestor', lookup.commit, 'origin/main']);
      onMain = true;
    } catch {
      onMain = false;
    }
  }
  return { head, tag, tagCommit: lookup.status === 'present' ? lookup.commit : null, onMain };
}

function emitOutputs(fields) {
  const out = process.env.GITHUB_OUTPUT;
  for (const [key, value] of Object.entries(fields)) {
    if (out) appendFileSync(out, `${key}=${value}\n`);
    else console.log(`${key}=${value}`);
  }
}

// The old helper hard-coded a directory that does not exist and hid the
// child's output. --visible runs this file in a real window, tees every stream
// to a log so the npm URL stays on screen, and waits for an exit marker.
function psQuote(value) {
  return `'${String(value).replace(/'/g, "''")}'`;
}
const sleep = (ms) => new Promise((resolveSleep) => setTimeout(resolveSleep, ms));

function printLogTail(logPath, count = 20) {
  if (!existsSync(logPath)) return console.log(`visible: no log yet at ${logPath}`);
  const lines = readFileSync(logPath, 'utf8').split(/\r?\n/).filter(Boolean);
  console.log(`visible: log tail (${lines.length} line${lines.length === 1 ? '' : 's'}) from ${logPath}:`);
  for (const line of lines.slice(-count)) console.log(`  ${line}`);
}

async function visibleRun() {
  const label = chosen.length === 1 ? chosen[0].slice(2) : 'all';
  const dir = join(tmpdir(), `hand-release-${label}-${process.pid}`);
  mkdirSync(dir, { recursive: true });
  const log = join(dir, 'child.log');
  const done = join(dir, 'done.txt');
  const child = join(dir, 'child.ps1');
  const childFlags = argv.filter((a) => a !== '--visible').join(' ');
  const script = [
    `Set-Location -LiteralPath ${psQuote(repo)}`,
    `& node ${psQuote(join(here, 'release.mjs'))} ${childFlags} *>&1 | Tee-Object -FilePath ${psQuote(log)}`,
    '$code = if ($null -eq $LASTEXITCODE) { 1 } else { $LASTEXITCODE }',
    `$code | Set-Content -LiteralPath ${psQuote(done)}`,
    '',
  ].join('\r\n');
  writeFileSync(child, script, 'utf8');
  console.log(`visible: window log ${log}`);
  console.log(`visible: exit marker ${done}`);
  console.log('visible: in that window the npm URL appears — click it, or press Enter if it asks to open the browser; approve with your passkey in 1Password. Nothing needs typing.');
  const launch = `Start-Process -FilePath powershell.exe -ArgumentList @('-NoExit','-NoProfile','-File',${psQuote(child)}) -WindowStyle Normal`;
  step('visible', () => execFileSync('powershell.exe', ['-NoProfile', '-Command', launch], { cwd: repo, stdio: 'inherit' }));
  const deadline = Date.now() + 20 * 60 * 1000;
  while (!existsSync(done) && Date.now() < deadline) await sleep(2000);
  printLogTail(log);
  if (!existsSync(done)) {
    console.error(`visible: 20-minute deadline passed; ${done} is still absent. The window is still open at ${log} and was NOT killed. Finish the passkey step there, then read the log or rerun.`);
    return 1;
  }
  const code = Number.parseInt(readFileSync(done, 'utf8').trim(), 10);
  return Number.isFinite(code) ? code : 1;
}
async function initial() {
  const user = npmUser();
  if (user) {
    console.log(`initial: already logged in as ${user} (skip)`);
    return;
  }
  if (!process.stdin.isTTY) fail('initial', 'npm login needs a visible terminal for the passkey: run this mode with --visible');
  console.log('initial: npm login (complete the browser passkey)');
  step('initial', () => npmExec(['login', '--auth-type=web'], { cwd: here, stdio: ['inherit', 'inherit', 'inherit'] }));
  const after = npmUser();
  if (!after) fail('initial', 'npm login finished but npm whoami still fails');
  console.log(`initial: logged in as ${after}`);
}

function preflight({ allowDirty = false, readOnly = false } = {}) {
  const head = step('preflight', () => run('git', ['rev-parse', 'HEAD'])).toLowerCase();
  // A read-only proof never publishes, so it may run in any worktree; a real
  // publish still requires a clean, pushed main unless CI already proved it.
  if (!ci && !readOnly) {
    const branch = step('preflight', () => run('git', ['rev-parse', '--abbrev-ref', 'HEAD']));
    if (branch !== 'main') fail('preflight', `branch is ${branch}, not main. Check out main first: git checkout main`);
    const dirty = step('preflight', () => run('git', ['status', '--porcelain']));
    if (dirty) {
      if (!allowDirty) fail('preflight', `working tree is dirty. Commit it first, generated receipts included:\n${dirty}\n  git add -A; git commit -m "chore: record release receipts" -m "[skip ci]"`);
      console.log(`preflight: ${dirty.split(/\r?\n/).length} local changes; read-only check builds from the current files`);
    }
    const origin = step('preflight', () => run('git', ['rev-parse', 'origin/main']));
    if (head !== origin) fail('preflight', `HEAD ${head.slice(0, 8)} is not origin/main ${origin.slice(0, 8)}. Push or pull main first`);
  }

  const cargoVersion = cargoManifestVersion();
  if (cargoVersion !== pkg.version) fail('preflight', `package ${pkg.version} and Cargo ${cargoVersion} disagree`);
  const lockVersion = cargoLockVersion();
  if (lockVersion !== pkg.version) fail('preflight', `package ${pkg.version} and Cargo.lock hand version ${lockVersion} disagree`);
  return head;
}

// Provider-enforced rules the old artifact proof never exercised. Every
// failure is one printable line; collect them all so one run names every
// defect. Nested schema keywords are legal -- only the root is rejected by
// Gemini/OpenAI, which refuse the entire tool request before validation.
function protocolRuleFailures(handshake) {
  const failures = [];
  const forbiddenRoot = ['oneOf', 'anyOf', 'allOf', 'enum', 'const', 'not'];
  for (const tool of handshake.toolSchemas ?? []) {
    const name = typeof tool?.name === 'string' && tool.name ? tool.name : '<unnamed>';
    const schema = tool?.schema;
    if (!schema || typeof schema !== 'object' || Array.isArray(schema)) continue;
    for (const keyword of forbiddenRoot) {
      if (Object.prototype.hasOwnProperty.call(schema, keyword)) {
        failures.push(`tool-schema-combinator ${name}: root carries "${keyword}"`);
      }
    }
  }

  const listed = handshake.skillsList;
  if (!listed || typeof listed !== 'object' || Array.isArray(listed)) {
    failures.push('skills/list resultType: no result object');
  } else {
    if (listed.resultType !== 'complete') {
      failures.push(`skills/list resultType: expected "complete", got ${JSON.stringify(listed.resultType)}`);
    }
    if (listed.ttlMs === undefined || listed.ttlMs === null) failures.push('skills/list ttlMs: missing');
    if (listed.cacheScope === undefined || listed.cacheScope === null) failures.push('skills/list cacheScope: missing');
    if (!Array.isArray(listed.skills)) {
      failures.push('skills/list skills: expected an array');
    } else {
      listed.skills.forEach((skill, index) => {
        const label = `skills/list skills[${index}]`;
        if (!skill || typeof skill !== 'object' || Array.isArray(skill)) {
          failures.push(`${label}: not an object`);
          return;
        }
        // The spec puts the name in frontmatter, never at the entry root.
        if (typeof skill.uri !== 'string' || !skill.uri) failures.push(`${label} uri: missing`);
        const name = skill.frontmatter?.name;
        if (typeof name !== 'string' || !name) failures.push(`${label} frontmatter.name: missing or empty`);
        if (!Array.isArray(skill.resources)) {
          failures.push(`${label} resources: expected an array`);
          return;
        }
        skill.resources.forEach((resource, position) => {
          const rlabel = `${label} resources[${position}]`;
          if (!resource || typeof resource !== 'object' || Array.isArray(resource)) {
            failures.push(`${rlabel}: not an object`);
            return;
          }
          if (typeof resource.uri !== 'string' || !resource.uri) failures.push(`${rlabel} uri: missing`);
          if (typeof resource.digest !== 'string' || !resource.digest) failures.push(`${rlabel} digest: missing`);
          if (typeof resource.size !== 'number' || !Number.isFinite(resource.size)) failures.push(`${rlabel} size: not numeric`);
        });
      });
    }
  }

  const got = handshake.skillsGet;
  if (!got || typeof got !== 'object' || Array.isArray(got)) {
    failures.push('skills/get resultType: no result object');
  } else if (got.resultType !== 'complete') {
    failures.push(`skills/get resultType: expected "complete", got ${JSON.stringify(got.resultType)}`);
  }

  if (handshake.capabilities && Object.prototype.hasOwnProperty.call(handshake.capabilities, 'resources')
    && handshake.resourcesListError?.code === -32601) {
    failures.push(`resources-list-missing: ${JSON.stringify(handshake.resourcesListError)}`);
  }
  return failures;
}

// A Windows npm shim is a cmd.exe wrapper; spawning it inserts a shell layer
// that cannot carry the JSON-RPC stdio handshake. Name the two launchers that
// can, so the refusal says what to pass instead.
export function binTargetDecision(target) {
  if (/\.(cmd|bat)$/i.test(target)) {
    return {
      action: 'refuse',
      reason: `--bin cannot use a Windows command shim: ${target}. Use the native executable beside it (e.g. <pkg>\\hand.exe) or the packaged JS launcher (e.g. <pkg>\\bin\\hand-mcp.js).`,
    };
  }
  return { action: 'proceed' };
}

export function obscuraBundleFailures(fileList, pinNames) {
  const present = new Set((fileList ?? []).map((name) => String(name).replace(/^package\//, '')));
  return (pinNames ?? []).filter((name) => !present.has(name));
}

export function obscuraPinFileProblems(entries, pins) {
  const byName = new Map((entries ?? []).map((entry) => [entry.name, entry]));
  const problems = [];
  for (const pin of pins ?? []) {
    const got = byName.get(pin.name);
    if (!got) {
      problems.push(`${pin.name}: missing`);
    } else if (got.size !== Number(pin.size)) {
      problems.push(`${pin.name}: size ${got.size} != pinned ${pin.size}`);
    } else if (String(got.sha256).toLowerCase() !== String(pin.sha256).toLowerCase()) {
      problems.push(`${pin.name}: sha256 mismatch`);
    }
  }
  return problems;
}

// Parity register: GAP-TO-IMPLEMENT rows are always unresolved. An
// ACCEPTED-REDUCTION row counts as resolved only when the same row carries
// all four fields: Acceptance: "I accept ...", Impact:, Workaround:, and
// Audit: tests/<file>.rs <test_name> (line <n>). A half-converted accepted
// row fails closed exactly like a GAP row.
export function parityRegisterProblems(text) {
  const problems = [];
  let accepted = 0;
  for (const line of String(text ?? '').split(/\r?\n/)) {
    const status = /\|\s*(GAP-TO-IMPLEMENT|ACCEPTED-REDUCTION)\s*\|/.exec(line);
    if (!status) continue;
    const label = line.split('|')[1]?.trim() ?? '(unknown row)';
    if (status[1] === 'GAP-TO-IMPLEMENT') {
      problems.push(`${label}: GAP-TO-IMPLEMENT row is unresolved`);
      continue;
    }
    accepted += 1;
    const missing = [];
    if (!/Acceptance:\s*"I accept [^"]+"/.test(line)) missing.push('acceptance sentence');
    if (!/Impact:\s*\S/.test(line)) missing.push('Impact');
    if (!/Workaround:\s*\S/.test(line)) missing.push('Workaround');
    if (!/Audit:\s*tests\/[A-Za-z0-9_./-]+\.rs\s+[a-z][a-z0-9_]*\s*\(lines?\s*\d+/.test(line)) missing.push('audit pointer');
    if (missing.length) problems.push(`${label}: ACCEPTED-REDUCTION row incomplete (missing ${missing.join(', ')})`);
  }
  return { problems, accepted, unresolved: problems.length };
}

// One pack-and-prove path shared by --publish and --check. Nothing here
// logs in, publishes, tags or writes to the registry.
async function packAndVerify(head, noBuild = false, binLauncher = null) {
  // Prod ladder rung 0 (forced, fail-closed, no sign-off bypass): the
  // capability registers must carry zero unresolved items before anything
  // reaches GitHub. KNOB-AUDIT section 5 U-rows count unless marked
  // RESOLVED/verified-placed; PLAYWRIGHT-PARITY GAP-TO-IMPLEMENT rows and
  // half-converted ACCEPTED-REDUCTION rows count. A fully-formed
  // ACCEPTED-REDUCTION row (acceptance sentence, Impact, Workaround, Audit
  // pointer in-row) counts as resolved. A missing register fails closed.
  // Agents audit; no nod substitutes (harness mandate: no broken ships,
  // no unaudited downgrades).
  const registerPath = join(repo, 'docs', 'KNOB-AUDIT.md');
  if (!existsSync(registerPath)) fail('prod-ladder-register', 'docs/KNOB-AUDIT.md missing; release blocked until the knob register exists and is clear');
  const knobAudit = readFileSync(registerPath, 'utf8');
  const unresolvedSection = knobAudit.split(/##\s*5\.\s*UNRESOLVED/i)[1]?.split(/\n##\s/)[0] ?? '';
  const openU = unresolvedSection.split(/\r?\n/).filter((l) => /^\|\s*U\d+\s*\|/.test(l) && !/RESOLVED by|verified-placed/i.test(l)).length;
  const parityPath = join(repo, 'docs', 'PLAYWRIGHT-PARITY.md');
  if (!existsSync(parityPath)) fail('prod-ladder-register', 'docs/PLAYWRIGHT-PARITY.md missing; release blocked until the parity register exists and is clear');
  const parity = parityRegisterProblems(readFileSync(parityPath, 'utf8'));
  const gapRows = parity.unresolved;
  console.log(`prod-ladder-register: knob-unresolved=${openU} parity-gap-rows=${gapRows} parity-accepted-rows=${parity.accepted}`);
  if (openU || gapRows) fail('prod-ladder-register', `unresolved register items block release (knob U-rows=${openU}, parity GAP rows=${gapRows}: ${parity.problems.join('; ')}); clear them with live proof or do not ship`);
  let work, tarballName, tarball, launcher, version, bytes, sha256, files;
  // Explicit opt-in only, matching stage.mjs: the FixA' default path never
  // bundles the Obscura executables (Rust provisions them first-run).
  const bundleObscura = (process.env.HAND_BUNDLE_OBSCURA || '').trim() === '1';
  if (binLauncher) {
    // The installed artifact is the subject: its own version identity is the
    // fixture, so build, pack, extract and the HEAD-vs-version proof are skipped.
    work = dirname(binLauncher);
    console.log(`check: --bin ${binLauncher} (installed artifact; build and pack skipped)`);
  } else {
    if (!noBuild) {
      console.log(`build: cargo build --locked --profile dist (${pkg.version} at ${head.slice(0, 8)})`);
      step('build', () => execFileSync('cargo', ['build', '--locked', '--profile', 'dist'], { cwd: repo, stdio: ['ignore', 'inherit', 'inherit'] }));
    }
    work = mkdtempSync(join(tmpdir(), 'hand-release-'));
    tarballName = step('pack', () => {
      // Thread only the derived opt-in into the prepack stage: '1' reaches
      // stage.mjs solely when HAND_BUNDLE_OBSCURA=1 was set explicitly.
      const out = npmOut(['pack', '--pack-destination', work], { cwd: here, env: { ...process.env, HAND_BUNDLE_OBSCURA: bundleObscura ? '1' : '0' } });
      return out.split(/\r?\n/).filter(Boolean).pop();
    });
    tarball = join(work, tarballName);
    if (!existsSync(tarball)) fail('pack', `no tarball at ${tarball}`);

    step('extract', () => execFileSync(TAR, ['-xzf', tarball, '-C', work], { stdio: 'ignore' }));
    launcher = join(work, 'package', 'bin', 'hand-mcp.js');
    if (!existsSync(launcher)) fail('extract', 'launcher missing after extract');
    version = step('version', () => run(process.execPath, [launcher, '--version'], { cwd: work }));
    if (!version.includes(head.slice(0, 8))) fail('version', `artifact identity does not match HEAD: ${version}`);
  }

  // Prove the packed launcher can navigate, not only answer initialize/tools-list.
  // PROD LADDER (forced): loopback navigation on the DEFAULT backend is a
  // blocking rung. GitHub is prod; a data:-only pass shipped broken
  // localhost support in 0.9.1 while this fixture was advisory. No VM or
  // host-policy excuse: the release host proves loopback or nothing ships.
  // The data: navigation is also blocking. Both run inside the packed launcher.
  const fixtureBody = '<!doctype html><html><head><title>launcher http check</title></head><body><p id="probe">packaged launcher HTTP ok</p></body></html>';
  const fixture = createServer((req, res) => {
    res.writeHead(200, {
      'Content-Type': 'text/html; charset=utf-8',
      'Content-Length': Buffer.byteLength(fixtureBody),
      'Cache-Control': 'no-store',
    });
    res.end(fixtureBody);
  });
  await new Promise((ok, bad) => { fixture.once('error', bad); fixture.listen(0, '127.0.0.1', ok); });
  const fixtureUrl = 'http://127.0.0.1:' + fixture.address().port + '/probe';
  // Plain ASCII survives percent-encoding, so the returned URL can be checked
  // without depending on Chrome's canonicalisation of the rest of the payload.
  const desktopDir = mkdtempSync(join(tmpdir(), 'hand-release-desktop-'));
  const desktopSrc = join(desktopDir, 'src.txt');
  const desktopCopied = join(desktopDir, 'copied.txt');
  const desktopMoved = join(desktopDir, 'moved.txt');
  const desktopRenamed = join(desktopDir, 'renamed.txt');
  const DESKTOP_CONTENT = 'release-check-content\n';
  writeFileSync(desktopSrc, DESKTOP_CONTENT);
  const DATA_MARKER = 'handlauncherdataok';
  const dataUrl = 'data:text/html,' + encodeURIComponent('<!doctype html><title>' + DATA_MARKER + '</title><p id="probe">packaged launcher data ok</p>');
  const navUrl = (body) => {
    const sc = body?.structuredContent;
    if (sc && typeof sc === 'object') return sc.url;
    try { return JSON.parse(typeof sc === 'string' ? sc : (body?.content?.[0]?.text ?? 'null'))?.url; } catch { return undefined; }
  };
  const navText = (body) => {
    const blocks = body?.content;
    if (Array.isArray(blocks)) {
      const text = blocks.map((b) => b?.text ?? '').filter(Boolean).join(' ').trim();
      if (text) return text;
    }
    const sc = body?.structuredContent;
    return typeof sc === 'string' ? sc.trim() : (sc && typeof sc === 'object' ? JSON.stringify(sc) : '');
  };

  const handshake = await new Promise((resolvePromise, rejectPromise) => {
    // The packed launcher is a JS file; an installed --bin target may be a
    // native executable. Everything after this line is identical for both.
    const target = binLauncher ?? launcher;
    const isScript = /\.m?js$/i.test(target);
    const child = spawn(isScript ? process.execPath : target, isScript ? [target] : ['mcp'],
      { cwd: binLauncher ? dirname(binLauncher) : work, stdio: ['pipe', 'pipe', 'pipe'] });
    let buf = '';
    const seen = [];
    // One request in flight at a time: every step after initialize is sent
    // only when the previous reply arrives. A navigate issued while an
    // earlier one is still in flight makes Chromium cancel it (ERR_ABORTED),
    // which run 46146051272 misreported as a data: URL failure.
    const steps = [
      { id: 1, label: 'initialize' },
      { id: 2, label: 'tools/list' },
      { id: 3, label: 'browser_act goto (loopback fixture)' },
      { id: 4, label: 'browser_act goto (data URL)' },
      { id: 5, label: 'skills/list' },
      { id: 6, label: 'skills/get' },
      { id: 7, label: 'resources/list' },
      { id: 8, label: 'desktop_observe windows' },
      { id: 9, label: 'desktop_act file_copy' },
      { id: 10, label: 'desktop_act file_move' },
      { id: 11, label: 'desktop_act file_rename' },
    ];
    const request = (id) => {
      if (id === 1) return { jsonrpc: '2.0', id: 1, method: 'initialize', params: { protocolVersion: '2025-06-18', capabilities: {}, clientInfo: { name: 'release-check', version: '0.0.1' } } };
      if (id === 2) return { jsonrpc: '2.0', id: 2, method: 'tools/list', params: {} };
      if (id === 3) return { jsonrpc: '2.0', id: 3, method: 'tools/call', params: { name: 'browser_act', arguments: { action: 'goto', url: fixtureUrl } } };
      if (id === 4) return { jsonrpc: '2.0', id: 4, method: 'tools/call', params: { name: 'browser_act', arguments: { action: 'goto', url: dataUrl } } };
      if (id === 5) return { jsonrpc: '2.0', id: 5, method: 'skills/list', params: {} };
      if (id === 6) return { jsonrpc: '2.0', id: 6, method: 'skills/get', params: { uri: 'skill://routing/SKILL.md' } };
      if (id === 8) return { jsonrpc: '2.0', id: 8, method: 'tools/call', params: { name: 'desktop_observe', arguments: { mode: 'windows' } } };
      if (id === 9) return { jsonrpc: '2.0', id: 9, method: 'tools/call', params: { name: 'desktop_act', arguments: { actions: [{ type: 'file_copy', from: desktopSrc, to: desktopCopied }] } } };
      if (id === 10) return { jsonrpc: '2.0', id: 10, method: 'tools/call', params: { name: 'desktop_act', arguments: { actions: [{ type: 'file_move', from: desktopCopied, to: desktopMoved }] } } };
      if (id === 11) return { jsonrpc: '2.0', id: 11, method: 'tools/call', params: { name: 'desktop_act', arguments: { actions: [{ type: 'file_rename', from: desktopMoved, to: desktopRenamed }] } } };
      return { jsonrpc: '2.0', id: 7, method: 'resources/list', params: {} };
    };
    let outstanding = steps[0];
    const send = (step) => {
      outstanding = step;
      child.stdin.write(JSON.stringify(request(step.id)) + '\n');
    };
    // Chrome's first launch on a fresh runner takes longer than the old 15s
    // MCP-only bound; the timer covers a real navigation, not just a reply.
    const timer = setTimeout(() => { child.kill(); rejectPromise(new Error('handshake timed out waiting for reply to ' + outstanding.label)); }, 120000);
    child.stdout.on('data', (d) => {
      buf += d.toString('utf8');
      let i;
      while ((i = buf.indexOf('\n')) >= 0) {
        const line = buf.slice(0, i).trim(); buf = buf.slice(i + 1);
        if (!line) continue;
        let msg;
        try { msg = JSON.parse(line); } catch { continue; /* non-JSON banner */ }
        seen.push(msg);
        if (msg.id !== outstanding?.id) continue;
        const index = steps.findIndex((s) => s.id === msg.id);
        if (index === steps.length - 1) {
          child.stdin.end();
        } else {
          const next = steps[index + 1];
          // notifications/initialized is a JSON-RPC notification: no reply.
          if (next.id === 2) child.stdin.write(JSON.stringify({ jsonrpc: '2.0', method: 'notifications/initialized' }) + '\n');
          send(next);
        }
      }
    });
    child.on('exit', (code) => {
      clearTimeout(timer);
      const init = seen.find((m) => m.id === 1);
      const list = seen.find((m) => m.id === 2);
      const loop = seen.find((m) => m.id === 3);
      const data = seen.find((m) => m.id === 4);
      const skillsList = seen.find((m) => m.id === 5);
      const skillsGet = seen.find((m) => m.id === 6);
      const resourcesList = seen.find((m) => m.id === 7);
      const desktopList = seen.find((m) => m.id === 8);
      const fileCopy = seen.find((m) => m.id === 9);
      const fileMove = seen.find((m) => m.id === 10);
      const fileRename = seen.find((m) => m.id === 11);
      resolvePromise({
        code,
        protocol: init?.result?.protocolVersion,
        capabilities: init?.result?.capabilities,
        tools: list?.result?.tools?.length,
        names: (list?.result?.tools ?? []).map((t) => t.name),
        toolSchemas: (list?.result?.tools ?? []).map((t) => ({ name: t?.name, schema: t?.inputSchema })),
        skillsList: skillsList?.result,
        skillsGet: skillsGet?.result,
        resourcesList: resourcesList?.result,
        resourcesListError: resourcesList?.error,
        loopbackError: loop?.result?.isError === true,
        loopbackUrl: navUrl(loop?.result),
        loopbackText: navText(loop?.result),
        dataError: data?.result?.isError === true,
        dataUrl: navUrl(data?.result),
        dataText: navText(data?.result),
        desktopListError: desktopList?.result?.isError === true,
        desktopListText: navText(desktopList?.result),
        desktopListWindows: desktopList?.result?.structuredContent?.windows?.length,
        fileCopyError: fileCopy?.result?.isError === true,
        fileCopyText: navText(fileCopy?.result),
        fileCopyResult: fileCopy?.result?.structuredContent?.results?.[0],
        fileMoveError: fileMove?.result?.isError === true,
        fileMoveText: navText(fileMove?.result),
        fileMoveResult: fileMove?.result?.structuredContent?.results?.[0],
        fileRenameError: fileRename?.result?.isError === true,
        fileRenameText: navText(fileRename?.result),
        fileRenameResult: fileRename?.result?.structuredContent?.results?.[0],
      });
    });
    send(steps[0]);
  });
  await new Promise((ok) => fixture.close(ok));
  const BASELINE_TOOLS = [
    'browser_observe', 'browser_act', 'browser_shot', 'browser_session',
    'desktop_observe', 'desktop_act', 'desktop_shot', 'desktop_session',
    'hand_status',
  ];
  if (handshake.code !== 0) fail('handshake', `exit ${handshake.code}`);
  if (!handshake.protocol) fail('initialize', 'packaged launcher did not answer initialize');
  const missing = BASELINE_TOOLS.filter((name) => !handshake.names.includes(name));
  const extra = handshake.names.filter((name) => !BASELINE_TOOLS.includes(name));
  if (missing.length || extra.length || handshake.names.length !== BASELINE_TOOLS.length) {
    fail('tools/list', `expected exactly ${BASELINE_TOOLS.length} tools (${BASELINE_TOOLS.join(', ')}), got ${handshake.tools} (${handshake.names.join(', ')}); missing: ${missing.join(', ') || 'none'}; extra: ${extra.join(', ') || 'none'}`);
  }
  if (handshake.dataError || typeof handshake.dataUrl !== 'string'
    || !handshake.dataUrl.startsWith('data:text/html,') || !handshake.dataUrl.includes(DATA_MARKER)) {
    fail('data', 'packaged launcher did not navigate the data: URL: isError=' + handshake.dataError
      + ' url=' + JSON.stringify(handshake.dataUrl) + ' detail=' + JSON.stringify(handshake.dataText));
  }
  // Prod ladder rung (forced, fail-closed): loopback navigation on the
  // default backend must pass or the release is blocked. See harness
  // mandate "no broken ships, no unaudited downgrades".
  const loopbackOk = !handshake.loopbackError && handshake.loopbackUrl === fixtureUrl;
  const loopbackDetail = loopbackOk ? null
    : (handshake.loopbackText || (handshake.loopbackError ? 'isError=true' : 'url mismatch'));
  console.log(`loopback: url=${JSON.stringify(handshake.loopbackUrl)} error=${JSON.stringify(loopbackDetail)}`);
  if (!loopbackOk) fail('loopback', 'packaged launcher did not navigate the loopback fixture on the default backend: url=' + JSON.stringify(handshake.loopbackUrl) + ' detail=' + JSON.stringify(loopbackDetail) + '; prod ladder blocks release');

  // The rules clients and model providers enforce, missing from the old gate.
  // Print every failure before exiting so one run names the whole regression.
  const ruleFailures = protocolRuleFailures(handshake);
  for (const line of ruleFailures) console.error(line);
  if (ruleFailures.length) process.exit(1);

  const desktopProblems = [];
  if (handshake.desktopListError || handshake.desktopListWindows === undefined) {
    desktopProblems.push('desktop_list_windows failed: ' + (handshake.desktopListText || 'no windows field'));
  } else {
    console.log(`desktop_list_windows: ok windows=${handshake.desktopListWindows}`);
  }
  for (const [label, err, text, result] of [
    ['file_copy', handshake.fileCopyError, handshake.fileCopyText, handshake.fileCopyResult],
    ['file_move', handshake.fileMoveError, handshake.fileMoveText, handshake.fileMoveResult],
    ['file_rename', handshake.fileRenameError, handshake.fileRenameText, handshake.fileRenameResult],
  ]) {
    if (err || !result || result.ok !== true) {
      desktopProblems.push('desktop_do ' + label + ' failed: ' + (text || JSON.stringify(result)));
    } else {
      console.log(`desktop_do: ${label} ok verb=${result.verb ?? label} items=${result.items ?? 1}`);
    }
  }
  const diskOk = existsSync(desktopSrc)
    && existsSync(desktopRenamed)
    && !existsSync(desktopCopied)
    && !existsSync(desktopMoved)
    && readFileSync(desktopRenamed, 'utf8') === DESKTOP_CONTENT;
  if (diskOk) {
    console.log('desktop_do: disk verified (src kept, copied->moved->renamed chain, content equal)');
  } else {
    desktopProblems.push('desktop_do disk verification failed in ' + desktopDir
      + ': src=' + existsSync(desktopSrc) + ' copied=' + existsSync(desktopCopied)
      + ' moved=' + existsSync(desktopMoved) + ' renamed=' + existsSync(desktopRenamed));
  }
  rmSync(desktopDir, { recursive: true, force: true });
  if (desktopProblems.length) fail('desktop_do', desktopProblems.join('; '));

  console.log(`check: ${tarballName ?? binLauncher} ${pkg.version} ${head.slice(0, 8)} tools=${handshake.tools} protocol=${handshake.protocol} data=${handshake.dataUrl} loopback=${loopbackOk ? 'ok' : 'FAILED'} exit=${handshake.code}`);
  if (!binLauncher) {
    for (const entry of readdirSync(join(repo, 'skills'), { withFileTypes: true })) {
      const path = join('skills', entry.name, 'SKILL.md');
      if (!entry.isDirectory() || !existsSync(join(repo, path))) continue;
      const packed = join(work, 'package', path);
      if (!existsSync(packed) || !readFileSync(packed).equals(readFileSync(join(repo, path)))) {
        fail('pack', path + ' must match the source byte for byte');
      }
    }
    bytes = statSync(tarball).size;
    sha256 = createHash('sha256').update(readFileSync(tarball)).digest('hex');
    files = step('pack-list', () => run(TAR, ['-tzf', tarball], { cwd: work })).split(/\r?\n/).filter(Boolean);
    if (bundleObscura) {
      const pins = step('obscura-pins', () => {
        let manifest;
        try {
          manifest = JSON.parse(readFileSync(join(work, 'package', 'obscura-manifest.json'), 'utf8'));
        } catch (e) {
          throw new Error(`packed obscura-manifest.json unreadable: ${e.message}`);
        }
        const pinList = Array.isArray(manifest.files) ? manifest.files : [];
        if (!pinList.length) throw new Error('packed obscura-manifest.json lists no pinned files; refusing to prove an unverified bundle');
        const entries = pinList.map((pin) => {
          const path = join(work, 'package', pin.name);
          if (!existsSync(path)) return { name: pin.name, size: -1, sha256: '' };
          return { name: pin.name, size: statSync(path).size, sha256: createHash('sha256').update(readFileSync(path)).digest('hex') };
        });
        const problems = obscuraPinFileProblems(entries, pinList);
        if (problems.length) throw new Error(`packed obscura pins failed: ${problems.join('; ')}`);
        return pinList;
      });
      const missing = obscuraBundleFailures(files, pins.map((pin) => pin.name));
      if (missing.length) fail('pack', `bundled obscura missing from tarball: ${missing.join(', ')}; packing runs the prepack stage with the full bundle only under explicit HAND_BUNDLE_OBSCURA=1`);
      console.log(`pack: bundled obscura verified (${pins.length} pinned files)`);
    } else {
      // FixA' default acceptance: the Obscura executables are absent by
      // design (Rust provisions them first-run) and must stay absent; the
      // runtime DLLs and manifest are required and pin-verified.
      const present = new Set(files.map((name) => String(name).replace(/^package\//, '')));
      const forbidden = ['obscura.exe', 'obscura-worker.exe'].filter((name) => present.has(name));
      if (forbidden.length) fail('pack', `obscura executables must not be in the FixA' tarball (Rust provisions Obscura first-run): ${forbidden.join(', ')}`);
      const required = ['hand.exe', 'vcruntime140.dll', 'vcruntime140_1.dll', 'obscura-manifest.json'];
      const missingRequired = required.filter((name) => !present.has(name));
      if (missingRequired.length) fail('pack', `required runtime files missing from tarball: ${missingRequired.join(', ')}`);
      const dllPins = step('obscura-pins', () => {
        let manifest;
        try {
          manifest = JSON.parse(readFileSync(join(work, 'package', 'obscura-manifest.json'), 'utf8'));
        } catch (e) {
          throw new Error(`packed obscura-manifest.json unreadable: ${e.message}`);
        }
        const pinList = (Array.isArray(manifest.files) ? manifest.files : [])
          .filter((pin) => pin.name === 'vcruntime140.dll' || pin.name === 'vcruntime140_1.dll');
        if (pinList.length !== 2) throw new Error('packed obscura-manifest.json does not pin both runtime DLLs; refusing to prove unverified DLLs');
        const entries = pinList.map((pin) => {
          const path = join(work, 'package', pin.name);
          if (!existsSync(path)) return { name: pin.name, size: -1, sha256: '' };
          return { name: pin.name, size: statSync(path).size, sha256: createHash('sha256').update(readFileSync(path)).digest('hex') };
        });
        const problems = obscuraPinFileProblems(entries, pinList);
        if (problems.length) throw new Error(`packed obscura DLL pins failed: ${problems.join('; ')}`);
        return pinList;
      });
      console.log(`pack: FixA' runtime verified (obscura exes absent; ${required.length} required entries present; ${dllPins.length} DLL pins verified)`);
    }
  }
  return { work, tarballName, tarball, version, handshake, bytes, sha256, files };
}

async function checkMode() {
  const head = preflight({ allowDirty: true, readOnly: true });
  if (binOverride) {
    const target = binTargetDecision(binOverride);
    if (target.action === 'refuse') fail('check', target.reason);
    if (!existsSync(binOverride)) fail('check', `--bin launcher missing: ${binOverride}`);
    await packAndVerify(head, true, binOverride);
    console.log('check: all proofs passed; no login, no publish, no tag, no registry write');
    return;
  }
  const packed = await packAndVerify(head, skipBuild);
  console.log(`check: tarball ${packed.tarballName} bytes=${packed.bytes} sha256=${packed.sha256}`);
  console.log(`check: packed files (${packed.files.length}):`);
  for (const name of packed.files) console.log(`  ${name}`);
  rmSync(packed.work, { recursive: true, force: true });
  console.log('check: all proofs passed; no login, no publish, no tag, no registry write');
}

// `npm trust list` may ask for a passkey. That is a finding, never a status
// failure: --status stays read-only even when nobody is at the keyboard.
function npmTrustList() {
  let text;
  try {
    text = npmOut(['trust', 'list', pkg.name], { cwd: here, timeout: 20000 });
  } catch (error) {
    const detail = `${error?.stderr ?? ''}\n${error?.message ?? ''}`;
    const last = detail.trim().split(/\r?\n/).filter(Boolean).slice(-1)[0] ?? 'npm trust list failed';
    if (/passkey|one-time password|\botp\b|browser|sign in|log in|auth/i.test(detail)) return { status: 'needs-passkey', reason: last };
    if (/E404|not found|no trusted|no publisher/i.test(detail)) return { status: 'absent', reason: 'no trusted publisher listed' };
    return { status: 'unavailable', reason: last };
  }
  const lower = text.toLowerCase();
  if (!lower.includes(GITHUB_REPO.toLowerCase()) || !lower.includes(WORKFLOW.toLowerCase())) {
    return { status: 'absent', reason: 'listed, but not bound to this workflow and repository' };
  }
  return { status: 'bound', text };
}

// The closed historical identity is a disagreement by design, not a conflict.
export function statusConflicts({ version, registry, tag, pinned }) {
  const conflicts = [];
  const historical = pinned && registry.status === 'present' && registry.gitHead === pinned.sourceCommit
    && tag.status === 'present' && tag.commit === pinned.tagCommit;
  if (!historical && registry.status === 'present' && tag.status === 'present' && registry.gitHead !== tag.commit) {
    conflicts.push(`registry gitHead ${registry.gitHead} and tag v${version} ${tag.commit} disagree`);
  }
  return conflicts;
}

async function statusMode() {
  const user = npmUser();
  console.log(`status: npm user ${user ?? 'not logged in'} (npm whoami, no passkey)`);

  const registry = await authoritativeVersion(fetch, pkg.name, pkg.version);
  if (registry.status === 'present') console.log(`status: registry ${pkg.name}@${pkg.version} present, gitHead ${registry.gitHead}`);
  else console.log(`status: registry ${pkg.name}@${pkg.version} ${registry.status}${registry.reason ? ` (${registry.reason})` : ''}`);

  const tag = step('status', () => remoteTagCommit((args) => run('git', args), `v${pkg.version}`));
  console.log(`status: remote tag v${pkg.version} ${tag.status === 'present' ? tag.commit : tag.status}${tag.reason ? ` (${tag.reason})` : ''}`);

  const trust = npmTrustList();
  if (trust.status === 'needs-passkey') console.log(`status: trust: needs-passkey — ${trust.reason}; read-only finding, not a failure`);
  else if (trust.status === 'bound') console.log(`status: trust: bound to ${GITHUB_REPO} ${WORKFLOW}`);
  else console.log(`status: trust: ${trust.status} — ${trust.reason}`);

  const conflicts = statusConflicts({
    version: pkg.version,
    registry,
    tag,
    pinned: HISTORICAL_RELEASE_IDENTITY[pkg.version],
  });
  if (conflicts.length) fail('status', conflicts.join('; '));
  console.log('status: no contradictions');
}

// Read-only gate for the workflow's decide job. It emits only should_publish;
// the tag already exists and the workflow never creates or moves one.
async function decideMode() {
  const ctx = tagContext();
  const registry = await authoritativeVersion(fetch, pkg.name, pkg.version);
  const result = tagReleaseDecision({ ...ctx, version: pkg.version, cargoVersion: cargoManifestVersion(), lockVersion: cargoLockVersion(), registry });
  console.log(`decide: tag=${ctx.tag} commit=${short(ctx.tagCommit)} onMain=${ctx.onMain} head=${short(ctx.head)} registry=${registry.status}${registry.gitHead ? ' gitHead=' + short(registry.gitHead) : ''}`);
  console.log(`decide: action=${result.action} reason=${result.reason}`);
  if (result.action === 'fail') fail('decide', result.reason);
  const should_publish = result.action === 'publish' ? 'true' : 'false';
  console.log(`should_publish=${should_publish}`);
  emitOutputs({
    should_publish,
    decision: result.action,
    releaseVersion: result.version,
    releaseSourceCommit: result.sourceCommit,
  });
}

async function publishMode() {

  const head = preflight();
  const ctx = tagContext(head);
  const registry = await authoritativeVersion(fetch, pkg.name, pkg.version);
  const decision = tagReleaseDecision({ ...ctx, version: pkg.version, cargoVersion: cargoManifestVersion(), lockVersion: cargoLockVersion(), registry });
  if (decision.action === 'fail') fail('identity', decision.reason);
  if (decision.action === 'skip') {
    console.log(`publish: ${decision.reason}; nothing to publish`);
    return;
  }

  if (ci) {
    console.log('publish: OIDC trusted publishing (no user token)');
  } else {
    let user = npmUser();
    if (!user) {
      if (!process.stdin.isTTY) fail('publish', 'not logged in: run this mode with --visible');
      console.log('publish: npm login first (complete the browser passkey)');
      step('publish', () => npmExec(['login', '--auth-type=web'], { cwd: here, stdio: ['inherit', 'inherit', 'inherit'] }));
      user = npmUser();
      if (!user) fail('publish', 'npm login finished but npm whoami still fails');
    }
    console.log(`publish: authenticated as ${user}`);
  }

  if (!skipBuild) {
    console.log(`build: cargo build --locked --profile dist (${pkg.version} at ${head.slice(0, 8)})`);
    step('build', () => execFileSync('cargo', ['build', '--locked', '--profile', 'dist'], { cwd: repo, stdio: ['ignore', 'inherit', 'inherit'] }));
  }

  const packed = await packAndVerify(head, skipBuild);

  console.log('publish: npm publish --access public (a passkey URL may appear)');
  const publishArgs = ['publish', '--access', 'public'];
  if (ci) publishArgs.push('--provenance');
  step('publish', () => npmExec(publishArgs, { cwd: here, stdio: ['inherit', 'inherit', 'inherit'] }));

  // Publish accepting is not the registry showing it. Read through `?write=true`
  // so a cached packument cannot report a false miss, then classify: only a
  // verified gitHead may tag; a conflict fails and pending stays resumable.
  const verdict = await waitForPublishedVersion({
    read: () => authoritativeVersion(fetch, pkg.name, pkg.version),
    expected: head,
  });
  rmSync(packed.work, { recursive: true, force: true });
  if (verdict.kind === 'conflict') fail('identity', verdict.reason);
  if (verdict.kind !== 'verified') {
    console.error(`PENDING registry: ${pkg.name}@${pkg.version} was accepted, but ${verdict.reason}.`);
    console.error(`check ${versionReadUrl(pkg.name, pkg.version)} before announcing anything; a CI retry of the same tag resumes with a skip, never a second publish`);
    process.exitCode = 2;
    return;
  }

  console.log(`published: ${pkg.name}@${pkg.version} from ${verdict.gitHead.slice(0, 8)} (authoritative read-back, ${verdict.reads} read${verdict.reads === 1 ? '' : 's'})`);
}

async function trustMode() {
  const user = npmUser();
  if (!user) fail('trust', 'not logged in: run --initial with --visible first');
  if (!process.stdin.isTTY) fail('trust', 'npm trust needs a visible terminal for the passkey: run this mode with --visible');
  console.log(`trust: npm trust github ${pkg.name} --file ${WORKFLOW} --repository ${GITHUB_REPO} --allow-publish`);
  step('trust', () => npmExec(['trust', 'github', pkg.name, '--file', WORKFLOW, '--repository', GITHUB_REPO, '--allow-publish', '--auth-type=web', '-y'], { cwd: here, stdio: ['inherit', 'inherit', 'inherit'] }));

  let listing;
  try {
    listing = npmOut(['trust', 'list', pkg.name], { cwd: here });
  } catch {
    console.log('trust: npm asks for a passkey to read the list; complete it here');
    step('trust', () => npmExec(['trust', 'list', pkg.name], { cwd: here, stdio: ['inherit', 'inherit', 'inherit'] }));
    listing = step('trust', () => npmOut(['trust', 'list', pkg.name], { cwd: here }));
  }
  console.log(listing.trim());
  const lower = listing.toLowerCase();
  if (!lower.includes(GITHUB_REPO.toLowerCase()) || !lower.includes(WORKFLOW.toLowerCase())) {
    fail('trust', `trust list does not name ${GITHUB_REPO} ${WORKFLOW}`);
  }
  console.log(`trust: ${GITHUB_REPO} ${WORKFLOW} may publish ${pkg.name}`);
}

// Local mirror of the workflow gate: release.yml refuses to publish a
// commit without successful static and test check-runs. Tagging locally
// checks the same fact first, so a red main never reaches the tag push.
function ciGateForSha(sha) {
  const query = '[.check_runs[] | select(.name == "static" or .name == "test") | .name + "=" + (.conclusion // "pending")] | unique | join(",")';
  let text = '';
  try {
    text = run('gh', ['api', `repos/${GITHUB_REPO}/commits/${sha}/check-runs?per_page=100`, '--jq', query]);
  } catch (error) {
    return { ok: false, reason: `check-run lookup failed: ${String(error?.stderr ?? error?.message ?? error).trim()}` };
  }
  const parts = text.split(',').map((part) => part.trim()).filter(Boolean);
  const ok = parts.includes('static=success') && parts.includes('test=success');
  return { ok, reason: ok ? text : `check-runs: ${text || '(none)'}` };
}

async function findReleaseRun(head) {
  for (let attempt = 0; attempt < 15; attempt += 1) {
    try {
      const runs = JSON.parse(run('gh', ['run', 'list', '--workflow', WORKFLOW, '--limit', '5', '--json', 'databaseId,headSha', '--repo', GITHUB_REPO]));
      const hit = runs.find((entry) => String(entry.headSha ?? '').toLowerCase() === head);
      if (hit) return hit.databaseId;
    } catch { /* run list not visible yet; keep polling */ }
    await sleep(2000);
  }
  return null;
}

// One-command release pipeline. Idempotent at every step: a logged-in user,
// a bound trust, an existing tag, and an in-flight CI run are all reused,
// never redone. The only human moments are the browser passkeys npm itself
// demands (web login, web trust bind); everything else is this script.
async function releaseMode() {
  const head = preflight(dryRun ? { readOnly: true } : {});
  const version = pkg.version;
  const tagName = `v${version}`;
  const registry = await authoritativeVersion(fetch, pkg.name, version);
  if (registry.status === 'unavailable') fail('release', `registry lookup failed: ${registry.reason}`);
  if (registry.status === 'present') {
    if (registry.gitHead !== head) fail('release', `${pkg.name}@${version} is already published from ${short(registry.gitHead)}, not HEAD ${short(head)}; refusing to republish`);
    console.log(`release: ${pkg.name}@${version} already published from ${short(head)} (skip)`);
    return;
  }
  const user = npmUser();
  const trust = npmTrustList();
  const tag = step('release', () => remoteTagCommit((args) => run('git', args), tagName));
  if (tag.status === 'present' && tag.commit !== head) fail('release', `tag ${tagName} names ${short(tag.commit)}, not HEAD ${short(head)}; refusing to move or retag`);
  const gate = ciGateForSha(head);
  console.log(`release: user=${user ?? 'none'} trust=${trust.status} tag=${tag.status} registry=absent gate=${gate.ok ? 'static+test success' : gate.reason}`);
  if (dryRun) {
    console.log('release --dry-run plan:');
    if (!user) console.log('  1. npm login --auth-type=web (browser passkey, once)');
    if (trust.status !== 'bound') console.log(`  2. npm trust github ${pkg.name} --file ${WORKFLOW} --repository ${GITHUB_REPO} --allow-publish --auth-type=web (browser passkey, once)`);
    if (tag.status !== 'present') console.log(`  3. git tag ${tagName} ${short(head)} && git push origin ${tagName} (requires CI gate: ${gate.ok ? 'green' : gate.reason})`);
    else console.log(`  3. tag ${tagName} already pushed; push nothing`);
    console.log(`  4. watch the ${WORKFLOW} CI run for ${short(head)} to completion`);
    console.log(`  5. verify ${pkg.name}@${version} on the registry with gitHead ${short(head)}`);
    console.log('release --dry-run: nothing was changed');
    return;
  }
  if (trust.status !== 'bound') {
    if (!user) await initial();
    step('trust', () => npmExec(['trust', 'github', pkg.name, '--file', WORKFLOW, '--repository', GITHUB_REPO, '--allow-publish', '--auth-type=web', '-y'], { cwd: here, stdio: ['inherit', 'inherit', 'inherit'] }));
    let bound = false;
    for (let attempt = 0; attempt < 5 && !bound; attempt += 1) {
      await sleep(1500);
      bound = npmTrustList().status === 'bound';
    }
    if (!bound) fail('trust', `bind finished but the trust list does not name ${GITHUB_REPO} ${WORKFLOW}`);
    console.log(`release: trust bound to ${GITHUB_REPO} ${WORKFLOW}`);
  } else {
    console.log(`release: trust already bound to ${GITHUB_REPO} ${WORKFLOW} (skip)`);
  }
  if (tag.status !== 'present') {
    if (!gate.ok) fail('release', `refusing to tag: ${gate.reason}; wait for CI or fix main first`);
    step('release', () => run('git', ['tag', tagName, head]));
    step('release', () => run('git', ['push', 'origin', tagName], { env: { ...process.env, HAND_SKIP_PREPUSH: '1' } }));
    console.log(`release: tagged and pushed ${tagName} at ${short(head)} (pre-push hook skipped: CI gate already proved this commit)`);
  }
  const runId = await findReleaseRun(head);
  if (!runId) fail('release', `tag ${tagName} is pushed but no ${WORKFLOW} run for ${short(head)} appeared`);
  console.log(`release: watching CI run ${runId}`);
  step('release', () => execFileSync('gh', ['run', 'watch', String(runId), '--repo', GITHUB_REPO, '--exit-status'], { cwd: repo, stdio: 'inherit' }));
  const verdict = await waitForPublishedVersion({
    read: () => authoritativeVersion(fetch, pkg.name, version),
    expected: head,
  });
  if (verdict.kind === 'conflict') fail('release', verdict.reason);
  if (verdict.kind !== 'verified') {
    console.error(`PENDING registry: ${pkg.name}@${version} was accepted by CI, but ${verdict.reason}.`);
    console.error(`check ${versionReadUrl(pkg.name, version)} before announcing anything; rerunning --release resumes with a skip, never a second publish`);
    process.exitCode = 2;
    return;
  }
  console.log(`released: ${pkg.name}@${version} from ${verdict.gitHead.slice(0, 8)} (CI run ${runId}, authoritative read-back, ${verdict.reads} reads)`);
}

// A test imports this module namespace to drive the pure identity helpers.
// Only a direct invocation may run a publish or login ceremony.
const invokedDirectly = process.argv[1]
  && resolve(process.argv[1]).toLowerCase() === fileURLToPath(import.meta.url).toLowerCase();
if (invokedDirectly) {
  if (visible && !process.stdin.isTTY) {
    process.exitCode = await visibleRun();
  } else {
    if (visible) console.log('visible: stdin is a TTY; running in place, no window needed');
    if (check) await checkMode();
    else if (status) await statusMode();
    else if (decideRequested) await decideMode();
    else if (releaseRequested) {
      if (!process.stdin.isTTY && !dryRun) {
        console.log('release: passkey steps need a terminal; reopening in a visible window');
        process.exitCode = await visibleRun();
      } else await releaseMode();
    }
    else {
      for (const mode of modes) {
        if (mode === '--initial') await initial();
        if (mode === '--publish') await publishMode();
        if (mode === '--trust') await trustMode();
      }
    }
  }
}
