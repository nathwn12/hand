# Advisory environment suites

The `ci` workflow runs a `continue-on-error` job named `env-suites` that
exercises live browser and desktop behaviour. Its result is reported but never
blocks a pull request; the required checks are `static` and `test`.

## Why the clipboard case was permanently red

`tests/desktop_matrix.rs` drives a real fixture window and reads the system
clipboard. A headless Windows runner has no interactive session and therefore
no clipboard owner: `clipboard_get` returns empty text even when the fixture
copied the whole selection. That is a property of the runner, not of the
capture or clipboard path. Asserting clipboard round-trip in CI left a
permanent red X on every pull request.

`copy_reads_the_selection` is now a named skip unless
`HAND_LIVE_CLIPBOARD=1` is set. Its assertion is unchanged: the empty-read
diagnostic and the exact-text equality still run and still fail on a real
desktop if the clipboard path is broken. The skip prints its reason on every
run and is not an ignored test, so no check is turned into "always pass".

## What remains unverified in CI

The clipboard round trip needs an interactive Windows desktop and is therefore
unverified in CI by design. Run it with `HAND_LIVE_CLIPBOARD=1` on a real
desktop before changing clipboard or selection code. This document is the
tracking note for that named skip.
