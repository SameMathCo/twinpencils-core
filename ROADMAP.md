# TwinPencils Core Roadmap & Scope Boundaries

This document tracks post-`v0.1.x` features (including items raised in [Issue #10](https://github.com/SameMathCo/twinpencils-core/issues/10) and [Issue #40](https://github.com/SameMathCo/twinpencils-core/issues/40)) and clarifies intentional `v1` scope boundaries.

## Already Shipped in `v0.1.1`
- **Dated Regulation Z Appendix J APR math** (`tila.rs`, used internally by `evaluateServicingLoan`) across `MONTHLY`, `SEMI_MONTHLY`, `BI_WEEKLY`, and `WEEKLY` schedules (and internally inside Rust `generate_tila_disclosure_dated` for quarterly, semi-annual, annual, and 4-week schedules as well).
- **Separate Federal Reserve Bank, Federal Office (OPM), and Custom holiday calendars** (`date.rs` + `customHolidays` in `timing.rs`).
- **Sub-basis-point rate precision in `verifyLoan` / `verifyPortfolio`** (`10^-9` scale, e.g., `0.07125` = `7.125%`).

## Intentional `v1` Design Boundaries (Not Bugs)
- **Frozen `v1` versioned contracts (`fixed-monthly.v1`, `transaction-log.v1`, `fee-ledger.v1`):** Term caps (`12` / `60` months) and 1st-of-month start-date rules are frozen by the published `@samemathco/specs@0.1.0` JSON Schemas and conformance suite. Broadening them requires `v2` contract versions rather than mutating `v1`. Use the general calculators (`calculateLoanSchedule`, `evaluateServicingLoan`, `replayDsiLoan`) for up to 360 periods and arbitrary civil dates.
- **No bundled IANA `tzdata` inside the zero-dependency WASM kernel:** Shipping a multi-hundred-KB timezone database conflicts with keeping `@samemathco/twinpencils-core` compact and zero-dependency. Callers should resolve local civil offsets via standard host APIs (`Intl.DateTimeFormat` / `Temporal` / OS tzdb) and pass `ledgerTzOffsetMinutes`.

## Shipped in `v0.2.0`
- **Flexible Amortization (`MONTHLY_ON_BALANCE`)** (#44): Third servicing billing model with configurable `earlyPaymentWindowDays` (default `15`), payment-date invariance between due dates, immediate extra-principal reduction, partial-month payoffs using the contract day-count convention (#37), skipped-bill rules (#34), `verifyLoan` support, and independent `ProofCertificate` reconciliation.
- **Real-Date Level-Payment Solver & `contractPaymentCents`** (#24): Exact level-payment solver over real civil due dates (including odd first periods) plus explicit `contractPaymentCents`.
- **Sub-Basis-Point Rates Across Calculators** (#40): Optional `annualRatePct` (exact `10^-6` rate millionths, e.g., `11.375%`) across `servicing`, `dsi`, and `verify`.
- **Period-Anchored `ACTUAL_ACTUAL_ICMA` & Due-Day-Aware 30/360 Feb-EOM** (#37, #42): 7th day-count convention with exact `k/12` whole months and period-length partial months, plus due-day-aware 30/360 February end-of-month math across all 31 due days in normal and leap years.
- **DSI Billing-Period Rounding & Principal-Only Payments** (#26): `interestRoundingRule: 'PER_PAYMENT' | 'WITHIN_BILLING_PERIOD'`, `dueDay`, `openingUnpaidInterestCents`, and `DsiReceipt.principalOnly`.
- **Dated Fees, Dated Interest Adjustments, Dated Changes, Mid-Life Onboarding & Payment Rules** (#23, #29–#36, #40, #41): Non-compounding excess-interest capping (#23), `convertExcessToPrincipal` / `excessTo` (#29), payment-date early payoff settlement (#30), payment-date invariance (#31), `feesCountTowardDelinquency: false` default (#32), dated `fees` with `effectiveDate`/`waivedDate` (#33), dated `interestAdjustments` + `interestAdjustmentCreditToPrincipal` (#41), 10 dated `changes` (`SKIP`, `DUE_DATE`, `PAYMENT`, `RATE` incl. SCRA `REDUCE_BY_INTEREST_SAVED` + `until`, `TERM`, `ACCRUAL_SUSPEND`/`ACCRUAL_RESUME`, `FORGIVE`, `RE_AGE`, `CANCEL`), `opening` + `closingSnapshot` (#35), `waterfallScope: ALL_DUE_BILLS`, `earlyInstallments: ON_DUE_DATE`, `returnedDate`, `applyTo`, `smallBalanceCents` (#36), two-date `enteredDate`/`asKnownOnDate`, and `accrualLines` (#40).
- **Daily-Interest & Flexible-Amortization Verification, Forensic Cause Explanation, Payoff Letters & Batch Servicing** (#25, #38, #40): `verifyLoan`/`verifyPortfolio` daily-interest, flexible-amortization & 0-payment support with per-loan `errors[]`, `explainLoanDifferences`/`explainPortfolioDifferences`, `generatePayoffSchedule`, and `evaluateServicingPortfolio`.
- **Plain-Text Spec, Published Appendix J Suite & 18 Golden Servicing Loans** (#27, #28, #39): `docs/CALCULATION_SPEC.md`, `contracts/golden-servicing-17/v1/loans.json` (**18/18** exact-cent match & `CERTIFIED`, including Loan `C1`), and **18/18** published Reg Z Appendix J examples.

## Shipped in `v0.2.2`
- **All `#47`–`#60` Correctness Fixes, `compareInterestMethods` & Universal Rule Suite:**
  - Fixed `perTermFees` early collection (#47 + certificate enforcement), dated fee double-counting (#48), near-payoff & MOB exact-quote closure (#49), forgiveness/charge-off persistence (#50), `SKIP`/`RATE RECALCULATE`/`RE_AGE` changes (#51), mid-month & paid-ahead `closingSnapshot -> opening` handoffs (#52), per-period `ACTUAL_ACTUAL_ICMA` anchors (#53), `THIRTY_360_US` 31st-rule parity (#54), `verifyLoan` MOB early-window parity (#55), MOB rate-change lookback & partial-month consistency (#56), TypeScript/WASM enum & positional-argument parity (#57), and held early payments under `ON_DUE_DATE` (#60).
  - Added `compareInterestMethods` (25th WASM export, #58), `partialMonths: 'WHOLE' | 'BY_DAYS'`, per-deposit `earlyPaymentWindowDays`, `creditUnusedDaysOnPayoff` (#56), `projectedPayoffDate` / `projectedFinalPaymentCents` / `projectedRemainingPayments` (#60), bundled `CALCULATION_SPEC.md` + `CHANGELOG.md` inside `@samemathco/twinpencils-core` (#60), and the 8-universal-rules CI suite (`tests/eight_universal_rules.rs`, 300/300 across all 3 models, #59).

## Planned for `v0.3.0`+
1. **Standalone Dated APR API:** Expose `calculateDatedApr(advances, payments, frequency)` directly in Rust, WASM, and C ABI.
2. **Versioned `v2` JSON Schemas:** Formal JSON Schemas (`servicing.v2`, `dsi.v2`) published in `@samemathco/specs`.
3. **Cross-Language C ABI (Wave 2):** Native C ABI (`twinpencils-ffi`) unlocking Python, .NET, Java, Go, PHP, Perl, and Ruby bindings.
4. **OIDC Trusted Publishing & External Reference CI:** Automated npm provenance via GitHub Actions OIDC release workflow plus optional external QuantLib/ACTUS cross-checks.
5. **Source-Observed Optional Rules (`docs/STANDARDS.md`):** Optional odd-day placement rule (`M-3`, New York before full months vs Minnesota after) and percentage-based delinquency threshold (e.g. `90%` bank policy under `65 FR 36903`; rule `L-1`). (Note: `1/30` per calendar day for `M-2` is already offered on `MONTHLY_ON_BALANCE` with `ACTUAL_360` and `partialMonths: 'BY_DAYS'`.)
