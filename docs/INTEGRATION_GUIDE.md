# SameMath / TwinPencils Core — Integration Guide

> Licensed under the **Apache License, Version 2.0** (`SPDX: Apache-2.0`; subject to license conditions, `NOTICE`/`THIRD_PARTY_NOTICES.md` preservation, trademark exclusion, and "AS IS" warranty disclaimer — does not constitute legal advice or third-party financial/regulatory certification).

---

## Architecture Overview

All TwinPencils Core distributions compile from a single deterministic Rust crate (`crates/twinpencils-core`) so browser, server, worker, and batch CLI calculations stay bit-identical:

```
crates/twinpencils-core (Rust, exact i128 + BigUint, deps: serde + serde_json)
  ├── crates.io:   twinpencils-core (Wave 1 live, v0.26.0 — native Rust library)
  ├── npm:         @samemathco/twinpencils-core (Wave 1 live, v0.26.0 — via crates/twinpencils-wasm, 43 WASM/JS APIs)
  ├── npm:         @samemathco/specs (Wave 1 live, v0.1.0 — draft-07 JSON Schemas, 51 conformance vectors, 43 golden servicing loans, comparator)
  ├── crates.io:   twinpencils-cli (Wave 1 live, v0.26.0 — native binary for conformance, eval-log, calculate, benchmark)
  ├── In-repo (unpublished, CI G8/G9): crates/twinpencils-ffi (ABI v1, 48 extern "C" symbols), bindings/python (ctypes), bindings/go (cgo), bindings/java (FFM 22+), bindings/dotnet (P/Invoke net8.0), bindings/ruby (Fiddle), bindings/php (ext-ffi), bindings/perl (FFI::Platypus)
  └── Planned:     Registry publication for Waves 2–3, WASI Component (WIT), MCP server
```

---

## Rust (`twinpencils-core`)

Add `twinpencils-core` as a Cargo dependency:

```toml
[dependencies]
twinpencils-core = "0.16"
```

```rust
use twinpencils_core::calendar::{calculate_payoff_quote, DayCountConvention};
use twinpencils_core::formal_proofs::certify_servicing_loan;
use twinpencils_core::rounding::RoundingMode;
use twinpencils_core::servicing::{
    evaluate_servicing_loan, AllocationStrategy, BillingModel, ServicingDeposit, ServicingLoanInput,
};

fn main() -> Result<(), String> {
    let quote = calculate_payoff_quote(
        3_660_000,
        1000,
        "2024-01-01",
        "2024-02-01",
        DayCountConvention::ActualActual,
        RoundingMode::RoundHalfEven,
        2500,
    )?;
    assert_eq!(quote.accrued_interest_cents, 31_000);
    assert_eq!(quote.total_payoff_cents, 3_693_500);

    // Flexible amortization (MONTHLY_ON_BALANCE, #44) with independent 7-invariant verification
    let loan = ServicingLoanInput {
        id: "FLEX-001".into(),
        name: "Flexible Amortization Loan".into(),
        start_date: "2026-01-15".into(),
        snapshot_date: "2026-05-15".into(),
        principal_cents: 1_000_000,
        annual_rate_bps: 1200,
        term_months: 24,
        contract_payment_cents: Some(47_073),
        billing_model: BillingModel::MonthlyOnBalance,
        allocation_strategy: AllocationStrategy::Fifo,
        convention: DayCountConvention::ActualActualIcma,
        rounding_mode: RoundingMode::RoundHalfUp,
        early_payment_window_days: Some(15),
        deposits: vec![
            ServicingDeposit { id: "P1".into(), effective_date: "2026-02-15".into(), amount_cents: 47_073, ..Default::default() },
            ServicingDeposit { id: "P2".into(), effective_date: "2026-03-28".into(), amount_cents: 47_073, ..Default::default() },
        ],
        ..Default::default()
    };
    let report = evaluate_servicing_loan(&loan)?;
    let cert = certify_servicing_loan(&loan)?;
    assert_eq!(cert.status, "CERTIFIED");
    println!("Remaining principal: {}¢", report.summary.remaining_principal_cents);
    Ok(())
}
```

---

## JavaScript / TypeScript + WASM (`@samemathco/twinpencils-core`)

Zero runtime dependencies. Verified in **Node.js 20, 22, and 24** (ESM + CommonJS `require()` on Node 22.12+/24+, main thread and worker threads, Linux & Windows CI + macOS ARM64) and **Chrome** (main thread and module Web Workers). Targets **Node.js 20+** (`engines.node: ">=20.0.0"`) and standard WebAssembly/ESM hosts; **Deno, Bun, and Cloudflare Workers are currently unverified**.

### Browser / Web Worker / Bundler (Vite, Webpack, Rollup, esbuild)
```ts
import { init, evaluateServicingLoan, certifyServicingLoan } from '@samemathco/twinpencils-core';

// Initialize once at startup (loads bundled twinpencils_wasm_bg.wasm)
await init();

const loan = {
  id: 'LOAN-001',
  name: '12-Month Fixed Installment',
  startDate: '2025-01-01',
  snapshotDate: '2025-03-01',
  principalCents: 1_000_000,
  annualRateBps: 1200,
  termMonths: 12,
  billingModel: 'AMORTIZED' as const,
  allocationStrategy: 'FIFO' as const,
  convention: 'THIRTY_360' as const,
  roundingMode: 'ROUND_HALF_EVEN' as const,
  deposits: [{ id: 'D1', effectiveDate: '2025-02-01', amountCents: 88_849 }],
};

const report = evaluateServicingLoan(loan);
const cert = certifyServicingLoan(loan);
console.log(report.summary.remainingPrincipalCents, cert.status);
```

### Node.js (ESM & CommonJS)
```js
import { init, calculateFixedMonthly } from '@samemathco/twinpencils-core';

await init(); // Auto-reads bundled .wasm from disk in Node.js (Node 20.16+ also auto-bootstraps synchronously)

const out = calculateFixedMonthly({
  version: 'fixed-monthly.v1',
  currency: 'USD',
  dayCount: '30E/360',
  rounding: 'HALF_EVEN',
  startDate: '2024-01-01',
  principalCents: 100_000,
  annualRateBps: 1200,
  termMonths: 3,
});
console.log(out);
```

### Cloudflare Workers / Custom WASM Loading
Pass a pre-imported `WebAssembly.Module` or `Uint8Array` directly *(note: `initSync(WebAssembly.Module)` has been verified in Node.js `worker_threads`; live Cloudflare Workers / `workerd` execution is currently unverified)*:
```ts
import wasmModule from '@samemathco/twinpencils-core/wasm/twinpencils_wasm_bg.wasm';
import { initSync, calculateLoanSchedule } from '@samemathco/twinpencils-core';

initSync(wasmModule);
const schedule = calculateLoanSchedule('2025-01-01', 1_200_000, 1200, 12);
```

---

## Feature Recipes (`v0.26.0`)

### 1. Flexible Amortization (`MONTHLY_ON_BALANCE`), Early-Payment Windows & Partial-Month Payoffs
Charge exact `1/12` of the annual rate on the real unpaid balance on each due date (day-of-payment invariant between due dates), with loan-wide or per-deposit `earlyPaymentWindowDays` (default `15`; set `0` to disable early billing), `partialMonths: 'WHOLE' | 'BY_DAYS'` (default `'WHOLE'`; set `'BY_DAYS'` to prorate uneven first/last periods and mid-month rate/principal changes using the contract `convention`), and optional `creditUnusedDaysOnPayoff`:

```ts
import { init, evaluateServicingLoan, compareInterestMethods } from '@samemathco/twinpencils-core';
await init();

const report = evaluateServicingLoan({
  id: 'FLEX-1',
  name: 'Flexible Monthly-on-Balance',
  startDate: '2026-01-15',
  snapshotDate: '2026-05-15',
  principalCents: 1_000_000,
  annualRateBps: 1200,
  termMonths: 24,
  contractPaymentCents: 47_073,
  billingModel: 'MONTHLY_ON_BALANCE',
  earlyPaymentWindowDays: 15,
  partialMonths: { periodLength: 'BY_DAYS', extraPrincipal: 'WHOLE' }, // or 'WHOLE' / 'BY_DAYS'; also overridable per deposit via extraPrincipalRule
  creditUnusedDaysOnPayoff: false,     // set true to rebate unused days on early payoff (reported in summary.unusedInterestCreditCents)
  allocationStrategy: 'FIFO',
  convention: 'ACTUAL_ACTUAL_ICMA',
  roundingMode: 'ROUND_HALF_UP',
  deposits: [
    { id: 'P1', effectiveDate: '2026-02-15', amountCents: 47_073 },
    { id: 'P2', effectiveDate: '2026-04-20', amountCents: 94_146 }, // missed March + April together -> $192.58 interest
    { id: 'P3', effectiveDate: '2026-05-15', amountCents: 47_073 }, // 1% of remaining $8,880.39 -> $88.80 interest
  ],
});
// Projected payoff under scheduled future payments:
// report.summary.projectedPayoffDate, report.summary.projectedFinalPaymentCents, report.summary.projectedRemainingPayments

// Side-by-side comparison of any two interest methods on the same loan & payment stream:
const cmp = compareInterestMethods({
  loan: {
    startDate: '2026-01-15',
    principalCents: 1_000_000,
    annualRateBps: 1200,
    termMonths: 24,
    contractPaymentCents: 47_073,
  },
  deposits: [
    { id: 'P1', effectiveDate: '2026-02-10', amountCents: 47_073 },
    { id: 'P2', effectiveDate: '2026-03-20', amountCents: 47_073 },
  ],
  a: { billingModel: 'MONTHLY_ON_BALANCE', convention: 'ACTUAL_365' },
  b: { billingModel: 'DAILY_SIMPLE_INTEREST', convention: 'ACTUAL_365' },
  closeOn: '2026-06-25',
});
console.log(cmp.aTotalInterestCents, cmp.bTotalInterestCents, cmp.totalInterestDiffCents, cmp.payments);
```

### 2. Dated Fees, Interest Adjustments, Loan Changes, Mid-Life Onboarding & Two-Date Views
```ts
import { init, evaluateServicingLoan } from '@samemathco/twinpencils-core';
await init();

const report = evaluateServicingLoan({
  id: 'LIFE-1',
  name: 'Full Servicing Lifecycle',
  startDate: '2025-01-15',
  snapshotDate: '2026-04-15',
  asKnownOnDate: '2026-04-16', // exclude any event with enteredDate > 2026-04-16
  principalCents: 1_000_000,
  annualRatePct: 11.375,       // sub-basis-point precision (11.375% exact)
  termMonths: 24,
  billingModel: 'DAILY_SIMPLE_INTEREST',
  allocationStrategy: 'FIFO',
  convention: 'ACTUAL_ACTUAL_ICMA',
  roundingMode: 'ROUND_HALF_UP',
  waterfallScope: 'PER_BILL',           // AMORTIZED default; DSI/MOB default 'ALL_DUE_BILLS' and reject 'PER_BILL' (#211)
  earlyInstallments: 'ON_RECEIPT',      // or 'ON_DUE_DATE'
  feesCountTowardDelinquency: false,    // default per FTC 16 CFR § 444.4
  smallBalanceCents: 500,               // write off <= $5.00 residual at maturity
  opening: {
    asOf: '2026-01-15',
    principalCents: 600_000,
    unpaidInterestCents: 1_500,
    unpaidFeesCents: 0,
    unpaidBills: [],
    nextDueDate: '2026-02-15',
    paymentsLeft: 12,
  },
  fees: [
    { id: 'F1', effectiveDate: '2026-02-26', amountCents: 1_500, kind: 'LATE', waivedDate: null, billDueDate: '2026-02-15' },
  ],
  interestAdjustments: [
    { id: 'ADJ1', effectiveDate: '2026-03-01', amountCents: -500, reason: 'Servicer interest credit' },
  ],
  changes: [
    { type: 'SKIP', id: 'C1', effectiveDate: '2026-02-10', dueDate: '2026-02-15', interest: 'NEXT_PAYMENTS', extendTerm: true },
    { type: 'DUE_DATE', id: 'C1B', effectiveDate: '2026-02-12', dueDate: '2026-03-15', newDueDate: '2026-03-31', dueDay: 31 },
    { type: 'RATE', id: 'C2', effectiveDate: '2026-03-15', annualRateBps: 600, until: '2026-09-15', payment: 'REDUCE_BY_INTEREST_SAVED' },
  ],
  deposits: [
    { id: 'P1', effectiveDate: '2026-03-15', enteredDate: '2026-03-15', amountCents: 55_000, excessTo: 'PRINCIPAL' },
    { id: 'P2', effectiveDate: '2026-03-20', amountCents: 20_000, applyTo: ['PRINCIPAL'], extraPrincipalRule: 'BY_DAYS' },
  ],
});
// Hand-checkable stretches: report.accrualLines
// Clean 0¢-drift handoff:   report.closingSnapshot (includes nextBillDeferredInterestCents, atEndDeferredInterestCents, rate/suspension state, dueDay/ICMA anchor & exact DSI carry; past-due `opening.unpaidBills` principal is excluded from post-handoff schedule balance and `SKIP` matches `billNo`, #130)
// Early principal payoff:   `applyTo: ['PRINCIPAL']` clearing principal freezes `AMORTIZED` scheduled interest (refunding unearned future interest) and trims open bills to the exact remaining payoff across all 3 models (#127)
// Early finish with AT_END: `SKIP` (`interest: 'AT_END'`) is non-interest-bearing and paid strictly after `FEES`, interest due, `PRINCIPAL`, and `SET_ASIDE` across extra principal, `PAYMENT`, and `RATE` cuts (#128)
// Held early cash & credit: report.summary.heldEarlyPaymentsCents, report.summary.unusedInterestCreditCents
// Dated fee/adj ledgers:    report.feeLedger, report.interestAdjustments
```

### 3. Daily Payoff Letters & Batch Servicing Portfolios
```ts
import { init, generatePayoffSchedule, evaluateServicingPortfolio } from '@samemathco/twinpencils-core';
await init();

// Exact daily payoff quotes from 2026-04-01 through 2026-04-10 (no rounded per-diem drift)
const letter = generatePayoffSchedule(loanInput, '2026-04-01', '2026-04-10');

// Batch evaluation with per-loan JSON error isolation, section projection (`include`), and aggregate `totals` (#90, #103)
const batch = evaluateServicingPortfolio([loanInputA, loanInputB], { include: ['SUMMARY', 'HIGHLIGHTS', 'WARNINGS'] });
console.log(batch.succeeded, batch.failed, batch.totals, batch.items);
```

### 3b. Hardship Modifications (`ADD_TO_PRINCIPAL`, `SET_ASIDE`, `MODIFY`, `findModificationTerms`), Late-Fee Rules (`lateFeeRule`), Monthly Rollforwards (`monthEndTotals`), and Multi-Owner Splits (`splitBetweenOwners`)
```ts
import {
  init,
  evaluateServicingLoan,
  findModificationTerms,
  monthEndTotals,
  splitBetweenOwners,
} from '@samemathco/twinpencils-core';
await init();

// 1. Solve hardship terms to hit a $300/month target payment (#99)
const terms = findModificationTerms({
  loan: baseLoan,
  effectiveDate: '2026-07-20',
  firstDueDate: '2026-09-15',
  targetPaymentCents: 30_000,
  minAnnualRatePct: 6,
  maxAddedPayments: 24,
  maxSetAsideCents: 400_000,
  unpaidInterest: 'ADD_TO_PRINCIPAL',
  pastDueBills: 'CLEAR',
});
// Apply terms.proposedChange directly inside loan.changes[]!
const modified = evaluateServicingLoan({
  ...baseLoan,
  snapshotDate: '2026-09-20',
  lateFeeRule: {
    graceDays: 10,
    extendGraceToBusinessDay: true,
    calculation: { mode: 'PERCENT_OF_INSTALLMENT', ratePct: 5, minCents: 1500, maxCents: 5000 },
    antiPyramiding: true,
    applyToLoan: true,
  },
  changes: [terms.proposedChange],
});
console.log(modified.modifications, modified.lateFees, modified.summary.setAsideCents);

// 2. Telescoping monthly accounting rollforward (#89)
const roll = monthEndTotals({ loan: baseLoan, from: '2026-01-31', through: '2026-07-31' });
// roll.principal.openingCents + roll.principal.corrections.netChangeCents + roll.principal.activity.netChangeCents === roll.principal.closingCents

// 3. Multi-owner / investor participation split with servicing-fee strip (#94, #121)
const split = splitBetweenOwners({
  report: modified,
  owners: [
    { id: 'INVESTOR_A', shareBps: 7000 },
    { id: 'INVESTOR_B', shareBps: 3000 },
  ],
  servicingFeeAnnualBps: 25,
  servicingFeeConvention: 'THIRTY_360', // optional: 1/12 monthly strip (default real-day ACTUAL_365)
  lateFeesTo: 'SERVICER',               // optional: 'OWNERS' (default) or 'SERVICER'
});
console.log(split.totalServicingFeeCents, split.totalServicerFeesCents, split.ownerTotals);
```

### 3c. Hardship Payment Deferral Recipe (`SET_ASIDE` + `RE_AGE` with `moveMissedToEnd: false`) & Per-Term Fee Classification (`#139`, `#145`)
Defer a missed installment to maturity without shifting remaining bill amounts, and explicitly classify `perTermFees` for TILA finance-charge inclusion and anti-pyramiding:

```ts
import { init, evaluateServicingLoan, certifyServicingLoan } from '@samemathco/twinpencils-core';
await init();

// 1. Payment deferral: set aside the missed bill's principal & interest + RE_AGE with moveMissedToEnd: false
//    (default of moveMissedToEnd is true). On the missed bill's due date (2026-03-01), all 3 models keep later
//    bills at $888.49, set the final bill to $1,776.96, leave payoffQuoteCents unchanged, and pass CERTIFIED.
const pre = evaluateServicingLoan(baseLoan);
const missed = pre.bills[1];
const deferredLoan = {
  ...baseLoan,
  changes: [
    {
      id: 'defer_sa',
      type: 'SET_ASIDE',
      effectiveDate: missed.dueDate,
      principalCents: missed.scheduledPrincipalCents,
      interestCents: missed.scheduledInterestCents,
    },
    {
      id: 'defer_ra',
      type: 'RE_AGE',
      effectiveDate: missed.dueDate,
      moveMissedToEnd: false,
    },
  ],
};
const deferredReport = evaluateServicingLoan(deferredLoan);
const deferredCert = certifyServicingLoan(deferredLoan); // status === 'CERTIFIED'

// 2. Explicit perTermFees classification (#139, #145 Missing #1) — suppresses PER_TERM_FEE_FINANCE_CHARGE_ASSUMED
const withServiceFees = evaluateServicingLoan({
  ...baseLoan,
  feesCountTowardDelinquency: true,
  perTermFees: Array.from({ length: 12 }, (_, i) => ({
    period: i + 1,
    feeCents: 2500,
    label: 'Monthly service charge',
    financeCharge: true, // included in TILA APR / financeChargeCents / paymentSchedule[].feesCents
    kind: 'OTHER',       // avoids label substring checks ('LATE' excluded from TILA & anti-pyramiding)
  })),
});
// Warning codes added in v0.10.0+: PER_TERM_FEE_FINANCE_CHARGE_ASSUMED, RATE_CLAMPED_TO_FLOOR,
// RATE_CLAMPED_TO_CAP, OPENING_RATE_OVERRIDES_CONTRACT_RATE, PER_TERM_FEES_NOT_CARRIED_AFTER_AGREEMENT (#196).
// v0.16.0 highlights (#209–#211):
// - #209: Single-payment TILA APR follows Appendix J (b)(4)(ii)/(b)(5)(v)-(vii); ProofCertificateV1 verifies PV equation independently (±0.01%).
// - #210: THIRTY_360_US servicing counts month-end due dates on day 30 (360-day year; see ADR 0006). Standalone days_between_convention stays pure US.
// - #211: waterfallScope defaults by model and rejects PER_BILL on DSI/MOB; MOB multi-bill earlyPaymentWindowDays;
//         MOB split whole-period day share (ADR 0007); plannedAtOrigination on paymentOverrides & rateOverrides.

// v0.15.1 highlights (#189–#196):
// - Skipped bills assess $0 `perTermFees` across all 3 models; `MODIFY`/`FREQUENCY` replacing future bills with
//   `perTermFees` emit `PER_TERM_FEES_NOT_CARRIED_AFTER_AGREEMENT` (use dated `fees` if ongoing fees continue).
// - Same-day change + `MODIFY`/`FREQUENCY`: changes dated `<=` the agreement apply to the pre-agreement state;
//   changes strictly `>` apply chronologically to the new schedule (#191).
// - `SKIP` with `WAIVED` on an already paid-ahead bill emits `SKIP_ALREADY_PAID` (use `interestAdjustments` or a
//   refund to credit already-paid interest).
// - `AMORTIZED` extra principal stays scoped to rebuilt bills only; `opening.paidAheadCents` reconciles cleanly
//   across `MODIFY`/`FREQUENCY`/`FORGIVE`; `INV_PAYOFF_CONSERVATION` accounts for fee-trimmed principal; reopened
//   post-payoff bills trim fee-displaced `scheduledPrincipalCents`.
// v0.15.0 fixes & features (#163, #164, #166–#172, #174–#187, PR #173):
// - Handing a loan over (`closingSnapshot` -> `opening`, #187):
//     const s = first.closingSnapshot; // evaluated on `day`
//     const { interestOnlyPeriods, ...rest } = loan;
//     const second = {
//       ...rest,
//       startDate: day,
//       opening: s,
//       principalCents: s.principalCents,
//       termMonths: s.paymentsLeft,
//       contractPaymentCents: s.regularPaymentCents,
//       paymentFrequency: s.paymentFrequency, // also applied automatically from `opening.paymentFrequency`
//       // Preserve `s.withoutLateFees` unchanged when `lateFeeRule.antiPyramiding` is enabled (#293).
//       // Under `opening`, both `paymentOverrides[].period` and `dueDateOverrides[].period` are 1-based from `opening.nextDueDate` (#298.13).
//       // Filter deposits, changes, fees, interestAdjustments, balanceModifications strictly `> day`.
//     };
// - Complete mid-month handoffs (#168, #187): `closingSnapshot` / `opening` now also carry
//   `currentPeriodAnnualRatePct`, `currentPeriodUnpaidInterestCents`, `prepaidFuturePeriods[]`,
//   `openBilledPrincipalCents` (for MOB `DUE_DATE` rule), `currentPeriodPaymentFrequency`, and
//   `paymentFrequency`, plus `currentPeriodSplitDate` / `currentPeriodPreSplitInterestCents`,
//   `currentPeriodSplitDeltas` (#319 Point 3), and `unpaidBills[].chargedLateFeeCents` (#319 Point 2) for
//   forced by-days bills after mid-month `MODIFY`.
// - Pending future agreements (#169, #193, #195): `opening.pendingChanges` carries changes agreed `<= snapshot`
//   whose effect falls after `snapshot` (`SKIP`, `TERM`, `PAYMENT`, `RATE` `RECALCULATE` w/ future `firstDueDate`,
//   active temporary `RATE` w/ `until > snapshot`, deferred permanent `RATE`, and `DUE_DATE` for bills after
//   `nextDueDate`) with idempotent deduplication when re-supplied in `changes`.
// - Advances without `contractPaymentCents` (#194): recalculated payments exclude IO and already-agreed skipped bills,
//   persist across later changes and `closingSnapshot.regularPaymentCents`, and count each advance once in
//   `closingSnapshot.scheduledPrincipalCents`.
// - Mid-month `MODIFY` & `FREQUENCY` (#170), money-moving changes before refunds across all 3 models (#171,
//   incl. `AMORTIZED` `forgiveRemaining: true` deferred past cash refunds), extra payments after interest credit
//   (#172), future `MODIFY` isolation (#174), `FORGIVE`/`SET_ASIDE` after paying ahead (#175), late bill before
//   small last bill with `feesCountTowardDelinquency` (#179).
// - `MONTHLY_ON_BALANCE` `regularPaymentsCountFrom: 'RECEIVED' | 'DUE_DATE'` (#178, Fannie/Freddie note rule;
//   rejected fail-closed on `DAILY_SIMPLE_INTEREST` and `AMORTIZED` in both `evaluateServicingLoan` and `verifyLoan`).
// - Repo docs & verification (#176, #177, PR #173): `docs/ARCHITECTURE.md`, `docs/QA.md`, `docs/RELEASING.md`,
//   ADRs `docs/decisions/0000..0005.md`, `GEMINI.md`, `AGENTS.md`, `tests/reports/` (10 suites via `run-reports.mjs`),
//   and `scripts/ci/laws-on-every-event.test.mjs`.
// - 6-stage LIFO forward cash refund order (held overpayment -> own on-top principal -> other convertExcessToPrincipal
//   -> unbilled future bills last-first -> own bills backwards -> other bills backwards -> own OutsideBills); AMORTIZED
//   cancels `amort_paid_ahead` LIFO (zero phantom interest) and causally rebuilds future tail bills (incl. paid-ahead)
//   for absorbed principal after earlier rebuilds (#163).
// - IO bill rebalancing (`rebalance_io_bills`) across all 3 models + FIFO carry-preserving slice sync (#164).
// - Monotonic `THIRTY_360_US` 31st-day anchoring & `accrualLines[].days` parity (standalone #54 untouched) (#166).
// - `AMORTIZED` positive `interestAdjustments` credit bill gaps without polluting `lateFeeCreditCents` (#167).
// v0.14.0 additions & fixes (#161):
// - Mid-period `interestAdjustmentCreditToPrincipal: true` commits principal-spilling credits on `effectiveDate`
//   across DSI and MOB (WHOLE and BY_DAYS) matching AMORTIZED handoff continuity (0¢ drift).
// - With `perTermFees` inside a fixed payment (`feesCountTowardDelinquency: false`), earlier bills trim displaced
//   `scheduledPrincipalCents` so `sum(bills[].scheduledPrincipalCents)` equals loan principal (TILA unchanged).
// - Optional `delinquencyThresholdCents` (default `0`, off): ignores de minimis shortfalls `<= threshold` for DPD,
//   `PAST_DUE`, `totalPastDueCents`, and `lateFeeRule` without forgiving unpaid cents.
// v0.13.0 fixes (#156–#160):
// - `AMORTIZED` `interestAdjustmentCreditToPrincipal: true` applies credits to open interest first and spills excess to principal (#156).
// - Credits covering all remaining balance auto-close loans across all 3 models (`payoffQuoteCents: 0`, `daysPastDue: 0`, `isPaidInFull: true`, #157).
// - Mid-month `closingSnapshot -> opening` handoffs preserve `pastDueSince`, `currentPeriodSplitDate`, `currentPeriodPreSplitInterestCents`,
//   `currentPeriodStubPrincipalCents`, `regularPaymentCents`, and `currentPeriodScheduledInterestCents` with 0¢ drift (#158).
// - Accepts documented option names `RULE_OF_78` (alias `RULE_OF78`) and `REVERSAL` (alias for `BACKDATED_REVERSAL`), fixes 2 cert false positives (#159).
// - Fixes same-day post-payoff multi-refund conservation across deposits and adds input-vs-totals check in `INV_CASH_CONSERVATION` (#160).
// v0.12.0 options (#153, #154):
// - Post-payoff refunds consume held unallocatedOverpaymentCents first across all applied deposits,
//   honor paid-ahead (`convertExcessToPrincipal: false`) vs principal curtailment (`true`), and split
//   MOB interest from `refund.effectiveDate`.
// - `bills[].lateFeeCreditCents` & `summary.lateFeeCreditCents` reconcile FTC 16 CFR 444.4 fee-gap
//   credits (`sum(bills.totalPaidCents) + totalPaidFeesCents + unallocatedOverpaymentCents - lateFeeCreditCents === totalPaidCents`).
// - `amountsAsked?: [{ id?, date, dueDate?, amountCents }]` audits statements into `report.amountsAsked`
//   (section `'AMOUNTS_ASKED'`), flagging `cause: 'LATE_FEE_COUNTED_ON_BILL'` when late-fee cash was double-counted.
// v0.11.1 options (#147, #145): refunds[].mode ('CASH_REFUND' default | 'REVERSAL'), isAdhocRefund,
// originationFeeRebateMethod ('NONE' | 'PRO_RATA_TIME' | 'RULE_OF_78'), ignoreFloor/ignoreCap,
// lateFeeRule.{holidayCalendar, customHolidays}, changes: [{ type: 'FREQUENCY', ... }],
// balanceModifications[].plannedAtOrigination, DsiInterestRoundingRule 'KEEP_FRACTION',
// inferRoundingPolicy(..., annualRatePct?, contractPaymentCents?).
```

### 4. Daily Simple Interest (`replayDsiLoan`) with Billing-Period Rounding & Principal-Only Receipts
```ts
import { init, replayDsiLoan } from '@samemathco/twinpencils-core';
await init();

const dsi = replayDsiLoan({
  startDate: '2026-01-15',
  principalCents: 1_000_000,
  annualRatePct: 12.0,
  convention: 'ACTUAL_365',
  roundingMode: 'ROUND_HALF_UP',
  interestRoundingRule: 'WITHIN_BILLING_PERIOD', // exact rational accumulator reset on dueDay
  dueDay: 15,
  openingUnpaidInterestCents: 0,
  payments: [
    { id: 'P1', date: '2026-02-01', amountCents: 10_000, principalOnly: true },
    { id: 'P2', date: '2026-02-15', amountCents: 47_073 },
  ],
  asOf: '2026-02-15',
});
```

### 5. Daily-Interest / Flexible-Amortization Verification & Root-Cause Discrepancy Forensics
```ts
import {
  init,
  verifyLoan,
  verifyPortfolio,
  explainLoanDifferences,
  explainPortfolioDifferences,
} from '@samemathco/twinpencils-core';
await init();

const loanCase = {
  loan: {
    id: 'AUD-1',
    loanAmount: 9265.71,
    annualInterestRate: 0.12,
    term: 24,
    startDate: '2026-03-15',
    billingModel: 'DAILY_SIMPLE_INTEREST' as const, // or 'AMORTIZED' | 'MONTHLY_ON_BALANCE'
    convention: 'ACTUAL_365' as const,
    roundingMode: 'ROUND_HALF_UP' as const,
    toleranceCents: 0,
    payments: [{ id: 'P1', date: '2026-04-15', amount: 470.73 }],
  },
  reported: {
    P1: { fees: 0, interest: 100.53, principal: 370.20, balance: 8895.51 },
  },
};

const verified = verifyLoan(loanCase, '2026-04-20');
const explanation = explainLoanDifferences(loanCase, '2026-04-20');
// explanation.primaryCause === 'PAYMENT_DATE' (exact 2-day shift explained to the cent!)

const portfolioAudit = verifyPortfolio([loanCase], '2026-04-20');
const portfolioCauses = explainPortfolioDifferences([loanCase], '2026-04-20');
// portfolioCauses.causeGroups groups all flagged loans by primary cause
```

---

## Specifications & Conformance (`@samemathco/specs`)

Verify any external lending engine (or your own wrapper) against all 30 golden `transaction-log.v1` fixtures, 21 `fixed-monthly.v1` vectors, and 43 golden servicing loans (`contracts/golden-servicing-17/v1/loans.json` + `contracts/golden-servicing-25/v1/loans.json`):

```js
import { compare } from '@samemathco/specs/comparator';
import rules from '@samemathco/specs/products/fixed-installment/v1/rules.json' with { type: 'json' };
import input from '@samemathco/specs/reference-data/installments/v1/inputs/permitted.json' with { type: 'json' };
import expected from '@samemathco/specs/reference-data/installments/v1/expected/permitted.json' with { type: 'json' };
import { init, validateTransactionLog } from '@samemathco/twinpencils-core';

await init();
const actual = validateTransactionLog(input, rules);
const verdict = compare(expected, actual);
// verdict.verdict === 'MATCH' && verdict.differences.length === 0
```

---

## Native CLI (`twinpencils-cli`)

```sh
# Calculate a deterministic schedule to JSON stdout
twinpencils-cli calculate 2025-01-01 1200000 1200 12

# Evaluate one transaction-log.v1 file against a rules catalog
twinpencils-cli eval-log ./input.json ./rules.json

# Verify all 30 golden installment fixtures + 21 fixed-monthly vectors
twinpencils-cli conformance /path/to/spec-root

# Native batch portfolio verification benchmark
twinpencils-cli benchmark 10000
```

---

## Planned Language Bindings (Not Yet Released)

The following bindings are not yet released on public package registries and will wrap `crates/twinpencils-core` with zero math duplication:

1. **C ABI (`crates/twinpencils-ffi` + `twinpencils.h`):** Shared native library (`libtwinpencils.{so,dylib,dll}`) with JSON-in/JSON-out + `twinpencils_free_string`, powering Python, C#/.NET (P/Invoke), Java (JNI/FFM), Go (CGo), PHP (FFI), Perl (FFI::Platypus), and Ruby (FFI).
2. **Python (`PyPI` — e.g. `samemath-twinpencils`):** Prebuilt `abi3` wheels (`manylinux`, macOS arm64/universal2, Windows x64) + typed `.pyi` stubs.
3. **WebAssembly Component Model (`WASI` / WIT):** Zero-CGo / zero-JNI consumption across Go (`wazero`), Java (`Chicory`), .NET (`Wasmtime`), and Python (`wasmtime-py`).
4. **Model Context Protocol (`@samemathco/twinpencils-mcp`):** Thin stdio MCP server exposing all 43 core functions as strict JSON-Schema tools for AI assistants.
