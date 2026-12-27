# 0013: Mortgage servicing — RESPA escrow, HPA PMI/MIP, ARMs, and temporary buydowns

Date: 2026-12-27
Status: Accepted

## Context

Phase B of the Full Lending Coverage Program adds pure-Rust, zero-new-dependency mortgage servicing primitives covering federal escrow analysis, mortgage insurance termination, adjustable-rate resets, and temporary rate buydowns without altering any existing `v0.16.0` loan behavior or `ProofCertificateV1` (still 7 invariants).

## Decision

Add `crates/twinpencils-core/src/mortgage.rs` with 5 additive JSON APIs:

1. **`analyzeRespaEscrow`** (12 CFR § 1024.17): 12-month aggregate trial balance starting at `$0`, maximum 2-month (1/6 annual disbursements) cushion cap, required starting balance, shortage/surplus/deficiency calculation, `$50.00` (`5000` cents) surplus refund threshold flag, and shortage recovery spread (`1..=60` months).
2. **`evaluatePmiSchedule`** (12 U.S.C. §§ 4901–4902; FHA Handbook 4000.1): computes original LTV, borrower-requested cancellation (`80%`), automatic termination (`78%`), midpoint cap (`(term + 1) / 2`), and FHA upfront/annual MIP (life-of-loan when LTV > 90%, else 11 years / 132 months).
3. **`evaluateArmSchedule`** (12 CFR § 1026.19(b)): index + margin + optional rounding increment (e.g., `0.125%`), initial/periodic/lifetime caps (`5/1/5`, `2/2/5`), lifetime floor, scheduled payment recasts, and optional payment-cap negative-amortization cap forced recast.
4. **`evaluateBuydownSchedule`**: `2-1`, `3-2-1`, and `1-0` temporary rate buydowns tracking borrower payment, note payment, monthly subsidy draw, and exact subsidy escrow balance converging to `$0`.
5. **`certifyMortgageServicing`**: verifies conservation and regulatory bounds across supplied mortgage modules (`INV_RESPA_ESCROW_CONSERVATION`, `INV_HPA_PMI_THRESHOLDS`, `INV_ARM_CAP_BOUNDS`, `INV_BUYDOWN_SUBSIDY_CONSERVATION`).

All 5 APIs are exported across Rust, WASM, TypeScript (`37` functions), C ABI (`42` symbols, ABI v1 compatible), and all 7 FFI SDKs (Python, Go, Java, .NET, Ruby, PHP, Perl).

## Consequences

- `docs/STANDARDS.md` adds rules `H-1` through `H-4` marked `Checked` with self-contained tests in `conformance/standards/published-examples.test.mjs`.
- Existing closed-end `v0.16.0` outputs and `ProofCertificateV1` are unchanged.
