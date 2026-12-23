# TwinPencils Core — Plain-Text Calculation Specification (`v0.5.0`)

This document states the exact mathematical rules behind every calculation in `twinpencils-core` in plain text, so an auditor, regulator, or independent implementer can reproduce every result to the cent without reading the Rust source.

---

## 1. Money, Rates, and Rounding

- **Money:** All monetary inputs and outputs (except USD dollar views in `verifyLoan` / `verifyPortfolio`) are signed 64-bit integer cents (`$100.00 = 10_000` cents), capped at `MAX_MONETARY_CENTS = 100_000_000_000_000` (`$1 trillion`).
- **Interest Rates:**
  - `annualRateBps`: integer basis points (`1200 = 12.00% = 0.12`).
  - `annualRatePct` (optional override everywhere since `v0.3.0`, including `calculateLoanSchedule`, `compareCalendars`, `calculatePayoffQuote`, `simulateRoundingLifecycle`, `inferRoundingPolicy`, `evaluatePaymentTiming`, `inferPaymentTiming`, `evaluateDsiThreeView`, `replayFeeLedger`, `replayDsiLoan`, `evaluateServicingLoan`, `verifyLoan`, and `bill.annualRatePct`, #104): exact decimal percentage (`11.375 = 11.375% = 0.11375`), converted internally to integer **rate millionths** (`113_750 / 1_000_000`), avoiding rounding sub-basis-point rates to whole basis points.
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
   - Scheduled loan servicing / DSI with loan `anchorDay` (`1..=31`): for `MONTHLY` and `SEMI_MONTHLY` schedules (#87), when a date is the last day of February (Feb 28 common / Feb 29 leap) and `anchorDay > date.day`, treat that date's day as `min(anchorDay, 30)`. Every monthly period across due days `1..=31` equals exactly `30` days (`1/12` year) and mid-month splits are strictly additive. For `WEEKLY` and `BI_WEEKLY` schedules, the Feb-EOM month-end adjustment is not applied so consecutive days across Feb 28 count 1 day, not 3 (#87).
6. **`THIRTY_360_US` (US / NASD Bond Basis with Feb EOM & Servicing Due-Day Rule, #42, #54):**
   - Pure two-date 30U/360 (`calculatePayoffQuote`, `compareCalendars`, `replayDsiLoan` without `dueDay`): if `start` is the last day of February (Feb 28 common / Feb 29 leap), set `d1 = 30`; if `end` is also the last day of February, set `d2 = 30`. If `d1 == 31`, set `d1 = 30`; if `d2 == 31` and `d1 == 30`, set `d2 = 30`.
   - Scheduled loan servicing / `replayDsiLoan` with `dueDay` (`anchorDay` `1..=31`): keeps the exact US/NASD 31st rule (`end.day == 31` becomes `30` **only** when `d1 == 30`, matching `calculatePayoffQuote` and QuantLib on all non-Feb-EOM intervals), while applying the due-day Feb-EOM rule (`feb_last && anchorDay > date.day => min(anchorDay, 30)`) so Feb/Mar bills on loans due on the 29th–31st remain exact 30-day months.
   - Note: Intentionally non-additive across February EOM per the US/NASD Bond Basis definition.
7. **`THIRTY_ACTUAL`:** 30E/360 numerator divided by `daysInYear(year)` split at January 1 boundaries (`366` leap / `365` common).

Interest for a stretch `[a, b)` at rate millionths `R` (`R / 1_000_000`) on principal `P`:
`interestCents = round_rational(P * R * yf_num, 1_000_000 * yf_den, roundingMode)`.

### Split-Period Rounding & Same-Day Event Ordering (#60)
- **Split-period rounding & due-date invariance (#60, #71):** Whenever an accrual span is split across a mid-period rate change, balance modification, or `BY_DAYS` extra principal event, each sub-segment `[a, m)` and `[m, b)` is rounded independently via `round_rational(..., roundingMode)` and summed. Under `PER_PAYMENT` DSI, moving a due date never splits a constant-rate stretch: non-anchor conventions (`ACTUAL_365`, `ACTUAL_360`, `ACTUAL_ACTUAL`, `THIRTY_ACTUAL`) compute the full span directly, and anchor-dependent conventions (`ACTUAL_ACTUAL_ICMA`, `THIRTY_360`, `THIRTY_360_US`) sum exact rational year fractions across anchor transitions inside each constant-rate span and round once per rate segment (#71). Unless `interestRoundingRule: 'WITHIN_BILLING_PERIOD'` is selected (`#62`), split-period totals at rate/balance boundaries may differ by `±1¢` per split. Pure interest/fee forgiveness (`principalCents == 0`, `forgiveRemaining == false`) deducts directly from unpaid interest without splitting the active accrual segment.
- **Overlapping contract rates & accrual suspensions (#65):** Rate changes and accrual suspensions are tracked on two independent, order-independent timelines:
  1. **Contract-rate timeline:** Permanent `RATE` changes update the underlying permanent rate; bounded temporary `RATE` changes (`until`) override the active rate on `[effectiveDate, until)` — taking precedence over permanent changes starting inside `[effectiveDate, until)` (including same-day ties) and deferring any permanent `RECALCULATE` until `until` (#106) — and revert to the underlying permanent rate (including any permanent change that occurred during the temporary window) on `until`. An explicit `MODIFY` rate drops/truncates any overlapping temporary rate.
  2. **Suspension timeline:** `ACCRUAL_SUSPEND` / `ACCRUAL_RESUME` intervals suppress accrual (`0%`) while active without overwriting the contract-rate timeline and without triggering payment recalculation. When accrual resumes, the active contract rate (temporary if `resume < until`, else permanent) is immediately restored. In `MONTHLY_ON_BALANCE`, both `WHOLE` and `BY_DAYS` split strictly on suspension/resume transitions inside a period, while holding contract rate constant at period start under `WHOLE` (#107).
  Reordering `changes[]` never changes computed interest.
- **Same-day event ordering (#98):** On a given civil date `d`, events are processed in deterministic, input-order-independent phases before cash deposits on `d`:
  1. Prior-date `FORGIVE` changes (`effectiveDate < d`); same-day `FORGIVE` settles after deposits on `d`
  2. `ADD_TO_PRINCIPAL` and `SET_ASIDE` changes with `effectiveDate <= d` (#96)
  3. `RE_AGE` changes with `effectiveDate <= d`
  4. Combined same-day `RATE`, `TERM`, and `PAYMENT` recalculation batch (producing one unified schedule from the first due date after `d`, or optional `firstDueDate`, with any remainder placed only on the final bill, #98)
  5. `MODIFY` changes with `effectiveDate <= d` (#99)
  6. Balance modifications and due-date billing events with `effectiveDate <= d`
  7. Dated `fees` (and auto-assessed `lateFeeRule` fees when `applyToLoan: true`, #92) and `interestAdjustments` with `effectiveDate <= d`
  8. Cash `deposits` with `effectiveDate == d` (in input order for ties)
- **Period-anchored `ACTUAL_ACTUAL_ICMA` & `DUE_DATE.dueDay` (#53, #72, #78):** Each period uses its own due-day anchor. When a due date moves (via `DUE_DATE` change with optional explicit `dueDay: 1..=31` or `dueDateOverrides`), the transition period counts whole months from the **previous** due day plus remaining days, and subsequent periods — including post-maturity accrual after moving the final bill (#72) — switch to the new due day (`dueDay` if supplied, else `newDueDate.day`). When starting from `opening`, `currentPeriodStart`, `currentPeriodAnchorDay`, and `dueDay` preserve the exact anchor across short months and handoffs (#69).

---

## 3. Level-Payment Solver & Scheduled Amortization

- **30/360 equal-period schedules (`fixed_monthly` / `THIRTY_360`):**
  - If `rate == 0`: `pmt = ceil(principal / term)`.
  - Otherwise: standard annuity formula `pmt = round(P * r * (1+r)^n / ((1+r)^n - 1))` evaluated in exact `BigUint` / `i128` (`r = annualRate / periodsPerYear`).
- **Actual-day, odd-period, IO, non-monthly & recalculated schedules (#82, #86, #91, #97):**
  - Servicing supports up to 40 years of scheduled payments (`480` monthly, `960` semi-monthly, `1,040` biweekly, `2,080` weekly, #86), optional `firstDueDate`, `dueDay` (`1..=31`), and semi-monthly `dueDays: [day1, day2]` (`31` = month-end, #91).
  - When `contractPaymentCents` is supplied, that exact agreed payment is used.
  - Otherwise, the engine solves the exact level payment `P` on the real due-date sequence `(d_0, d_1, ..., d_n)` — including `THIRTY_360` odd first periods, actual-day interest-only loans, weekly/biweekly schedules, and live `RECALCULATE` / `MODIFY` events (#82, #98, #99) — using the single-pass exact annuity recurrence `P = round((B_0 * g + U_0 * g_after_0 - balloon) / a)`.
  - **Dynamic interest-only bills (#97):** During interest-only periods, each IO bill is computed from actual remaining principal on that period (lowering immediately after extra principal or principal forgiveness). After the IO periods end, the original post-IO regular payment applies by default; set `recalculateAfterInterestOnly: true` to recalculate the post-IO level payment from actual remaining principal at the end of the IO period.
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
- **Within-Billing-Period Rounding (`WITHIN_BILLING_PERIOD`, #26 & #62):** Available in `replayDsiLoan`, `verifyLoan`, and `evaluateServicingLoan` (`certifyServicingLoan` verified). Resets on the loan's real due dates (`firstDueDate`, `dueDates`, `dueDateOverrides`, or servicing bills — falling back to monthly `dueDay` when omitted).
  - Maintain an exact reduced rational accumulator `exact_num / exact_den` of interest accrued since the last monthly due date (anchored on `dueDay`, clamped to month length), alongside integer `booked_since_due`.
  - At every due date boundary and every payment date: add the exact rational segment interest to the accumulator, book `delta = max(round_rational(exact_num, exact_den, mode) - booked_since_due, 0)` into `unpaidInterest`, and update `booked_since_due += delta`.
  - On every monthly due date boundary, reset the rational accumulator and `booked_since_due` to `0`.

---

## 5. Full Loan Servicing (`evaluateServicingLoan`)

- **Billing Models (`AMORTIZED`, `DAILY_SIMPLE_INTEREST`, `MONTHLY_ON_BALANCE`):**
  - `AMORTIZED`: Scheduled-interest billing with early payoff settlement on payment date (`#30`). Paying future bills ahead preserves real `remainingPrincipalCents` and tracks prepaid future scheduled interest separately in `summary.unearnedInterestPaidCents` (`#80`).
  - `DAILY_SIMPLE_INTEREST`: Continuous day-count accrual across receipts, rate changes, and balance modifications.
  - `MONTHLY_ON_BALANCE` (#44, #49, #56, #74, #77, #79, #87, flexible amortization):
    - On each due date, charges `round_rational(unpaidPrincipal * rateAtPeriodStart, periodsPerYear * 1_000_000, roundingMode)` (exact `1/12` per month; rate changes never reach back over the month before their `effectiveDate`). TILA disclosure (`report.tila`) is derived directly from these exact monthly-on-balance bills (`#79`).
    - **`partialMonths: 'WHOLE' | 'BY_DAYS' | { periodLength?: 'WHOLE' | 'BY_DAYS', extraPrincipal?: 'WHOLE' | 'BY_DAYS' }` (#56, #77) & per-deposit `extraPrincipalRule`:**
      - `'WHOLE'` (default): whole-period bills and partial-month payoff stubs (capped at 1 whole month before the next unassessed due date, #76) both use the current principal balance and the rate active at period start.
      - `'BY_DAYS'`: splits odd-length periods, mid-month rate changes, and mid-month extra principal/balance modifications by days using `convention` (honored in both live bills and projected payoffs, #83).
      - Object form `{ periodLength, extraPrincipal }` splits those two behaviors independently, and `deposit.extraPrincipalRule?: 'WHOLE' | 'BY_DAYS'` overrides extra-principal pricing on an individual deposit (#77).
    - **Early-payment window (`earlyPaymentWindowDays`, frequency-aware defaults: `15` for `MONTHLY`, `7` for `SEMI_MONTHLY`/`BI_WEEKLY`, `3` for `WEEKLY`, overridable loan-wide or per deposit via `deposit.earlyPaymentWindowDays`, #56, #74, #87):** A regular payment arriving within the window before the next due date with no unpaid prior interest or unpaid prior bills pays that upcoming bill's full monthly interest. Setting `creditUnusedDaysOnPayoff: true` (#56, #74) credits back unused days when paying off before that early-paid due date — subtracting the credit directly from `payoffQuoteCents` (and `generatePayoffSchedule` / `compareInterestMethods`), reporting `summary.unusedInterestCreditCents`, and applying the credit on closing payoff so net paid principal and interest reconcile cleanly.
    - **Payoff & near-payoff precedence (#49, #73):** Before early-window/regular logic, every non-principal-only payment is compared against the day's payoff quote (`fees + unpaidInterest + stub + principal + setAside`): covering the quote closes the loan cleanly (including on due dates and before the last bill); covering principal but falling short of the quote collects fees + interest to date first and leaves the exact shortfall owed (never dropping interest or falsely closing the loan).
    - Skipped bills add `$0` under `WAIVED`, defer to the final bill under `AT_END`, add to the next bill under `NEXT_BILL`, or add 1 month under `NEXT_PAYMENTS` (#51).
- **Two-Date Filtering (`snapshotDate` & `asKnownOnDate`, #84):**
  - If `asKnownOnDate` is set, any event (`deposit`, `refund`, `fee`, `change`, `balanceModification`, `rateOverride`) whose `enteredDate > asKnownOnDate` is excluded before replay. Likewise, a deposit's `returnedDate` is ignored if `returnEnteredDate > asKnownOnDate`, and a fee's `waivedDate` is ignored if `waiveEnteredDate > asKnownOnDate` (#84).
  - Only events with `effectiveDate <= snapshotDate` are applied to the snapshot state. A deposit with `returnedDate <= snapshotDate` (and `returnEnteredDate <= asKnownOnDate`) is treated as returned (not applied); for `snapshotDate < returnedDate`, the deposit remains active. Deposit refunds summing above `deposit.amountCents` are rejected fail-closed (#76).
- **Mid-Life Onboarding (`opening`) & Handoff (`closingSnapshot`, #35, #52, #69, #76, #81, #85, #96, #117):**
  - Every report emits `closingSnapshot` in the exact `ServicingOpeningState` format (`asOf`, `principalCents`, signed `unpaidInterestCents`, `accruedSinceDueDateCents`, `interestChargedThrough`, `paidAheadCents`, `unpaidFeesCents`, `setAsideCents` (#96), `nextBillDeferredInterestCents` and `atEndDeferredInterestCents` (#117), `unpaidBills` with optional `remainingPrincipalCents`/`remainingInterestCents`, `nextDueDate` — empty `""` when `paymentsLeft == 0` past maturity — `paymentsLeft`, `interestOnlyPeriodsLeft` (#81), `dueDay`, `dueDays` (#85), plus optional `currentAnnualRatePct`, `permanentAnnualRatePct`, `temporaryRateUntil`, `accrualSuspended`, `currentPeriodStart`, `currentPeriodAnchorDay`, `scheduledPrincipalCents`, and exact rational DSI carry `accrualCarryExactNum` / `accrualCarryExactDen` / `accrualCarryBookedCents`).
  - Feeding `closingSnapshot` back as `opening` on a subsequent run reproduces one-piece totals with `0¢` drift across mid-month DSI, paid-ahead `MONTHLY_ON_BALANCE`, past-due `AMORTIZED`, waiting skip interest (`NEXT_PAYMENTS`, `NEXT_BILL`, `AT_END`), interest-only, semi-monthly, set-aside, past-maturity, temporary/suspended rates, and month-end/ICMA due-day anchors.
- **Dated Fees (`fees`), Automatic Late-Fee Rules (`lateFeeRule`), Per-Term Fees (`perTermFees`) & Delinquency Separation (#32, #33, #47, #48, #66, #92):**
  - A dated fee is active on date `d` iff `effectiveDate <= d` and (`waivedDate` is absent or `d < waivedDate` or `waiveEnteredDate > asKnownOnDate`).
  - Optional `lateFeeRule` (#92) evaluates every past-grace bill (`graceDays`, optional `extendGraceToBusinessDay`, flat/percent/min/max calculation, per-period cap, anti-pyramiding, returned-payment re-assessment) into `report.lateFees[]` (`MATCHES` / `MISSING` / `TOO_HIGH` / `NOT_DUE`), and when `applyToLoan: true` automatically assesses owed late fees into the live loan ledger.
  - A `perTermFees` bill fee is never collected before its bill opens (`bill.openDate <= effectiveDate`) in `DAILY_SIMPLE_INTEREST` and `MONTHLY_ON_BALANCE`, and enforced by `certifyServicingLoan` (#47).
  - By default (`feesCountTowardDelinquency = false`, matching FTC `16 CFR § 444.4`), unpaid fees are tracked in `summary.unpaidFeesCents` and `summary.payoffQuoteCents`, and dated fee cash paid in a deposit fills **only** a gap that the fee itself created on due bills (or stops at the first upcoming bill, paid or not, #66) — leftover fee cash is **never** carried forward onto a later bill (#48).
- **Dated Interest Adjustments (`interestAdjustments`, #41, #50) & Forgiveness (`FORGIVE`, #50):**
  - Signed cents (`amountCents < 0` lowers unpaid interest; `amountCents > 0` increases unpaid interest) applied on `effectiveDate` without altering principal or borrower `totalPaidCents`.
  - Both `FORGIVE` interest and negative `interestAdjustments` carry full unused credit forward across subsequent bills in all three billing models (`AMORTIZED` reduces the next bill's interest and directs freed cash to principal). Principal forgiveness and `forgiveRemaining` charge-offs accrue interest up to the forgiveness date first, and a completed charge-off's `totalForgivenCents` never drifts on later snapshots.
- **Dated Changes (`changes`, #34, #40, #51, #65, #68, #78, #96, #98, #99):**
  - Applied chronologically by `effectiveDate` (combining same-day changes order-independently, #98) and never retroactively alter bills due before `effectiveDate`: `SKIP` (`NEXT_PAYMENTS`, `NEXT_BILL`, `AT_END`, `WAIVED`, optional `extendTerm`), `DUE_DATE` (optional explicit `dueDay: 1..=31` carried to subsequent months; preserves prior anchor day on the transition period, #78), `PAYMENT`, `RATE` (`KEEP`, live chronological `RECALCULATE` / `REDUCE_BY_INTEREST_SAVED`, optional `firstDueDate`, plus bounded `until`, #65, #68, #98), `TERM` (`KEEP` or live chronological `RECALCULATE`, optional `firstDueDate`, #68, #98), `ACCRUAL_SUSPEND`, `ACCRUAL_RESUME`, `FORGIVE`, `RE_AGE` (applied chronologically before later payments; `moveMissedToEnd: true` appends new end bills so the remainder lands only on the new final bill, #98), `ADD_TO_PRINCIPAL` (capitalizes `interestCents: 'ALL' | number` and/or `feesCents` into principal on `effectiveDate`, #96), `SET_ASIDE` (moves non-interest-bearing `principalCents`/`interestCents` to `setAsideCents` due on `LAST_BILL` or payoff, #96), `MODIFY` (atomic loan modification recording agreed terms in `report.modifications[]`, #99), and `CANCEL`.
- **Payment Application, Early Payoff, Past-Due Bound, Held Early Payments, Projections, Rollforwards, Owner Splits & Warnings (#29–#31, #36, #49, #60, #67, #75, #83, #89, #90, #94, #99, #102):**
  - **Past-due invariant & open-bills-to-payoff guarantee (#67, #105, #108):** `summary.totalPastDueCents <= summary.payoffQuoteCents` always holds (enforced by `certifyServicingLoan`), live `RECALCULATE` solves an even final bill using only events known on the change date (preserving IO periods, skipped-payment rules, `balanceModifications`, temporary-rate `until`, and mid-period handoffs, #105), and open bills align unconditionally (up or down, trimming excess past-due bills and marking `PAID` at `$0`) so paying every listed open bill on its due date (or `snapshotDate` if past due) closes the loan at exact `$0.00` owed and `$0.00` extra overpayment across all 3 billing models (#108).
  - **Waterfall scope:** `PER_BILL` (horizontal across bills, default) or `ALL_DUE_BILLS` (vertical: fees across all due bills, then interest across all due bills, then principal).
  - **Early installments (`#60`, `#75`):** `ON_RECEIPT` (default) or `ON_DUE_DATE` across **all 3 billing models** (`DAILY_SIMPLE_INTEREST`, `MONTHLY_ON_BALANCE`, `AMORTIZED`): when `nextDue <= snapshotDate`, posts on `nextDue`; when `nextDue > snapshotDate`, holds the payment with `heldUntilDueDate: nextDue`, `$0` allocated, and reports total held cash in `summary.heldEarlyPaymentsCents`.
  - **Excess-to-principal (`convertExcessToPrincipal` / per-deposit `excessTo`):** Limits bill coverage to bills due on or before the payment date (or the single next open bill if paying early); excess cash curtails principal directly without satisfying future installments.
  - **Payment-date invariance:** `LIFO`, `EQUAL_DISTRIBUTION`, `convertExcessToPrincipal`, and `loanPrincipalBeforeCents` always evaluate against the payment's `effectiveDate`, never `snapshotDate`.
  - **Payoff & near-payoff settlement across all 3 models (#30, #49, #73, #76, #96):** Paying `>= payoffQuote(d)` (including `setAsideCents`) closes the loan cleanly on `d` (with `AMORTIZED` stub interest computed on `remainingPrincipal + futurePrepaidPrincipal`); paying `>= remainingPrincipal(d)` but `< payoffQuote(d)` collects fees and accrued interest through `d` first and leaves the exact shortfall owed.
  - **Projected Payoff (#60, #75, #83, #96):** Every servicing summary emits `currentPaymentCents`, `projectedPayoffDate`, `projectedFinalPaymentCents` (skipping already-paid future bills, honoring MOB `BY_DAYS`, carrying exact DSI mid-period fractions, and collecting `setAsideCents` on the last bill), and `projectedRemainingPayments`.
  - **Accounting & participation helpers:** `monthEndTotals` / `monthEndPortfolioTotals` (#89) produce exact telescoping monthly rollforwards (`opening + corrections + activity == closing`); `splitBetweenOwners` (#94) allocates fees/interest/principal across fractional owners with date-ranged transfers and servicing-fee strips; `findModificationTerms` (#99) solves hardship modification terms for a target payment; `include?: ServicingReportSection[]` & `ServicingPortfolioReport.totals` (#90) enable low-memory batch portfolio runs.
  - **Validation, warnings & certificate transparency (#102, #117):** Duplicate IDs, `snapshotDate < startDate`, and non-existent `SKIP`/`DUE_DATE` targets fail closed; benign unused options emit structured `report.warnings[]` (counted in `ProofCertificateV1.warningCount`). `ProofCertificateV1.skippedChecks` explicitly lists any independent check skipped for a loan (`[]` when all ran, including `AT_END` skip loans).
  - **Daily payoff continuity (#115):** `MONTHLY_ON_BALANCE` `BY_DAYS` splits partial-month stubs on `d <= to_d`, and `AMORTIZED` computes partial-period payoff stubs on the next scheduled bill's `openingBalanceCents` (with exact-date `principal_moves` splitting for `SET_ASIDE` / `ADD_TO_PRINCIPAL`), converging continuously to the scheduled bill.
  - **Small-balance write-off:** At or past final maturity, if `0 < payoffQuote <= smallBalanceCents`, the residual balance is written off (`writtenOffSmallBalanceCents`) and the loan closes cleanly.

---

## 6. Regulation Z Appendix J APR (`generate_tila_disclosure_dated`)

- Computes disclosure strictly from origination contract terms (`12 CFR § 1026.17(b)`), excluding post-origination late fees and modifications (`12 CFR § 1026.4(c)(2)`).
- Measures unit-periods `(w, f)` backwards from each payment date to the advance date per **12 CFR Part 1026 Appendix J `(b)(3)(iv)` & `(b)(5)`**, using the payment series' shared measuring day (handling month-end series, February 28/29 clamping for 29th/30th series, multi-month 30-day leftovers, and annual `fullMonths/12 + oddDays/365`).
- Solves the exact actuarial general equation `A = sum_k P_k / ((1 + f_k * i) * (1 + i)^{w_k})` via 80-iteration bracketed bisection, returning `APR = periodsPerYear * i * 100`.

---

## 7. Verification, Forensics & Runtime Self-Consistency

- **`verifyLoan` / `verifyPortfolio` (#93, #103):** Reconstructs expected splits for `AMORTIZED` (including early payoff settlement on payment date, #70), `DAILY_SIMPLE_INTEREST`, and `MONTHLY_ON_BALANCE` loans (matching `evaluateServicingLoan`'s bill-level unpaid check and early dated-fee boundary, #55, #66), OR accepts a full `ServicingLoanInput` directly via `{ servicingLoan, posted, toleranceCents? }` (#93), accepts either fraction `annualInterestRate` or percent `annualRatePct` (#57), supports `firstDueDate` / `dueDates` / `dueDateOverrides` for `WITHIN_BILLING_PERIOD` (#62), supports `LoanPayment.principalOnly` across all 3 billing models (#63), reports closing-payoff overpayments through field comparisons + `toleranceCents` rather than throwing (#63), supports 0-payment loans, and isolates per-loan JSON & domain errors with field paths in `portfolioReport.errors` (#103).
- **`compareInterestMethods({ loan, deposits?, a, b, closeOn? })` (#58, #74, #75):** Runs two interest-calculation rule sets (`a` vs `b`: billing model, day count, rounding, early-payment window, partial-month rule including `{ periodLength, extraPrincipal }`, unused-day payoff credit) side-by-side over the same payment history (with optional closing payoff on `closeOn`), returning per-payment interest/principal/balance diffs, total interest diff, payoff diff, and per-row cause classification anchored to the oldest bill touched by each deposit.
- **`explainLoanDifferences` / `explainPortfolioDifferences` (#88, #93, #103):** Accepts either simplified `Loan` or full `ServicingLoanInput` (`{ servicingLoan, posted }`). For each differing payment (continuing from reported balance afterward to separate new errors from carry-over), tests **all** exact-to-the-cent hypotheses (`DAY_COUNT` collecting all matches, `ROUNDING_MODE` collecting all matches, `PAYMENT_DATE` `±31` days, `RATE_CHANGE_DATE` full range, `WRONG_RATE`, `RATE_CHANGE_MISSED`, `BOTH_ENDPOINTS_INCLUSIVE`, `DUPLICATE_PAYMENT`, `INTEREST_CAPITALIZED`, `SPLIT_REVERSED`, `FEE_SKIPPED`, plus `INPUT_LIMITATION`), ranks matching causes by how many later payments they also explain (with exact contract-rate causes outranking solved `WRONG_RATE` on ties), and groups portfolio loans by primary cause.
- **`certifyServicingLoan` (`proof-certificate.v1`):** Runs 7 runtime **self-consistency & conservation** checks (`consistencyScope: "SELF_CONSISTENT_RUNTIME_INVARIANTS"`) plus `warningCount` (#102), including `#47` early-fee collection rejection, `#65` independent rate/suspension cross-check, `#67` `totalPastDueCents <= payoffQuoteCents`, `#80` `AMORTIZED` `unearnedInterestPaidCents`, `#96` `setAsideCents` payoff conservation, `#107` single-deposit `MONTHLY_ON_BALANCE` bill-vs-trace split parity (`INV_BILL_CONSERVATION`), `#108` unconditional behavioral open-bills-closure replay asserting `payoffQuoteCents == 0 && extraOverpayment == 0` (`INV_SCHEDULE_CONSERVATION`), and per-period/post-maturity ICMA anchor reconciliation (#53, #72, #73). `status: "CERTIFIED"` certifies that the library's outputs are internally self-consistent and satisfy conservation laws — it is **not** an external legal/regulatory audit.
