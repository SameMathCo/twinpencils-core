# 0012: Closed-end odd days, leap-day exclusion, compounding, Appendix J solver, precomputed rebates, and 90% delinquency

Date: 2026-12-27
Status: Accepted

## Context

`docs/STANDARDS.md` tracks published lending calculation rules across closed-end credit. Five rules remained either `Not offered`, `Stated`, or partially covered on `main`:

- **A-1** (12 CFR Part 1026 Appendix J): 15 of 21 printed examples had inputs in `evaluateServicingLoan`, while 6 (quarterly, every 4 weeks, every 2 months, skipped payments, and an 8-advance student loan whose first payment precedes its first advance) lacked a standalone arbitrary-date solver.
- **D-4** (K.S.A. 16a-2-103(4); 12 CFR 1026.17(c)(3)(iv)): optional exclusion of February 29 on actual-day counts.
- **M-3** (NY 3 NYCRR 401.10(b); MN R. 2675.4170): odd-day placement before full months (NY / Appendix J) or after full months (MN) in periods longer than one month.
- **L-1** (65 FR 36903, June 12, 2000): counting 90% of an installment as full for days-past-due classification, mutually exclusive with a fixed-dollar tolerance on the same loan.
- **E-1** (15 U.S.C. § 1615(b)): precomputed interest rebates comparing `ACTUARIAL` against `RULE_OF_78`, with a statutory warning above 61 months.

Additionally, Canadian mortgages and commercial notes require explicit intra-period compounding (`DAILY`, `MONTHLY`, `SEMI_ANNUAL`) alongside simple interest (`NONE`, US Rule `I-4`).

## Decision

1. **Additive standalone APIs** (zero behavior change to existing `v0.16.0` loans):
   - `calculateDatedApr(input)` (`crates/twinpencils-core/src/tila.rs`): accepts arbitrary dated `advances[]`, `payments[]`, optional `prepaidFinanceChargeCents`, `unitPeriod`, and `customPeriodLength`. Uses Appendix J `(b)(5)(i)` start-of-term (`min(firstAdvance, firstPayment)`) and matches all **21/21** printed Appendix J examples to `0.01%`, including `(c)(7)(ii)` = `32.04%`.
   - `calculatePeriodInterest(input)` (`crates/twinpencils-core/src/closed_end.rs`): adds `oddDaysPlacement` (`UNIFIED` | `BEFORE_FULL_MONTHS` | `AFTER_FULL_MONTHS`), `ignoreLeapDay`, and `interestCompounding` (`NONE` | `DAILY` | `MONTHLY` | `SEMI_ANNUAL`). Under `BEFORE_FULL_MONTHS` (NY) Jan 10 to Mar 1, 2027 at 12% on $10,000 produces `$173.33` (1 month + 22 odd days); under `AFTER_FULL_MONTHS` (MN) it produces `$163.33` (1 month + 19 odd days).
   - `calculatePrecomputedRebate(input)` (`crates/twinpencils-core/src/closed_end.rs`): computes `earnedInterestCents` and `unearnedRebateCents` under `ACTUARIAL` or `RULE_OF_78`, and emits `"RULE_OF_78_PROHIBITED_OVER_61_MONTHS"` when `method === 'RULE_OF_78'` and `totalMonths > 61`.
2. **Additive percentage delinquency rule (`L-1`) on `ServicingLoanInput`:**
   - Optional `delinquencyThresholdPctBps?: number` (`1..=10000`, default absent/`None`). For example, `9000` means paying at least 90% of a bill's `totalDueCents` satisfies delinquency checks (exact integer floor tolerance `floor(totalDueCents * (10000 - pctBps) / 10000)`).
   - Setting both `delinquencyThresholdCents > 0` and `delinquencyThresholdPctBps` fails closed to uphold the Rule `L-1` mutual-exclusion rule.
   - `formal_proofs::invariants` enforces the same per-bill `bill_delinquency_limit_cents(...)` helper across `INV_BILL_CONSERVATION`.
3. **Cross-surface parity:** All three APIs are exported through Rust, WASM, TypeScript (`@samemathco/twinpencils-core`), C ABI (`twinpencils-ffi`, 34 → 37 symbols, ABI v1 unchanged), and all 7 FFI SDKs (Python, Go, Java, .NET, Ruby, PHP, Perl).

## Consequences

- Existing `v0.16.0` loans keep identical outputs when new optional fields are omitted.
- `docs/STANDARDS.md` marks `A-1` (21/21), `D-4`, `M-3`, `L-1`, and `E-1` as `Checked`.
- Unpaid cents tolerated by `delinquencyThresholdPctBps` are never forgiven; they remain in `remainingDueCents` and `payoffQuoteCents`.

## Updates in `v0.18.0` (`#235`, `#236`, `#238`)

- **Consecutive monthly payments across February (`#235`):** `infer_periods_per_year` recognizes 27–28 day gaps as `MONTHLY` (`12/yr`) when every consecutive pair steps back exactly one calendar month via `step_back_months` + `measuring_day`.
- **Single-payment Appendix J `(b)(5)(vi)` basis (`#238`):** Optional `singlePaymentBasis?: 'WHOLE_MONTHS' | 'ACTUAL_DAYS'` on `DatedAprInput` (valid only for single-payment transactions).
- **Consecutive 90% payments (`#236`):** Rule `L-1` tracks past-due and late-fee status via `pct_rule_status_remaining` (deterministic `(effective_date, deposit_id)` order, accounting for non-slice credits and lump sums covering Bill `k` + >=90% of Bill `k+1`) across `projection.rs`, `late_fees.rs`, `refunds_and_reopen.rs`, and `formal_proofs/invariants.rs`.
- **Closed-end odd days, compounding, leap day, and actuarial rebate validation (`#238`):**
  - `BEFORE_FULL_MONTHS` / `AFTER_FULL_MONTHS` honor `ACTUAL_365` (`1/365` per odd day), `ACTUAL_ACTUAL` (cross-year `leap/366 + common/365`), and `THIRTY_360` / `THIRTY_360_US` / `ACTUAL_360` (`1/360`), and reject unsupported `ACTUAL_ACTUAL_ICMA` / `THIRTY_ACTUAL`.
  - `DAILY` compounding with `ACTUAL_ACTUAL` or `THIRTY_ACTUAL` splits across calendar year boundaries (year-9999 safe).
  - `ignoreLeapDay: true` on `THIRTY_ACTUAL` uses a 365-day denominator and reports `leapDaysIgnored`.
  - `calculatePrecomputedRebate` (`ACTUARIAL`) rejects missing/zero rate when `totalPrecomputedInterestCents > 0` (even when `elapsedMonths == totalMonths`) and emits `ACTUARIAL_RATE_DOES_NOT_MATCH_PRECOMPUTED_INTEREST` when implied interest deviates beyond `totalMonths` cents.

## Updates in `v0.19.0` (`#240`, `#241`)

- **Post-maturity Rule `L-1` & fixed-dollar tolerance (`#240`, `#241.1`):**
  - While the loan runs, a payment of at least `pct_bps` clears an installment for status checks and passes any shortfall forward to a later bill. The **last non-zero bill** has no later bill: it can count as satisfied only while what the loan owed at maturity (excluding post-maturity interest growth) is within that bill's contractual due-date tolerance. Otherwise it is past due from the last due date, late fees assess on the last bill once past grace, hand-overs do not set `delinquencySatisfied: true`, and `summary.totalPastDueCents` includes all earlier tolerated unpaid shortfalls (`#241` Q4, while keeping earlier satisfied bills at `0` DPD).
  - Both percentage (`delinquencyThresholdPctBps`) and fixed-dollar (`delinquencyThresholdCents`) tolerances are judged against the last bill as it stood on its due date, preventing post-maturity interest accrual from causing sudden DPD jumps with no payment in between.
  - `highlights.maturedBalanceCents` reports `payoffQuoteCents` whenever an open, non-canceled loan is strictly past its last non-zero due date (`0` otherwise), so servicers can still find matured loans kept at `0` DPD by a tolerance.
  - `ProofCertificateV1` enforces both `maturedBalanceCents` accuracy and the post-maturity non-forgiveness law (still strictly 7 invariants).
- **Single-payment Appendix J `(b)(5)(v)(A)` basis past one year (`#241.2`):**
  - `singlePaymentBasis: 'ACTUAL_DAYS'` applies `(b)(5)(vi)` (`365 / actual_days`) strictly to terms under one year; terms of one year or more always follow `(b)(5)(v)` (`months / 12` for whole leftover months, `days / 365` otherwise).
