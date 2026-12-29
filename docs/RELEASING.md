# Releasing

The release CLI is [`scripts/release/release-all.mjs`](../scripts/release/release-all.mjs). This page says when a release may go out, and what to do when something is red.

## 1. Before the tag (Batching Discipline)

Do **not** cut intermediate releases for one issue at a time. Work through **all** open GitHub issues until the backlog is empty and multi-seed sweeps / law tests find zero self-discovered bugs, then ship one consolidated release.

Checklist:

- [ ] Every open GitHub issue has been triaged, fixed (or documented as won't-fix/decision needed), and included in the consolidated PR.
- [ ] Every check on the pull request is green, Clippy (`1.100.1`) and cross-OS Gate 3 (`windows-latest`, `macos-latest`) included.
- [ ] The last nightly run on `main` is green, or its failure is fixed in this PR.
- [ ] `property_scale_suite` ran at scale 10 across multiple new seeds, all families ([`QA.md`](./QA.md#4-random-loans)).
- [ ] `scripts/ci/fuzz-irregular-laws.test.mjs` ran across multiple seeds with zero failures.
- [ ] `scripts/ci/laws-on-every-event.test.mjs` ran across multiple seeds with zero failures.
- [ ] Every number that differs from the last release has a line in `CHANGELOG.md` ([`QA.md`](./QA.md#5-compare-with-the-last-release)).
- [ ] All tests in `tests/reports/` pass on the packed build: `node scripts/ci/run-reports.mjs --package dist/unpacked/npm-core`.

## 2. What stops a release

A red CI job (including Gate 3 cross-OS), a red nightly run nobody looked at, a changed number without a `CHANGELOG.md` entry, a failing reporter test, or an unresolved decision that belongs to a person ([`ARCHITECTURE.md`](./ARCHITECTURE.md#6-decisions-for-a-person)).

## 3. Execute the consolidated release

```sh
node scripts/release/release-all.mjs \
  --version X.Y.Z \
  --pr <PR> \
  --supersede <PREV> \
  --oidc-npm \
  --close-issues <IDS> \
  --notes-file <NOTES> \
  --issue-summary-file <SUMMARY> \
  --execute
```

`release-all.mjs` merges the green PR, pushes tag `vX.Y.Z`, waits for Gate 1/2/3 in `release.yml`, lets npm publish via OIDC Trusted Publishing (`--provenance`) even when crates.io OIDC is not yet configured (`continue-on-error: true` on `crates-auth`), fails if `dist.attestations` or the npm attestations API is missing (unless `--allow-local-npm-fallback` is explicitly passed), publishes crates (`twinpencils-core`, `twinpencils-wasm`, `twinpencils-cli`) in dependency order locally via `cargo publish`, verifies live registry artifacts & checksums, attaches SHA-256 checksums to GitHub Release `vX.Y.Z`, yanks/deprecates `<PREV>` when `--supersede` is set, and comments on / closes `<IDS>`.

## 4. When something is red

| What is red | What it means | What to do |
|---|---|---|
| Nightly random suite | A loan of today's seed breaks a law | Open an issue with seed, family and case. Fix before releasing |
| Nightly Kani | A proof found a counterexample, or ran out of time | Say which one, and for which harness |
| Clippy on the pull request | Toolchain mismatch vs CI `1.100.1` | Fix all `1.100.1` lints locally / on the PR branch until green |
| macOS or Windows job, "not acquired by Runner" | No runner free | `gh run rerun <ID> --failed` |
| Release run, "No Trusted Publishing config found" on crates.io | Owner hasn't linked crates.io OIDC yet | `crates-auth` uses `continue-on-error: true` so npm OIDC `--provenance` still runs; crates publish locally via `release-all.mjs` |
| Missing npm `dist.attestations` | OIDC publish did not run or Trusted Publisher misconfigured | Fix `release.yml` / npmjs.com Trusted Publisher before releasing (do not silently bypass unless `--allow-local-npm-fallback` is approved) |

## 5. Owner-only setup

- **crates.io:** optional trusted publisher for each of the three crates (`release.yml`, environment `release`).
- **npm:** trusted publisher for `@samemathco/twinpencils-core` (active with `--provenance`).
- **GitHub:** `verify-cross-os` (Gate 3) is required in `needs:` of `check-registry-state` and `publish-registries` in `.github/workflows/release.yml`.
