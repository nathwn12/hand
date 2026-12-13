
import { readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

import { canonicalHash, deepEqual, diffPaths } from "./canonical.mjs";

export const SPEC_REQUIRED = {
  browser: ["browser_observe", "browser_act", "browser_wait", "browser_shot", "browser_session"],
  desktop: ["desktop_observe", "desktop_act", "desktop_wait", "desktop_shot", "desktop_session"],
  hand: ["hand_status"],
};

export const PREFIX = { browser: "browser_", desktop: "desktop_", hand: "hand_" };

export const DECLARED_ADDITIONS_PATH = resolve(
  dirname(fileURLToPath(import.meta.url)),
  "..",
  "..",
  "declared-additions.json",
);

const ALLOWANCE_KEYS = ["inputSchema", "outputSchema"];
export const DECLARABLE_METADATA_KEYS = ["description", "rewrites"];
const METADATA_KEY = "metadata";
const TOP_LEVEL_KEYS = ["$comment", "version", METADATA_KEY, ...ALLOWANCE_KEYS];
const PATH_SEGMENT = /^[A-Za-z0-9_$-]+$/;
const TOOL_NAME = /^[A-Za-z0-9_$-]+$/;

/**
 * Property-level description rewrites are descriptors, not bare tool names:
 * {tool, schema, path}. The comparator substitutes the floor value at that
 * path before its equality check; both compare-catalog.mjs and
 * tests/discovery.rs read the same validated declarations.
 */
function parseRewrites(path, entries) {
  if (!Array.isArray(entries) || entries.length === 0) {
    throw new Error(`${path}: metadata.rewrites must be a non-empty array of {tool, schema, path} descriptors`);
  }
  const seen = new Set();
  return entries.map((entry) => {
    if (!entry || typeof entry !== "object" || Array.isArray(entry)) {
      throw new Error(`${path}: metadata.rewrites entry is not an object: ${JSON.stringify(entry)}`);
    }
    const extra = Object.keys(entry).filter((key) => !["tool", "schema", "path"].includes(key));
    if (extra.length) throw new Error(`${path}: metadata.rewrites entry has unknown key(s): ${extra.join(", ")}`);
    const { tool, schema, path: dotted } = entry;
    if (typeof tool !== "string" || !TOOL_NAME.test(tool)) {
      throw new Error(`${path}: metadata.rewrites tool is not a bare tool name: ${JSON.stringify(tool)}`);
    }
    if (!["inputSchema", "outputSchema"].includes(schema)) {
      throw new Error(`${path}: metadata.rewrites ${tool} has an unknown schema: ${JSON.stringify(schema)}`);
    }
    const segments = typeof dotted === "string" ? dotted.split(".") : [];
    if (segments.length < 2 || !segments.every((segment) => PATH_SEGMENT.test(segment))) {
      throw new Error(`${path}: metadata.rewrites ${tool} has a path that is not a dotted schema path: ${JSON.stringify(dotted)}`);
    }
    const key = `${tool}/${schema}/${dotted}`;
    if (seen.has(key)) throw new Error(`${path}: metadata.rewrites repeats ${key}`);
    seen.add(key);
    return { tool, schema, path: dotted };
  });
}

function loadDeclaredAdditions(path) {
  const parsed = JSON.parse(readFileSync(path, "utf8"));
  if (parsed.version !== 1) {
    throw new Error(`${path}: unsupported declared-additions version ${JSON.stringify(parsed.version)} (expected 1)`);
  }
  const unknown = Object.keys(parsed).filter((key) => !TOP_LEVEL_KEYS.includes(key));
  if (unknown.length) throw new Error(`${path}: unknown top-level key(s): ${unknown.join(", ")}`);
  const declared = { version: parsed.version };
  for (const key of ALLOWANCE_KEYS) {
    const tools = parsed[key] ?? {};
    if (typeof tools !== "object" || tools === null || Array.isArray(tools)) {
      throw new Error(`${path}: ${key} must be an object of tool name -> path array`);
    }
    declared[key] = {};
    for (const [tool, paths] of Object.entries(tools)) {
      if (!Array.isArray(paths) || paths.length === 0) {
        throw new Error(`${path}: ${key}.${tool} must be a non-empty array of dotted paths`);
      }
      for (const dotted of paths) {
        const segments = typeof dotted === "string" ? dotted.split(".") : [];
        if (segments.length < 1 || !segments.every((segment) => PATH_SEGMENT.test(segment))) {
          throw new Error(`${path}: ${key}.${tool} has a path that is not a dotted schema path: ${JSON.stringify(dotted)}`);
        }
      }
      declared[key][tool] = [...paths];
    }
  }
  const metadata = parsed[METADATA_KEY] ?? {};
  if (typeof metadata !== "object" || metadata === null || Array.isArray(metadata)) {
    throw new Error(`${path}: ${METADATA_KEY} must be an object of metadata key -> tool name array`);
  }
  const undeclarable = Object.keys(metadata).filter((key) => !DECLARABLE_METADATA_KEYS.includes(key));
  if (undeclarable.length) {
    throw new Error(
      `${path}: ${METADATA_KEY} may only declare ${DECLARABLE_METADATA_KEYS.join(", ")}, not ${undeclarable.join(", ")}: title has no declared exceptions`,
    );
  }
  declared[METADATA_KEY] = {};
  for (const key of DECLARABLE_METADATA_KEYS) {
    const names = metadata[key];
    if (key === "rewrites") {
      declared[METADATA_KEY][key] = names === undefined ? [] : parseRewrites(path, names);
      continue;
    }
    if (names === undefined) {
      declared[METADATA_KEY][key] = [];
      continue;
    }
    if (!Array.isArray(names) || names.length === 0) {
      throw new Error(`${path}: ${METADATA_KEY}.${key} must be a non-empty array of tool names`);
    }
    for (const name of names) {
      if (typeof name !== "string" || !TOOL_NAME.test(name)) {
        throw new Error(`${path}: ${METADATA_KEY}.${key} names a value that is not a bare tool name: ${JSON.stringify(name)}`);
      }
    }
    if (new Set(names).size !== names.length) {
      throw new Error(`${path}: ${METADATA_KEY}.${key} repeats a tool name`);
    }
    declared[METADATA_KEY][key] = [...names];
  }
  return declared;
}

export const DECLARED_ADDITIONS = loadDeclaredAdditions(DECLARED_ADDITIONS_PATH);

export function declaredAdditionsFor(name, key, profile = "hand") {
  if (profile !== "hand" || !ALLOWANCE_KEYS.includes(key)) return [];
  return DECLARED_ADDITIONS[key]?.[name] ?? [];
}

export function declaredMetadataFor(name, key, profile = "hand") {
  if (profile !== "hand" || !DECLARABLE_METADATA_KEYS.includes(key)) return false;
  return DECLARED_ADDITIONS[METADATA_KEY][key].includes(name);
}

export function hasDeclaredPath(schema, path) {
  if (!schema || typeof schema !== "object") return false;
  let node = schema;
  for (const segment of path.split(".")) {
    if (!node || typeof node !== "object" || Array.isArray(node)) return false;
    if (!Object.hasOwn(node, segment)) return false;
    node = node[segment];
  }
  return true;
}

function withoutDeclaredPaths(schema, paths) {
  if (!schema || typeof schema !== "object" || paths.length === 0) return schema;
  const clone = JSON.parse(JSON.stringify(schema));
  for (const path of paths) {
    const segments = path.split(".");
    const key = segments[segments.length - 1];
    const parent = segments.slice(0, -1).reduce(
      (node, segment) => (node && typeof node === "object" && !Array.isArray(node) ? node[segment] : undefined),
      clone,
    );
    if (!parent || typeof parent !== "object" || Array.isArray(parent)) continue;
    if (!Object.hasOwn(parent, key)) continue;
    delete parent[key];
    if (segments[segments.length - 2] === "properties") {
      const owner = segments.slice(0, -2).reduce(
        (node, segment) => (node && typeof node === "object" ? node[segment] : undefined),
        clone,
      );
      if (owner && Array.isArray(owner.required)) {
        // Keep an empty required[]: the floor often publishes it explicitly,
        // and deleting it here compares unequal for a declared property that
        // was never in required to begin with.
        owner.required = owner.required.filter((name) => name !== key);
      }
    }
  }
  return clone;
}

export function project(tool) {
  const out = { name: tool.name };
  for (const key of ["title", "description", "inputSchema", "outputSchema", "annotations"]) {
    if (key in tool) out[key] = tool[key];
  }
  return out;
}

export function schemaHash(tool) {
  return {
    input: tool.inputSchema ? canonicalHash(tool.inputSchema) : null,
    output: tool.outputSchema ? canonicalHash(tool.outputSchema) : null,
  };
}

export function indexTools(tools) {
  const index = new Map();
  const duplicates = [];
  for (const tool of tools) {
    if (typeof tool?.name !== "string" || !tool.name) {
      throw new Error("a tool has no string name");
    }
    if (index.has(tool.name)) duplicates.push(tool.name);
    index.set(tool.name, tool);
  }
  return { index, duplicates };
}

export function toolsFromPayload(payload) {
  if (Array.isArray(payload)) return payload;
  if (Array.isArray(payload?.tools)) return payload.tools;
  if (Array.isArray(payload?.result?.tools)) return payload.result.tools;
  throw new Error("payload has no tools[] array (expected a tools/list result or JSON-RPC envelope)");
}

export function handName(domain, legacyName) {
  const prefix = PREFIX[domain];
  if (!prefix) throw new Error(`unknown domain: ${domain}`);
  return `${prefix}${legacyName}`;
}

export function splitHandName(name) {
  for (const domain of Object.keys(PREFIX)) {
    if (name.startsWith(PREFIX[domain])) return { domain, legacyName: name.slice(PREFIX[domain].length) };
  }
  return null;
}

/**
 * 0.2.0 deliberate extension of the pinned `browser_network` floor. The five
 * interception actions are ADDED after the pinned get/drain/clear; `blockedUrls`
 * is optional. Keeping this policy in the generator means every regeneration
 * carries it, so the floor is derived and never hand-edited. Human record:
 * docs/COMPATIBILITY.md item 11.
 */
export const HAND_020_NETWORK_ACTIONS = ["route", "mock", "abort", "offline", "restore"];

export function applyHand020Extensions(catalog) {
  const tool = catalog.tools?.find((entry) => entry.name === "browser_network");
  const action = tool?.inputSchema?.properties?.action;
  if (!action || !Array.isArray(action.enum)) return catalog;
  for (const name of HAND_020_NETWORK_ACTIONS) {
    if (!action.enum.includes(name)) action.enum.push(name);
  }
  tool.inputSchema.properties.blockedUrls = { type: "array", items: { type: "string" } };
  return catalog;
}

/**
 * 0.3.0: `selector` became an alias for `element` on five action tools. The
 * published schemas add anyOf[element|selector] and DROP `element` from
 * required (JSON Schema ANDs the two, so leaving it there rejects a
 * selector-only call). Screenshot's target was always optional and has no
 * anyOf, so it is untouched. Human record: docs/COMPATIBILITY.md item 9.
 */
export const HAND_030_ALIAS_TOOLS = [
  "browser_click", "browser_type", "browser_select", "browser_hover", "browser_upload",
];

export function applyHand030SelectorAlias(catalog) {
  for (const name of HAND_030_ALIAS_TOOLS) {
    const tool = catalog.tools?.find((entry) => entry.name === name);
    const required = tool?.inputSchema?.required;
    if (!Array.isArray(required)) continue;
    const next = required.filter((key) => key !== "element");
    if (next.length === 0) delete tool.inputSchema.required;
    else tool.inputSchema.required = next;
  }
  return catalog;
}

export function buildHandCatalog({ served, provenance }) {
  if (!Array.isArray(served) || served.length === 0) {
    throw new Error(
      "buildHandCatalog requires served tools[] captured from the hand binary; legacy gladius/puppet captures no longer derive the surface",
    );
  }
  const required = new Set(Object.values(SPEC_REQUIRED).flat());
  const tools = [];
  for (const tool of served) {
    const split = splitHandName(tool.name);
    if (!split) throw new Error(`tool name is not a hand surface name: ${tool.name}`);
    if (!required.has(tool.name)) throw new Error(`served tool is not in the 11-tool surface: ${tool.name}`);
    tools.push({
      ...project(tool),
      name: tool.name,
      legacyName: split.legacyName,
      domain: split.domain,
      source: "hand",
      schemaHash: schemaHash(tool),
    });
  }
  const servedNames = new Set(tools.map((tool) => tool.name));
  const missing = [...required].filter((name) => !servedNames.has(name));
  if (missing.length) throw new Error(`served catalog is missing required surface tools: ${missing.join(", ")}`);
  const counts = { total: tools.length };
  for (const domain of Object.keys(SPEC_REQUIRED)) {
    counts[domain] = tools.filter((tool) => tool.domain === domain).length;
  }
  return {
    $comment:
      "Derived baseline for hand. Tools are the 11 served surface tools (browser_observe, browser_act, browser_wait, browser_shot, browser_session, desktop_observe, desktop_act, desktop_wait, desktop_shot, desktop_session, hand_status) captured from the hand binary's tools/list; deprecated legacy names answer as aliases through the surface router and are recorded under provenance.aliases, not as required tools. Regenerate by capturing tools/list from the built hand binary and rebuilding the tools array with buildHandCatalog in baseline/scripts/lib/catalog.mjs.",
    spec: "docs/SPEC.md 'Initial public surface and lifecycle' is the historical first-release floor; the live required surface is the 11 tools in SPEC_REQUIRED (baseline/scripts/lib/catalog.mjs).",
    provenance,
    counts,
    tools,
  };
}

export function validateHandCatalog(catalog) {
  const issues = [];
  const { index, duplicates } = indexTools(catalog.tools);
  for (const name of duplicates) issues.push({ level: "error", code: "duplicate-tool-name", tool: name });
  for (const domain of Object.keys(SPEC_REQUIRED)) {
    for (const name of SPEC_REQUIRED[domain]) {
      const tool = index.get(name);
      if (!tool) {
        issues.push({ level: "error", code: "missing-required-tool", tool: name });
        continue;
      }
      const split = splitHandName(name);
      if (tool.legacyName !== split?.legacyName) {
        issues.push({ level: "error", code: "legacy-name-mismatch", tool: name, detail: tool.legacyName });
      }
      if (tool.domain !== domain) issues.push({ level: "error", code: "domain-mismatch", tool: name, detail: tool.domain });
      if (!tool.inputSchema) issues.push({ level: "error", code: "missing-input-schema", tool: name });
    }
  }
  for (const tool of catalog.tools) {
    const split = splitHandName(tool.name);
    if (!split) issues.push({ level: "error", code: "unprefixed-tool-name", tool: tool.name });
    if (tool.inputSchema && tool.inputSchema.type !== "object") {
      issues.push({ level: "error", code: "input-schema-not-object", tool: tool.name, detail: tool.inputSchema.type });
    }
  }
  return issues;
}

const REWRITE_ABSENT = Symbol("absent");

function valueAt(root, dotted) {
  if (!root || typeof root !== "object") return REWRITE_ABSENT;
  let node = root;
  for (const segment of dotted.split(".")) {
    if (!Object.hasOwn(node, segment)) return REWRITE_ABSENT;
    node = node[segment];
  }
  return node;
}

function withValueAt(root, dotted, value) {
  const clone = JSON.parse(JSON.stringify(root));
  const segments = dotted.split(".");
  const key = segments.pop();
  const parent = segments.reduce(
    (node, segment) => (node && typeof node === "object" && !Array.isArray(node) ? node[segment] : undefined),
    clone,
  );
  parent[key] = JSON.parse(JSON.stringify(value));
  return clone;
}

/**
 * Apply metadata.rewrites from the allowance file. A rewrite declares that the
 * description of an EXISTING property was deliberately changed in place, so the
 * published value must differ from the floor value: an identical value is stale.
 * Both paths must exist. The floor value is then substituted into the candidate
 * before the equality check, so no other difference can hide behind a rewrite.
 * The CLI (compare-catalog.mjs) and tests/discovery.rs use this same rule.
 */
export function applyDeclaredRewrites({ baseline, candidate, profile = "hand" }) {
  const issues = [];
  const applied = [];
  if (profile !== "hand") return { tools: candidate.tools, issues, applied };
  const floorByName = new Map(baseline.tools.map((tool) => [tool.name, tool]));
  const tools = (candidate.tools ?? []).map((tool) => ({ ...tool }));
  const byName = new Map(tools.map((tool) => [tool.name, tool]));
  for (const rewrite of DECLARED_ADDITIONS.metadata.rewrites ?? []) {
    const { tool: name, schema, path } = rewrite;
    const label = `rewrite ${name} ${schema}.${path}`;
    const floorTool = floorByName.get(name);
    const published = byName.get(name);
    if (!floorTool) { issues.push(`${label}: tool is not in the floor`); continue; }
    if (!published) { issues.push(`${label}: tool is absent from the published body`); continue; }
    const floorValue = valueAt(floorTool[schema], path);
    const publishedValue = valueAt(published[schema], path);
    if (floorValue === REWRITE_ABSENT) { issues.push(`${label}: path is absent from the floor`); continue; }
    if (publishedValue === REWRITE_ABSENT) { issues.push(`${label}: path is absent from the published body`); continue; }
    if (deepEqual(floorValue, publishedValue)) {
      issues.push(`${label}: identical to the pin: a stale declaration`);
      continue;
    }
    published[schema] = withValueAt(published[schema], path, floorValue);
    applied.push(rewrite);
  }
  return { tools, issues, applied };
}

export function compareCatalogs({ baseline, candidate, profile = "hand" }) {
  const rewrites = applyDeclaredRewrites({ baseline, candidate, profile });
  const base = indexTools(baseline.tools);
  const cand = indexTools(rewrites.tools);
  const report = {
    profile,
    strictMetadata: true,
    ok: true,
    counts: { baseline: baseline.tools.length, candidate: candidate.tools.length, compared: 0 },
    duplicateNames: { baseline: base.duplicates, candidate: cand.duplicates },
    missing: [],
    extra: [],
    schemaMismatches: [],
    declaredAdditions: [],
    declaredMissing: [],
    metadataDrift: [],
    rewrites: rewrites.applied,
    rewriteIssues: rewrites.issues,
    warnings: [],
  };

  const expected = new Map(); // candidate name -> baseline tool + expected legacy name
  for (const tool of baseline.tools) {
    const name = profile === "hand" ? handName(tool.domain, tool.legacyName ?? tool.name) : tool.name;
    expected.set(name, tool);
  }

  for (const [name, baseTool] of expected) {
    const candTool = cand.index.get(name);
    if (!candTool) {
      report.missing.push(name);
      continue;
    }
    report.counts.compared += 1;
    if (profile === "hand") {
      const split = splitHandName(name);
      const legacyName = baseTool.legacyName ?? baseTool.name;
      if (!split || split.legacyName !== legacyName || split.domain !== baseTool.domain) {
        report.schemaMismatches.push({
          tool: name,
          kind: "identity",
          expected: `${baseTool.domain}/${legacyName}`,
          actual: split ? `${split.domain}/${split.legacyName}` : "unprefixed",
          diffs: [{ path: "name", left: name, right: candTool.name }],
        });
      }
    }
    for (const key of ["inputSchema", "outputSchema", "annotations"]) {
      const declared = declaredAdditionsFor(name, key, profile);
      if (declared.length === 0) {
        if (!deepEqual(baseTool[key], candTool[key])) {
          report.schemaMismatches.push({ tool: name, kind: key, diffs: diffOf(baseTool[key], candTool[key]) });
        }
        continue;
      }
      const absent = declared.filter((path) => !hasDeclaredPath(candTool[key], path));
      if (absent.length) report.declaredMissing.push({ tool: name, kind: key, paths: absent });
      const stripped = withoutDeclaredPaths(candTool[key], declared);
      if (!deepEqual(baseTool[key], stripped)) {
        report.schemaMismatches.push({ tool: name, kind: key, diffs: diffOf(baseTool[key], stripped) });
      } else if (absent.length === 0) {
        report.declaredAdditions.push({ tool: name, kind: key, paths: declared });
      }
    }
    if (!deepEqual(baseTool.title, candTool.title)) {
      report.metadataDrift.push({ tool: name, kind: "title", baseline: brief(baseTool.title), candidate: brief(candTool.title) });
    }
    if (declaredMetadataFor(name, "description", profile)) {
      if (deepEqual(baseTool.description, candTool.description)) {
        report.declaredMissing.push({ tool: name, kind: "metadata.description", paths: ["description"] });
      } else {
        report.declaredAdditions.push({ tool: name, kind: "metadata.description", paths: ["description"] });
      }
    } else if (!deepEqual(baseTool.description, candTool.description)) {
      report.metadataDrift.push({ tool: name, kind: "description", baseline: brief(baseTool.description), candidate: brief(candTool.description) });
    }
  }

  for (const name of cand.index.keys()) {
    if (!expected.has(name)) report.extra.push(name);
  }

  if (report.duplicateNames.candidate.length) {
    report.warnings.push(`candidate repeats tool names: ${report.duplicateNames.candidate.join(", ")}`);
  }
  report.ok = report.missing.length === 0
    && (profile === "hand" || report.extra.length === 0)
    && report.schemaMismatches.length === 0
    && report.declaredMissing.length === 0
    && report.metadataDrift.length === 0
    && report.duplicateNames.candidate.length === 0
    && rewrites.issues.length === 0;
  return report;
}

function diffOf(left, right) {
  return diffPaths(left ?? null, right ?? null);
}

function brief(value) {
  if (value === undefined) return "<absent>";
  const text = typeof value === "string" ? value : JSON.stringify(value);
  return text.length > 120 ? `${text.slice(0, 117)}...` : text;
}
