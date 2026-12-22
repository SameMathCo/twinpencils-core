# @samemathco/twinpencils-core

Deterministic financial calculation kernel compiled from `twinpencils-core` (Rust) into a zero-dependency WebAssembly module (~1.05 MiB raw / ~258 KiB gzipped) with TypeScript declarations. Verified in **Node.js 20, 22, and 24** (ESM + CommonJS `require()` on Node 22.12+/24+, main thread and worker threads, Linux & Windows CI + macOS ARM64 local) and **Chrome** (main thread and module Web Workers). Targets standard ESM + WebAssembly hosts (**Node.js 20+**, modern browsers, Web Workers, and custom `initSync(WebAssembly.Module)` loaders); **Deno, Bun, and Cloudflare Workers are currently unverified**.

## Capabilities

- **Exact integer/rational schedules (`fixed-monthly.v1`)**: `calculateFixedMonthly`, `calculateLoanSchedule`
- **Fail-closed transaction-log validation (`transaction-log.v1` -> `validation-result.v1`)**: `validateTransactionLog`
- **Portfolio & receipt variance verification + forensic root-cause explanation**: `verifyLoan`, `verifyPortfolio`, `explainLoanDifferences`, `explainPortfolioDifferences`
- **7 day-count conventions (including `ACTUAL_ACTUAL_ICMA`) & payoff quotes**: `compareCalendars`, `checkCalendarAdditivity`, `calculatePayoffQuote`
- **12 rounding modes, residue policies & rounding forensics**: `compareRoundingModes`, `simulateRoundingLifecycle`, `inferRoundingPolicy`
- **Payment timing, cutoffs, US federal holidays & timing forensics**: `evaluatePaymentTiming`, `inferPaymentTiming`
- **Daily Simple Interest (DSI) replay & 3-view re-amortization**: `replayDsiLoan`, `evaluateDsiThreeView`
- **Fee ledger replay, anti-pyramiding & retroactive phantom-interest audit (`fee-ledger.v1`)**: `replayFeeLedger`, `compareFeeLedger`, `BUILT_IN_FEE_CATALOG`, `mergeFeeRules`
- **Full loan servicing, daily payoff letters, batch portfolios + TILA/Reg Z APR + runtime self-consistency checks (`proof-certificate.v1`)**: `evaluateServicingLoan`, `evaluateServicingPortfolio`, `generatePayoffSchedule`, `certifyServicingLoan`

## Quick Start (ESM)

```js
import { init, calculateFixedMonthly, calculatePayoffQuote } from '@samemathco/twinpencils-core';

// Required in browsers, Web Workers, and Node < 20.16; auto-initialized synchronously when process.getBuiltinModule is available (Node 20.16+ / 22+)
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
```

## Units, Bounds & Precision Rules

- **Money & `$1T` cap (`MAX_MONETARY_CENTS`):** Integer cents (`i64` in Rust; bounded to `<= 100_000_000_000_000` = `$1,000,000,000,000.00` on general calculators, with narrower contract caps on `fixed-monthly.v1`, `transaction-log.v1`, and `fee-ledger.v1`), except `verifyLoan`/`verifyPortfolio` which accept whole-cent USD numbers (`<= $1T` per loan/reported field; computed deltas/aggregates supported up to JS safe-integer cents) and convert strictly to integer cents internally.
- **Strict scalar validation:** All scalar WASM arguments (`principalCents`, `annualRateBps`, `unpaidFeesCents`, `observedInterestCents`, `termMonths`, `decimals`) fail closed on `NaN`, `±Infinity`, fractional floats, negative values where disallowed, and out-of-range integers (no silent `.round()` or WebIDL `ToUint32` wrap/truncation).
- **JS `2^53 - 1` precision limit & micro-cent unit consistency:** Standard `JSON.parse` rounds integers above `Number.MAX_SAFE_INTEGER` (`9,007,199,254,740,991`). All `*MicroCents` outputs (`perDiemMicroCents`, `reAmortizedPerDiemMicroCents`, `exactInterestMicroCents`, `residueMicroCents`) use true micro-cents (`1_000_000` µ¢ = `1` cent = `10^-8` USD; pre-v0.1 drafts emitted centi-cents for `reAmortizedPerDiemMicroCents`, now corrected with half-even rounding, active effective rate, and leap-year basis). Scaled micro-cent outputs and extreme high-APR multi-decade totals can exceed `2^53 - 1` for multi-billion-dollar principals (e.g., per-diem micro-cents exceed `2^53 - 1` above `~$3.24B` at `100,000` bps or `~$32.4B` at `10,000` bps). Use the raw `./wasm` JSON string exports with `BigInt` parsing if exact JS representation above `2^53 - 1` is required.
- **Rates:** Integer basis points (`annualRateBps`: `1200` = `12.00%`), except `verifyLoan`/`verifyPortfolio` (`annualInterestRate`: `0.12` = `12%`).
- **Dates:** ISO-8601 civil dates `YYYY-MM-DD` (no time/timezone) unless a timestamp field (`paymentCapturedAt`) explicitly requires RFC 3339 offset format.
- **TILA APR & non-monthly/balloon estimates:** TILA APR is solved via bracketed bisection in `f64` to `0.0001%` precision (Regulation Z Appendix J). Standard fixed-monthly schedules and all period interest/balance/allocation math use exact `i128` + internal zero-dependency arbitrary-precision integer arithmetic (`BigUint`/`Rational`); payment estimates for non-monthly frequencies or balloon loans in `evaluateServicingLoan` use `f64` annuity approximation for the regular payment while every period's actual interest accrual, allocation, and ending balance remain exact integer arithmetic.

## AI Agent Guidance & Contributing

- See bundled [`llms.txt`](./llms.txt) for concise agent-readable API rules.
- Contributions are welcome under Apache-2.0 (Inbound = Outbound; no separate CLA); see [`CONTRIBUTING.md`](./CONTRIBUTING.md).

## License & Notices

Licensed under the **Apache License, Version 2.0** ([`LICENSE`](./LICENSE)), subject to all license terms, redistribution conditions (Section 4), trademark exclusions (Section 6), and "AS IS" warranty/liability disclaimers (Sections 7–8). Compiled WebAssembly binaries statically link permissive third-party Rust crates and the Rust standard library — see [`NOTICE`](./NOTICE) and [`THIRD_PARTY_NOTICES.md`](./THIRD_PARTY_NOTICES.md). Does not constitute legal advice or third-party financial/regulatory certification.
