# Engineering & Issue-Resolution Workflow (`GEMINI.md`)

Concise standing instructions for AI agents and contributors working on `twinpencils-core`. See also [`docs/LLM_INSTRUCTIONS.md`](./docs/LLM_INSTRUCTIONS.md) (consumer integration rules) and [`CONTRIBUTING.md`](./CONTRIBUTING.md) (Apache-2.0 contributions).

## 1. Issue & Patch Triage (Never Trust Blindly)

- **Treat reported patches and suggested fixes as untrusted hypotheses**, never drop-in truth.
- Independently verify every claim against [`docs/CALCULATION_SPEC.md`](./docs/CALCULATION_SPEC.md), financial rules/contracts, and all 3 billing models (`DAILY_SIMPLE_INTEREST`, `MONTHLY_ON_BALANCE`, `AMORTIZED`) plus day-count conventions.
- Audit every proposed patch for **security and correctness** before adopting any part of it:
  - Integer overflow/wrap under `-C overflow-checks=off` and unchecked `i128` -> `i64` narrowing
  - `NaN`, `±Infinity`, fractional floats, negative/out-of-range inputs, and WebIDL `ToUint32` wraps
  - Panics/unwraps, non-ASCII string slicing, unbounded loops/DoS, and silent data corruption
  - Embedded host/runner paths, secrets, and `ProofCertificateV1` invariant bypasses
- **Fix the true root cause**, even when it differs from the reported symptom or contradicts the suggested patch. Reject or clarify invalid/out-of-scope requests honestly.
- **Write the rule before coding:** note its authority/source, one non-trivial worked example, and which alternative readings are wrong.
- **Test across all 3 billing models** (`DAILY_SIMPLE_INTEREST`, `MONTHLY_ON_BALANCE`, `AMORTIZED`) for every new option or rule, not just the model named in the ticket.
- **Verify tests kill mutations:** check that new tests catch single-operator flips (`<` vs `<=`, `+` vs `-`, swapped guards; use `cargo mutants --in-diff` when available).
- Whenever a real bug slipped past `ProofCertificateV1`, strengthen [`crates/twinpencils-core/src/formal_proofs.rs`](./crates/twinpencils-core/src/formal_proofs.rs) (keeping `invariants.len() == 7`) and add **tamper-killer tests** proving the verifier fails closed.

## 2. Implementation Rules

- **Zero new runtime dependencies** in `crates/twinpencils-core/Cargo.toml` (`serde` + `serde_json` only).
- Maintain Rust `edition = "2021"` and `rust-version = "1.85"` (avoid post-1.85 syntax/APIs).
- Keep Rust core, `crates/twinpencils-wasm`, `packages/twinpencils-core/index.d.ts`, `formal_proofs.rs`, and docs ([`CHANGELOG.md`](./CHANGELOG.md) Before/After table, [`docs/CALCULATION_SPEC.md`](./docs/CALCULATION_SPEC.md), [`docs/INTEGRATION_GUIDE.md`](./docs/INTEGRATION_GUIDE.md), [`docs/LLM_INSTRUCTIONS.md`](./docs/LLM_INSTRUCTIONS.md), [`docs/llms.txt`](./docs/llms.txt), [`docs/llms-full.txt`](./docs/llms-full.txt), READMEs) in sync.
- Leave `packages/specs/` untouched unless v1 contracts or conformance fixtures change.

## 3. Mandatory Local Verification (Before Every PR)

Add targeted multi-model/multi-convention regressions, randomized sweeps, live WASM checks (`scripts/ci/test-overflow-boundaries.mjs`), and tamper killers for every fix. Run before opening/updating a PR:

1. `RUSTFLAGS="-D warnings" cargo test --locked --workspace` + `--doc` + `--benches --no-run` (plus `cargo clippy --locked --workspace --all-targets -- -D warnings` where installed)
2. `TWINPENCILS_PROP_SCALE=10 cargo test --locked --workspace --release`
3. `RUSTFLAGS="-C overflow-checks=off" CARGO_TARGET_DIR=target/test-no-ovf TWINPENCILS_PROP_SCALE=5 cargo test --locked --workspace --release`
4. Path-remapped `wasm-pack build`, release `twinpencils-cli conformance .`, and `node --test conformance/*.test.mjs`
5. Pack/unpack all 5 archives into `dist/` and pass all 8 `scripts/ci/*.mjs` checks (`test-declaration-parity.mjs`, `test-binary-paths.mjs`, `test-doc-links.mjs`, `verify-apache2-candidate.mjs`, `test-overflow-boundaries.mjs`, `test-js-runtime-modes.mjs`, `test-installed-bin.mjs`, `test-standalone-crates.mjs`) plus `node scripts/release/release-all.mjs --self-test`
6. Remove temporary `dist/`, `target/test-no-ovf`, and `target/standalone-check` before committing.

## 4. PR, CI & Release Loop

- Open a PR targeting `main` with `Closes #<n>` for every resolved issue.
- Require **all online CI checks green** (never merge red CI).
- Release via [`scripts/release/release-all.mjs`](./scripts/release/release-all.mjs):
  ```sh
  node scripts/release/release-all.mjs --version X.Y.Z --pr <PR> --supersede <PREV> --oidc-npm --close-issues <IDS> --notes-file <NOTES> --issue-summary-file <SUMMARY> --execute
  ```
- Verify live on crates.io (`X.Y.Z` live, superseded broken version yanked), npm (`X.Y.Z` latest, superseded version deprecated), and GitHub Releases; clean up temp files and feature branch.
- Re-check `gh issue list --state open` after every release and repeat until zero actionable issues remain.
