#!/usr/bin/env node
// Ledger-driven eval for hand: every case traces to an entry in the harness
// gripes ledger (brain/wiki/hand-gripes.md, HG-001..HG-009) or to the MCP
// catalog contract in src/catalog.rs. This runner only improves testing:
// it composes the existing benchmarks stdio seam (see benchmarks/engines/
// run.mjs) with the ledger's expected behaviors. No product code is driven
// anywhere except the public MCP surface of the exe under test.
//
// Exit codes: 0 = all non-known cases pass, 1 = a case failed,
// 2 = unsupported (exe missing), 3 = usage, 4 = driver error.
// A "known" case (open ledger gripe) never fails the run; if its behavior
// changes, it is reported as "changed" so the ledger gets updated.
import { spawn } from 'node:child_process';
import { existsSync, writeFileSync } from 'node:fs';
import { createInterface } from 'node:readline';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const HERE = dirname(fileURLToPath(import.meta.url));
const ROOT = resolve(HERE, '..', '..');
const REQ_TIMEOUT_MS = 20000;

function parseArgs(argv) {
  const out = { exe: null, expectVersion: null };
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i];
    if (a === '--exe') out.exe = argv[++i];
    else if (a.startsWith('--exe=')) out.exe = a.slice(6);
    else if (a === '--expect-version') out.expectVersion = argv[++i];
    else if (a.startsWith('--expect-version=')) out.expectVersion = a.slice(17);
    else if (a === '--help' || a === '-h') out.help = true;
    else { console.error(`unknown arg: ${a}`); process.exit(3); }
  }
  return out;
}

class McpStdio {
  constructor(exe) {
    this.child = spawn(exe, [], { stdio: ['pipe', 'pipe', 'pipe'] });
    this.pending = new Map();
    this.nextId = 1;
    this.stderrTail = '';
    const rl = createInterface({ input: this.child.stdout });
    rl.on('line', (line) => {
      const trimmed = line.trim();
      if (!trimmed.startsWith('{')) return;
      let msg;
      try { msg = JSON.parse(trimmed); } catch { return; }
      if (msg.id === undefined || !this.pending.has(msg.id)) return;
      const entry = this.pending.get(msg.id);
      this.pending.delete(msg.id);
      clearTimeout(entry.timer);
      entry.resolve(msg);
    });
    this.child.stderr.on('data', (buf) => {
      this.stderrTail = (this.stderrTail + buf.toString()).slice(-2000);
    });
    this.child.on('error', rejectAll(this));
  }
  send(payload) {
    this.child.stdin.write(JSON.stringify(payload) + '\n');
  }
  request(method, params) {
    const id = this.nextId++;
    return new Promise((resolvePromise, rejectPromise) => {
      const timer = setTimeout(() => {
        this.pending.delete(id);
        rejectPromise(new Error(`timeout waiting for ${method}`));
      }, REQ_TIMEOUT_MS);
      this.pending.set(id, { resolve: resolvePromise, reject: rejectPromise, timer });
      this.send({ jsonrpc: '2.0', id, method, params });
    });
  }
  notify(method, params) {
    this.send({ jsonrpc: '2.0', method, params });
  }
  close() {
    try { this.child.stdin.end(); } catch { /* already gone */ }
    setTimeout(() => { try { this.child.kill(); } catch { /* gone */ } }, 3000).unref?.();
  }
}
function rejectAll(client) {
  return (err) => {
    for (const entry of client.pending.values()) {
      clearTimeout(entry.timer);
      entry.reject(err);
    }
    client.pending.clear();
  };
}

function unwrap(msg, what) {
  if (msg.error) {
    const err = new Error(`${what} rpc error ${msg.error.code}: ${msg.error.message}`);
    err.rpcError = msg.error;
    throw err;
  }
  return msg.result;
}

function toolText(result) {
  const content = result?.content ?? [];
  return content
    .filter((c) => c.type === 'text' && typeof c.text === 'string')
    .map((c) => c.text)
    .join('\n');
}

async function toolCall(client, name, args) {
  const msg = await client.request('tools/call', { name, arguments: args });
  if (msg.error) return { rpcError: msg.error, isError: true, text: '' };
  return { rpcError: null, isError: result_isError(msg.result), text: toolText(msg.result) };
}
function result_isError(result) {
  return result?.isError === true;
}

const BOGUS_HWND = 424242;

async function main() {
  const args = parseArgs(process.argv.slice(2));
  if (args.help) {
    console.log('usage: node benchmarks/eval/run.mjs [--exe PATH] [--expect-version X.Y.Z]');
    return;
  }
  const exe = args.exe || process.env.HAND_EXE || join(ROOT, 'target', 'dist', 'hand.exe');
  if (!existsSync(exe)) {
    console.log(`unsupported: hand exe not found at ${exe} (build with cargo build --profile dist, or pass --exe)`);
    process.exit(2);
  }
  const cases = [];
  const record = (id, hg, verdict, detail) => {
    cases.push({ id, hg, verdict, detail });
    console.log(`[${verdict.toUpperCase()}] ${hg} ${id} - ${detail}`);
  };
  const client = new McpStdio(exe);
  try {
    const initMsg = await client.request('initialize', {
      protocolVersion: '2025-03-26',
      capabilities: {},
      clientInfo: { name: 'hand-eval', version: '1' },
    });
    const init = unwrap(initMsg, 'initialize');
    client.notify('notifications/initialized', {});
    const instructions = typeof init.instructions === 'string' ? init.instructions : '';
    const serverInfo = init.serverInfo ?? {};
    const toolsMsg = await client.request('tools/list', {});
    const tools = unwrap(toolsMsg, 'tools/list').tools ?? [];
    const desc = (name) => (tools.find((t) => t.name === name)?.description ?? '');

    // meta: catalog shape announced at initialize (hand_status advertises 11 published).
    record('meta-tools-count', 'meta', tools.length === 11 ? 'pass' : 'fail',
      `tools/list returned ${tools.length} tools, want 11`);
    const versionSeen = typeof serverInfo.version === 'string' ? serverInfo.version : '(none reported)';
    const versionOk = !args.expectVersion
      || versionSeen === args.expectVersion
      || JSON.stringify(init).includes(`"${args.expectVersion}"`);
    record('meta-version', 'meta', versionOk ? 'pass' : 'fail',
      `serverInfo.version=${versionSeen}${args.expectVersion ? `, want ${args.expectVersion}` : ''}`);

    // HG-003: worked examples inside initialize.instructions, within the size test bound.
    const hg003 = instructions.includes('Examples:')
      && instructions.includes('desktop_shot{target:')
      && Buffer.byteLength(instructions, 'utf8') <= 4096;
    record('hg003-instructions-examples', 'HG-003', hg003 ? 'pass' : 'fail',
      `instructions ${Buffer.byteLength(instructions, 'utf8')} bytes, hasExamples=${instructions.includes('Examples:')}`);

    // HG-001: desktop_shot catalog states the real region grammar.
    record('hg001-region-grammar', 'HG-001',
      desc('desktop_shot').includes('region is [x1,y1,x2,y2] screen-px corners') ? 'pass' : 'fail',
      'desktop_shot description states [x1,y1,x2,y2] screen-px corners');

    // HG-006: the two rect conventions are contrasted where an agent will trip.
    const hg006 = desc('browser_shot').includes('unlike desktop region [x1,y1,x2,y2]')
      && desc('desktop_shot').includes('NOT x/y/w/h (that is browser clip)');
    record('hg006-clip-vs-region', 'HG-006', hg006 ? 'pass' : 'fail',
      'browser clip and desktop region contrasted in both descriptions');

    // HG-004: hidden launch teardown semantics stated on desktop_session.
    record('hg004-hidden-teardown', 'HG-004',
      desc('desktop_session').includes('drives and tears down in the same call; the window does not persist') ? 'pass' : 'fail',
      'desktop_session description states hidden-launch teardown');

    // HG-007 (partial fix): hand_status catalog description points at skills routing.
    record('hg007-status-pointer', 'HG-007',
      desc('hand_status').includes('see skills/list (routing, hand-driving)') ? 'pass' : 'fail',
      'hand_status description carries usage-routing pointer (body one-liner deferred per ledger)');
    // HG-002 (live): a stringified '{"hwnd":N}' target must parse as an object
    // target, not fall back to a title search echoing the JSON (8720b91 fix).
    const shot = await toolCall(client, 'desktop_shot', { target: `{"hwnd":${BOGUS_HWND}}` });
    const hg002 = !shot.text.includes('titleContains={') && !shot.text.includes('titleContains={"hwnd"');
    record('hg002-live-stringified-object', 'HG-002', hg002 ? 'pass' : 'fail',
      `desktop_shot stringified-object target: ${shot.text.slice(0, 160).replace(/\s+/g, ' ')}`);

    // HG-009 (open in ledger): desktop_act object target {hwnd} reportedly
    // still echoes as titleContains live. Known-open: reported, never fails
    // the run; any behavior change is flagged "changed" for a ledger update.
    const act = await toolCall(client, 'desktop_act', {
      target: { hwnd: BOGUS_HWND },
      actions: [{ type: 'wait', ms: 1 }],
    });
    const hg009broken = act.text.includes('titleContains=');
    record('hg009-live-act-object', 'HG-009', hg009broken ? 'known' : 'changed',
      hg009broken
        ? `ledger-open behavior reproduced: ${act.text.slice(0, 140).replace(/\s+/g, ' ')}`
        : `behavior changed vs ledger: isError=${act.isError} ${act.text.slice(0, 140).replace(/\s+/g, ' ')}`);

    // Announcement integrity: unknown tool names are protocol errors (0335888).
    const unknownMsg = await client.request('tools/call', { name: 'eval_no_such_tool', arguments: {} });
    record('meta-unknown-tool', 'meta', unknownMsg.error?.code === -32602 ? 'pass' : 'fail',
      `unknown tool error code=${unknownMsg.error?.code ?? '(none)'}, want -32602`);

    // HG-005 (our-side habit, machine-checkable half): the hand-driving skill
    // is listed by the server itself (SEP-2640 via tests/skills.rs contract).
    const skillsMsg = await client.request('skills/list', {});
    if (skillsMsg.error) {
      record('hg005-skills-listed', 'HG-005', 'unsupported',
        `skills/list rpc error ${skillsMsg.error.code}: ${skillsMsg.error.message}`);
    } else {
      record('hg005-skills-listed', 'HG-005',
        JSON.stringify(skillsMsg.result).includes('hand-driving') ? 'pass' : 'fail',
        'skills/list contains hand-driving');
    }

    const summary = { pass: 0, fail: 0, known: 0, changed: 0, unsupported: 0 };
    for (const c of cases) summary[c.verdict] = (summary[c.verdict] ?? 0) + 1;
    const report = {
      exe,
      startedAt: new Date().toISOString(),
      versionSeen,
      instructionsBytes: Buffer.byteLength(instructions, 'utf8'),
      stderrTail: client.stderrTail.slice(-500),
      cases,
      summary,
    };
    const stamp = report.startedAt.replace(/[:.]/g, '-');
    const reportPath = join(HERE, `report-${stamp}.json`);
    writeFileSync(reportPath, JSON.stringify(report, null, 2) + '\n');
    console.log(`report: ${reportPath}`);
    console.log(`summary: pass=${summary.pass} fail=${summary.fail} known=${summary.known} changed=${summary.changed} unsupported=${summary.unsupported}`);
    process.exit(summary.fail > 0 ? 1 : 0);
  } finally {
    client.close();
  }
}
main().catch((err) => {
  console.error(`driver error: ${err.message}`);
  process.exit(4);
});
