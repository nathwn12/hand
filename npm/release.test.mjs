import test from "node:test";
import assert from "node:assert/strict";
import { tagReleaseDecision } from "./release.mjs";

const SOURCE = "a".repeat(40);
const OTHER = "b".repeat(40);

function facts(overrides = {}) {
  return {
    tag: "v1.2.3",
    version: "1.2.3",
    cargoVersion: "1.2.3",
    tagCommit: SOURCE,
    head: SOURCE,
    onMain: true,
    fromTag: true,
    registry: { status: "absent", reason: "no record for hand-mcp@1.2.3" },
    ...overrides,
  };
}

test("tag/version mismatch refuses before any build", () => {
  const npmMismatch = tagReleaseDecision(facts({ version: "1.2.4" }));
  assert.equal(npmMismatch.action, "fail");
  assert.match(npmMismatch.reason, /npm\/package\.json/);

  const cargoMismatch = tagReleaseDecision(facts({ cargoVersion: "1.2.4" }));
  assert.equal(cargoMismatch.action, "fail");
  assert.match(cargoMismatch.reason, /Cargo\.toml/);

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
