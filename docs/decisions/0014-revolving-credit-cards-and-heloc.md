# 0014: Revolving credit, credit cards (CARD Act), and HELOC draw-to-repayment schedules

Date: 2026-12-27
Status: Accepted

## Context

Phase C of the Full Lending Coverage Program adds pure-Rust, zero-new-dependency open-end revolving credit, credit-card, and HELOC engines without changing any `v0.16.0` closed-end behavior or `ProofCertificateV1` (still 7 invariants).

## Decision

Add `crates/twinpencils-core/src/revolving.rs` with 3 additive JSON APIs:

1. **`evaluateRevolvingCycle`**: multi-bucket APR ledger (`PURCHASE`, `CASH_ADVANCE`, `BALANCE_TRANSFER`, `PROMO`), supporting `AVERAGE_DAILY_BALANCE`, `DAILY_BALANCE`, `ADJUSTED_BALANCE`, and `PREVIOUS_BALANCE`; 21-day grace period (12 CFR § 1026.5(b)(2)(ii)) & trailing/residual interest when prior statement was revolved; **CARD Act 15 U.S.C. § 1666c / 12 CFR § 1026.53** payment allocation (minimum payment allocates lowest-APR first; excess strictly allocates highest-APR first); minimum payment, late-fee, and over-limit checks.
2. **`evaluateHelocSchedule`**: draw period (interest-only or minimum percent of balance) with dated draws up to `creditLimitCents` (failing closed on over-limit draws) transitioning cleanly into repayment period full amortization with variable rate resets down to `$0`.
3. **`certifyRevolvingAccount`**: verifies `INV_REVOLVING_BUCKET_CONSERVATION`, `INV_CARD_ACT_EXCESS_ALLOCATION`, and `INV_HELOC_REPAYMENT_AMORTIZATION`.

All 3 APIs are exported across Rust, WASM, TypeScript (`40` functions), C ABI (`45` symbols, ABI v1 compatible), and all 7 FFI SDKs (Python, Go, Java, .NET, Ruby, PHP, Perl).

## Consequences

- `docs/STANDARDS.md` adds rules `C-1` through `C-3` marked `Checked` with self-contained tests in `conformance/standards/published-examples.test.mjs`.
- Existing closed-end `v0.16.0` and mortgage outputs are unchanged.
