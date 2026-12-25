# 0001: Where money that is sent back is taken from

- **Status:** accepted
- **Issues:** #147, #160, #163, #171
- **Models:** the same steps in all three. The interest differs, see the example

## The rule

A refund takes back the last thing the money did, and from the refund date on the loan looks as if only the money that was kept had been paid.

1. Money still held for the borrower.
2. Principal the payment paid on top of its bills.
3. Principal other payments paid only because they were more than the bill (`convertExcessToPrincipal`). A payment meant for principal only (`applyTo: ['PRINCIPAL']`) is left alone.
4. Money on bills that aren't due yet, the last bill first, whichever payment it came from. This step doesn't apply to a loan that was paid off.
5. The payment's own bills, backwards: the last bill it paid first, and on each bill the reverse of the order it was paid in.
6. The other payments' bills in the same way, the last payment first.

A bill that was due opens again only if the money that was kept doesn't cover it. It is late from the refund date.

**A refund never undoes a change.** What was agreed, forgiven, set aside or charged between the payment and the refund stays; schedule-rebuilding changes (`forgiveRemaining: true`, `MODIFY` Phase B, `FREQUENCY`, `RE_AGE`, and payment recalculation without paid-ahead principal absorption) wait until after the refund date so they don't rebuild from cash that is about to be returned.

## Where it comes from

Our decision. The contract says what the borrower owes, and a borrower who paid every bill that was due isn't late. We know of no published standard that gives the order.

## Example, worked by hand

$10,000.00 at 12% for 12 months from 2026-01-01, 30/360, $888.49 on the 1st. $888.49 is paid twice on February 1, and $888.49 goes back on February 10.

- February 1: $100.00 of interest and $788.49 of principal. $9,211.51 is left. The second payment covers the March bill.
- February 10: the second payment goes back. March is open, February stays paid.
- February 25: one bill was due and one payment was kept, so **$0.00 is past due**.
- Payoff on February 25 in `AMORTIZED`: 9,211.51 + 9,211.51 x 12% x 24 / 360 = **$9,285.20**. Paying early saves nothing there, so sending the money back costs nothing.
- In `DAILY_SIMPLE_INTEREST` and `MONTHLY_ON_BALANCE` the balance was $888.49 lower for 9 days: 8,323.02 x 12% x 9 / 360 + 9,211.51 x 12% x 15 / 360 = 71.03, payoff **$9,282.54**.

It makes no difference which of the two payments the refund is recorded on.

## Readings we rejected

| Reading | What it would give in the example | Why not |
|---|---|---|
| Undo the payment the refund names: all its principal first, then its interest (0.11.0 to 0.14.0) | February opens again: $888.49 past due and 15 days late on February 25 | One bill was due and one payment was kept |
| Date the refund back to the day of the payment (up to 0.10.0) | $9,285.20 in `DAILY_SIMPLE_INTEREST` | The money was there for 9 days and saved $2.66 of interest |
| Run the days before the refund again without the changes that fell on them | An amount forgiven in between is owed again (#171) | The lender gave it up |
| Run schedule rebuilds (`forgiveRemaining`, `MODIFY`, `FREQUENCY`) while refundable future-bill cash is still sitting on the loan (PR #173 initial) | `forgiveRemaining` closes on Mar 10 and reopens for $891.17 on Mar 20 | Cash that goes back must not trigger irreversible schedule closure/rebuild |

## What changes for existing loans

Loans with a refund of a payment that also paid bills not due yet, and loans with changes (`FORGIVE`, `SET_ASIDE`, `ADD_TO_PRINCIPAL`, `MODIFY` `unpaidInterest`) between a payment and its refund.

## Tests

Laws 3, 6 and 7 in [`docs/QA.md`](../QA.md#1-the-laws-every-loan-has-to-keep), `tests/reports/amortized-refunds.test.mjs`, `tests/reports/change-before-a-refund.test.mjs`.
