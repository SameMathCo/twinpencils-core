# 0008: Daily simple interest rounding rules

- **Status:** accepted
- **Issues:** #26, #62, #145, #212
- **Models:** `DAILY_SIMPLE_INTEREST` (in `replayDsiLoan`, `verifyLoan`, and `evaluateServicingLoan`)

## The rule

A `DAILY_SIMPLE_INTEREST` loan rounds accrued interest according to one of three explicit `interestRoundingRule` options:

1. **`PER_PAYMENT` (default):** Each constant-rate accrual stretch `[cursor, end)` rounds once with `round_rational(P * R * yf_num, 1_000_000 * yf_den, roundingMode)` and adds the rounded cents to `unpaidInterest`. Moving a due date never splits a constant-rate stretch.
2. **`WITHIN_BILLING_PERIOD`:** Maintains an exact reduced rational accumulator `exact_num / exact_den` since the last billing due date (real schedule due dates in servicing, or `firstDueDate` / `dueDates` / `dueDay` in `replayDsiLoan`). At every payment date and due date, books `max(round_rational(exact_num, exact_den, mode) - booked_since_due, 0)` into `unpaidInterest`, then resets the accumulator on each due date.
3. **`KEEP_FRACTION`:** Carries the exact unrounded rational remainder (`accrualCarryExactNum / accrualCarryExactDen`) across payment and billing boundaries until all unpaid interest owed is cleared (a payment that clears all interest drops any remaining sub-cent fraction).

## Where it comes from

Our decision (SameMathCo). We found no single public rule governing rounding frequency on unsecured consumer daily-simple-interest loans. The closest published rule is for municipal bonds, where interest is carried at ten decimal places inside the calculation and rounded once (half a cent up) at the result ([MSRB Rule G-33(d)](https://www.msrb.org/Rules-and-Interpretations/MSRB-Rules/General/Rule-G-33)).

## Example, worked by hand

`$10,000.00` at `12.00%`, `ACTUAL_365`, `ROUND_HALF_UP`, due on the 1st. Daily interest is `10,000 × 0.12 / 365 = 3.287671...` dollars (`328.7671...` cents per day).

Two payments arrive mid-month: 1 day of interest on Jan 2, another 1 day on Jan 3, and 29 more days on Feb 1 (31 days total):

- **`PER_PAYMENT`:**
  - Jan 2 (1 day): `328.7671¢ -> $3.29`
  - Jan 3 (1 day): `328.7671¢ -> $3.29`
  - Feb 1 (29 days): `29 × 328.7671¢ = 9,534.2466¢ -> $95.34`
  - Sum: `$3.29 + $3.29 + $95.34 = $101.92`.
- **`WITHIN_BILLING_PERIOD`:**
  - Jan 2 (1 day exact): `328.7671¢ -> $3.29` (`booked = $3.29`)
  - Jan 3 (2 days exact): `657.5342¢ -> $6.58`, delta = `$6.58 - $3.29 = $3.29`
  - Feb 1 (31 days exact): `10,191.7808¢ -> $101.92`, delta = `$101.92 - $6.58 = $95.34`, accumulator resets to `0`.
  - When a period produces smaller fractions (e.g. `10` days of `$0.444...` paid daily, clearing interest each day), `PER_PAYMENT` gives `$4.40`, `WITHIN_BILLING_PERIOD` books `$4.44` by period end, and `KEEP_FRACTION` gives `$4.40` (because clearing all interest owed resets the unbilled fraction; the fraction carries only while interest remains unpaid).

## Readings we rejected

| Reading | What it would give | Why not |
|---|---|---|
| Hardcode one rounding rule globally | Cannot match servicers that round per receipt vs per billing period vs exact fractional carry | Real servicing ledgers legitimately differ by `±1¢` per split |
| Reset `WITHIN_BILLING_PERIOD` on calendar month ends instead of real due dates | Splits across the wrong boundary when `dueDay != 1` or a due date moved | Fails due-date alignment (#62) |
| Discard fractional carry on handoff (`closingSnapshot -> opening`) | Drifts by `±1¢` on mid-month handoffs under `KEEP_FRACTION` | Breaks handoff invariance (Law 2) |

## What changes for existing loans

None — documents existing options (`PER_PAYMENT` default, `WITHIN_BILLING_PERIOD`, `KEEP_FRACTION`).

## Tests

`crates/twinpencils-core/tests/integration/issues_23_to_40_suite.rs`, `crates/twinpencils-core/tests/integration/issues_47_to_60_suite.rs`, `crates/twinpencils-core/tests/integration/issues_147_148_149_and_145_suite.rs`, and `crates/twinpencils-core/src/lib.rs`.
