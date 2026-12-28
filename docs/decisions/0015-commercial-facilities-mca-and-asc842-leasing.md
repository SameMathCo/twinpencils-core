# 0015: Commercial credit facilities, MCA factor loans, and ASC 842 / IFRS 16 leasing

Date: 2026-12-27
Status: Accepted

## Context

Phase D of the Full Lending Coverage Program adds pure-Rust, zero-new-dependency commercial, construction, merchant cash advance (MCA), and lease accounting engines with multi-currency minor-unit support (`currencyMinorUnits`: `0` JPY/KRW, `2` USD/EUR/GBP default, `3` KWD/BHD/OMR), without altering any `v0.16.0` loan behavior or `ProofCertificateV1` (still 7 invariants).

## Decision

Add `crates/twinpencils-core/src/commercial.rs` with 3 additive JSON APIs:

1. **`evaluateCreditFacility`**: multi-draw commercial/construction credit facility tracking commitment caps (failing closed if drawn balance exceeds commitment), undrawn commitment fees, funded interest reserve auto-draw, dated draws/repayments, and optional senior-first `tranches[]` repayment waterfall.
2. **`evaluateMcaFactorLoan`**: factor-rate / Merchant Cash Advance schedule (`factorRateMillionths`, payback, net funded, finance charge, optional origination fee and holdback bps) with exact imputed APR solved via `tila::calculate_dated_apr`.
3. **`evaluateLeaseSchedule`**: ASC 842 / IFRS 16 finance and operating lease schedules computing initial lease liability (present value of lease payments plus guaranteed residual), right-of-use (ROU) asset (adjusted for initial direct costs, prepaid lease, and incentives), straight-line operating lease expense vs. finance straight-line ROU amortization, and exact convergence of both liability and ROU asset to `0` at maturity. In `v0.18.0` (`#238`), supports optional `paymentTiming?: 'END_OF_PERIOD' | 'BEGINNING_OF_PERIOD'` (ordinary annuity default vs. annuity due). In `v0.19.0` (`#241`), `BEGINNING_OF_PERIOD` with `guaranteedResidualMinorUnits > 0` pays rent only on period `termMonths` and places the residual settlement on period `termMonths + 1` at lease end (`startDate + termMonths`).

All 3 APIs use checked arithmetic (`checked_add_i64` / `checked_sub_i64` / `i128_to_i64_checked`) and validate all monetary fields against `MAX_MONETARY_CENTS` so downstream builds with `overflow-checks = false` fail closed. They are exported across Rust, WASM, TypeScript (`43` functions), C ABI (`48` symbols, ABI v1 compatible), and all 7 FFI SDKs (Python, Go, Java, .NET, Ruby, PHP, Perl).

## Consequences

- `docs/STANDARDS.md` adds rules `K-1` through `K-3` marked `Checked` with self-contained tests in `conformance/standards/published-examples.test.mjs`.
- Existing closed-end `v0.16.0`, mortgage, and revolving outputs are unchanged.
