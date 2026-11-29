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
import { fileURLToPath, pathToFileURL } from "node:url";

const CLI = resolve(dirname(fileURLToPath(import.meta.url)), "..", "verify-installed.mjs");
const VERSION = "0.5.1";
const FILES = {
  "package.json": JSON.stringify({ name: "hand-mcp", version: VERSION }),
  "LICENSE": "fixture license\n",
  "bin/hand-mcp.js": "#!/usr/bin/env node\nconsole.log(\"hi\");\n",
};

const asBytes = (value) => (Buffer.isBuffer(value) ? value : Buffer.from(value, "utf8"));

// Entries carry their raw archive name so a fixture can be hostile (duplicate,
// traversal-shaped). Normal fixtures use tarball(), which adds the npm prefix.
function tarEntries(entries) {
  const parts = [];
  for (const [name, value] of entries) {
    const bytes = asBytes(value);
    const header = Buffer.alloc(512);
    const write = (field, offset, length) => Buffer.from(field, "utf8").copy(header, offset, 0, length);
    write(name, 0, 100);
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

function tarball(files) {
  return tarEntries(Object.entries(files).map(([name, value]) => ["package/" + name, value]));
}

// registryOptions: integrity (string | null to omit), shasum (optional).
function fixture(t, installedFiles, publishedFiles = FILES, latest = VERSION, registryOptions = {}) {
  const dir = mkdtempSync(join(tmpdir(), "hand-verify-installed-"));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  for (const [name, value] of Object.entries(installedFiles)) {
    const path = join(dir, name);
    mkdirSync(dirname(path), { recursive: true });
    writeFileSync(path, asBytes(value));
  }
  return { dir, bytes: tarball(publishedFiles), latest, ...registryOptions };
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
      const dist = { tarball: base + "/hand-mcp/-/hand-mcp-" + VERSION + ".tgz" };
      const integrity = fixtureData.integrity === undefined
        ? "sha512-" + createHash("sha512").update(fixtureData.bytes).digest("base64")
        : fixtureData.integrity;
      if (integrity !== null) dist.integrity = integrity;
      if (fixtureData.shasum) dist.shasum = fixtureData.shasum;
      return send(JSON.stringify({ version: VERSION, dist }), "application/json");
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
    child.stderr.setEncoding("utf8");
    child.stdout.on("data", (chunk) => { out += chunk; });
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

test("missing registry digest: exit 2, no silent pass", async (t) => {
  const data = fixture(t, FILES, FILES, VERSION, { integrity: null });
  const result = await run(data.dir, await localRegistry(t, data));
  assert.equal(result.status, 2, result.out + result.err);
  assert.match(result.err, /has no usable integrity metadata/, result.err);
});

test("unusable registry integrity: exit 2 with a named cause", async (t) => {
  const data = fixture(t, FILES, FILES, VERSION, { integrity: "sha512-!!!" });
  const result = await run(data.dir, await localRegistry(t, data));
  assert.equal(result.status, 2, result.out + result.err);
  assert.match(result.err, /unusable registry integrity for 0\.5\.1/, result.err);
});

test("shasum-only registry record still verifies", async (t) => {
  const shasum = createHash("sha1").update(tarball(FILES)).digest("hex");
  const data = fixture(t, FILES, FILES, VERSION, { integrity: null, shasum });
  const result = await run(data.dir, await localRegistry(t, data));
  assert.equal(result.status, 0, result.out + result.err);
  assert.match(result.out, /^VERDICT PASS: identical/m);
});

test("duplicate archive path: exit 2, rejected before comparison", async (t) => {
  const data = fixture(t, FILES);
  data.bytes = tarEntries([
    ["package/bin/hand-mcp.js", FILES["bin/hand-mcp.js"]],
    ["package/bin/hand-mcp.js", "#!/usr/bin/env node\nconsole.log(\"evil\");\n"],
  ]);
  const result = await run(data.dir, await localRegistry(t, data));
  assert.equal(result.status, 2, result.out + result.err);
  assert.match(result.err, /duplicate archive path "bin\/hand-mcp\.js"/, result.err);
});

test("traversal-shaped archive record: exit 2, rejected before comparison", async (t) => {
  const data = fixture(t, FILES);
  data.bytes = tarEntries([["package/../../escape.js", "escape\n"]]);
  const result = await run(data.dir, await localRegistry(t, data));
  assert.equal(result.status, 2, result.out + result.err);
  assert.match(result.err, /unsafe archive path .*escape\.js/, result.err);
});

test("binary CRLF-shaped change stays divergent (no text normalisation)", async (t) => {
  const published = Buffer.from([0x4d, 0x5a, 0x0a, 0x00, 0x90, 0x01, 0x02]);
  const installed = Buffer.from([0x4d, 0x5a, 0x0d, 0x0a, 0x00, 0x90, 0x01, 0x02]);
  const data = fixture(t, { ...FILES, "bin/hand-mcp.exe": installed }, { ...FILES, "bin/hand-mcp.exe": published });
  const result = await run(data.dir, await localRegistry(t, data));
  assert.equal(result.status, 1, result.out + result.err);
  assert.match(result.out, /^divergent bin\/hand-mcp\.exe @2 \(/m, result.out);
  assert.match(result.out, /^VERDICT FAIL: bin\/hand-mcp\.exe @2: /m, result.out);
});

test("known text file without an extension still normalises CRLF", async (t) => {
  const installed = { ...FILES, LICENSE: FILES.LICENSE.replace("\n", "\r\n") };
  const data = fixture(t, installed);
  const result = await run(data.dir, await localRegistry(t, data));
  assert.equal(result.status, 0, result.out + result.err);
  assert.match(result.out, /^cosmetic LICENSE @\d+ \(line endings only/m, result.out);
});

test("ambiguous default install requires explicit --path", async (t) => {
  const share = mkdtempSync(join(tmpdir(), "hand-verify-share-"));
  t.after(() => rmSync(share, { recursive: true, force: true }));
  for (const version of ["0.5.1", "0.5.2"]) {
    const pkg = join(share, "hand-mcp-" + version, "node_modules", "hand-mcp");
    mkdirSync(pkg, { recursive: true });
    writeFileSync(join(pkg, "package.json"), JSON.stringify({ name: "hand-mcp", version }));
  }
  const mod = await import(pathToFileURL(CLI).href);
  assert.equal(typeof mod.defaultInstalled, "function", "selection must be testable without touching the real home dir");
  assert.throws(() => mod.defaultInstalled(share), /pass --path/);
});
