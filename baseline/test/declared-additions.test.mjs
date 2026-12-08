import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

import {
  DECLARED_ADDITIONS,
  DECLARED_ADDITIONS_PATH,
  compareCatalogs,
} from "../scripts/lib/catalog.mjs";

const ROOT = resolve(fileURLToPath(new URL("..", import.meta.url)));
const REPO = resolve(ROOT, "..");
const handCatalog = JSON.parse(readFileSync(resolve(ROOT, "hand-catalog.json"), "utf8"));
const rawFile = JSON.parse(readFileSync(DECLARED_ADDITIONS_PATH, "utf8"));
const clone = (value) => JSON.parse(JSON.stringify(value));

const ELEMENTS_DESCRIPTION_REWRITE =
  "Window UI Automation elements with key={fp}#ordinal; query and role filter before the 200-entry page; ref: and key: are accepted desktop_do selectors and a key from a filtered snapshot fails explicitly when its fingerprint repeats in the fresh walk.";
const DESCRIPTION_REWRITES = { desktop_elements: ELEMENTS_DESCRIPTION_REWRITE };

function greenCandidate() {
  const candidate = { tools: clone(handCatalog.tools) };
  for (const [name, paths] of Object.entries(rawFile.inputSchema)) {
    const tool = candidate.tools.find((entry) => entry.name === name);
    for (const path of paths) setPath(tool.inputSchema, path, { type: "boolean", default: false });
  }
  for (const name of rawFile.metadata.description ?? []) {
    const rewrite = DESCRIPTION_REWRITES[name];
    assert.ok(rewrite, `no fixture rewrite for declared description of ${name}`);
    const tool = candidate.tools.find((entry) => entry.name === name);
    assert.ok(tool, `declared description tool ${name} is absent from the floor`);
    tool.description = rewrite;
  }
  return candidate;
}

function setPath(root, dotted, value) {
  const segments = dotted.split(".");
  const last = segments.pop();
  const parent = segments.reduce((node, segment) => {
    if (!node[segment] || typeof node[segment] !== "object") node[segment] = {};
    return node[segment];
  }, root);
  parent[last] = value;
}

function deletePath(root, dotted) {
  const segments = dotted.split(".");
  const last = segments.pop();
  const parent = segments.reduce((node, segment) => (node && typeof node === "object" ? node[segment] : undefined), root);
  if (parent && typeof parent === "object") delete parent[last];
}

function runCli(candidate) {
  const dir = mkdtempSync(join(tmpdir(), "hand-declared-"));
  const file = join(dir, "candidate.tools.json");
  try {
    writeFileSync(file, `${JSON.stringify(candidate, null, 2)}\n`);
    const run = spawnSync(process.execPath, [resolve(ROOT, "scripts", "compare-catalog.mjs"), "--candidate", file], {
      cwd: REPO,
      encoding: "utf8",
    });
    return { status: run.status, stdout: run.stdout, stderr: run.stderr };
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

const DECLARED_INPUT_SCHEMA = {
  browser_snapshot: ["properties.boxes"],
  desktop_screenshot: ["properties.frame"],
  desktop_elements: ["properties.query", "properties.role", "properties.snapshot_id"],
};
const DECLARED_DESCRIPTIONS = ["desktop_elements"];

test("the baseline declares the locator allowances and the comparator reads that file", () => {
  assert.equal(rawFile.version, 1, "the file is versioned");
  assert.deepEqual(Object.keys(rawFile).sort(), ["$comment", "inputSchema", "metadata", "outputSchema", "version"]);
  assert.deepEqual(rawFile.inputSchema, DECLARED_INPUT_SCHEMA);
  assert.deepEqual(rawFile.outputSchema, {});
  assert.deepEqual(rawFile.metadata, { description: DECLARED_DESCRIPTIONS });
  assert.deepEqual(DECLARED_ADDITIONS.inputSchema, DECLARED_INPUT_SCHEMA);
  assert.deepEqual(DECLARED_ADDITIONS.outputSchema, {});
  assert.deepEqual(DECLARED_ADDITIONS.metadata.description, DECLARED_DESCRIPTIONS);
  assert.deepEqual(DECLARED_ADDITIONS.metadata.rewrites, []);
});

test("the floor itself passes the real CLI, exit 0", () => {
  const candidate = greenCandidate();
  const report = compareCatalogs({ baseline: handCatalog, candidate, profile: "hand" });
  assert.equal(report.ok, true, JSON.stringify(report.declaredMissing));
  assert.deepEqual(
    report.declaredAdditions.map((entry) => `${entry.tool} ${entry.kind}`).sort(),
    [
      "browser_snapshot inputSchema",
      "desktop_elements inputSchema",
      "desktop_elements metadata.description",
      "desktop_screenshot inputSchema",
    ],
  );
  const cli = runCli(candidate);
  assert.equal(cli.status, 0, cli.stdout + cli.stderr);
  assert.match(cli.stdout, /^PASS hand baseline: 32 baseline tools vs 32 candidate tools/m);
  assert.match(cli.stdout, /metadata {3}0 title\/description difference\(s\) \(strict: on\)/);
  assert.match(cli.stdout, /rewrites {3}0 property description rewrite\(s\) applied/);
  assert.match(cli.stdout, /declared {3}4 addition group\(s\) allowed by baseline\/declared-additions.json:/);
});

test("every declared addition is required, not merely permitted", () => {
  const floorDescription = handCatalog.tools.find((entry) => entry.name === "desktop_elements").description;
  for (const path of ["properties.query", "properties.role"]) {
    const candidate = greenCandidate();
    deletePath(candidate.tools.find((entry) => entry.name === "desktop_elements").inputSchema, path);
    const report = compareCatalogs({ baseline: handCatalog, candidate, profile: "hand" });
    assert.equal(report.ok, false, `removing ${path} must fail`);
    assert.ok(
      report.declaredMissing.some((entry) => entry.tool === "desktop_elements" && entry.paths.includes(path)),
      `${path} must be reported missing: ${JSON.stringify(report.declaredMissing)}`,
    );
  }
  const candidate = greenCandidate();
  candidate.tools.find((entry) => entry.name === "desktop_elements").description = floorDescription;
  const cli = runCli(candidate);
  assert.equal(cli.status, 1, cli.stdout + cli.stderr);
  assert.match(cli.stdout, /MISSING-ADDITION desktop_elements metadata\.description/);
});

test("an undeclared addition fails: red on properties.bogus", () => {
  const candidate = greenCandidate();
  const click = candidate.tools.find((entry) => entry.name === "browser_click");
  setPath(click.inputSchema, "properties.bogus", { type: "string" });

  const report = compareCatalogs({ baseline: handCatalog, candidate, profile: "hand" });
  assert.equal(report.ok, false);
  const mismatch = report.schemaMismatches.find((entry) => entry.tool === "browser_click");
  assert.ok(mismatch);
  assert.equal(mismatch.kind, "inputSchema");
  assert.ok(mismatch.diffs.some((diff) => diff.path === "properties.bogus" && diff.kind === "missing-left"));

  const cli = runCli(candidate);
  assert.equal(cli.status, 1, cli.stdout + cli.stderr);
  assert.match(cli.stdout, /MISMATCH {3}browser_click inputSchema/);
  assert.match(cli.stdout, /properties\.bogus: missing-left/);
});

test("a deleted property fails, so the gate is not vacuous", () => {
  const candidate = greenCandidate();
  const click = candidate.tools.find((entry) => entry.name === "browser_click");
  deletePath(click.inputSchema, "properties.element");
  const report = compareCatalogs({ baseline: handCatalog, candidate, profile: "hand" });
  assert.equal(report.ok, false);
  assert.ok(report.schemaMismatches.some((entry) => entry.tool === "browser_click" && entry.kind === "inputSchema"));
});

test("a rewritten tool description fails through the real CLI", () => {
  const candidate = greenCandidate();
  const navigate = candidate.tools.find((entry) => entry.name === "browser_navigate");
  navigate.description = "Go somewhere";
  const cli = runCli(candidate);
  assert.equal(cli.status, 1, cli.stdout + cli.stderr);
  assert.match(cli.stdout, /metadata {3}1 title\/description difference\(s\) \(strict: on\)/);
  assert.match(cli.stdout, /browser_navigate description/);
});

test("a rewritten property description fails", () => {
  const candidate = greenCandidate();
  const click = candidate.tools.find((entry) => entry.name === "browser_click");
  click.inputSchema.properties.element.description = "Rewritten";
  const report = compareCatalogs({ baseline: handCatalog, candidate, profile: "hand" });
  assert.equal(report.ok, false);
  assert.ok(report.schemaMismatches.some((entry) => entry.tool === "browser_click" && entry.kind === "inputSchema"));
});

test("a title difference fails even where a description would be pinned", () => {
  const candidate = greenCandidate();
  const click = candidate.tools.find((entry) => entry.name === "browser_click");
  click.title = "Browser click";
  const report = compareCatalogs({ baseline: handCatalog, candidate, profile: "hand" });
  assert.equal(report.ok, false);
  assert.deepEqual(report.metadataDrift.map((entry) => `${entry.tool} ${entry.kind}`), ["browser_click title"]);
});

test("the legacy profile never grows even though hand allows extra tools", () => {
  const gladius = JSON.parse(readFileSync(resolve(ROOT, "catalog", "gladius-59c6d77.tools.json"), "utf8")).tools;
  const legacy = { tools: clone(gladius) };
  const legacyWithExtra = { tools: [...clone(gladius), { name: "new_tool", inputSchema: { type: "object" } }] };
  assert.equal(compareCatalogs({ baseline: { tools: gladius }, candidate: legacy, profile: "legacy" }).ok, true);
  assert.equal(compareCatalogs({ baseline: { tools: gladius }, candidate: legacyWithExtra, profile: "legacy" }).ok, false);

  const hand = greenCandidate();
  hand.tools.push({ name: "browser_pilot", inputSchema: { type: "object" } });
  const report = compareCatalogs({ baseline: handCatalog, candidate: hand, profile: "hand" });
  assert.equal(report.ok, true);
  assert.deepEqual(report.extra, ["browser_pilot"]);
});
