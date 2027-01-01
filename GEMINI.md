# Engineering & Issue-Resolution Workflow (`GEMINI.md`)

Concise standing instructions for AI agents and contributors working on `twinpencils-core`. See also [`docs/LLM_INSTRUCTIONS.md`](./docs/LLM_INSTRUCTIONS.md) (consumer integration rules) and [`CONTRIBUTING.md`](./CONTRIBUTING.md) (Apache-2.0 contributions).

## 0. Read First, and When to Ask

| You are about to | Read |
|---|---|
| change a number the library returns, or add an option | [`docs/ARCHITECTURE.md`](./docs/ARCHITECTURE.md), then the record for that rule in `docs/decisions/` |
| write a test, or look at one that fails | [`docs/QA.md`](./docs/QA.md) |
| merge, tag, publish or close an issue | [`docs/RELEASING.md`](./docs/RELEASING.md) |

**Prepare it, then stop and ask a person** when:

- a rule can be read in two ways, and neither the spec, a decision record nor a contract clause settles it
- numbers change for loans that nobody reported
- a test or a certificate check would have to be loosened or removed
- it needs an account: registries, trusted publishing, yanking, repository settings

### Repository Navigation Map

| Path | What Lives There |
|---|---|
| `crates/twinpencils-core/src/` | All financial math (zero runtime deps beyond `serde` / `serde_json`). Core modules: `servicing/` (`types.rs`, `helpers.rs`, `rate_timeline.rs`, `late_fees.rs`, `schedule_state.rs`, `setup.rs`, `engine.rs`, `engine_dsi.rs`, `engine_mob.rs`, `engine_amort.rs`, `post_loop.rs`, `handoff.rs`, `projection.rs`, `refunds_and_reopen.rs`, `analytics.rs`), `formal_proofs/` (`mod.rs`, `invariants.rs`, `payoff.rs`, `conservation.rs`, `tila_and_accrual.rs`), `closed_end.rs`, `mortgage.rs`, `revolving.rs`, `commercial.rs`, `dsi.rs`, `calendar.rs`, `date.rs`, `tila.rs`, `verify.rs`, `fee_ledger.rs`, `timing.rs`, `rounding.rs`, `bigint.rs`, `fixed_monthly.rs`, `transaction_log.rs`. |
| `crates/twinpencils-core/tests/integration/` | Consolidated Rust integration test harness (`main.rs` + 43 issue, golden, appendix, and invariant modules). |
| `crates/twinpencils-core/tests/property_scale_suite.rs` | Standalone high-scale randomized property suite (`--test property_scale_suite`). |
| `crates/twinpencils-core/tests/coverage_fuzz_suite.rs` | Seeded deterministic fuzz sweeps across closed-end, mortgage, revolving/HELOC, and commercial/MCA/ASC 842 leasing (`--test coverage_fuzz_suite`). |
| `crates/twinpencils-wasm/` | Thin JSON-over-WASM bridge (`wasm-bindgen`, 43 exports, no financial math). |
| `crates/twinpencils-cli/` | Native CLI calling `twinpencils-core` (`conformance`, `calculate`, `benchmark`). |
| `crates/twinpencils-ffi/` | Hardened C ABI (`cdylib`/`staticlib`/`rlib`, `publish = false`, ABI v1, 48 `extern "C"` symbols = 43 core APIs + 3 metadata/lifecycle + 2 pointer-ABI helpers, `include/twinpencils_ffi.h`). |
| `bindings/` | Unpublished in-repo SDKs (CI-verified in `G8`/`G9`, all 43 APIs + 30/21 fixtures): `python/`, `go/`, `java/`, `dotnet/`, `ruby/`, `php/`, `perl/`. |
| `contracts/v2/` | Non-breaking draft-07 JSON Schemas for Phase A–D APIs (`closed-end`, `mortgage`, `revolving`, `commercial`). |
| `packages/twinpencils-core/` | `@samemathco/twinpencils-core` JS/TS wrapper (`index.mjs`, `index.d.ts`, staged `wasm/`). |
| `packages/specs/` | `@samemathco/specs` (`0.1.0`, v1 schemas & golden fixtures; leave untouched unless v1 contracts change). |
| `conformance/` | Zero-dep Node conformance suites, Ajv 8 schema tests, and `conformance/standards/published-examples.test.mjs`. |
| `tests/reports/` | Verbatim reporter-supplied `node:test` regressions run by `scripts/ci/run-reports.mjs`. |
| `scripts/ci/` | CI gates (`verify-math-oracles.py`, `check-standards.mjs`, `laws-on-every-event.test.mjs`, `fuzz-irregular-laws.test.mjs`, `test-overflow-boundaries.mjs` + `overflow/`, `test-declaration-parity.mjs`, `test-binary-paths.mjs`, `test-doc-links.mjs`, `verify-apache2-candidate.mjs`, `test-js-runtime-modes.mjs`, `test-installed-bin.mjs`, `test-standalone-crates.mjs`). |
| `scripts/release/` | Unified release orchestrator (`release-all.mjs`). |
| `docs/` | `ARCHITECTURE.md`, `CALCULATION_SPEC.md`, `STANDARDS.md`, `QA.md`, `RELEASING.md`, `decisions/` (ADRs `0000`–`0016`), `INTEGRATION_GUIDE.md`, `LLM_INSTRUCTIONS.md`, `llms*.txt`. |
| `.github/workflows/` | `ci-verify.yml` (`G1`–`G9`: PR + main), `release.yml` (Release Gates 1–3 + publish), `nightly-formal.yml` (10k property suite + `laws-on-every-event` + `fuzz-irregular-laws`). |

## 1. Deep Understanding & Issue/Patch Triage (Never Trust Blindly)

- **Understand the whole ask and area first.** Read the full issue, every sibling path in the affected area, and the relevant spec/decision record before changing a single line.
- **Treat reported patches and suggested fixes as untrusted hypotheses**, never drop-in truth. A patch is only known to work on what its author tried. Find a loan it gets wrong before you adopt it.
- **Copy the reporter's test into `tests/reports/`, unchanged, and see it fail on the last release first:** `node scripts/ci/run-reports.mjs --published <LAST> --must-fail <NAME>`.
- **Audit every proposed patch for security and correctness** before adopting any part of it:
  - Integer overflow/wrap under `-C overflow-checks=off` and unchecked `i128` -> `i64` narrowing
  - `NaN`, `±Infinity`, fractional floats, negative/out-of-range inputs, and WebIDL `ToUint32` wraps
  - Panics/unwraps, non-ASCII string slicing, unbounded loops/DoS, and silent data corruption
  - Embedded host/runner paths, secrets, and `ProofCertificateV1` invariant bypasses
- **An expected number in an issue is a claim, like a patch.** Work it out from the written rule before you pin it, on a second loan too. If the rule isn't written down, write it down first (`#74`, `#325`).
- **A field that is missing and a zero are not the same.** A hand-over writes every number that the next run would otherwise have to guess, also when it is zero (`#322`, `#330`).
- **Fix the true root cause**, even when it differs from the reported symptom or contradicts the suggested patch. Reject or clarify invalid/out-of-scope requests honestly.

## 2. Design Review, Implementation Review & Gap Analysis (Mandatory)

- **Write the rule before coding:** note its authority/source, one non-trivial worked example, and which alternative readings are wrong. If it can be read in two ways, write a [decision record](./docs/decisions/0000-template.md).
- Look the rule up in `docs/STANDARDS.md` first. A new or changed rule gets its row there, with a source or a decision record, and its test, in the same pull request.
- Where the source prints an example, the test uses the source's numbers. Never change a number that comes from a source: if the library differs, that's a bug or a difference to write down.
- **Review design, implementation, and gaps explicitly before finishing.** Check sibling billing models (`DAILY_SIMPLE_INTEREST`, `MONTHLY_ON_BALANCE`, `AMORTIZED`), sibling code paths (early/on-time/late payments, projections, hand-offs, refund loops, `verify.rs`), and `formal_proofs.rs` using [`docs/ARCHITECTURE.md`](./docs/ARCHITECTURE.md#4-if-you-change-this-also-check-that).
- **Expand the solution beyond the narrow symptom asked** whenever sibling models, code paths, or invariants share the same gap.
- **One place per rule.** A dated change gets one function, called from the day loop of every model and from the refund loops. Don't copy a block to where it is also needed.
- **A pull request either changes a rule or moves code, never both.** Moving code changes no number.
- **A new change type or option gets its line in the random loans in the same pull request.** Every value gives other numbers in every model, or the input is refused.
- **A limit between two amounts (`min`, `max`, a cap) is not a rule.** Write down what the amount is made of. If a clamp/limit stays, test a loan on each side of it and one where both amounts are equal.
- **Waterfall configuration is authoritative per loan and payment type.** Respect the user-configured `customWaterfall` (or per-deposit `applyTo`) across all billing models; never hardcode an order override that ignores a configured bucket position.
- **Zero new runtime dependencies** in `crates/twinpencils-core/Cargo.toml` (`serde` + `serde_json` only).
- Maintain Rust `edition = "2021"` and `rust-version = "1.85"` (avoid post-1.85 syntax/APIs).
- Keep Rust core, `crates/twinpencils-wasm`, `packages/twinpencils-core/index.d.ts`, `formal_proofs/` (`mod.rs`, `invariants.rs`, `payoff.rs`, `conservation.rs`, `tila_and_accrual.rs`), and docs ([`CHANGELOG.md`](./CHANGELOG.md) Before/After table, [`docs/CALCULATION_SPEC.md`](./docs/CALCULATION_SPEC.md), [`docs/integration/`](./docs/integration/README.md), [`docs/INTEGRATION_GUIDE.md`](./docs/INTEGRATION_GUIDE.md), [`docs/LLM_INSTRUCTIONS.md`](./docs/LLM_INSTRUCTIONS.md), [`docs/llms.txt`](./docs/llms.txt), [`docs/llms-full.txt`](./docs/llms-full.txt), READMEs) in sync.
- **A new option, value, report field or warning gets its row in `docs/integration` in the same pull request:** what it does, when to use it, what happens without it, and an example in which it changes a number. A setting that a billing model does not use is refused or gives a warning. A question about how to use the library that comes in as an issue is a gap in these pages: fix the page too.
- Leave `packages/specs/` untouched unless v1 contracts or conformance fixtures change.

## 3. Verification & Negative/Adversarial Test Expansion

- **The example is not the rule.** Verify across all 3 billing models + day-count conventions (`THIRTY_360`, `THIRTY_360_US`, `ACTUAL_365`, `ACTUAL_360`) and expand **negative/adversarial cases**: boundaries, invalid inputs, reversed ordering, multi-event/refund/handoff combos, paid-ahead bills, and `-C overflow-checks=off`.
- **Canonical maturity date (`#245`, ADR `0016`):** Always use `bill_dates.last()` (`summary.maturityDate`) — never the last non-zero bill — for `maturedBalanceCents`, `post_maturity_interest_cents`, handoffs, and payoff stubs.
- **When changing how bills are judged one by one** (delinquency, tolerances, late fees, status, waterfalls), tests MUST cover all five edges: **the first bill**, **the last bill** (where there is no next bill), **the days after the last due date** (post-maturity), **a hand-over in between** (mid-life and post-maturity), and **a refund that reopens a bill**.
- **When a change works out a payment** (`RATE`, `TERM`, `PAYMENT`, `MODIFY`, `RE_AGE`, `ADD_TO_PRINCIPAL`), tests MUST cover what is paid on that day: **nothing**, **$0.01**, **half**, **all that is due**, **more than is due**, and **extra principal** (`applyTo: ['PRINCIPAL']`). The later bills are the same in the first four, and the certificate holds in all six.
- **Verify tests kill mutations:** check that new tests catch single-operator flips (`<` vs `<=`, `+` vs `-`, swapped guards; use `cargo mutants --in-diff` when available).
- Whenever a real bug slipped past `ProofCertificateV1`, add the **law** it broke, not a check for that one case and not a second copy of the engine's steps ([`docs/QA.md`](./docs/QA.md#6-the-certificate)). Strengthen [`crates/twinpencils-core/src/formal_proofs/`](./crates/twinpencils-core/src/formal_proofs/) (keeping `invariants.len() == 7`) and add **tamper-killer tests** proving the verifier fails closed.

Run before opening/updating a PR:

1. `RUSTFLAGS="-D warnings" cargo test --locked --workspace` + `--doc` + `--benches --no-run`, and `cargo +1.100.1 clippy --locked --workspace --all-targets -- -D warnings` (where installed; always verify CI Clippy green)
2. `TWINPENCILS_PROP_SCALE=10 cargo test --locked --workspace --release`, then `property_scale_suite` with five new seeds ([`docs/QA.md`](./docs/QA.md#4-random-loans)). Without `TWINPENCILS_PROP_SEED` it runs the same loans every time
3. `RUSTFLAGS="-C overflow-checks=off" CARGO_TARGET_DIR=target/test-no-ovf TWINPENCILS_PROP_SCALE=5 cargo test --locked --workspace --release`
4. Path-remapped `wasm-pack build`, release `twinpencils-cli conformance .`, and `node --test conformance/*.test.mjs`
5. Pack/unpack all 5 archives into `dist/` and pass all `scripts/ci/*.mjs` checks (`test-declaration-parity.mjs`, `test-binary-paths.mjs`, `test-doc-links.mjs`, `test-doc-coverage.mjs`, `test-doc-examples.mjs`, `write-declaration-comments.mjs`, `verify-apache2-candidate.mjs`, `test-overflow-boundaries.mjs`, `test-js-runtime-modes.mjs`, `test-installed-bin.mjs`, `test-standalone-crates.mjs`) plus `node scripts/release/release-all.mjs --self-test`
6. `node scripts/ci/run-reports.mjs --package dist/unpacked/npm-core` (every reporter's test passes), `node scripts/ci/check-standards.mjs`, `node scripts/ci/run-reports.mjs --package dist/unpacked/npm-core --reports conformance/standards`, `SEED=<seed> N=20 TWINPENCILS_PKG=dist/unpacked/npm-core/index.mjs node --test scripts/ci/laws-on-every-event.test.mjs`, and `SEED=<seed> N=40 TWINPENCILS_PKG=dist/unpacked/npm-core/index.mjs node --test scripts/ci/fuzz-irregular-laws.test.mjs`
7. Compare random loans (including irregular borrowers who miss bills, catch up on/before/after a change day, pay ahead, and get refunds) against the last published release (`OLD=/path/to/last/index.mjs` on both `laws-on-every-event.test.mjs` and `fuzz-irregular-laws.test.mjs`): every number that differs has a line in `CHANGELOG.md`. A change that adds an option or a new kind of change adds a line to `AGREED` in `fuzz-irregular-laws.test.mjs`.
8. Remove temporary `dist/`, `target/test-no-ovf`, and `target/standalone-check` before committing.

## 4. Batching, PR, CI & Release Discipline

- **Do NOT waste cycles on too many releases.** Work through ALL open GitHub issues until the backlog is empty AND multi-seed sweeps / law tests find zero additional self-discovered bugs before cutting a single consolidated release.
- Open ONE consolidated PR targeting `main` with `Closes #<n>` (or `Refs #<n>` when closing post-verification) for every resolved issue.
- Require **all online CI checks green** (never merge red CI), including cross-OS Gate 3 and the last nightly run. A red nightly needs an issue before releasing.
- Release via [`scripts/release/release-all.mjs`](./scripts/release/release-all.mjs):
  ```sh
  node scripts/release/release-all.mjs --version X.Y.Z --pr <PR> --supersede <PREV> --oidc-npm --close-issues <IDS> --notes-file <NOTES> --issue-summary-file <SUMMARY> --execute
  ```
- Verify live on crates.io (`X.Y.Z` live, superseded broken version yanked), npm (`X.Y.Z` latest, superseded version deprecated), and GitHub Releases; clean up temp files and feature branch.
- Re-check `gh issue list --state open` after every release and repeat only if new actionable issues arrive.
