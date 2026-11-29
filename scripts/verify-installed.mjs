#!/usr/bin/env node
// Read-only proof that the installed hand-mcp package matches the registry.
// Usage: node scripts/verify-installed.mjs [--path <installed-dir>] [--registry <url>]
//   --path      package root or the hand-mcp-<version> directory that contains it
//               (default: the hand-mcp-<version> directory under ~/.local/share)
//   --registry  registry base URL (default: https://registry.npmjs.org)
// No npm install, no publish, no writes to the installed tree. Node 22+, no deps.
import { createHash } from "node:crypto";
import { existsSync, readFileSync, readdirSync } from "node:fs";
import { homedir } from "node:os";
import { basename, dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { gunzipSync } from "node:zlib";

const NAME = "hand-mcp";
const DEFAULT_REGISTRY = "https://registry.npmjs.org";
const EXIT_FAIL = 1;
const EXIT_ERROR = 2;
const EXIT_USAGE = 64;

function usage(line) {
  if (line) console.error("FAIL usage: " + line);
  console.error("  node scripts/verify-installed.mjs [--path <installed-dir>] [--registry <url>]");
  process.exit(EXIT_USAGE);
}

const argv = process.argv.slice(2);
let installedOverride;
let registry = DEFAULT_REGISTRY;
for (let i = 0; i < argv.length; i += 1) {
  const flag = argv[i];
  if (flag === "--help" || flag === "-h") usage();
  if (flag !== "--path" && flag !== "--registry") usage("unknown flag: " + flag);
  const value = argv[i + 1];
  if (!value || value.startsWith("--")) usage(flag + " needs a value");
  if (flag === "--path") installedOverride = resolve(value);
  else registry = value.replace(/\/+$/, "");
  i += 1;
}

class VerifyError extends Error {}
const die = (message) => { throw new VerifyError(message); };

function versionKey(version) {
  return String(version).split(/[.+-]/).map((part) => (/^\d+$/.test(part) ? Number(part) : part));
}
function compareVersions(a, b) {
  const left = versionKey(a);
  const right = versionKey(b);
  for (let i = 0; i < Math.max(left.length, right.length); i += 1) {
    const x = left[i] ?? 0;
    const y = right[i] ?? 0;
    if (x === y) continue;
    if (typeof x === "number" && typeof y === "number") return x - y;
    return String(x) < String(y) ? -1 : 1;
  }
  return 0;
}

// Accept either the package directory itself or a hand-mcp-<version> parent.
function packageRoot(candidate) {
  if (!existsSync(candidate)) die("no installed package at " + candidate);
  if (existsSync(join(candidate, "package.json"))) return candidate;
  const nested = join(candidate, "node_modules", NAME);
  if (existsSync(join(nested, "package.json"))) return nested;
  die(candidate + " has no package.json and no node_modules/" + NAME + "/package.json");
}

function defaultInstalled() {
  const share = join(homedir(), ".local", "share");
  if (!existsSync(share)) die("no " + share + ": pass --path to the installed package");
  const dirs = readdirSync(share)
    .filter((entry) => new RegExp("^" + NAME + "-\\d").test(entry) && existsSync(join(share, entry, "node_modules", NAME, "package.json")))
    .sort((a, b) => compareVersions(a.slice(NAME.length + 1), b.slice(NAME.length + 1)));
  if (!dirs.length) die("no " + NAME + "-<version> install under " + share + ": pass --path");
  if (dirs.length > 1) console.log("note: " + dirs.length + " versioned installs; using " + dirs.at(-1) + " (pass --path to pin)");
  return join(share, dirs.at(-1), "node_modules", NAME);
}

function installedVersion(packageDir) {
  let pkg;
  try { pkg = JSON.parse(readFileSync(join(packageDir, "package.json"), "utf8")); }
  catch (error) { die("cannot read " + join(packageDir, "package.json") + ": " + error.message); }
  if (pkg.name !== NAME || typeof pkg.version !== "string") {
    die(packageDir + " is not " + NAME + ": name=" + JSON.stringify(pkg.name) + ", version=" + JSON.stringify(pkg.version));
  }
  // The versioned directory name is the pin; a mismatch is itself a finding.
  const parent = basename(dirname(packageDir));
  const pinned = parent.startsWith(NAME + "-") ? parent.slice(NAME.length + 1) : null;
  if (pinned && pinned !== pkg.version) {
    die("installed pin " + parent + " disagrees with package.json " + pkg.version);
  }
  return pkg.version;
}

async function get(url, accept) {
  let response;
  try {
    response = await fetch(url, { headers: { accept, "cache-control": "no-cache" } });
  } catch (error) {
    die("cannot fetch " + url + ": " + error.message);
  }
  if (!response.ok) die("registry HTTP " + response.status + " for " + url);
  return response;
}
async function getJson(url) {
  try { return await (await get(url, "application/json")).json(); }
  catch (error) { die("unreadable registry JSON at " + url + ": " + error.message); }
}

async function registryArtifacts(base, version) {
  const encoded = encodeURIComponent(NAME);
  const latest = (await getJson(base + "/" + encoded + "/latest")).version;
  if (typeof latest !== "string") die("registry /latest has no version for " + NAME);
  const record = await getJson(base + "/" + encoded + "/" + encodeURIComponent(version));
  if (record.version !== version) die("registry has no record for " + NAME + "@" + version);
  const url = record.dist?.tarball;
  if (typeof url !== "string" || !/^https?:\/\//i.test(url)) die("registry record for " + version + " has no tarball URL");
  const bytes = Buffer.from(await (await get(url, "application/octet-stream")).arrayBuffer());
  if (record.dist.integrity) {
    const [algorithm, expected] = record.dist.integrity.split("-", 2);
    if (algorithm !== "sha512" && algorithm !== "sha256" && algorithm !== "sha1") {
      die("unsupported registry integrity algorithm " + algorithm);
    }
    const actual = createHash(algorithm).update(bytes).digest("base64");
    if (actual !== expected) die("tarball integrity mismatch for " + version + ": expected " + record.dist.integrity);
  } else if (record.dist.shasum) {
    const actual = createHash("sha1").update(bytes).digest("hex");
    if (actual !== record.dist.shasum) die("tarball shasum mismatch for " + version + ": expected " + record.dist.shasum);
  }
  return { latest, bytes };
}

function tarString(header, offset, length) {
  return header.toString("utf8", offset, offset + length).replace(/\0.*$/s, "").trim();
}
function octal(field) {
  const value = parseInt(field.replace(/\0/g, "").trim() || "0", 8);
  if (!Number.isFinite(value)) die("malformed tar size " + JSON.stringify(field));
  return value;
}
function paxPath(body) {
  let at = 0;
  while (at < body.length) {
    const space = body.indexOf(0x20, at);
    if (space < 0) break;
    const length = Number.parseInt(body.toString("ascii", at, space), 10);
    if (!Number.isFinite(length) || length <= 0 || at + length > body.length) break;
    const record = body.toString("utf8", space + 1, at + length - 1);
    const equals = record.indexOf("=");
    if (equals > 0 && record.slice(0, equals) === "path") return record.slice(equals + 1);
    at += length;
  }
  return null;
}

// Minimal ustar/GNU/PAX reader: npm tarballs are gzip + tar with regular files.
export function readTarball(bytes) {
  const tar = gunzipSync(bytes);
  const files = new Map();
  let longPath = null;
  let offset = 0;
  while (offset + 512 <= tar.length) {
    const header = tar.subarray(offset, offset + 512);
    offset += 512;
    if (header.every((byte) => byte === 0)) break;
    const size = octal(tarString(header, 124, 12));
    const body = tar.subarray(offset, offset + size);
    offset += Math.ceil(size / 512) * 512;
    const type = String.fromCharCode(header[156]);
    if (type === "L") { longPath = body.toString("utf8").replace(/\0.*$/s, "").trim(); continue; }
    if (type === "x") { longPath = paxPath(body); continue; }
    if (type !== "0" && type !== "\0" && type !== "7") continue;
    let name = longPath ?? (header[345] ? tarString(header, 345, 155) + "/" + tarString(header, 0, 100) : tarString(header, 0, 100));
    longPath = null;
    if (name.startsWith("./")) name = name.slice(2);
    if (name.startsWith("package/")) name = name.slice("package/".length);
    if (!name || name.endsWith("/")) continue;
    files.set(name, Buffer.from(body));
  }
  return files;
}

export function readInstalled(root) {
  const files = new Map();
  const walk = (dir, prefix) => {
    for (const entry of readdirSync(dir, { withFileTypes: true }).sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : 0))) {
      const path = join(dir, entry.name);
      const key = prefix ? prefix + "/" + entry.name : entry.name;
      if (entry.isDirectory()) walk(path, key);
      else if (entry.isFile()) files.set(key, readFileSync(path));
    }
  };
  walk(root, "");
  return files;
}

function firstDifference(left, right) {
  const common = Math.min(left.length, right.length);
  for (let i = 0; i < common; i += 1) if (left[i] !== right[i]) return i;
  return left.length === right.length ? -1 : common;
}

// CRLF-only differences are cosmetic; every other byte difference is not.
// Implemented on buffers so a 20 MB executable is never decoded as text.
export function normaliseEol(bytes) {
  let count = 0;
  for (let i = 0; i + 1 < bytes.length; i += 1) if (bytes[i] === 13 && bytes[i + 1] === 10) count += 1;
  if (!count) return bytes;
  const out = Buffer.allocUnsafe(bytes.length - count);
  let at = 0;
  for (let i = 0; i < bytes.length; i += 1) {
    if (bytes[i] === 13 && i + 1 < bytes.length && bytes[i + 1] === 10) continue;
    out[at++] = bytes[i];
  }
  return out;
}

export function classify(installedBytes, publishedBytes) {
  const offset = firstDifference(installedBytes, publishedBytes);
  if (offset === -1) return { status: "identical", offset: null };
  if (Buffer.compare(normaliseEol(installedBytes), normaliseEol(publishedBytes)) === 0) {
    return { status: "cosmetic", offset, reason: "line endings only (CRLF normalised to LF)" };
  }
  return { status: "divergent", offset };
}

function hex(byte) { return byte === undefined ? "--" : "0x" + byte.toString(16).padStart(2, "0"); }

export function compareTrees(installed, published) {
  const rows = [];
  for (const path of [...new Set([...installed.keys(), ...published.keys()])].sort()) {
    const local = installed.get(path);
    const remote = published.get(path);
    if (!local) {
      rows.push({ path, status: "divergent", offset: 0, detail: "absent from installed tree" });
    } else if (!remote) {
      rows.push({ path, status: "divergent", offset: 0, detail: "absent from published tarball" });
    } else {
      const result = classify(local, remote);
      rows.push({
        path,
        ...result,
        detail: result.status === "identical" ? local.length + " bytes"
          : result.status === "cosmetic" ? result.reason
            : "installed " + local.length + " byte(s) " + hex(local[result.offset]) + ", published " + remote.length + " byte(s) " + hex(remote[result.offset]),
      });
    }
  }
  return rows;
}

function formatRows(rows) {
  return rows.map((row) => row.status + " " + row.path + " @" + (row.offset ?? 0) + " (" + row.detail + ")").join("\n");
}

export async function verify({ path, registry: base = DEFAULT_REGISTRY }) {
  const packageDir = packageRoot(path ? resolve(path) : defaultInstalled());
  const version = installedVersion(packageDir);
  const { latest, bytes } = await registryArtifacts(base, version);
  const rows = compareTrees(readInstalled(packageDir), readTarball(bytes));
  const divergent = rows.filter((row) => row.status === "divergent");
  const cosmetic = rows.filter((row) => row.status === "cosmetic");
  const stale = version !== latest ? "installed " + version + " is not registry latest " + latest : null;
  const reasons = divergent.map((row) => row.path + " @" + (row.offset ?? 0) + ": " + row.detail);
  if (stale) reasons.push(stale);
  const verdict = reasons.length
    ? "VERDICT FAIL: " + reasons.join("; ")
    : "VERDICT PASS: " + (cosmetic.length ? "cosmetic-only (" + cosmetic.length + " line-ending difference(s), CRLF normalised)" : "identical") + " — installed " + version + " matches registry latest " + latest;
  console.log(formatRows(rows));
  console.log(verdict);
  return reasons.length ? EXIT_FAIL : 0;
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  verify({ path: installedOverride, registry })
    .then((code) => { process.exitCode = code; })
    .catch((error) => {
      console.error("FAIL verify-installed: " + error.message);
      process.exitCode = EXIT_ERROR;
    });
}
