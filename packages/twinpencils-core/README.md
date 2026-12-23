# @samemathco/twinpencils-core

Deterministic financial calculation kernel compiled from `twinpencils-core` (Rust) into a zero-dependency WebAssembly module (~2.0 MiB raw / ~506 kB gzipped tarball) with TypeScript declarations. Verified in **Node.js 20, 22, and 24** (ESM + CommonJS `require()` on Node 22.12+/24+, main thread and worker threads, Linux & Windows CI + macOS ARM64) and **Chrome** (main thread and module Web Workers). Targets standard ESM + WebAssembly hosts (**Node.js 20+**, modern browsers, Web Workers, and custom `initSync(WebAssembly.Module)` loaders); **Deno, Bun, and Cloudflare Workers are currently unverified**.

## Capabilities (`v0.2.3`)

- **Exact integer/rational schedules (`fixed-monthly.v1`)**: `calculateFixedMonthly`, `calculateLoanSchedule`
- **Fail-closed transaction-log validation (`transaction-log.v1` -> `validation-result.v1`)**: `validateTransactionLog`
- **Portfolio & receipt variance verification + forensic root-cause explanation**: `verifyLoan`, `verifyPortfolio` (supporting `AMORTIZED`, `DAILY_SIMPLE_INTEREST`, `MONTHLY_ON_BALANCE`, `toleranceCents`, optional `annualRatePct`, 0-payment loans, per-loan `errors[]`), `explainLoanDifferences`, `explainPortfolioDifferences` (identifying exact-to-the-cent causes: `DAY_COUNT`, `PAYMENT_DATE`, `RATE_CHANGE_DATE`, `SPLIT_REVERSED`, `FEE_SKIPPED`, `ROUNDING_MODE`, `INPUT_LIMITATION`)
- **7 day-count conventions & payoff quotes**: `compareCalendars`, `checkCalendarAdditivity`, `calculatePayoffQuote` (`ACTUAL_ACTUAL`, `ACTUAL_ACTUAL_ICMA`, `ACTUAL_360`, `ACTUAL_365`, `THIRTY_360` with due-day-aware Feb-EOM, `THIRTY_360_US`, `THIRTY_ACTUAL`)
- **12 rounding modes, 4 residue policies & rounding forensics**: `compareRoundingModes`, `simulateRoundingLifecycle`, `inferRoundingPolicy`
- **Payment timing, cutoffs, Federal Reserve vs OPM / custom holidays & timing forensics**: `evaluatePaymentTiming`, `inferPaymentTiming`
- **Daily Simple Interest (DSI) replay & 3-view re-amortization**: `replayDsiLoan` (with `interestRoundingRule: 'PER_PAYMENT' | 'WITHIN_BILLING_PERIOD'`, `dueDay`, `openingUnpaidInterestCents`, `principalOnly`, `annualRatePct`), `evaluateDsiThreeView`
- **Fee ledger replay, anti-pyramiding & retroactive phantom-interest audit (`fee-ledger.v1`)**: `replayFeeLedger`, `compareFeeLedger`, `BUILT_IN_FEE_CATALOG`, `mergeFeeRules`
- **Full loan servicing, side-by-side interest method comparison, daily payoff letters, batch portfolios + Reg Z Appendix J TILA APR + runtime 7-invariant self-consistency checks (`proof-certificate.v1`)**:
  - `evaluateServicingLoan`: supports `AMORTIZED`, `DAILY_SIMPLE_INTEREST` (`PER_PAYMENT` due-date invariant & `WITHIN_BILLING_PERIOD` on real due dates), and `MONTHLY_ON_BALANCE` (flexible amortization with loan-wide or per-deposit `earlyPaymentWindowDays` default `15`, `partialMonths: 'WHOLE' | 'BY_DAYS' | { periodLength?, extraPrincipal? }` plus per-deposit `extraPrincipalRule`, and `creditUnusedDaysOnPayoff` with `summary.unusedInterestCreditCents`), real-date payment solver + `contractPaymentCents`, sub-bp `annualRatePct`, dated `fees` (`feesCountTowardDelinquency: false` default per FTC `16 CFR § 444.4`), dated `interestAdjustments`, 10 order-independent dated `changes` (`SKIP` with distinct `NEXT_PAYMENTS`/`NEXT_BILL`/`AT_END`/`WAIVED` modes, `DUE_DATE` with optional `dueDay`, `PAYMENT`, `RATE` incl. live chronological `RECALCULATE` & SCRA `REDUCE_BY_INTEREST_SAVED` + `until`, `TERM` incl. live `RECALCULATE`, `ACCRUAL_SUSPEND` / `ACCRUAL_RESUME`, `FORGIVE` incl. charge-off freeze, `RE_AGE` with `moveMissedToEnd`, `CANCEL`), `0¢`-drift mid-life `opening` + `closingSnapshot` (incl. `remainingPrincipalCents`/`remainingInterestCents`, `scheduledPrincipalCents`, rate/suspension state, `dueDay`/ICMA anchor, past-maturity `nextDueDate: ""`, and exact DSI rational carry), `waterfallScope: 'PER_BILL' | 'ALL_DUE_BILLS'`, `earlyInstallments: 'ON_RECEIPT' | 'ON_DUE_DATE'` across all 3 models (`heldUntilDueDate` & `summary.heldEarlyPaymentsCents`), per-deposit `applyTo` / `excessTo` / `returnedDate` / `earlyPaymentWindowDays` / `extraPrincipalRule`, `smallBalanceCents` write-off, `summary.totalPastDueCents <= summary.payoffQuoteCents`, two-date `enteredDate` / `asKnownOnDate`, hand-checkable `accrualLines`, and projected payoff summary (`projectedPayoffDate`, `projectedFinalPaymentCents`, `projectedRemainingPayments`)
  - `compareInterestMethods(input)`: side-by-side comparison of any two billing models / conventions / rounding modes on the same loan & payment stream with optional `closeOn` payoff settlement
  - `generatePayoffSchedule(input, fromDate, throughDate)`: exact day-by-day payoff letter schedule
  - `evaluateServicingPortfolio(inputs)`: error-isolated batch servicing evaluation
  - `certifyServicingLoan(input)`: 7 live runtime self-consistency invariants (`consistencyScope: 'SELF_CONSISTENT_RUNTIME_INVARIANTS'`)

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
- **TILA APR & non-monthly/balloon estimates:** TILA APR is solved via exact series-aware Regulation Z Appendix J `(b)(3)(iv)` & `(b)(5)` bracketed bisection in `f64` to `0.0001%` precision (passing all 18 published CFR single-advance examples). Standard fixed-monthly schedules and all period interest/balance/allocation math use exact `i128` + internal zero-dependency arbitrary-precision integer arithmetic (`BigUint`/`Rational`).

## AI Agent Guidance & Contributing

- See bundled [`llms.txt`](./llms.txt) for concise agent-readable API rules, enums, and servicing options, plus bundled `CALCULATION_SPEC.md` (plain-text mathematical specification) and `CHANGELOG.md` (release notes) included in the published npm tarball.
- Full integration recipes (`docs/INTEGRATION_GUIDE.md`) and `docs/llms-full.txt` live at `https://github.com/SameMathCo/twinpencils-core`.
- Contributions are welcome under Apache-2.0 (Inbound = Outbound; no separate CLA); see [`CONTRIBUTING.md`](./CONTRIBUTING.md).

## License & Notices

Licensed under the **Apache License, Version 2.0** ([`LICENSE`](./LICENSE)), subject to all license terms, redistribution conditions (Section 4), trademark exclusions (Section 6), and "AS IS" warranty/liability disclaimers (Sections 7–8). Compiled WebAssembly binaries statically link permissive third-party Rust crates and the Rust standard library — see [`NOTICE`](./NOTICE) and [`THIRD_PARTY_NOTICES.md`](./THIRD_PARTY_NOTICES.md). Does not constitute legal advice or third-party financial/regulatory certification.
