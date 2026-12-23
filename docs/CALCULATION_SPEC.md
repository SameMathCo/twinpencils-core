# TwinPencils Core — Plain-Text Calculation Specification (`v0.2.0`)

This document states the exact mathematical rules behind every calculation in `twinpencils-core` in plain text, so an auditor, regulator, or independent implementer can reproduce every result to the cent without reading the Rust source.

---

## 1. Money, Rates, and Rounding

- **Money:** All monetary inputs and outputs (except USD dollar views in `verifyLoan` / `verifyPortfolio`) are signed 64-bit integer cents (`$100.00 = 10_000` cents), capped at `MAX_MONETARY_CENTS = 100_000_000_000_000` (`$1 trillion`).
- **Interest Rates:**
  - `annualRateBps`: integer basis points (`1200 = 12.00% = 0.12`).
  - `annualRatePct` (optional override in v0.2.0): exact decimal percentage (`11.375 = 11.375% = 0.11375`), converted internally to integer **rate millionths** (`113_750 / 1_000_000`), avoiding rounding sub-basis-point rates to whole basis points.
- **Exact Rational Rounding (`round_rational(num, den, mode)`):**
  - Every interest figure is computed as an exact rational fraction `num / den` (`i128` / `BigUint`) and rounded once according to the specified `RoundingMode`:
    - `ROUND_HALF_UP`: ties (`2 * |rem| == den`) round away from zero.
    - `ROUND_HALF_DOWN`: ties round toward zero.
    - `ROUND_HALF_EVEN`: ties round to the nearest even integer (banker's rounding).
    - `ROUND_HALF_ODD`: ties round to the nearest odd integer.
    - `ROUND_UP` / `ROUND_DOWN`: away from zero / toward zero.
    - `ROUND_CEIL` / `ROUND_FLOOR`: toward `+∞` / `-∞`.
    - `ROUND_HALF_CEIL` / `ROUND_HALF_FLOOR`: ties toward `+∞` / `-∞`.
    - `ROUND_TO_EVEN` / `ROUND_TO_ODD`: non-zero remainders round to the adjacent even / odd integer.
- **Micro-Cents:** All `*MicroCents` fields (`perDiemMicroCents`, `reAmortizedPerDiemMicroCents`, `exactInterestMicroCents`, `residueMicroCents`) use true micro-cents (`1_000_000 µ¢ = 1¢ = 10^-8 USD`).

---

## 2. Day-Count Conventions (7 Conventions)

Given civil dates `start` and `end` (proleptic Gregorian `YYYY-MM-DD`, half-open interval `[start, end)`):

1. **`ACTUAL_365`:** `yearFraction = actualDays(start, end) / 365`.
2. **`ACTUAL_360`:** `yearFraction = actualDays(start, end) / 360`.
3. **`ACTUAL_ACTUAL` (ISDA):** Splits `[start, end)` at every January 1 boundary; `yearFraction = leapDays / 366 + commonDays / 365`, evaluated as the exact rational `(leapDays * 365 + commonDays * 366) / (366 * 365)`.
4. **`ACTUAL_ACTUAL_ICMA` (Period-Anchored):** Given payment anchor day `anchorDay` (`1..=31`) and `periodsPerYear` (`12` for monthly):
   - Walk forward from the containing period boundary anchored on `anchorDay` (clamping to the last day of shorter months, e.g., `31st -> Feb 28/29`).
   - Count whole payment periods `k` plus exact partial-period day ratios `d_lead / len(lead_period)` and `d_tail / len(tail_period)`.
   - `yearFraction = (k + d_lead / len_lead + d_tail / len_tail) / periodsPerYear`.
   - Any exact whole number `k` of monthly periods equals `k / 12` (including February and leap years), and splitting at any due date preserves the exact rational sum.
5. **`THIRTY_360` (30E/360 Eurobond) & Due-Day Feb-EOM Rule (#42):**
   - Pure two-date 30E/360: `d1 = min(start.day, 30)`, `d2 = min(end.day, 30)`; `days = 360*(y2-y1) + 30*(m2-m1) + (d2-d1)`; `yearFraction = days / 360`.
   - Scheduled loan servicing / DSI with loan `anchorDay` (`1..=31`): when a date is the last day of February (Feb 28 common / Feb 29 leap) and `anchorDay > date.day`, treat that date's day as `min(anchorDay, 30)`. Every monthly period across due days `1..=31` equals exactly `30` days (`1/12` year) and mid-month splits are strictly additive.
6. **`THIRTY_360_US` (US / NASD Bond Basis with Feb EOM):**
   - If `start` is the last day of February (Feb 28 common / Feb 29 leap), set `d1 = 30`; if `end` is also the last day of February, set `d2 = 30`.
   - If `d1 == 31`, set `d1 = 30`; if `d2 == 31` and `d1 == 30`, set `d2 = 30`.
   - `yearFraction = (360*(y2-y1) + 30*(m2-m1) + (d2-d1)) / 360`.
   - Note: Intentionally non-additive across February EOM per the US/NASD Bond Basis definition.
7. **`THIRTY_ACTUAL`:** 30E/360 numerator divided by `daysInYear(year)` split at January 1 boundaries (`366` leap / `365` common).

Interest for a stretch `[a, b)` at rate millionths `R` (`R / 1_000_000`) on principal `P`:
`interestCents = round_rational(P * R * yf_num, 1_000_000 * yf_den, roundingMode)`.

---

## 3. Level-Payment Solver & Scheduled Amortization

- **30/360 equal-period schedules (`fixed_monthly` / `THIRTY_360`):**
  - If `rate == 0`: `pmt = ceil(principal / term)`.
  - Otherwise: standard annuity formula `pmt = round(P * r * (1+r)^n / ((1+r)^n - 1))` evaluated in exact `BigUint` / `i128` (`r = annualRate / periodsPerYear`).
- **Actual-day & irregular-due-date schedules (`ACTUAL_365`, `ACTUAL_360`, `ACTUAL_ACTUAL`, or overridden `ACTUAL_ACTUAL_ICMA`):**
  - When `contractPaymentCents` is supplied, that exact agreed payment is used.
  - Otherwise, the engine solves the exact level payment `P` on the real due-date sequence `(d_0, d_1, ..., d_n)` using exact discount factors `prod_{j=1..k} (1 + r * yf(d_{j-1}, d_j))` and brackets nearby cent values to minimize `|finalBill - P|` (with zero silent balloon jump on the final bill).
- **Bill Capping & Interest Carry (No Over-Billing / No Compounding):**
  - For every non-final, non-IO bill, `scheduledInterest = min(periodAccrued + carriedInterest, agreedPayment)`.
  - Any excess interest `(periodAccrued + carriedInterest) - scheduledInterest` is carried forward into `deferredInterest` without compounding (never added to principal, and never billed above the agreed payment).
  - `scheduledPrincipal = min(max(agreedPayment - scheduledInterest, 0), balance - balloon)`.
  - On the final maturity bill, `scheduledInterest = periodAccrued + carriedInterest` and `scheduledPrincipal = remainingBalance`.

---

## 4. Daily Simple Interest (`replayDsiLoan`)

- **Per-Payment Rounding (`PER_PAYMENT`, default):**
  - Between consecutive dates `cursor` and `paymentDate` (splitting across any intermediate `rateChanges`), accrue `round_rational(principal * rate * yf)` and add to `unpaidInterest`.
  - If `principalOnly == true`: apply `min(payment, principal)` directly to principal; `unpaidInterest` carries forward unchanged.
  - Otherwise: apply `min(payment, unpaidInterest)` to interest, then `min(remaining, principal)` to principal. Unpaid interest never capitalizes into principal.
- **Within-Billing-Period Rounding (`WITHIN_BILLING_PERIOD`):**
  - Maintain an exact reduced rational accumulator `exact_num / exact_den` of interest accrued since the last monthly due date (anchored on `dueDay`, clamped to month length), alongside integer `booked_since_due`.
  - At every due date boundary and every payment date: add the exact rational segment interest to the accumulator, book `delta = max(round_rational(exact_num, exact_den, mode) - booked_since_due, 0)` into `unpaidInterest`, and update `booked_since_due += delta`.
  - On every monthly due date boundary, reset the rational accumulator and `booked_since_due` to `0`.

---

## 5. Full Loan Servicing (`evaluateServicingLoan`)

- **Billing Models (`AMORTIZED`, `DAILY_SIMPLE_INTEREST`, `MONTHLY_ON_BALANCE`):**
  - `AMORTIZED`: Scheduled-interest billing with early payoff settlement on payment date (`#30`).
  - `DAILY_SIMPLE_INTEREST`: Continuous day-count accrual across receipts, rate changes, and balance modifications.
  - `MONTHLY_ON_BALANCE` (#44, flexible amortization): On each due date, adds `round_rational(unpaidPrincipal * annualRate, periodsPerYear * 1_000_000, roundingMode)` (exact 1/12 per month regardless of calendar length). Payments cover fees, then already-billed interest, then unpaid principal (payment-date invariant between due dates). A regular payment arriving within `earlyPaymentWindowDays` (default `15`; `0` disables) before the next due date with no unpaid prior bills pays that upcoming bill's full monthly interest. Extra principal reduces principal on arrival day so the next bill uses the lower balance. Payoffs between due dates (and snapshot payoff quotes) add partial-month interest using the contract's `convention` (`#37`). Skipped bills add `$0` under `WAIVED` or one month of interest otherwise (`#34`).
- **Two-Date Filtering (`snapshotDate` & `asKnownOnDate`):**
  - If `asKnownOnDate` is set, any event (`deposit`, `refund`, `fee`, `change`, `balanceModification`, `rateOverride`) whose `enteredDate > asKnownOnDate` is excluded before replay.
  - Only events with `effectiveDate <= snapshotDate` are applied to the snapshot state. A deposit with `returnedDate <= snapshotDate` is treated as returned (not applied); for `snapshotDate < returnedDate`, the deposit remains active.
- **Mid-Life Onboarding (`opening`) & Handoff (`closingSnapshot`):**
  - When `opening` is supplied (`asOf`, `principalCents`, `unpaidInterestCents`, `unpaidFeesCents`, `unpaidBills`, `nextDueDate`, `paymentsLeft`), replay starts at `opening.asOf` with those opening balances and builds the remaining schedule from `opening.nextDueDate`.
  - Every report emits `closingSnapshot` in the exact `ServicingOpeningState` format so a loan can be handed off across systems cleanly.
- **Dated Fees (`fees`) & Delinquency Separation:**
  - A dated fee is active on date `d` iff `effectiveDate <= d` and (`waivedDate` is absent or `d < waivedDate`).
  - By default (`feesCountTowardDelinquency = false`, matching FTC `16 CFR § 444.4`), unpaid fees are tracked in `summary.unpaidFeesCents` and included in `summary.payoffQuoteCents`, but **do not** make an installment past due or trigger cascading delinquency.
- **Dated Interest Adjustments (`interestAdjustments`, #41):**
  - Signed cents (`amountCents < 0` lowers unpaid interest; `amountCents > 0` increases unpaid interest) applied on `effectiveDate` without altering principal or borrower `totalPaidCents`.
  - When a credit exceeds current unpaid interest, the remainder carries forward to offset subsequent accrued interest (or spills into principal if `interestAdjustmentCreditToPrincipal: true`). Positive adjustments never make an on-time borrower past due.
- **Dated Changes (`changes`):**
  - Applied chronologically by `effectiveDate` and never retroactively alter bills due before `effectiveDate`: `SKIP` (`NEXT_PAYMENTS`, `NEXT_BILL`, `AT_END`, `WAIVED`, optional `extendTerm`), `DUE_DATE` (preserves prior anchor day on the transition period, then switches to new due day), `PAYMENT`, `RATE` (`KEEP`, `RECALCULATE`, `REDUCE_BY_INTEREST_SAVED` with optional `until`), `TERM`, `ACCRUAL_SUSPEND`, `ACCRUAL_RESUME`, `FORGIVE` (partial or `forgiveRemaining`), `RE_AGE`, and `CANCEL`.
- **Payment Application & Early Payoff:**
  - **Waterfall scope:** `PER_BILL` (horizontal across bills, default) or `ALL_DUE_BILLS` (vertical: fees across all due bills, then interest across all due bills, then principal).
  - **Early installments:** `ON_RECEIPT` (default) or `ON_DUE_DATE` (holds early regular installments until the next unpaid due date when `nextDue <= snapshotDate`).
  - **Excess-to-principal (`convertExcessToPrincipal` / per-deposit `excessTo`):** Limits bill coverage to bills due on or before the payment date (or the single next open bill if paying early); excess cash curtails principal directly without satisfying future installments.
  - **Payment-date invariance:** `LIFO`, `EQUAL_DISTRIBUTION`, `convertExcessToPrincipal`, and `loanPrincipalBeforeCents` always evaluate against the payment's `effectiveDate`, never `snapshotDate`.
  - **Amortized early payoff settlement:** If a non-principal-only payment on date `d` is `>= payoffQuote(d)`, the loan settles cleanly on `d` (`paidOffDate = d`, remaining principal/interest/payoff = `0`, excess = `payment - payoffQuote(d)`), and never re-accrues on later snapshot dates.
  - **Small-balance write-off:** At or past final maturity, if `0 < payoffQuote <= smallBalanceCents`, the residual balance is written off (`writtenOffSmallBalanceCents`) and the loan closes cleanly.

---

## 6. Regulation Z Appendix J APR (`generate_tila_disclosure_dated`)

- Computes disclosure strictly from origination contract terms (`12 CFR § 1026.17(b)`), excluding post-origination late fees and modifications (`12 CFR § 1026.4(c)(2)`).
- Measures unit-periods `(w, f)` backwards from each payment date to the advance date per **12 CFR Part 1026 Appendix J `(b)(3)(iv)` & `(b)(5)`**, using the payment series' shared measuring day (handling month-end series, February 28/29 clamping for 29th/30th series, multi-month 30-day leftovers, and annual `fullMonths/12 + oddDays/365`).
- Solves the exact actuarial general equation `A = sum_k P_k / ((1 + f_k * i) * (1 + i)^{w_k})` via 80-iteration bracketed bisection, returning `APR = periodsPerYear * i * 100`.

---

## 7. Verification, Forensics & Runtime Self-Consistency

- **`verifyLoan` / `verifyPortfolio`:** Reconstructs expected splits for `AMORTIZED`, `DAILY_SIMPLE_INTEREST`, and `MONTHLY_ON_BALANCE` loans, supports 0-payment loans, applies `toleranceCents`, and isolates per-loan errors in `portfolioReport.errors`.
- **`explainLoanDifferences` / `explainPortfolioDifferences`:** For each differing payment (continuing from reported balance afterward to separate new errors from carry-over), tests exact-to-the-cent hypotheses (`DAY_COUNT`, `PAYMENT_DATE` `±5` days, `RATE_CHANGE_DATE` `±5` days, `SPLIT_REVERSED`, `FEE_SKIPPED`, `ROUNDING_MODE`, plus `INPUT_LIMITATION`), ranks matching causes by how many later payments they also explain, and groups portfolio loans by primary cause.
- **`certifyServicingLoan` (`proof-certificate.v1`):** Runs 7 runtime **self-consistency & conservation** checks (`consistencyScope: "SELF_CONSISTENT_RUNTIME_INVARIANTS"`). `status: "CERTIFIED"` certifies that the library's outputs are internally self-consistent and satisfy conservation laws — it is **not** an external legal/regulatory audit.
