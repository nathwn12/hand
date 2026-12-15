import test from "node:test";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { obscuraBundleFailures, obscuraPinFileProblems, parityRegisterProblems, releaseTagFromRef, statusConflicts, tagReleaseDecision } from "./release.mjs";

const HERE = dirname(fileURLToPath(import.meta.url));
const REPO = dirname(HERE);

const SOURCE = "a".repeat(40);
const OTHER = "b".repeat(40);

function facts(overrides = {}) {
  return {
    tag: "v1.2.3",
    version: "1.2.3",
    cargoVersion: "1.2.3",
    lockVersion: "1.2.3",
    tagCommit: SOURCE,
    head: SOURCE,
    onMain: true,
    fromTag: true,
    registry: { status: "absent", reason: "no record for hand-mcp@1.2.3" },
    ...overrides,
  };
}

test("releaseTagFromRef reads the pushed tag, otherwise the package version", () => {
  assert.equal(releaseTagFromRef("refs/tags/v0.6.5", "0.6.5"), "v0.6.5");
  assert.equal(releaseTagFromRef("refs/heads/main", "0.6.5"), "v0.6.5");
});

test("a tag push with an absent registry publishes from the pushed tag", () => {
  const tag = releaseTagFromRef("refs/tags/v0.6.5", "0.6.5");
  const decision = tagReleaseDecision(facts({ tag, version: "0.6.5", cargoVersion: "0.6.5", lockVersion: "0.6.5" }));
  assert.equal(decision.action, "publish");
  assert.equal(decision.version, "0.6.5");
  assert.equal(decision.sourceCommit, SOURCE);
});

test("tag/version mismatch refuses before any build", () => {
  const npmMismatch = tagReleaseDecision(facts({ version: "1.2.4" }));
  assert.equal(npmMismatch.action, "fail");
  assert.match(npmMismatch.reason, /npm\/package\.json/);

  const cargoMismatch = tagReleaseDecision(facts({ cargoVersion: "1.2.4" }));
  assert.equal(cargoMismatch.action, "fail");
  assert.match(cargoMismatch.reason, /Cargo\.toml/);

  const lockMismatch = tagReleaseDecision(facts({ lockVersion: "1.2.4" }));
  assert.equal(lockMismatch.action, "fail");
  assert.match(lockMismatch.reason, /Cargo\.lock/);

  const lockMissing = tagReleaseDecision(facts({ lockVersion: null }));
  assert.equal(lockMissing.action, "fail");
  assert.match(lockMissing.reason, /Cargo\.lock/);

  const malformed = tagReleaseDecision(facts({ tag: "v1.2.3-rc1" }));
  assert.equal(malformed.action, "fail");
  assert.match(malformed.reason, /vX\.Y\.Z/);
});

test("tag not on main refuses before any build", () => {
  const offMain = tagReleaseDecision(facts({ onMain: false }));
  assert.equal(offMain.action, "fail");
  assert.match(offMain.reason, /ancestor of main/);

  const missingCommit = tagReleaseDecision(facts({ tagCommit: null }));
  assert.equal(missingCommit.action, "fail");
  assert.match(missingCommit.reason, /resolvable commit/);
});

test("matching tag with absent version publishes from the tagged commit", () => {
  const decision = tagReleaseDecision(facts());
  assert.equal(decision.action, "publish");
  assert.equal(decision.version, "1.2.3");
  assert.equal(decision.sourceCommit, SOURCE);
});

test("version already published from this commit skips", () => {
  const decision = tagReleaseDecision(facts({
    registry: { status: "present", gitHead: SOURCE, version: "1.2.3" },
  }));
  assert.equal(decision.action, "skip");
  assert.equal(decision.sourceCommit, SOURCE);
});

test("a version held by another commit is refused before publish", () => {
  const decision = tagReleaseDecision(facts({
    registry: { status: "present", gitHead: OTHER, version: "1.2.3" },
  }));
  assert.equal(decision.action, "fail");
  assert.match(decision.reason, /already published/);
});

test("an unavailable registry fails closed", () => {
  const decision = tagReleaseDecision(facts({
    registry: { status: "unavailable", reason: "ENOTFOUND" },
  }));
  assert.equal(decision.action, "fail");
  assert.match(decision.reason, /registry lookup failed/);
});

test("a missing checkout identity is refused, never exempted", () => {
  const decision = tagReleaseDecision(facts({ head: "" }));
  assert.equal(decision.action, "fail", "an absent head must fail closed, not skip the identity check");
});

test("workflow_dispatch refuses a checkout that differs from the tag", () => {
  const decision = tagReleaseDecision(facts({ fromTag: false, head: OTHER }));
  assert.equal(decision.action, "fail", "the fromTag flag cannot exempt a dispatch from commit identity");
  assert.match(decision.reason, /checkout/);
});

test("workflow_dispatch on an off-main ref is refused", () => {
  const decision = tagReleaseDecision(facts({ fromTag: false, head: OTHER, tagCommit: OTHER, onMain: false }));
  assert.equal(decision.action, "fail");
  assert.match(decision.reason, /ancestor of main/);
});

test("a tag with a trailing space is refused", () => {
  const decision = tagReleaseDecision(facts({ tag: "v1.2.3 " }));
  assert.equal(decision.action, "fail");
  assert.match(decision.reason, /vX\.Y\.Z/);
});

test("a tag push whose checkout disagrees with the remote tag refuses", () => {
  const decision = tagReleaseDecision(facts({ head: OTHER }));
  assert.equal(decision.action, "fail");
  assert.match(decision.reason, /checkout/);
});


test("a tag ahead of the registry is the normal pre-publish state", () => {
  const conflicts = statusConflicts({
    version: "1.2.3",
    registry: { status: "absent", reason: "registry returned 404" },
    tag: { status: "present", commit: SOURCE },
  });
  assert.deepEqual(conflicts, []);
});

test("a published version from another commit is a conflict", () => {
  const conflicts = statusConflicts({
    version: "1.2.3",
    registry: { status: "present", gitHead: SOURCE, version: "1.2.3" },
    tag: { status: "present", commit: OTHER },
  });
  assert.equal(conflicts.length, 1);
  assert.match(conflicts[0], /disagree/);
});

test("the closed historical identity stays exempt from the tag conflict", () => {
  const pinned = { tagCommit: OTHER, sourceCommit: SOURCE };
  const conflicts = statusConflicts({
    version: "0.3.0",
    registry: { status: "present", gitHead: SOURCE },
    tag: { status: "present", commit: OTHER },
    pinned,
  });
  assert.deepEqual(conflicts, []);
});

test("a Windows command shim is refused before the launcher is spawned", () => {
  const dir = mkdtempSync(join(tmpdir(), "hand-bin-cmd-"));
  const shim = join(dir, "hand-mcp.cmd");
  writeFileSync(shim, "@echo off\r\n");
  const result = spawnSync(process.execPath, [join(HERE, "release.mjs"), "--check", "--bin", shim], {
    cwd: REPO,
    encoding: "utf8",
  });
  const out = `${result.stdout ?? ""}${result.stderr ?? ""}`;
  assert.notEqual(result.status, 0, "a .cmd shim must fail the check, not pass it");
  assert.doesNotMatch(out, /ChildProcess\.spawn|spawn EINVAL/, "a refused shim must never reach the spawn");
  assert.doesNotMatch(out, /installed artifact; build and pack skipped/, "the refusal must precede packAndVerify");
  const fails = out.split(/\r?\n/).filter((line) => line.startsWith("FAIL "));
  assert.equal(fails.length, 1, "one clear FAIL line, not a stack trace or a cascade");
  assert.match(fails[0], /^FAIL check:/);
  assert.match(fails[0], /hand\.exe/, "name the native executable beside the shim");
  assert.match(fails[0], /bin[\\/]hand-mcp\.js/, "name the packaged JS launcher");
});

test("obscuraBundleFailures names pinned files missing from the tarball", () => {
  assert.deepEqual(obscuraBundleFailures(["package/bin/hand-mcp.js"], ["obscura.exe"]), ["obscura.exe"]);
  assert.deepEqual(obscuraBundleFailures(["package/obscura.exe"], ["obscura.exe"]), []);
});

const ACCEPTED_ROW = '| `browser_drop` | drop | ACCEPTED-REDUCTION | Impact: drops refuse on Obscura. Workaround: Chromium backend. Acceptance: "I accept browser_drop is unavailable on Obscura pinned 0.2.7; file/MIME drops use the Chromium backend." Audit: tests/parity_rows.rs parity_rows_over_the_public_tools (line 135). |';

test("parityRegisterProblems counts a fully-formed ACCEPTED-REDUCTION row as resolved", () => {
  const result = parityRegisterProblems(ACCEPTED_ROW);
  assert.equal(result.accepted, 1);
  assert.equal(result.unresolved, 0);
  assert.deepEqual(result.problems, []);
});

test("parityRegisterProblems fails closed on a half-converted ACCEPTED-REDUCTION row", () => {
  for (const broken of [
    ACCEPTED_ROW.replace('Acceptance: "I accept', 'Acceptance: "we accept'),
    ACCEPTED_ROW.replace("Impact: drops refuse on Obscura. ", ""),
    ACCEPTED_ROW.replace("Workaround: Chromium backend. ", ""),
    ACCEPTED_ROW.replace("Audit: tests/parity_rows.rs parity_rows_over_the_public_tools (line 135)", "Audit: see the test file"),
  ]) {
    const result = parityRegisterProblems(broken);
    assert.equal(result.accepted, 1);
    assert.equal(result.unresolved, 1, broken);
    assert.match(result.problems[0], /incomplete/, broken);
  }
});

test("parityRegisterProblems still counts GAP-TO-IMPLEMENT rows as unresolved", () => {
  const result = parityRegisterProblems(ACCEPTED_ROW.replace("ACCEPTED-REDUCTION", "GAP-TO-IMPLEMENT"));
  assert.equal(result.accepted, 0);
  assert.equal(result.unresolved, 1);
  assert.match(result.problems[0], /GAP-TO-IMPLEMENT/);
});

test("the shipped PLAYWRIGHT-PARITY register has zero unresolved rows and eight accepted reductions", () => {
  const text = readFileSync(join(REPO, "docs", "PLAYWRIGHT-PARITY.md"), "utf8");
  const result = parityRegisterProblems(text);
  assert.deepEqual(result.problems, [], result.problems.join("; "));
  assert.equal(result.unresolved, 0);
  assert.equal(result.accepted, 8);
});

test("obscuraPinFileProblems reports size and hash drift by name", () => {
  const pins = [{ name: "obscura.exe", sha256: "a".repeat(64), size: 10 }];
  assert.deepEqual(obscuraPinFileProblems([{ name: "obscura.exe", sha256: "a".repeat(64), size: 10 }], pins), []);
  assert.match(obscuraPinFileProblems([{ name: "obscura.exe", sha256: "b".repeat(64), size: 10 }], pins)[0], /sha256/);
  assert.match(obscuraPinFileProblems([{ name: "obscura.exe", sha256: "a".repeat(64), size: 9 }], pins)[0], /size/);
  assert.match(obscuraPinFileProblems([], pins)[0], /missing/);
});
