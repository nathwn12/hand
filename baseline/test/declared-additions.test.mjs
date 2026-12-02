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

function greenCandidate() {
  const candidate = { tools: clone(handCatalog.tools) };
  const doTool = candidate.tools.find((entry) => entry.name === "desktop_do");
  setPath(doTool.inputSchema, "properties.checkpoints", {
    type: "array",
    minItems: 2,
    items: {
      type: "object",
      properties: {
        label: { type: "string", minLength: 1 },
        after_action: { type: "integer", minimum: 0 },
      },
      required: ["label", "after_action"],
    },
  });
  setPath(doTool.inputSchema, "properties.observation_policy", {
    type: "string",
    enum: ["strict", "report"],
  });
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

test("the baseline declares exactly the local checkpoint addition and the comparator reads that file", () => {
  assert.equal(rawFile.version, 1, "the file is versioned");
  assert.deepEqual(Object.keys(rawFile).sort(), ["$comment", "inputSchema", "metadata", "outputSchema", "version"]);
  assert.deepEqual(rawFile.inputSchema, {
    desktop_do: ["properties.checkpoints", "properties.observation_policy"],
  });
  assert.deepEqual(rawFile.outputSchema, {});
  assert.deepEqual(rawFile.metadata, {});
  assert.deepEqual(DECLARED_ADDITIONS.inputSchema, {
    desktop_do: ["properties.checkpoints", "properties.observation_policy"],
  });
  assert.deepEqual(DECLARED_ADDITIONS.outputSchema, {});
  assert.deepEqual(DECLARED_ADDITIONS.metadata.description, []);
  assert.deepEqual(DECLARED_ADDITIONS.metadata.rewrites, []);
});

test("the floor plus its declared checkpoint addition passes the real CLI, exit 0", () => {
  const cli = runCli(greenCandidate());
  assert.equal(cli.status, 0, cli.stdout + cli.stderr);
  assert.match(cli.stdout, /^PASS hand baseline: 32 baseline tools vs 32 candidate tools/m);
  assert.match(cli.stdout, /metadata {3}0 title\/description difference\(s\) \(strict: on\)/);
  assert.match(cli.stdout, /rewrites {3}0 property description rewrite\(s\) applied/);
  assert.match(cli.stdout, /declared {3}1 addition group\(s\) allowed by baseline\/declared-additions\.json/);
});

test("renaming the declared checkpoint property fails as drift and as a missing allowance", () => {
  const candidate = greenCandidate();
  const doTool = candidate.tools.find((entry) => entry.name === "desktop_do");
  const declared = doTool.inputSchema.properties.checkpoints;
  delete doTool.inputSchema.properties.checkpoints;
  setPath(doTool.inputSchema, "properties.checkpointz", declared);

  const report = compareCatalogs({ baseline: handCatalog, candidate, profile: "hand" });
  assert.equal(report.ok, false);
  assert.deepEqual(report.declaredMissing, [
    { tool: "desktop_do", kind: "inputSchema", paths: ["properties.checkpoints"] },
  ]);
  assert.ok(
    report.schemaMismatches.some(
      (entry) => entry.tool === "desktop_do" && entry.kind === "inputSchema",
    ),
  );

  const cli = runCli(candidate);
  assert.equal(cli.status, 1, cli.stdout + cli.stderr);
  assert.match(cli.stdout, /MISSING-ADDITION desktop_do inputSchema/);
  assert.match(cli.stdout, /properties\.checkpoints/);
});

test("renaming the declared observation_policy property fails as drift and as a missing allowance", () => {
  const candidate = greenCandidate();
  const doTool = candidate.tools.find((entry) => entry.name === "desktop_do");
  const declared = doTool.inputSchema.properties.observation_policy;
  delete doTool.inputSchema.properties.observation_policy;
  setPath(doTool.inputSchema, "properties.observation_policyz", declared);

  const report = compareCatalogs({ baseline: handCatalog, candidate, profile: "hand" });
  assert.equal(report.ok, false);
  assert.deepEqual(report.declaredMissing, [
    { tool: "desktop_do", kind: "inputSchema", paths: ["properties.observation_policy"] },
  ]);
  assert.ok(
    report.schemaMismatches.some(
      (entry) => entry.tool === "desktop_do" && entry.kind === "inputSchema",
    ),
  );

  const cli = runCli(candidate);
  assert.equal(cli.status, 1, cli.stdout + cli.stderr);
  assert.match(cli.stdout, /MISSING-ADDITION desktop_do inputSchema/);
  assert.match(cli.stdout, /properties\.observation_policy/);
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
