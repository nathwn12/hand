#!/usr/bin/env node
import { spawn } from "node:child_process";
import { createServer } from "node:net";
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";

function parseArgs(argv) {
  const out = { exe: null, reps: 10, json: false };
  for (let i = 0; i < argv.length; i += 1) {
    const a = argv[i];
    if (a === "--json") out.json = true;
    else if (a === "--exe" || a === "--reps") {
      const v = argv[++i];
      if (!v) throw new Error(a + " requires a value");
      if (a === "--exe") out.exe = resolve(v);
      else out.reps = Number(v);
    } else throw new Error("unknown argument: " + a);
  }
  if (!out.exe) throw new Error("--exe is required");
  if (!Number.isInteger(out.reps) || out.reps < 1) throw new Error("--reps must be a positive integer");
  return out;
}

function freePort() {
  return new Promise((resolvePort, reject) => {
    const server = createServer();
    server.once("error", reject);
    server.listen(0, "127.0.0.1", () => {
      const port = server.address().port;
      server.close(() => resolvePort(port));
    });
  });
}

function treeRssBytes(rootPid) {
  return new Promise((resolveRss) => {
    const script = [
      "$ErrorActionPreference='SilentlyContinue'",
      "$procs = Get-CimInstance Win32_Process | Select-Object ProcessId,ParentProcessId,WorkingSetSize",
      "$map = @{}; foreach ($p in $procs) { $map[[int]$p.ProcessId] = $p }",
      "$total = [long]0; $queue = [System.Collections.Generic.Queue[int]]::new(); $queue.Enqueue(" + rootPid + ")",
      "$seen = @{}",
      "while ($queue.Count -gt 0) { $id = $queue.Dequeue(); if ($seen.ContainsKey($id)) { continue }; $seen[$id] = $true;",
      "  $cur = $map[$id]; if ($null -eq $cur) { continue }; $total += [long]$cur.WorkingSetSize;",
      "  foreach ($p in $procs) { if ([int]$p.ParentProcessId -eq $id) { $queue.Enqueue([int]$p.ProcessId) } } }",
      "[Console]::Out.Write($total)",
    ].join("\n");
    const child = spawn("powershell.exe", ["-NoProfile", "-NonInteractive", "-Command", script], { windowsHide: true, stdio: ["ignore", "pipe", "pipe"] });
    let output = "";
    child.stdout.on("data", (c) => { output += c; });
    child.on("error", () => resolveRss(0));
    child.on("close", () => resolveRss(Number(output.trim()) || 0));
  });
}

function killTree(pid) {
  return new Promise((resolveKill) => {
    const child = spawn("taskkill", ["/PID", String(pid), "/T", "/F"], { windowsHide: true, stdio: "ignore" });
    child.on("error", () => resolveKill());
    child.on("close", () => resolveKill());
  });
}

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

async function launchOnce(exe, index) {
  const port = await freePort();
  const profile = await mkdtemp(join(tmpdir(), "hand-launch-bench-"));
  const argv = [
    "--headless",
    "--window-size=1440,900",
    "--remote-debugging-port=" + port,
    "--user-data-dir=" + profile,
    "--no-first-run",
    "--no-default-browser-check",
    "--disable-popup-blocking",
    "--disable-gpu",
    "--mute-audio",
    "--disable-backgrounding-occluded-windows",
    "--disable-renderer-backgrounding",
    "--disable-background-timer-throttling",
    "--site-per-process",
    "--remote-allow-origins=http://127.0.0.1:" + port,
    "about:blank",
  ];
  const started = process.hrtime.bigint();
  const child = spawn(exe, argv, { windowsHide: true, stdio: "ignore" });
  const samples = [];
  let sampling = true;
  const sampler = (async () => {
    while (sampling) {
      samples.push(await treeRssBytes(child.pid));
      await sleep(25);
    }
  })();
  let readyMs = null;
  let version = null;
  const deadline = Date.now() + 30000;
  try {
    while (Date.now() < deadline) {
      try {
        const res = await fetch("http://127.0.0.1:" + port + "/json/version");
        if (res.ok) {
          version = await res.json().catch(() => null);
          readyMs = Number(process.hrtime.bigint() - started) / 1e6;
          break;
        }
      } catch {}
      await sleep(5);
    }
  } finally {
    sampling = false;
    await sampler;
    await killTree(child.pid);
    await rm(profile, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 }).catch(() => {});
  }
  if (readyMs === null) throw new Error("rep " + index + ": /json/version not ready in 30000 ms");
  return {
    launchToReadyMs: Math.round(readyMs * 100) / 100,
    peakRssBytes: samples.length ? Math.max(...samples) : 0,
    rssSamples: samples.length,
    browser: version?.Browser ?? null,
    index,
  };
}

function summarize(values) {
  const sorted = [...values].sort((a, b) => a - b);
  const mid = sorted.length >> 1;
  const median = sorted.length % 2 ? sorted[mid] : (sorted[mid - 1] + sorted[mid]) / 2;
  return { median: Math.round(median * 100) / 100, min: sorted[0], max: sorted[sorted.length - 1], values: sorted.map((v) => Math.round(v * 100) / 100) };
}

async function main() {
  const opts = parseArgs(process.argv.slice(2));
  const reps = [];
  for (let i = 0; i < opts.reps; i += 1) {
    const rep = await launchOnce(opts.exe, i);
    reps.push(rep);
    process.stderr.write("rep " + i + ": launch-to-ready " + rep.launchToReadyMs + " ms, peak RSS " + rep.peakRssBytes + " bytes, " + rep.browser + "\n");
  }
  const report = {
    exe: opts.exe,
    reps: opts.reps,
    measuredAt: new Date().toISOString(),
    launchToReadyMs: summarize(reps.map((r) => r.launchToReadyMs)),
    peakRssBytes: summarize(reps.map((r) => r.peakRssBytes)),
    perRep: reps,
  };
  process.stdout.write(JSON.stringify(report, null, 2) + "\n");
}

main().catch((e) => { process.stderr.write(String(e?.stack ?? e) + "\n"); process.exit(1); });
