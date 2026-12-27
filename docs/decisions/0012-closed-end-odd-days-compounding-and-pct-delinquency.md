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
