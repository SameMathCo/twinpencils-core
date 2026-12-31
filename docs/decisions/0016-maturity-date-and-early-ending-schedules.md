# 0016: Canonical `summary.maturityDate`, early-ending schedules, and unconditional open-bills closure verification

- **Status:** accepted
- **Issues:** #243, #244, #245, #246
- **Models:** `AMORTIZED`, `DAILY_SIMPLE_INTEREST`, `MONTHLY_ON_BALANCE`

## The rules

1. **Canonical maturity date (`summary.maturityDate`):** A loan's maturity date is the term's **last scheduled due date** (`bill_dates.last()`, ISO `YYYY-MM-DD`, emitted as `ServicingSummary.maturityDate`). When an agreed payment exceeds the level payment and leaves trailing `$0.00` bills, maturity does **not** move earlier to the last non-zero bill.
   - `highlights.maturedBalanceCents` is non-zero strictly when `!isPaidInFull && !isCanceled && payoffQuoteCents > 0 && summary.maturityDate < snapshotDate`.
   - `post_maturity_interest_cents` in `DAILY_SIMPLE_INTEREST`, `MONTHLY_ON_BALANCE`, and `closingSnapshot` handoffs (`handoff.rs`) counts strictly after `summary.maturityDate` (never after the last non-zero bill).
   - `AMORTIZED` payoff and report builders agree on pre-maturity stub interest: no phantom stub interest is added when the next scheduled bill has `opening_balance_cents == 0 && scheduled_principal_cents == 0 && due_unpaid_prin >= rem_prin_raw`.
2. **Early-ending schedule bill waking (`#243`):** When late payments leave principal or interest unpaid beyond the last non-zero bill before `summary.maturityDate`, the projection wakes the first trailing `$0.00` future bill with the exact remaining amount and accrued interest to its due date (and refreshes `summary.nextUpcomingDueDate`):
   - On `MONTHLY_ON_BALANCE`, if the woken bill's due date falls inside the early window already assessed (`due_y <= mob_last_assessed`), it adds `0¢` extra interest; otherwise it uses `compute_mob_projected_period_interest`.
   - On `DAILY_SIMPLE_INTEREST`, the woken bill continues active `WITHIN_BILLING_PERIOD`, `KEEP_FRACTION`, or `PER_PAYMENT` rounding state (including `THIRTY_360_US` stretch origins) so paying the woken bill matches payoff to the cent.
3. **Rule `L-1` tolerance base & multi-bill post-maturity handoff (`#245` Q5):** When the term's last bill was originally `$0.00` (early-ending schedule) and is woken by post-maturity interest, Rule `L-1` (`delinquencyThresholdPctBps`) judges the percentage threshold against the **last non-zero bill's original `totalDueCents`**, not `$0.00`. On post-maturity handoffs, `opening_sat` requires **all** `opening.unpaidBills` satisfied and `owed_at_mat <= sat_sum`.
4. **Post-maturity refund above extra overpayment (`#244`):**
   - A bill reopened by a post-maturity cash refund counts lateness from `max(last_due, bill_reopen_due_floor)` so DPD advances smoothly by 1 per day from the refund date without jumping back to the old due date.
   - When rebuilding reopened bills after payoff post-maturity, every earlier bill with `total_paid_cents < total_due_cents` settles at its actual paid totals before adding `(reopen_prin, reopen_int)` onto the final bill so `totalDueCents - totalPaidCents == remainingDueCents` on every bill.
5. **Unconditional open-bills closure check (`#245` Item 4):** `certifyServicingLoan` runs `open_bills_closure_replay` even when every open bill is past due (`last_open_due < snapshotDate`), emits `ProofCertificateV1.closureChecked: boolean`, enforces zero-tolerance non-zero DPD (`#246`), and rejects unbilled principal left behind by listed open bills (accounting for `#48`/`#154`/`#161` fee-credited bills under `feesCountTowardDelinquency: false` on `AMORTIZED`).

## Where it comes from

SameMathCo design decisions resolving multi-definition ambiguity on early-ending schedules while preserving `#240`/`#241` post-maturity non-forgiveness (ADR `0012`), Rule `L-1` (`65 FR 36903`), forward cash refund semantics (ADR `0001`), and `CALCULATION_SPEC.md` §5's unconditional open-bills-to-payoff guarantee.

## Example, worked by hand

`$1,000.00` at `12.00%`, 12 months from `2027-01-01`, `ACTUAL_365`, due on the 1st, agreed payment `$130.00` (schedule ends with `$5.41` on `2027-10-01` on `DSI`, followed by `$0.00` bills through `2028-01-01`):

- `summary.maturityDate` is **`2028-01-01`** across all three billing models (`AMORTIZED`, `DAILY_SIMPLE_INTEREST`, `MONTHLY_ON_BALANCE`).
- Paying `$130.00` on `2027-02-01`..`2027-09-01` and nothing after:
  - On `2027-12-15` with `$5.40` tolerance, `post_maturity_interest_cents` is `0¢` (not yet past `2028-01-01`), so `2027-10-01` (`$5.41` left) stays `PAST_DUE` and `closingSnapshot.unpaidBills` marks `delinquencySatisfied: false`.
  - On `2028-01-15` with `$0` tolerance, the woken `2028-01-01` bill is **`14` days past due** on `DAILY_SIMPLE_INTEREST` and `MONTHLY_ON_BALANCE` (`totalPastDueCents === payoffQuoteCents`, and a 10-day `$15.00` late fee triggers on `2028-01-01`), whereas on `AMORTIZED` the `2028-01-01` bill stays `PAID` (ADR 0016 / post-maturity off-bill accrual).
- Paying `$100.00` on each due date through `2027-10-01`:
  - Seen `2027-10-15`, `2027-11-15`, or `2027-12-15`, `certifyServicingLoan` sets `closureChecked: true` and never silently certifies an unbilled-principal gap.

## Readings we rejected

| Reading | What it would give | Why not |
| --- | --- | --- |
| Define maturity as the last non-zero bill (`2027-10-01`) | `AMORTIZED` disagreed between report, `maturedBalanceCents`, and `payoff.rs`; `DSI` subtracted post-maturity interest from an unpaid `2027-10-01` bill and marked it current (`#246`) | Breaks contract term maturity and caused false `delinquencySatisfied: true` and `0` DPD |
| Use `$0.00` as the Rule `L-1` base on a woken term-end bill | Any `$0.01` woken bill exceeded `90%` tolerance (`$0.00`) | Distorts early-ending schedules under Rule `L-1`; last non-zero bill's original `totalDueCents` represents the agreed payment size |
| Skip `open_bills_closure_replay` when `last_open_due < snapshotDate` | Emitted `CERTIFIED` when listed bills left unpaid principal (`#245` Item 4) | Violates `CALCULATION_SPEC.md` §5's unconditional closure contract |
| Anchor reopened post-maturity DPD to the original due date | DPD jumped `60 -> 135` in one day when the first cent of interest accrued (`#244` A) | Contradicts `#147`/`#153`/`#163` forward cash-refund non-retroactivity |

## What changes for existing loans

- Loans with a full non-zero schedule (`bill_dates.last()` equals the last non-zero bill) keep identical numbers; `summary.maturityDate` and `ProofCertificateV1.closureChecked` are additive fields.
- Early-ending schedules and post-maturity refunds change as documented in `CHANGELOG.md` (`v0.20.0`).

## Tests

- `crates/twinpencils-core/tests/integration/issues_243_to_246_suite.rs`
- `tests/reports/leftover-after-an-early-last-bill.test.mjs`
- `tests/reports/leftover-bill-matches-the-payoff.test.mjs`
- `tests/reports/refund-above-the-extra-after-maturity.test.mjs`
- `tests/reports/amortized-after-the-last-bill-with-money-due.test.mjs`
- `tests/reports/the-certificate-checks-what-the-listed-bills-leave.test.mjs`
- `tests/reports/ninety-percent-when-the-schedule-ends-early.test.mjs`
- `tests/reports/when-the-schedule-ends-before-the-term.test.mjs`
- `scripts/ci/laws-on-every-event.test.mjs`
