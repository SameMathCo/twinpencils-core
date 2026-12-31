# @samemathco/twinpencils-core

Deterministic financial calculation kernel compiled from `twinpencils-core` (Rust) into a zero-dependency WebAssembly module (~4.7 MiB raw WASM / ~1,145 KiB gzipped) with TypeScript declarations. Verified in **Node.js 20, 22, and 24** (ESM + CommonJS `require()` on Node 22.12+/24+, main thread and worker threads, Linux & Windows CI + macOS ARM64) and **Chrome** (main thread and module Web Workers). Targets standard ESM + WebAssembly hosts (**Node.js 20+**, modern browsers, Web Workers, and custom `initSync(WebAssembly.Module)` loaders); **Deno, Bun, and Cloudflare Workers are currently unverified**.

## Capabilities (`v0.29.0`)

- **Exact integer/rational schedules (`fixed-monthly.v1`)**: `calculateFixedMonthly`, `calculateLoanSchedule` (with optional sub-bp `annualRatePct`)
- **Fail-closed transaction-log validation (`transaction-log.v1` -> `validation-result.v1`)**: `validateTransactionLog`
- **Portfolio & receipt variance verification + forensic root-cause explanation**: `verifyLoan`, `verifyPortfolio` (accepting either simplified `Loan` or full `ServicingLoanInput` via `{ servicingLoan, posted }`, supporting `AMORTIZED`, `DAILY_SIMPLE_INTEREST`, `MONTHLY_ON_BALANCE`, `toleranceCents`, optional `annualRatePct`, 0-payment loans, per-loan JSON error isolation with field paths in `errors[]`), `explainLoanDifferences`, `explainPortfolioDifferences` (collecting all matching `DAY_COUNT`/`ROUNDING_MODE` causes, `PAYMENT_DATE` `±31d`, `RATE_CHANGE_DATE`, `WRONG_RATE`, `RATE_CHANGE_MISSED`, `BOTH_ENDPOINTS_INCLUSIVE`, `DUPLICATE_PAYMENT`, `INTEREST_CAPITALIZED`, `SPLIT_REVERSED`, `FEE_SKIPPED`, `INPUT_LIMITATION`)
- **7 day-count conventions & payoff quotes**: `compareCalendars`, `checkCalendarAdditivity`, `calculatePayoffQuote` (all supporting optional sub-bp `annualRatePct`; `ACTUAL_ACTUAL`, `ACTUAL_ACTUAL_ICMA`, `ACTUAL_360`, `ACTUAL_365`, `THIRTY_360` with due-day-aware Feb-EOM for monthly/semi-monthly, `THIRTY_360_US` [30/360 SIA with Feb-EOM], `THIRTY_ACTUAL` [library-defined])
- **12 rounding modes, 4 residue policies & rounding forensics**: `compareRoundingModes`, `simulateRoundingLifecycle`, `inferRoundingPolicy` (with optional `annualRatePct` and optional 6th arg `contractPaymentCents`; note `ROUND_TO_EVEN` is not banker's rounding — use `ROUND_HALF_EVEN`)
- **Payment timing, cutoffs, Federal Reserve vs OPM / custom holidays & timing forensics**: `evaluatePaymentTiming`, `inferPaymentTiming` (supporting all 7 day-count conventions, `holidayCalendar: 'FEDERAL_RESERVE' | 'FEDERAL_OFFICE_OPM'`, and `annualRatePct`)
- **Daily Simple Interest (DSI) replay & 3-view re-amortization**: `replayDsiLoan`, `evaluateDsiThreeView` (with `interestRoundingRule: 'PER_PAYMENT' | 'WITHIN_BILLING_PERIOD' | 'KEEP_FRACTION'`, `dueDay`, `openingUnpaidInterestCents`, `principalOnly`, `annualRatePct`)
- **Fee ledger replay, anti-pyramiding & retroactive phantom-interest audit (`fee-ledger.v1`)**: `replayFeeLedger`, `compareFeeLedger`, `BUILT_IN_FEE_CATALOG`, `mergeFeeRules`
- **Full loan servicing, hardship modifications, monthly rollforwards, multi-owner splits, side-by-side method comparison, daily payoff letters, batch portfolios + Reg Z Appendix J TILA APR + runtime 7-invariant self-consistency checks (`proof-certificate.v1`)**:
  - `evaluateServicingLoan`: supports `AMORTIZED` (preserving real `remainingPrincipalCents` + separate `summary.unearnedInterestPaidCents`), `DAILY_SIMPLE_INTEREST`, and `MONTHLY_ON_BALANCE` (optional `regularPaymentsCountFrom: 'RECEIVED' | 'DUE_DATE'` Fannie/Freddie note rule `#178`, TILA matching bills to the cent, frequency-aware default `earlyPaymentWindowDays` — `15` monthly / `7` semi-monthly & biweekly / `3` weekly — `partialMonths: 'WHOLE' | 'BY_DAYS' | { periodLength?, extraPrincipal? }` + per-deposit `extraPrincipalRule`, `creditUnusedDaysOnPayoff`, mid-month `MODIFY` by-days / `FREQUENCY` full-month `#170`), `delinquencyThresholdCents` (default `0`, off), mid-period `interestAdjustmentCreditToPrincipal` principal reduction across all 3 models, per-term-fee inside-payment `scheduledPrincipalCents` conservation, up to 40-year payment schedules (`480` monthly / `960` semi-monthly / `1,040` biweekly / `2,080` weekly), `firstDueDate`, `dueDay`, semi-monthly `dueDays: [d1, d2]`, real-date level-payment solver + `contractPaymentCents`, sub-bp `annualRatePct` (also on `bill.annualRatePct`), dynamic IO bills + `recalculateAfterInterestOnly`, dated `fees` + automatic `lateFeeRule` (`report.lateFees[]`, anti-pyramiding), dated `interestAdjustments`, 14 order-independent same-day-combining `changes` (`SKIP`, `DUE_DATE` + `dueDay`, `PAYMENT`, `RATE` + `firstDueDate`/`until`, `TERM` + `firstDueDate`, `FREQUENCY`, `ACCRUAL_SUSPEND`/`ACCRUAL_RESUME`, `FORGIVE`, `RE_AGE`, `ADD_TO_PRINCIPAL`, `SET_ASIDE`, `MODIFY` + `report.modifications[]` isolated from pre-`effectiveDate` bills `#174`, `CANCEL`; money-moving changes stay effective before refunds while rebuilds wait `#171`), `0¢`-drift `opening` + `closingSnapshot` (incl. `interestOnlyPeriodsLeft`, `dueDays`, `setAsideCents`, `nextBillDeferredInterestCents`, `atEndDeferredInterestCents`, `currentPeriodAnnualRatePct`, `currentPeriodUnpaidInterestCents`, `prepaidFuturePeriods[]`, idempotent `pendingChanges[]` `#169`, `openBilledPrincipalCents` `#178`), `returnEnteredDate`/`waiveEnteredDate`, `warnings[]` (incl. `FIRST_DUE_DATE_IGNORED`, `POST_PAYOFF_INTEREST_CREDIT`), post-payoff per-term fee dropping / `preBillDays` payoff-quote consistency / MOB & `AMORTIZED` post-payoff reopening (#135), exact mid-period balance-change splitting (#136), unconditional open-bills-to-payoff alignment incl. future `perTermFees` & `customWaterfall` (#138), `include` section projection, and projected payoff summary (`currentPaymentCents`, `projectedPayoffDate`, `projectedFinalPaymentCents`, `projectedRemainingPayments`)
  - `compareInterestMethods(input)`: side-by-side comparison of any two billing models / conventions / rounding modes on the same loan & payment stream with optional `closeOn` payoff settlement
  - `generatePayoffSchedule(input, fromDate, throughDate)`: exact day-by-day payoff letter schedule
  - `evaluateServicingPortfolio(inputs, options?)`: per-loan JSON error-isolated batch servicing evaluation with `include` projection and aggregate `totals`
  - `monthEndTotals(input)` / `monthEndPortfolioTotals(input)`: telescoping monthly principal/interest/fee rollforwards (`opening + corrections + activity == closing`)
  - `splitBetweenOwners(input)`: multi-investor cash-flow splits with date-ranged transfers, balance-day servicing-fee carryover, `servicingFeeConvention`, `lateFeesTo: 'OWNERS' | 'SERVICER'` (`servicerFeesCents`, `totalServicerFeesCents`), and exact reversal symmetry
  - `findModificationTerms(input)`: exact-engine hardship term solver finding rate cut / term extension / set-aside to hit `targetPaymentCents` (`reachedTarget === (achievedPaymentCents <= targetPaymentCents)`)
  - `certifyServicingLoan(input)`: 7 live runtime self-consistency invariants (`consistencyScope: 'SELF_CONSISTENT_RUNTIME_INVARIANTS'`, `warningCount`, `skippedChecks`)

## Quick Start (ESM)

```js
import {
  init,
  calculateFixedMonthly,
  calculatePayoffQuote,
  evaluateServicingLoan,
  explainLoanDifferences,
  certifyServicingLoan,
} from '@samemathco/twinpencils-core';

// Required in browsers, Web Workers, and Node < 20.16; auto-initialized synchronously when process.getBuiltinModule is available (Node 20.16+ / 22+ / 24+)
await init();

const schedule = calculateFixedMonthly({
  version: 'fixed-monthly.v1',
  currency: 'USD',
  dayCount: '30E/360',
  rounding: 'HALF_EVEN',
  startDate: '2024-01-01',
  principalCents: 100_000, // $1,000.00
  annualRateBps: 1200,     // 12.00%
  termMonths: 3,
});

const payoff = calculatePayoffQuote(
  3_660_000,
  1000,
  '2024-01-01',
  '2024-02-01',
  'ACTUAL_ACTUAL',
  'ROUND_HALF_EVEN',
  2500,
);

// Flexible amortization (MONTHLY_ON_BALANCE) + independent 7-invariant verification
const loan = {
  id: 'FLEX-1',
  name: 'Flexible Amortization Loan',
  startDate: '2026-01-15',
  snapshotDate: '2026-05-15',
  principalCents: 1_000_000,
  annualRateBps: 1200,
  termMonths: 24,
  contractPaymentCents: 47_073,
  billingModel: 'MONTHLY_ON_BALANCE',
  earlyPaymentWindowDays: 15,
  allocationStrategy: 'FIFO',
  convention: 'ACTUAL_ACTUAL_ICMA',
  roundingMode: 'ROUND_HALF_UP',
  deposits: [
    { id: 'P1', effectiveDate: '2026-02-15', amountCents: 47_073 },
    { id: 'P2', effectiveDate: '2026-04-20', amountCents: 94_146 },
    { id: 'P3', effectiveDate: '2026-05-15', amountCents: 47_073 },
  ],
};
const servicing = evaluateServicingLoan(loan);
const cert = certifyServicingLoan(loan); // cert.status === 'CERTIFIED'
```

## Units, Bounds & Precision Rules

- **Money & `$1T` cap (`MAX_MONETARY_CENTS`):** Integer cents (`i64` in Rust; bounded to `<= 100_000_000_000_000` = `$1,000,000,000,000.00` on general calculators, with narrower contract caps on `fixed-monthly.v1`, `transaction-log.v1`, and `fee-ledger.v1`), except `verifyLoan`/`verifyPortfolio`/`explainLoanDifferences`/`explainPortfolioDifferences` which accept whole-cent USD numbers (`<= $1T` per loan/reported field) and convert strictly to integer cents internally.
- **Rates:** Integer basis points (`annualRateBps`: `1200` = `12.00%`) OR optional sub-basis-point `annualRatePct` (`11.375` = `11.375%`, exact `10^-6` rate millionths, overrides `annualRateBps`), except `verify*`/`explain*` which accept `annualInterestRate` as a fraction (`0.12` = `12%`) or `annualRatePct` as a percentage (`12` = `12%`).
- **Strict scalar validation:** All scalar WASM arguments (`principalCents`, `annualRateBps`, `unpaidFeesCents`, `observedInterestCents`, `termMonths`, `decimals`) fail closed on `NaN`, `±Infinity`, fractional floats, negative values where disallowed, and out-of-range integers (no silent `.round()` or WebIDL `ToUint32` wrap/truncation).
- **JS `2^53 - 1` precision limit & micro-cent unit consistency:** Standard `JSON.parse` rounds integers above `Number.MAX_SAFE_INTEGER` (`9,007,199,254,740,991`). All `*MicroCents` outputs (`perDiemMicroCents`, `reAmortizedPerDiemMicroCents`, `exactInterestMicroCents`, `residueMicroCents`) use true micro-cents (`1_000_000` µ¢ = `1` cent = `10^-8` USD). Scaled micro-cent outputs and extreme high-APR multi-decade totals can exceed `2^53 - 1` for multi-billion-dollar principals; use the raw `./wasm` JSON string exports with `BigInt` parsing if exact JS representation above `2^53 - 1` is required.
- **Dates:** ISO-8601 civil dates `YYYY-MM-DD` (no time/timezone) unless a timestamp field (`paymentCapturedAt`) explicitly requires RFC 3339 offset format.
- **TILA APR & non-monthly/balloon estimates:** TILA APR is solved via exact series-aware Regulation Z Appendix J `(b)(3)(iv)`, `(b)(4)(ii)`, `(b)(5)`, and `(c)(1)` twice-a-month bracketed bisection in `f64` to `0.0001%` precision (passing 15 of 21 published CFR examples through `evaluateServicingLoan`, and all 18 `(c)(1)–(c)(6)` examples in inner Rust `generate_tila_disclosure_dated`). Standard fixed-monthly schedules and all period interest/balance/allocation math use exact `i128` + internal zero-dependency arbitrary-precision integer arithmetic (`BigUint`/`Rational`).

## AI Agent Guidance & Contributing

- See bundled [`llms.txt`](./llms.txt) for concise agent-readable API rules, enums, and servicing options, plus bundled `CALCULATION_SPEC.md` (plain-text mathematical specification), `STANDARDS.md` (published source/decision-record mapping), and `CHANGELOG.md` (release notes) included in the published npm tarball.
- **How to set up a loan:** the bundled `integration/README.md` guide (in the published npm tarball, and at `docs/integration/README.md` in the repository) explains every option, change, report field and warning, with tested examples and a list from A to Z.
- Install notes for other languages (`docs/INTEGRATION_GUIDE.md`) and `docs/llms-full.txt` live at `https://github.com/SameMathCo/twinpencils-core`.
- Contributions are welcome under Apache-2.0 (Inbound = Outbound; no separate CLA); see [`CONTRIBUTING.md`](./CONTRIBUTING.md).

## License & Notices

Licensed under the **Apache License, Version 2.0** ([`LICENSE`](./LICENSE)), subject to all license terms, redistribution conditions (Section 4), trademark exclusions (Section 6), and "AS IS" warranty/liability disclaimers (Sections 7–8). Compiled WebAssembly binaries statically link permissive third-party Rust crates and the Rust standard library — see [`NOTICE`](./NOTICE) and [`THIRD_PARTY_NOTICES.md`](./THIRD_PARTY_NOTICES.md). Does not constitute legal advice or third-party financial/regulatory certification.
