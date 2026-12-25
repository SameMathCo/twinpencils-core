# 0003: Mid-month hand-off state and pending changes

- **Status:** accepted
- **Issues:** #168, #169
- **Models:** all three (`DAILY_SIMPLE_INTEREST`, `MONTHLY_ON_BALANCE`, `AMORTIZED`)

## The rule

Handing a loan off on any `snapshotDate` via `closingSnapshot` → `opening` must produce the same payoff, principal, past-due balance, days past due, next bill, and projected final payment as running the loan in one piece. `closingSnapshot` carries:

1. In-period rate, advance, current-period unpaid interest, and accrual-resume boundaries (with `is_explicit = false` on the inherited rate so an explicit `RATE` change dated on `asOf` wins).
2. All fully-paid future `AMORTIZED` bills (`due > snapshotDate`) in `prepaidFuturePeriods` (keeping `nextDueDate` unchanged per #52), including across double hand-offs.
3. Dated changes that were known on or before `asKnownOnDate` whose effect falls after `snapshotDate` in `pendingChanges` — including `SKIP` (only if that due date still exists in the current schedule), `ACCRUAL_RESUME`, and `RATE` with `payment: 'RECALCULATE'` and a `firstDueDate > snapshotDate` (while computing the pre-handoff `regularPaymentCents` with `KEEP`).

## Where it comes from

Law 2 in [`docs/QA.md`](../QA.md#1-the-laws-every-loan-has-to-keep) (handoff invariance).

## Example, worked by hand

On an `AMORTIZED` loan, a borrower pays 2 whole bills ahead (February and March due dates) and the loan is handed off on January 15. `closingSnapshot.prepaidFuturePeriods` lists both periods with their opening balance and paid interest; the second run deducts the unearned portion from payoff until each period earns out, so both runs agree to the cent.

When a `RATE` change with `payment: 'RECALCULATE'` and `firstDueDate: '2026-05-01'` is effective on `2026-03-15` and the loan is handed off on `2026-04-10`, the new rate applies on `2026-03-15`, April's bill keeps the old `regularPaymentCents`, and `pendingChanges` carries the recalculation for `2026-05-01` into the second run.

## Readings we rejected

| Reading | What it would give | Why not |
|---|---|---|
| Omit paid-ahead future `AMORTIZED` periods from `closingSnapshot` | Second run forgets unearned interest and overcharges payoff | Breaks Law 2 |
| Drop `pendingChanges` on hand-off | Second run misses agreed `SKIP` or future `RATE` recalculation | Breaks Law 2 |
| Mark inherited opening rate as `is_explicit = true` | Silently overrides an explicit `RATE` change dated on `asOf` | Wrong precedence |
| Carry a `SKIP` wiped by an intervening `MODIFY` | Re-applies a dead skip on the new schedule | Wrong schedule |

## What changes for existing loans

Mid-month hand-offs after advances, early payments, rate changes, stopped interest, agreed skips, and paid-ahead `AMORTIZED` bills.

## Tests

Law 2, `tests/reports/hand-off-after-a-change.test.mjs`, `tests/reports/agreed-before-the-hand-off.test.mjs`, and `crates/twinpencils-core/tests/issue_168_169_suite.rs`.
