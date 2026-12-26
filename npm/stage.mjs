import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { copyFileSync, cpSync, existsSync, mkdirSync, readFileSync, readdirSync, rmSync, statSync, writeFileSync } from "node:fs";
import { homedir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const repo = join(here, "..");
const binarySource = join(here, "..", "target", "dist", "hand.exe");
const binaryDest = join(here, "hand.exe");
const manifestSource = join(here, "..", "crates", "browser-engine", "scripts", "chromium-manifest.json");
const manifestDest = join(here, "chromium-manifest.json");
const privacySource = join(here, "..", "PRIVACY.md");
const privacyDest = join(here, "PRIVACY.md");
const noticesSource = join(here, "..", "THIRD-PARTY-NOTICES.md");
const noticesDest = join(here, "THIRD-PARTY-NOTICES.md");
const obscuraManifestSource = join(repo, "crates", "browser-engine", "scripts", "obscura-manifest.json");
const obscuraManifestDest = join(here, "obscura-manifest.json");
const skillsSource = join(repo, "skills");
const skillsDest = join(here, "skills");
// Explicit opt-in only. The default (FixA') path never bundles the Obscura
// executables — Rust provisions them first-run — but always stages the
// pinned runtime DLLs and manifest below.
const bundleObscura = (process.env.HAND_BUNDLE_OBSCURA || "").trim() === "1";

for (const [source, label] of [
  [binarySource, "release binary"],
  [manifestSource, "chromium manifest"],
  [privacySource, "privacy notice"],
  [noticesSource, "third-party notices"],
  [skillsSource, "skills directory"],
]) {
  if (!existsSync(source)) {
    console.error(`stage: no ${label} at ${source} — run cargo build --profile dist first and keep crates/browser-engine/scripts/chromium-manifest.json`);
    process.exit(1);
  }
}

copyFileSync(binarySource, binaryDest);
copyFileSync(manifestSource, manifestDest);
copyFileSync(privacySource, privacyDest);
copyFileSync(noticesSource, noticesDest);
console.log(`stage: ${binaryDest} <- ${binarySource}`);
console.log(`stage: ${manifestDest} <- ${manifestSource}`);
console.log(`stage: ${privacyDest} <- ${privacySource}`);
console.log(`stage: ${noticesDest} <- ${noticesSource}`);

// Stage the repo's skills/ so the packed launcher can install them into host
// skill directories (hand-mcp skills install) without a build or network.
rmSync(skillsDest, { recursive: true, force: true });
cpSync(skillsSource, skillsDest, { recursive: true });
const stagedSkills = readdirSync(skillsDest, { withFileTypes: true })
  .filter((entry) => entry.isDirectory() && existsSync(join(skillsDest, entry.name, "SKILL.md")))
  .map((entry) => entry.name)
  .sort();
if (!stagedSkills.length) {
  console.error(`stage: no skills/<id>/SKILL.md found under ${skillsSource}; refusing to pack without skills`);
  process.exit(1);
}
console.log(`stage: ${skillsDest} <- ${skillsSource} (${stagedSkills.join(", ")})`);

function sha256File(path) {
  return createHash("sha256").update(readFileSync(path)).digest("hex");
}

function pinProblems(dir, files) {
  const problems = [];
  for (const file of files) {
    const path = join(dir, file.name);
    if (!existsSync(path)) {
      problems.push(`${file.name}: missing`);
      continue;
    }
    const size = statSync(path).size;
    if (size !== Number(file.size)) {
      problems.push(`${file.name}: size ${size} != pinned ${file.size}`);
      continue;
    }
    const hash = sha256File(path);
    if (hash !== String(file.sha256).toLowerCase()) {
      problems.push(`${file.name}: sha256 ${hash} != pinned ${file.sha256}`);
    }
  }
  return problems;
}

function zipProblems(path, asset) {
  if (!existsSync(path)) return [`missing: ${path}`];
  const size = statSync(path).size;
  if (size !== Number(asset.size)) return [`${path}: size ${size} != pinned ${asset.size}`];
  const hash = sha256File(path);
  if (hash !== String(asset.sha256).toLowerCase()) return [`${path}: sha256 ${hash} != pinned ${asset.sha256}`];
  return [];
}

function extractZip(zipPath, destDir) {
  mkdirSync(destDir, { recursive: true });
  execFileSync("tar", ["-xf", zipPath, "-C", destDir], { stdio: "ignore" });
}

async function stageObscura() {
  const exeNames = ["obscura.exe", "obscura-worker.exe"];
  const dllNames = ["vcruntime140.dll", "vcruntime140_1.dll"];
  let manifest;
  try {
    manifest = JSON.parse(readFileSync(obscuraManifestSource, "utf8"));
  } catch (error) {
    console.error(`stage: the pinned obscura manifest is unreadable at ${obscuraManifestSource}: ${error.message}`);
    console.error("stage: fix the manifest; refusing to stage unverified obscura runtime files");
    process.exit(1);
  }
  const files = Array.isArray(manifest.files) ? manifest.files : [];
  const asset = manifest.asset || {};
  if (!files.length || !manifest.browser?.version || !asset.name || !asset.url || !asset.sha256 || !Number.isFinite(Number(asset.size))) {
    console.error(`stage: ${obscuraManifestSource} lacks files, browser.version, or asset name/url/sha256/size; refusing to pack an unpinned bundle`);
    process.exit(1);
  }
  const dllPins = files.filter((file) => dllNames.includes(file.name));
  if (dllPins.length !== dllNames.length) {
    console.error(`stage: ${obscuraManifestSource} does not pin both runtime DLLs (${dllNames.join(", ")}); refusing to stage unverified DLLs`);
    process.exit(1);
  }
  // Verification scope is exactly what this path stages: the full pinned set
  // for an explicit bundle, only the runtime DLLs on the FixA' default path.
  const needed = bundleObscura ? files : dllPins;
  const versioned = `${manifest.browser.version}-${String(asset.sha256).slice(0, 8)}`;
  const stagingDir = join(repo, ".build", "obscura-staging", versioned);
  const tried = [];
  let source = null;
  const explicit = (process.env.HAND_OBSCURA_DIR || "").trim();
  if (explicit) {
    const problems = pinProblems(explicit, needed);
    if (problems.length) {
      console.error(`stage: HAND_OBSCURA_DIR=${explicit} failed pinned verification: ${problems.join("; ")}`);
      process.exit(1);
    }
    source = explicit;
  }
  if (!source) {
    const candidates = [stagingDir, join(homedir(), ".config", "muse", "harness", "work", "obscura")];
    const cacheEnv = (process.env.GLADIUS_OBSCURA_CACHE || "").trim();
    if (cacheEnv) candidates.push(join(cacheEnv, versioned));
    const local = (process.env.LOCALAPPDATA || "").trim();
    if (local) candidates.push(join(local, "gladius", "obscura", versioned));
    for (const candidate of candidates) {
      const problems = pinProblems(candidate, needed);
      if (!problems.length) {
        source = candidate;
        break;
      }
      tried.push(`${candidate}: ${problems.join("; ")}`);
    }
  }
  const zipCandidates = [];
  const zipEnv = (process.env.HAND_OBSCURA_ZIP || "").trim();
  if (zipEnv) zipCandidates.push(zipEnv);
  zipCandidates.push(join(repo, ".build", "obscura-quarantine", String(manifest.browser.version), String(asset.name)));
  zipCandidates.push(join(stagingDir, String(asset.name)));
  let zipPath = zipCandidates.find((candidate) => !zipProblems(candidate, asset).length) || null;
  if (!source && !zipPath) {
    const downloadDest = join(stagingDir, String(asset.name));
    try {
      mkdirSync(stagingDir, { recursive: true });
      const response = await fetch(String(asset.url));
      if (!response.ok) throw new Error(`HTTP ${response.status} ${response.statusText}`);
      const body = Buffer.from(await response.arrayBuffer());
      if (body.length !== Number(asset.size)) throw new Error(`downloaded ${body.length} bytes, pinned size is ${asset.size}`);
      const hash = createHash("sha256").update(body).digest("hex");
      if (hash !== String(asset.sha256).toLowerCase()) throw new Error(`downloaded sha256 ${hash} != pinned ${asset.sha256}`);
      writeFileSync(downloadDest, body);
      zipPath = downloadDest;
      console.log(`stage: downloaded pinned obscura archive ${asset.name} sha256=${hash} (${body.length} bytes)`);
    } catch (error) {
      tried.push(`download ${asset.url}: ${error.message}`);
    }
  }
  if (!source && zipPath) {
    try {
      extractZip(zipPath, stagingDir);
      const problems = pinProblems(stagingDir, needed);
      if (!problems.length) source = stagingDir;
      else tried.push(`${stagingDir} (from ${zipPath}): ${problems.join("; ")}`);
    } catch (error) {
      tried.push(`extract ${zipPath}: ${error.message}`);
    }
  }
  if (!source) {
    console.error(`stage: no verified pinned ${bundleObscura ? "obscura files" : "runtime DLLs"} were found; refusing to pack`);
    for (const line of tried) console.error(`stage: tried ${line}`);
    console.error(`stage: place the pinned obscura v${manifest.browser.version} files in HAND_OBSCURA_DIR, or provision them per crates/browser-engine/scripts/obscura-manifest.json`);
    process.exit(1);
  }
  if (bundleObscura) {
    for (const file of files) {
      copyFileSync(join(source, file.name), join(here, file.name));
    }
  } else {
    // FixA' default: never stage the executables (Rust provisions them
    // first-run), and remove any stale copies left by an earlier bundle so
    // a dirty tree cannot smuggle them into the pack.
    for (const name of exeNames) {
      const stale = join(here, name);
      if (existsSync(stale)) {
        rmSync(stale, { force: true });
        console.log(`stage: removed stale ${stale} (FixA' default never bundles obscura executables)`);
      }
    }
    for (const pin of dllPins) {
      copyFileSync(join(source, pin.name), join(here, pin.name));
    }
  }
  copyFileSync(obscuraManifestSource, obscuraManifestDest);
  const problems = pinProblems(here, needed);
  if (problems.length) {
    console.error(`stage: staged obscura verification failed: ${problems.join("; ")}`);
    process.exit(1);
  }
  if (!bundleObscura) {
    for (const name of exeNames) {
      if (existsSync(join(here, name))) {
        console.error(`stage: ${join(here, name)} present after FixA' staging; refusing to pack`);
        process.exit(1);
      }
    }
  }
  for (const file of needed) {
    console.log(`stage: ${join(here, file.name)} <- ${join(source, file.name)} sha256=${file.sha256}`);
  }
  console.log(`stage: ${obscuraManifestDest} <- ${obscuraManifestSource}`);
  if (!bundleObscura) {
    console.log("stage: FixA' default: obscura executables not staged (HAND_BUNDLE_OBSCURA=1 opts in); runtime DLLs + manifest staged and pin-verified");
  }
}

await stageObscura();
