# TwinPencils Core

Deterministic Rust financial calculation engine compiling from a single core crate (`crates/twinpencils-core`) to native Rust libraries, WebAssembly (`crates/twinpencils-wasm`), and a native CLI (`crates/twinpencils-cli`), paired with versioned JSON wire contracts, golden conformance fixtures, and runtime self-consistency invariant verification.

## Quick Documentation Map

- **[Plain-Text Calculation Specification](./docs/CALCULATION_SPEC.md)** — Exact mathematical rules behind every formula (7 day-count conventions, level-payment solvers, split-period rounding, same-day event ordering, DSI rounding, all 3 servicing billing models, `compareInterestMethods`, Reg Z Appendix J APR, verification, and forensics).
- **[Cross-Language Integration Guide](./docs/INTEGRATION_GUIDE.md)** — Copy-pasteable recipes for Rust, JS/TS (Node 20/22/24, Browser, Web Workers), `@samemathco/specs`, and `twinpencils-cli` covering all `v0.2.3` features.
- **[AI / LLM Index (`docs/llms.txt`)](./docs/llms.txt)** & **[Full Single-File LLM Reference (`docs/llms-full.txt`)](./docs/llms-full.txt)** — Complete API map, wire contracts, exact enum literals, verified runnable examples, and agent guardrails.
- **[Drop-In Agent Instructions (`docs/LLM_INSTRUCTIONS.md`)](./docs/LLM_INSTRUCTIONS.md)** — Ready for `AGENTS.md`, `CLAUDE.md`, or `.cursor/rules/`.
- **[Changelog](./CHANGELOG.md)** & **[Roadmap](./ROADMAP.md)** — Release history with before/after numeric tables and scope boundaries.

## Key Capabilities (`v0.2.3`)

- **3 Servicing Billing Models (`evaluateServicingLoan`) + Side-by-Side Comparison (`compareInterestMethods`):**
  - `AMORTIZED` (scheduled-interest with payment-date early payoff & near-payoff settlement & non-compounding excess-interest carry)
  - `DAILY_SIMPLE_INTEREST` (continuous day-count accrual across receipts, rate changes, and balance modifications; `PER_PAYMENT` due-date invariant & `WITHIN_BILLING_PERIOD` on real due dates)
  - `MONTHLY_ON_BALANCE` (flexible amortization: exact `1/12` monthly interest on real unpaid principal, loan-wide or per-deposit `earlyPaymentWindowDays`, payment-date invariance between due dates, `partialMonths: 'WHOLE' | 'BY_DAYS' | { periodLength?, extraPrincipal? }` plus per-deposit `extraPrincipalRule`, optional `creditUnusedDaysOnPayoff` with `summary.unusedInterestCreditCents`, and skipped-bill rules)
  - `compareInterestMethods`: compare any two billing models / day-count conventions / rounding modes on the same loan and payment stream with optional `closeOn` payoff settlement and payment-by-payment diffs
- **7 Day-Count Conventions (`calendar`):** `ACTUAL_ACTUAL`, `ACTUAL_ACTUAL_ICMA` (per-period anchored `k/12` whole months + period-length partial months), `ACTUAL_360`, `ACTUAL_365`, `THIRTY_360` (30E/360 with due-day-aware Feb-EOM rule), `THIRTY_360_US` (US/NASD Bond Basis with due-day-aware Feb-EOM rule), and `THIRTY_ACTUAL`.
- **12 Rounding Modes & 4 Residue Policies (`rounding`):** Exact rational rounding, lifecycle simulation, and servicer rounding-policy forensics (`inferRoundingPolicy`).
- **Full Servicing Lifecycle (`servicing`):** Exact real-due-date level-payment solver + `contractPaymentCents`, sub-basis-point rates (`annualRatePct`), dated `fees` with `feesCountTowardDelinquency: false` default (FTC `16 CFR § 444.4`), dated `interestAdjustments`, 10 order-independent dated `changes` (`SKIP` with distinct `NEXT_PAYMENTS`/`NEXT_BILL`/`AT_END`/`WAIVED` modes, `DUE_DATE` with optional `dueDay`, `PAYMENT`, `RATE` incl. live chronological `RECALCULATE` & SCRA `REDUCE_BY_INTEREST_SAVED` + `until`, `TERM` incl. live `RECALCULATE`, `ACCRUAL_SUSPEND` / `ACCRUAL_RESUME`, `FORGIVE` incl. charge-off freeze, `RE_AGE` with `moveMissedToEnd`, `CANCEL`), `0¢`-drift mid-life `opening` + `closingSnapshot` (incl. `remainingPrincipalCents`/`remainingInterestCents`, `scheduledPrincipalCents`, rate/suspension state, `dueDay`/ICMA anchor, past-maturity `nextDueDate: ""`, and exact DSI rational carry), `waterfallScope: 'PER_BILL' | 'ALL_DUE_BILLS'`, `earlyInstallments: 'ON_RECEIPT' | 'ON_DUE_DATE'` across all 3 models (`heldUntilDueDate` & `summary.heldEarlyPaymentsCents`), per-deposit `applyTo` / `excessTo` / `returnedDate` / `earlyPaymentWindowDays` / `extraPrincipalRule`, `smallBalanceCents` maturity write-off, `summary.totalPastDueCents <= summary.payoffQuoteCents`, two-date `enteredDate` / `asKnownOnDate`, hand-checkable `accrualLines`, projected payoff summary (`projectedPayoffDate`, `projectedFinalPaymentCents`, `projectedRemainingPayments`), daily payoff letters (`generatePayoffSchedule`), and error-isolated batch evaluation (`evaluateServicingPortfolio`).
- **Daily Simple Interest (`dsi`):** `replayDsiLoan` with `interestRoundingRule: 'PER_PAYMENT' | 'WITHIN_BILLING_PERIOD'`, `dueDay`, `openingUnpaidInterestCents`, `principalOnly`, and `evaluateDsiThreeView`.
- **Regulation Z Appendix J APR (`tila`):** Exact series-aware dated Appendix J unit-period APR passing all 18 published 12 CFR Part 1026 Appendix J `(c)` single-advance examples.
- **Verification & Root-Cause Forensics (`verify`):** `verifyLoan` / `verifyPortfolio` across `AMORTIZED`, `DAILY_SIMPLE_INTEREST`, and `MONTHLY_ON_BALANCE` (with `toleranceCents`, optional `annualRatePct`, 0-payment loans, per-loan `errors[]`), plus `explainLoanDifferences` / `explainPortfolioDifferences` diagnosing exact-to-the-cent causes (`DAY_COUNT`, `PAYMENT_DATE`, `RATE_CHANGE_DATE`, `SPLIT_REVERSED`, `FEE_SKIPPED`, `ROUNDING_MODE`, `INPUT_LIMITATION`).
- **Fee Ledger & Payment Timing (`fee_ledger`, `timing`):** Policy-gated fee caps, anti-pyramiding, counterfactual phantom-interest audits (`fee-ledger.v1`), Federal Reserve Bank vs OPM holiday calendars, custom holidays, and cutoff-time forensics.
- **Runtime 7-Invariant Self-Consistency (`formal_proofs`):** `certifyServicingLoan` (`proof-certificate.v1`, `consistencyScope: 'SELF_CONSISTENT_RUNTIME_INVARIANTS'`) independently reconciling bills, cash conservation, non-negative amortization, payoff/accrual, schedule/TILA conservation, rounding bounds, and calendar laws — backed by an 8-universal-rule × 3-billing-model property suite (300/300 per cell, 7,200 checks in CI).

## Repository Contents (Public Core Only)

- `crates/twinpencils-core/` — 14-module Rust math engine (`serde` + `serde_json` only; exact `i128` + `BigUint` arithmetic; 76+ unit/integration/property tests including 18 golden servicing loans, 18 published Reg Z Appendix J examples, 8 universal-rule property tests across 3 billing models, and 8 scaled property families)
- `crates/twinpencils-wasm/` — `wasm-bindgen` bindings exporting 25 deterministic JSON-boundary functions
- `crates/twinpencils-cli/` — native CLI (`conformance`, `eval-log`, `calculate`, `benchmark`)
- `packages/twinpencils-core/` — zero-dependency ESM + TypeScript npm package wrapper (`index.mjs`, `index.d.ts`, `package.json`, `llms.txt`, bundled `CALCULATION_SPEC.md` and `CHANGELOG.md`) around compiled `twinpencils-wasm` artifacts
- `packages/specs/` — zero-dependency npm specifications & conformance package manifest (`package.json`, `README.md`, `llms.txt`) staged from root `contracts/`, `products/`, `reference-data/`, and `conformance/` via `scripts/stage-npm-packages.mjs`
- `scripts/ci/`, `scripts/release/` & `ci/` — zero-dependency Node 20+ verification scripts, unified single-command release orchestrator (`scripts/release/release-all.mjs`), and isolated CI-only schema/TypeScript check manifests (excluded from published `.crate` and `.tgz` archives)
- `contracts/`, `products/fixed-installment/v1/`, `reference-data/installments/v1/`, `conformance/` — versioned JSON contracts, 51 contract conformance vectors, 18 golden servicing loans (`contracts/golden-servicing-17/v1/loans.json`), and zero-dependency Node.js conformance comparator
- `proofs/verus/` — Standalone Verus Z3 reference specification (`loan_invariants.rs`, manual/offline, not compiled against `crates/twinpencils-core` and not run in CI)
- `docs/` — Plain-text mathematical specification (`CALCULATION_SPEC.md`) and AI-readable guidance (`llms.txt`, `llms-full.txt`, `LLM_INSTRUCTIONS.md`, `INTEGRATION_GUIDE.md`)

## Build & Verify

```sh
cargo test --workspace
RUSTFLAGS="--remap-path-prefix=$HOME=/home-redacted --remap-path-prefix=$PWD=/src --remap-path-prefix=$HOME/.cargo/registry/src=/cargo-registry" \
  cargo build --release -p twinpencils-cli
./target/release/twinpencils-cli conformance
node --test conformance/comparator.test.mjs conformance/references.test.mjs conformance/schema-refs.test.mjs
node scripts/stage-npm-packages.mjs --wasm-dir /path/to/wasm-pack-pkg
```

## License & Notices

- **License:** [Apache License, Version 2.0](./LICENSE) (`SPDX: Apache-2.0`), subject to all license terms, redistribution conditions (Section 4), trademark exclusions (Section 6), and warranty/liability disclaimers (Sections 7–8).
- **Attribution & Scope:** See [`NOTICE`](./NOTICE) and [`THIRD_PARTY_NOTICES.md`](./THIRD_PARTY_NOTICES.md).
- **Contributing:** See [`CONTRIBUTING.md`](./CONTRIBUTING.md) (Apache-2.0 Inbound = Outbound; no separate CLA).
- **Important limits:** Software is provided **"AS IS"** without warranty and does not constitute legal advice or third-party financial/regulatory certification.

## Numeric Bounds & Fail-Closed Arithmetic

- **Monetary input cap (`MAX_MONETARY_CENTS`):** General calculators accept integer cents up to `100_000_000_000_000` (`$1,000,000,000,000.00` = `$1T`) and fail closed on larger, negative (where disallowed), or overflowing inputs. Strict versioned contracts (`fixed-monthly.v1`, `transaction-log.v1`, `fee-ledger.v1`) retain their narrower contract bounds.
- **Rust API safety:** Checked `i128`/`i64` arithmetic fails closed with `Err(...)` (or `POLICY_BLOCKED` for `compare_fee_ledger`) even in downstream crates built with `overflow-checks = false`; legacy non-`Result` Rust helpers panic rather than silently wrap. Prefer `try_build_fixed_monthly_schedule`, `try_level_payment_cents`, `try_interest_cents_for_interval`, and `try_dashboard_totals` for fallible calls.
- **WASM & JS precision note:** All scalar WASM numeric inputs reject `NaN`, `±Infinity`, fractional floats, and out-of-range integers (no silent WebIDL `ToUint32` wrap or `.round()` coercion). Floating-point (`f64`) is used for TILA APR solving and for estimating periodic level payments on non-monthly frequencies (`SEMI_MONTHLY`, `BI_WEEKLY`, `WEEKLY`) and balloon interest portions (which can differ by 1–3 cents only at multi-billion-dollar principals above `$10B`). In JS, standard `JSON.parse` loses integer precision above `Number.MAX_SAFE_INTEGER` (`2^53 - 1 = 9,007,199,254,740,991`); micro-cent outputs (`perDiemMicroCents`, `exactInterestMicroCents`) and extreme high-APR multi-decade totals can exceed `2^53 - 1` for very large principals (e.g. `perDiemMicroCents` above `~$3.24B` at `100,000` bps or `~$32.4B` at `10,000` bps). Use raw `./wasm` JSON + `BigInt` parsing if exact JS integers above `2^53 - 1` are needed.
