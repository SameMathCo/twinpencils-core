# TwinPencils Core

Deterministic Rust financial calculation engine compiling from a single core crate (`crates/twinpencils-core`) to native Rust libraries, WebAssembly (`crates/twinpencils-wasm`), and a native CLI (`crates/twinpencils-cli`), paired with versioned JSON wire contracts, golden conformance fixtures, and runtime self-consistency invariant verification.

## Quick Documentation Map

- **[Plain-Text Calculation Specification](./docs/CALCULATION_SPEC.md)** — Exact mathematical rules behind every formula (7 day-count conventions, level-payment solvers, split-period rounding, same-day event ordering, DSI rounding, all 3 servicing billing models, `compareInterestMethods`, Reg Z Appendix J APR, verification, and forensics).
- **[Cross-Language Integration Guide](./docs/INTEGRATION_GUIDE.md)** — Copy-pasteable recipes for Rust, JS/TS (Node 20/22/24, Browser, Web Workers), `@samemathco/specs`, and `twinpencils-cli` covering all `v0.15.0` features.
- **[AI / LLM Index (`docs/llms.txt`)](./docs/llms.txt)** & **[Full Single-File LLM Reference (`docs/llms-full.txt`)](./docs/llms-full.txt)** — Complete API map, wire contracts, exact enum literals, verified runnable examples, and agent guardrails.
- **[Drop-In Agent Instructions (`docs/LLM_INSTRUCTIONS.md`)](./docs/LLM_INSTRUCTIONS.md)** — Ready for `AGENTS.md`, `CLAUDE.md`, or `.cursor/rules/`.
- **[Changelog](./CHANGELOG.md)** & **[Roadmap](./ROADMAP.md)** — Release history with before/after numeric tables and scope boundaries.

## Key Capabilities (`v0.15.0`)

- **3 Servicing Billing Models (`evaluateServicingLoan`) + Side-by-Side Comparison (`compareInterestMethods`):**
  - `AMORTIZED` (scheduled-interest with payment-date early payoff & near-payoff settlement, real `remainingPrincipalCents` + separate `summary.unearnedInterestPaidCents` on early prepayments, and non-compounding excess-interest carry)
  - `DAILY_SIMPLE_INTEREST` (continuous day-count accrual across receipts, rate changes, and balance modifications; `PER_PAYMENT` due-date invariant & `WITHIN_BILLING_PERIOD` on real due dates)
  - `MONTHLY_ON_BALANCE` (flexible amortization: exact `1/12` monthly interest on real unpaid principal, TILA matching bills to the cent, frequency-aware default `earlyPaymentWindowDays` — `15` monthly / `7` semi-monthly & biweekly / `3` weekly — overridable loan-wide or per deposit, payment-date invariance between due dates, `partialMonths: 'WHOLE' | 'BY_DAYS' | { periodLength?, extraPrincipal? }` plus per-deposit `extraPrincipalRule`, optional `creditUnusedDaysOnPayoff` with `summary.unusedInterestCreditCents`, and skipped-bill rules)
  - `compareInterestMethods`: compare any two billing models / day-count conventions / rounding modes on the same loan and payment stream with optional `closeOn` payoff settlement and payment-by-payment diffs
- **7 Day-Count Conventions (`calendar`):** `ACTUAL_ACTUAL`, `ACTUAL_ACTUAL_ICMA` (per-period anchored `k/12` whole months + period-length partial months), `ACTUAL_360`, `ACTUAL_365`, `THIRTY_360` (30E/360 with due-day-aware Feb-EOM rule for monthly/semi-monthly schedules), `THIRTY_360_US` (US/NASD Bond Basis with due-day-aware Feb-EOM rule), and `THIRTY_ACTUAL`. Sub-basis-point `annualRatePct` supported across all calculators.
- **12 Rounding Modes & 4 Residue Policies (`rounding`):** Exact rational rounding, lifecycle simulation, and servicer rounding-policy forensics (`inferRoundingPolicy`) with optional `annualRatePct`.
- **Full Servicing Lifecycle, Hardship Modifications, Accounting Rollforwards & Owner Splits (`servicing`):**
  - Up to **40-year** payment schedules (`480` monthly, `960` semi-monthly, `1,040` biweekly, `2,080` weekly), optional `firstDueDate`, `dueDay`, and semi-monthly `dueDays: [d1, d2]` (e.g. `[15, 31]`), real-due-date level-payment solver + `contractPaymentCents`, sub-bp `annualRatePct` (also on `bill.annualRatePct`), dynamic interest-only bills + optional `recalculateAfterInterestOnly`.
  - Dated `fees` (optional `billDueDate`, #124) with `feesCountTowardDelinquency: false` default (FTC `16 CFR § 444.4`; `applyTo: ['FEES']` fills no bill gaps, #122), automatic `lateFeeRule` assessment/auditing (`report.lateFees[]`, anti-pyramiding, grace-day business-day extension, handoff past grace, returned-payment re-assessment, `maxOccurrencesPerPeriod <= 1`, #92/#124), and dated `interestAdjustments`.
  - **13 order-independent dated `changes`** combining cleanly on the same day: `SKIP`, `DUE_DATE` (with optional `dueDay`), `PAYMENT`, `RATE` (live chronological `RECALCULATE` & SCRA `REDUCE_BY_INTEREST_SAVED` + `until` + `firstDueDate`), `TERM` (live `RECALCULATE` + `firstDueDate`), `ACCRUAL_SUSPEND` / `ACCRUAL_RESUME`, `FORGIVE`, `RE_AGE` (`moveMissedToEnd`), `ADD_TO_PRINCIPAL` (capitalize unpaid interest/fees), `SET_ASIDE` (non-interest-bearing `setAsideCents` due on `LAST_BILL` or payoff), `MODIFY` (atomic loan modification + `report.modifications[]`), and `CANCEL`, plus `findModificationTerms` hardship solver.
  - `0¢`-drift mid-life `opening` + `closingSnapshot` (incl. `interestOnlyPeriodsLeft`, `dueDays`, `setAsideCents`, `nextBillDeferredInterestCents`, `atEndDeferredInterestCents`, `remainingPrincipalCents`/`remainingInterestCents`, `scheduledPrincipalCents`, rate/suspension state, `dueDay`/ICMA anchor, past-maturity `nextDueDate: ""`, and exact DSI rational carry).
  - `waterfallScope: 'PER_BILL' | 'ALL_DUE_BILLS'`, `earlyInstallments: 'ON_RECEIPT' | 'ON_DUE_DATE'` across all 3 models (`heldUntilDueDate` & `summary.heldEarlyPaymentsCents`), per-deposit `applyTo` / `excessTo` / `returnedDate` / `returnEnteredDate` / `earlyPaymentWindowDays` / `extraPrincipalRule`, `waiveEnteredDate`, `smallBalanceCents` maturity write-off, `delinquencyThresholdCents` de minimis late tolerance (default `0`, never forgives unpaid cents, `#161`), mid-period `interestAdjustmentCreditToPrincipal` principal reduction across DSI/MOB/AMORTIZED (`#161`), per-term-fee inside-payment `scheduledPrincipalCents` conservation (`#161`), two-date `enteredDate` / `asKnownOnDate`, `warnings[]` (incl. `FIRST_DUE_DATE_IGNORED` #125, `POST_PAYOFF_INTEREST_CREDIT` #135), hand-checkable `accrualLines`, projected payoff summary (`currentPaymentCents`, `projectedPayoffDate`, `projectedFinalPaymentCents`, `projectedRemainingPayments`), post-payoff fee dropping / `preBillDays` payoff-quote consistency / MOB & `AMORTIZED` post-payoff reopening (#135), mid-month balance-change splitting (#136), unconditional open-bills-to-payoff alignment incl. future `perTermFees` & `customWaterfall` (#138), daily payoff letters (`generatePayoffSchedule`), monthly telescoping rollforwards (`monthEndTotals` / `monthEndPortfolioTotals`), multi-owner participation splits (`splitBetweenOwners` with balance-day carryover, exact reversal restoration, `servicingFeeConvention`, and `lateFeesTo: 'OWNERS' | 'SERVICER'`, #121), exact-engine hardship solver (`findModificationTerms`, #120), and error-isolated batch evaluation (`evaluateServicingPortfolio` with `include` section projection & aggregate `totals`).
- **Daily Simple Interest (`dsi`):** `replayDsiLoan` with `interestRoundingRule: 'PER_PAYMENT' | 'WITHIN_BILLING_PERIOD'`, `dueDay`, `openingUnpaidInterestCents`, `principalOnly`, `annualRatePct`, and `evaluateDsiThreeView`.
- **Regulation Z Appendix J APR (`tila`):** Exact series-aware dated Appendix J unit-period APR passing all 18 published 12 CFR Part 1026 Appendix J `(c)` single-advance examples (matching `MONTHLY_ON_BALANCE` bills to the cent).
- **Verification & Root-Cause Forensics (`verify`):** `verifyLoan` / `verifyPortfolio` accepting either simplified `Loan` or full `ServicingLoanInput` (`{ servicingLoan, posted }`) across `AMORTIZED`, `DAILY_SIMPLE_INTEREST`, and `MONTHLY_ON_BALANCE` (with `toleranceCents`, optional `annualRatePct`, 0-payment loans, per-loan JSON error isolation with field paths in `errors[]`), plus `explainLoanDifferences` / `explainPortfolioDifferences` diagnosing all exact-to-the-cent causes (`DAY_COUNT`, `ROUNDING_MODE`, `PAYMENT_DATE` `±31d`, `RATE_CHANGE_DATE`, `WRONG_RATE`, `RATE_CHANGE_MISSED`, `BOTH_ENDPOINTS_INCLUSIVE`, `DUPLICATE_PAYMENT`, `INTEREST_CAPITALIZED`, `SPLIT_REVERSED`, `FEE_SKIPPED`, `INPUT_LIMITATION`).
- **Fee Ledger & Payment Timing (`fee_ledger`, `timing`):** Policy-gated fee caps, anti-pyramiding, counterfactual phantom-interest audits (`fee-ledger.v1`), all 7 day-count conventions + `holidayCalendar: 'FEDERAL_RESERVE' | 'FEDERAL_OFFICE_OPM'` + custom holidays + `annualRatePct` in `evaluatePaymentTiming` / `inferPaymentTiming`.
- **Runtime 7-Invariant Self-Consistency (`formal_proofs`):** `certifyServicingLoan` (`proof-certificate.v1`, `consistencyScope: 'SELF_CONSISTENT_RUNTIME_INVARIANTS'`, `warningCount`, `skippedChecks`) independently reconciles bills, single-deposit MOB bill-vs-trace parity (`#107`), cash conservation, non-negative amortization, payoff/accrual (incl. `AT_END` skip loans, `#117`), unconditional open-bills-to-exact-payoff replay (`#108`), rounding bounds, and calendar laws — backed by 43 golden servicing loans (`18` in `#39` + `25` in `#100`) and an 8-universal-rule × 3-billing-model property suite (300/300 per cell, 7,200 checks in CI).

## Portfolio Batching & Memory Guidance (`evaluateServicingPortfolio`)

Use `include` to omit unneeded heavy arrays (`bills`, `accrualLines`, `depositTraces`, `markdownExplanation`, `tila`) when running large portfolios in WASM (~30–60 kB per full report vs. ~1–2 kB for `include: ['SUMMARY']`):

| Portfolio Size | Recommended `include` | Suggested Chunk Size (Node / Browser WASM) | Typical Output Size / Chunk |
| --- | --- | --- | --- |
| `<= 500` loans | Default (all sections) or `['SUMMARY', 'HIGHLIGHTS', 'BILLS']` | `100`–`500` loans / call | `~3–15 MB` |
| `500–5,000` loans | `['SUMMARY', 'HIGHLIGHTS', 'WARNINGS']` | `500`–`1,000` loans / call | `~1–2 MB` |
| `5,000–100,000+` loans | `['SUMMARY']` (read `report.totals` per chunk and sum) | `1,000`–`2,500` loans / call | `~1–3 MB` |

## Repository Contents (Public Core Only)

- `crates/twinpencils-core/` — 14-module Rust math engine (`serde` + `serde_json` only; exact `i128` + word-level Knuth Algorithm D `BigUint` arithmetic; 289 workspace tests including 43 golden servicing loans across two corpora, 18 published Reg Z Appendix J examples, 12 universal-law + pairwise `ServicingChange` suites across 3 billing models, `#110`–`#118`, `#119`–`#125`, `#127`/`#128`/`#130`, `#131`/`#132`/`#134`, `#135`/`#136`/`#138`, `#139`–`#143`, `#145`, `#147`–`#150`, `#153`/`#154`, `#156`–`#161`, `#163`/`#164`/`#166`/`#167` suites, and 8 scaled property families)
- `crates/twinpencils-wasm/` — `wasm-bindgen` bindings exporting 29 deterministic JSON-boundary functions
- `crates/twinpencils-cli/` — native CLI (`conformance`, `eval-log`, `calculate`, `benchmark`)
- `packages/twinpencils-core/` — zero-dependency ESM + TypeScript npm package wrapper (`index.mjs`, `index.d.ts`, `package.json`, `llms.txt`, bundled `CALCULATION_SPEC.md` and `CHANGELOG.md`) around compiled `twinpencils-wasm` artifacts
- `packages/specs/` — zero-dependency npm specifications & conformance package manifest (`package.json`, `README.md`, `llms.txt`) staged from root `contracts/`, `products/`, `reference-data/`, and `conformance/` via `scripts/stage-npm-packages.mjs`
- `scripts/ci/`, `scripts/release/` & `ci/` — zero-dependency Node 20+ verification scripts, unified single-command release orchestrator (`scripts/release/release-all.mjs`), and isolated CI-only schema/TypeScript check manifests (excluded from published `.crate` and `.tgz` archives)
- `contracts/`, `products/fixed-installment/v1/`, `reference-data/installments/v1/`, `conformance/` — versioned JSON contracts, 51 contract conformance vectors, 43 golden servicing loans (`contracts/golden-servicing-17/v1/loans.json` + `contracts/golden-servicing-25/v1/loans.json`), and zero-dependency Node.js conformance comparator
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
