# 0011: Same-day event ordering

- **Status:** accepted
- **Issues:** #98, #134, #171, #204, #212, #315, #319
- **Models:** all three (`DAILY_SIMPLE_INTEREST`, `MONTHLY_ON_BALANCE`, `AMORTIZED`)

## The rule

When multiple events share the same civil date `d`, they are processed in seven deterministic, input-order-independent phases (except that same-day cash deposits keep input order for ties, and multiple same-day `MODIFY` agreements run sequentially in input order per #204):

1. `FORGIVE` with `forgiveRemaining: false` and `effectiveDate <= d` (plus prior-date settlement `FORGIVE` with `forgiveRemaining: true` and `effectiveDate < d`).
2. `ADD_TO_PRINCIPAL` and `SET_ASIDE` changes with `effectiveDate <= d`.
3. `RE_AGE` changes with `effectiveDate <= d`.
4. Balance modifications (`balanceModifications`) and due-date billing events with `effectiveDate <= d`.
5. Dated `fees` (plus auto-assessed `lateFeeRule` fees when `applyToLoan: true`) and `interestAdjustments` with `effectiveDate <= d`.
6. Cash `deposits` with `effectiveDate == d` (input order for ties). Forward-dated cash refunds on `d` follow [ADR 0001](./0001-money-sent-back.md) and run before schedule rebuilds (`forgiveRemaining`, `MODIFY` Phase B, `FREQUENCY`, `RE_AGE`, #171).
7. Same-day settlement `FORGIVE` (`forgiveRemaining: true`, `effectiveDate == d`), combined same-day `RATE` / `TERM` / `PAYMENT` recalculation batch, and same-day `MODIFY` (`effectiveDate == d`).
   - **When bills were overdue before Phase 6 deposits (#315, #319 Point 10):** The recalculated payment uses the pre-payment balance minus principal paid **beyond** the overdue bills. Paying nothing, `$0.01`, half, or all of what is due on `d` produces the **same** future bills; paying more than due or extra principal lowers the new payment.
   - **Same-day `MODIFY` with `pastDueBills: 'KEEP'` and `unpaidInterest: 'KEEP'` or `'ADD_TO_PRINCIPAL'` in `MONTHLY_ON_BALANCE` (#319 Point 9, #384):** The pre-modify stub settles before Phase 6 deposits reduce the balance so paying an open bill on the `MODIFY` day cannot change the new plan's payment. When `unpaidInterest: 'FORGIVE'`, Phase 6 deposits pay open bills first and Phase 7 drops whatever unpaid interest remains.

## Where it comes from

Our decision (SameMathCo). We found no published standard specifying a universal same-day event phase ordering for unsecured consumer loans. Money sent back (refunds and reversals) is covered separately in [ADR 0001](./0001-money-sent-back.md).

## Example, worked by hand

`$10,000.00` at `12.00%`, 12 months, `THIRTY_360`, payment `$888.49` due on the 1st. On `2026-03-01` (with `$8,415.14` left after February and March bills), the borrower sends a `$1,000.00` lump sum AND a `RATE` change to `6.00%` with `payment: 'RECALCULATE'` takes effect on `2026-03-01`:

- **Phase 6 runs before Phase 7:** The `$1,000.00` deposit reduces principal to `$7,415.14` first.
- **Phase 7 recalculates on `$7,415.14`:** Remaining 10 payments at `6.00%` solve to a lower payment based on `$7,415.14` rather than `$8,415.14`.

Likewise, if a partial `FORGIVE` of `$500.00` unpaid interest and an `ADD_TO_PRINCIPAL` (`interestCents: 'ALL'`) share the same day, Phase 1 forgives `$500.00` first and Phase 2 capitalizes only what remains.

When a bill is already overdue on the recalculation day (e.g., March is unpaid on March 15 when a `RATE` change to `8.00%` takes effect), paying `$0.00`, `$0.01`, `$444.24`, or the full overdue `$888.49` on March 15 produces identical future bills because none of those payments go beyond the overdue bill; paying `$1,888.49` lowers the future bills by the `$1,000.00` principal paid beyond the due bill.

## Readings we rejected

| Reading | What it would give | Why not |
|---|---|---|
| Process events in JSON array order | Reordering `changes[]` changes balances, payments, and payoffs | Breaks order independence (#98) |
| Run `RATE`/`TERM` recalculation before same-day deposits | Lump sum on the rate-change date fails to lower the recalculated payment | Surprising for borrowers and breaks #134 |
| Run `ADD_TO_PRINCIPAL` before same-day `FORGIVE` | Capitalizes interest that was forgiven on the same day | Violates Phase 1 -> Phase 2 relief ordering (#134) |

## What changes for existing loans

None — documents existing deterministic ordering across all three billing models.

## Tests

`crates/twinpencils-core/tests/integration/issues_79_to_104_suite.rs`, `crates/twinpencils-core/tests/integration/issues_131_132_134_suite.rs`, `crates/twinpencils-core/tests/integration/issue_170_171_172_174_175_179_suite.rs`, `crates/twinpencils-core/tests/integration/issues_200_to_204_suite.rs`, and `scripts/ci/laws-on-every-event.test.mjs`.
