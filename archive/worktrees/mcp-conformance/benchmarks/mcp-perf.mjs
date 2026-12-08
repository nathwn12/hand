#!/usr/bin/env node
// Same-harness measurement of the three MCP stdio paths named by the conformance brief.
// One fresh process per iteration; all three timings are wall-clock ms in that
// process. No dependency, no browser/desktop action beyond one read-only tool.
import { spawn } from "node:child_process";
import { createInterface } from "node:readline";
import { writeFile, mkdir } from "node:fs/promises";
import { dirname, resolve } from "node:path";

const MODERN_META = {
  "io.modelcontextprotocol/protocolVersion": "2026-07-28",
  "io.modelcontextprotocol/clientCapabilities": {},
  "io.modelcontextprotocol/clientInfo": { name: "mcp-perf", version: "1.0.0" },
};
const REQUEST_TIMEOUT_MS = 60_000;

function parse(argv) {
  const out = { exe: null, reps: 24, out: null };
  for (let i = 0; i < argv.length; i += 1) {
    const a = argv[i];
    if (a === "--exe" || a === "--reps" || a === "--out") {
      const v = argv[i + 1];
      if (!v || v.startsWith("--")) throw new Error(a + " needs a value");
      i += 1;
      out[a.slice(2)] = a === "--reps" ? Number(v) : resolve(v);
    } else throw new Error("unknown argument " + a);
  }
  if (!out.exe || !Number.isInteger(out.reps) || out.reps < 20) {
    throw new Error("--exe and --reps >=20 are required");
  }
  return out;
}

const now = () => process.hrtime.bigint();
const ms = (start) => Number(now() - start) / 1e6;
const r3 = (n) => Number(n.toFixed(3));
function stats(values) {
  const s = [...values].sort((a, b) => a - b);
  const at = (p) => s[Math.max(0, Math.ceil(p / 100 * s.length) - 1)];
  return { n: s.length, p50: r3(at(50)), p95: r3(at(95)), min: r3(s[0]), max: r3(s[s.length - 1]) };
}

async function iteration(exe) {
  const started = now();
  const child = spawn(exe, ["mcp"], {
    cwd: process.cwd(), windowsHide: true,
    stdio: ["pipe", "pipe", "pipe"],
    env: { ...process.env, GLADIUS_CDP_URL: "", HAND_DEBUG: "0", HAND_VERBOSE: "0" },
  });
  let stderr = "";
  child.stderr.setEncoding("utf8");
  child.stderr.on("data", (chunk) => { stderr = (stderr + chunk).slice(-4000); });
  const pending = new Map();
  let seq = 0;
  let exitError = null;
  child.on("exit", (code) => {
    exitError = "server exited before reply (code " + code + ")";
    for (const p of pending.values()) { clearTimeout(p.timer); p.reject(new Error(exitError)); }
    pending.clear();
  });
  const rl = createInterface({ input: child.stdout, crlfDelay: Infinity });
  rl.on("line", (line) => {
    if (!line.trim()) return;
    let msg;
    try { msg = JSON.parse(line); } catch { return; }
    if (msg.id === undefined || !pending.has(msg.id)) return;
    const p = pending.get(msg.id);
    pending.delete(msg.id);
    clearTimeout(p.timer);
    p.resolve({ msg, elapsed: ms(p.started) });
  });
  function request(method, params) {
    const id = ++seq;
    const started = now();
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        if (pending.delete(id)) reject(new Error(method + " timed out"));
      }, REQUEST_TIMEOUT_MS);
      pending.set(id, { started, timer, resolve, reject });
      child.stdin.write(JSON.stringify({ jsonrpc: "2.0", id, method, params }) + "\n");
    });
  }
  try {
    const coldAt = now();
    const cold = await request("tools/list", { _meta: MODERN_META });
    const coldMs = ms(coldAt);
    if (cold.msg.error || !Array.isArray(cold.msg.result?.tools)) {
      throw new Error("cold tools/list: " + JSON.stringify(cold.msg.error ?? cold.msg.result).slice(0, 400));
    }
    const cached = await request("tools/list", { _meta: MODERN_META });
    if (cached.msg.error || !Array.isArray(cached.msg.result?.tools)) {
      throw new Error("cached tools/list error");
    }
    const call = await request("tools/call", {
      name: "desktop_cursor", arguments: {}, _meta: MODERN_META,
    });
    if (call.msg.error || call.msg.result?.isError === true) {
      throw new Error("desktop_cursor: " + JSON.stringify(call.msg.error ?? call.msg.result).slice(0, 400));
    }
    return {
      coldSpawnToList: r3(coldMs),
      cachedToolsList: r3(cached.elapsed),
      cheapToolCall: r3(call.elapsed),
      tools: cold.msg.result.tools.length,
    };
  } finally {
    try { child.stdin.end(); } catch {}
    const exited = new Promise((r) => child.once("exit", r));
    const timed = new Promise((r) => setTimeout(() => r("timeout"), 3000));
    if (await Promise.race([exited, timed]) === "timeout") child.kill();
    if (stderr.trim()) throw new Error("stderr: " + stderr.trim().slice(-300));
  }
}

const opts = parse(process.argv.slice(2));
const rows = [];
for (let i = 0; i < opts.reps; i += 1) {
  rows.push(await iteration(opts.exe));
  process.stderr.write(".");
}
process.stderr.write("\n");
const report = {
  exe: opts.exe,
  reps: opts.reps,
  protocol: { version: "2026-07-28", meta: MODERN_META, scenario: "desktop_cursor" },
  stats: Object.fromEntries(
    ["coldSpawnToList", "cachedToolsList", "cheapToolCall"].map((k) => [k, stats(rows.map((r) => r[k]))]),
  ),
  rows,
};
console.log(JSON.stringify(report, null, 2));
if (opts.out) {
  await mkdir(dirname(opts.out), { recursive: true });
  await writeFile(opts.out, JSON.stringify(report, null, 2) + "\n", "utf8");
}
