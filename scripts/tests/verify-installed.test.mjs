// Fixtures exercise the CLI through a local registry: no publish, no install,
// no network. node --test scripts/tests/verify-installed.test.mjs
import test from "node:test";
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { createHash } from "node:crypto";
import { createServer } from "node:http";
import { mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { gzipSync } from "node:zlib";
import { fileURLToPath } from "node:url";

const CLI = resolve(dirname(fileURLToPath(import.meta.url)), "..", "verify-installed.mjs");
const VERSION = "0.5.1";
const FILES = {
  "package.json": JSON.stringify({ name: "hand-mcp", version: VERSION }),
  "LICENSE": "fixture license\n",
  "bin/hand-mcp.js": "#!/usr/bin/env node\nconsole.log(\"hi\");\n",
};

function tarball(files) {
  const parts = [];
  for (const [name, text] of Object.entries(files)) {
    const bytes = Buffer.from(text, "utf8");
    const header = Buffer.alloc(512);
    const write = (field, offset, length) => Buffer.from(field, "utf8").copy(header, offset, 0, length);
    write("package/" + name, 0, 100);
    write("0000644\0", 100, 8);
    write("0000000\0", 108, 8);
    write("0000000\0", 116, 8);
    write(bytes.length.toString(8).padStart(11, "0") + "\0", 124, 12);
    write("00000000000\0", 136, 12);
    write("        ", 148, 8);
    write("0", 156, 1);
    write("ustar\0", 257, 6);
    write("00", 263, 2);
    const checksum = header.reduce((sum, byte) => sum + byte, 0);
    write(checksum.toString(8).padStart(6, "0") + "\0 ", 148, 8);
    const padding = Buffer.alloc((512 - (bytes.length % 512)) % 512);
    parts.push(header, bytes, padding);
  }
  return gzipSync(Buffer.concat([...parts, Buffer.alloc(1024)]));
}

function fixture(t, installedFiles, publishedFiles = FILES, latest = VERSION) {
  const dir = mkdtempSync(join(tmpdir(), "hand-verify-installed-"));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  for (const [name, text] of Object.entries(installedFiles)) {
    const path = join(dir, name);
    mkdirSync(dirname(path), { recursive: true });
    writeFileSync(path, text);
  }
  return { dir, bytes: tarball(publishedFiles), latest };
}

function localRegistry(t, fixtureData) {
  const server = createServer((req, res) => {
    const url = req.url ?? "";
    const send = (body, type) => {
      res.writeHead(200, { "content-type": type, "content-length": body.length, connection: "close" });
      res.end(body);
    };
    if (url === "/hand-mcp/latest") return send(JSON.stringify({ version: fixtureData.latest }), "application/json");
    if (url === "/hand-mcp/" + VERSION) {
      const base = "http://127.0.0.1:" + server.address().port;
      const record = {
        version: VERSION,
        dist: { tarball: base + "/hand-mcp/-/hand-mcp-" + VERSION + ".tgz" },
      };
      return send(JSON.stringify(record), "application/json");
    }
    if (url === "/hand-mcp/-/hand-mcp-" + VERSION + ".tgz") return send(fixtureData.bytes, "application/octet-stream");
    res.writeHead(404);
    res.end("not found");
  });
  t.after(() => new Promise((done) => { server.closeAllConnections?.(); server.close(done); }));
  return new Promise((done) => server.listen(0, "127.0.0.1", () => {
    done("http://127.0.0.1:" + server.address().port);
  }));
}

function run(path, registry) {
  // Async spawn: the fixture registry shares this process's event loop.
  return new Promise((done, fail) => {
    const child = spawn(process.execPath, [CLI, "--path", path, "--registry", registry]);
    let out = "";
    let err = "";
    child.stdout.setEncoding("utf8");
    child.stdout.on("data", (chunk) => { out += chunk; });
    child.stderr.setEncoding("utf8");
    child.stderr.on("data", (chunk) => { err += chunk; });
    child.on("error", fail);
    child.on("close", (status) => done({ status, out, err }));
  });
}

function treeHashes(root) {
  const rows = [];
  const walk = (dir, prefix) => {
    for (const entry of readdirSync(dir, { withFileTypes: true }).sort((a, b) => a.name.localeCompare(b.name))) {
      const path = join(dir, entry.name);
      const key = prefix ? prefix + "/" + entry.name : entry.name;
      if (entry.isDirectory()) walk(path, key);
      else rows.push([key, createHash("sha256").update(readFileSync(path)).digest("hex")]);
    }
  };
  walk(root, "");
  return rows;
}

test("identical fixture: exit 0, one identical line per file, PASS verdict", async (t) => {
  const data = fixture(t, FILES);
  const result = await run(data.dir, await localRegistry(t, data));
  assert.equal(result.status, 0, result.out + result.err);
  assert.match(result.out, /^identical bin\/hand-mcp\.js @0 \(\d+ bytes\)$/m);
  assert.equal((result.out.match(/^identical /gm) ?? []).length, 3);
  assert.match(result.out, /^VERDICT PASS: identical — installed 0\.5\.1 matches registry latest 0\.5\.1$/m);
});

test("cosmetic fixture: one CRLF shebang difference, exit 0 and a cosmetic line", async (t) => {
  const installed = { ...FILES, "bin/hand-mcp.js": FILES["bin/hand-mcp.js"].replace("\n", "\r\n") };
  const data = fixture(t, installed);
  const result = await run(data.dir, await localRegistry(t, data));
  assert.equal(result.status, 0, result.out + result.err);
  assert.match(result.out, /^cosmetic bin\/hand-mcp\.js @19 \(line endings only \(CRLF normalised to LF\)\)$/m);
  assert.match(result.out, /^VERDICT PASS: cosmetic-only \(1 line-ending difference\(s\), CRLF normalised\) — installed 0\.5\.1 matches registry latest 0\.5\.1$/m);
});

test("divergent fixture: one changed content byte, exit 1 and first differing offset", async (t) => {
  const installed = { ...FILES, "bin/hand-mcp.js": FILES["bin/hand-mcp.js"].replace('"hi"', '"ho"') };
  const expectedOffset = Buffer.from(installed["bin/hand-mcp.js"]).findIndex(
    (byte, index) => byte !== Buffer.from(FILES["bin/hand-mcp.js"])[index],
  );
  const data = fixture(t, installed);
  const result = await run(data.dir, await localRegistry(t, data));
  assert.equal(result.status, 1, result.out + result.err);
  assert.ok(result.out.includes("divergent bin/hand-mcp.js @" + expectedOffset + " ("), result.out);
  assert.ok(result.out.includes("VERDICT FAIL: bin/hand-mcp.js @" + expectedOffset + ": "), result.out);
});

test("stale version: identical bytes but not registry latest, exit 1", async (t) => {
  const data = fixture(t, FILES, FILES, "0.5.2");
  const result = await run(data.dir, await localRegistry(t, data));
  assert.equal(result.status, 1, result.out + result.err);
  assert.match(result.out, /^VERDICT FAIL: .*installed 0\.5\.1 is not registry latest 0\.5\.2$/m);
});

test("verification never writes to the installed tree", async (t) => {
  const installed = { ...FILES, "bin/hand-mcp.js": FILES["bin/hand-mcp.js"].replace("\n", "\r\n") };
  const data = fixture(t, installed);
  const before = treeHashes(data.dir);
  const result = await run(data.dir, await localRegistry(t, data));
  assert.equal(result.status, 0, result.out + result.err);
  assert.deepEqual(treeHashes(data.dir), before);
});
