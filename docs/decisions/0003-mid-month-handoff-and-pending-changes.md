# 0003: Mid-month hand-off state and pending changes

- **Status:** accepted
- **Issues:** #168, #169, #193, #194, #195
- **Models:** all three (`DAILY_SIMPLE_INTEREST`, `MONTHLY_ON_BALANCE`, `AMORTIZED`)

## The rule

Handing a loan off on any `snapshotDate` via `closingSnapshot` → `opening` must produce the same payoff, principal, past-due balance, days past due, next bill, and projected final payment as running the loan in one piece. `closingSnapshot` carries:

1. In-period rate, advance, current-period unpaid interest, and accrual-resume boundaries (with `is_explicit = false` on the inherited rate so an explicit `RATE` change dated on `asOf` wins).
2. All fully-paid future `AMORTIZED` bills (`due > snapshotDate`) in `prepaidFuturePeriods` (keeping `nextDueDate` unchanged per #52), including across double hand-offs.
3. Dated changes that were known on or before `asKnownOnDate` whose effect falls after `snapshotDate` in `pendingChanges` — including `SKIP` (only if that due date still exists in the current schedule), `ACCRUAL_RESUME`, `RATE` with `payment: 'RECALCULATE'` and a `firstDueDate > snapshotDate` (while computing the pre-handoff `regularPaymentCents` with `KEEP`), a `DUE_DATE` for a bill strictly after `nextDueDate` (omitted once that bill is already `nextDueDate`), an active temporary `RATE` (`until > snapshotDate`, carrying its true start date and payment rule without duplicating the legacy synthetic `KEEP` entry from `temporaryRateUntil`), and a deferred permanent `RATE` waiting until an active temporary rate ends (#106, #195).
4. **Advances without `contractPaymentCents` (#194):** Recalculated payments after `balanceModifications` count only bills that ask for principal (excluding interest-only and already-agreed skipped bills) using the due dates and rate known on the day of the advance, persist in `advance_payments` across later changes and `closingSnapshot.regularPaymentCents`, and count each advance once in `closingSnapshot.scheduledPrincipalCents` (including IO bills and rebuilt `AMORTIZED` bills).
5. **Pending `SKIP` handoff contract (#193):**
   - `nextDueDate` starts at the earliest active pending `SKIP` bill at the latest, and `paidAheadCents` holds all payments applied to bills from `nextDueDate` onward.
   - `paymentsLeft` omits the extra bill(s) appended by pending `SKIP`s with `extendTerm: true` (the receiving run adds them again when applying `pendingChanges`).
   - Waiting skip interest (`nextBillDeferredInterestCents`, `atEndDeferredInterestCents`, and `NEXT_PAYMENTS`) travels in full; `unpaidInterestCents` is reduced by the portion already paid ahead, so it may be negative on `DAILY_SIMPLE_INTEREST` / `MONTHLY_ON_BALANCE`.
   - `with_pending_changes` retains non-empty-id `SKIP` markers in `opening.pendingChanges` so `SKIP_ALREADY_PAID` does not drop a skip that was agreed before `paidAheadCents` came in (while a caller overriding the same `id` with `effectiveDate > opening.asOf` still runs the already-paid probe).
   - `prepaidFuturePeriods` (`AMORTIZED`) excludes earned waiting interest from earlier skipped months and stops before `first_future_bill_idx`.
   - Non-`Amortized` `scheduledPrincipalCents` is emitted whenever `plan != default_sched_prin` (not only when `plan > remaining_principal`), preserving exact `NEXT_BILL` schedules across late/partial payments and post-`MODIFY` skips.
   - When pending `SKIP` coexists with pending `TERM` or `RATE` (`RECALCULATE` with future `firstDueDate`), the pre-recalculation snapshot keeps non-`TERM`-created pending skips in the snapshot run (dropping only skips targeting a bill created by the dropped pending `TERM`).

## Where it comes from

Our decision (SameMathCo), enforcing Law 2 in [`docs/QA.md`](../QA.md#1-the-laws-every-loan-has-to-keep) (handoff invariance). We found no public source specifying mid-month servicing hand-off snapshots for unsecured consumer loans.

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

Law 2, `tests/reports/hand-off-after-a-change.test.mjs`, `tests/reports/agreed-before-the-hand-off.test.mjs`, `tests/reports/skip-extra-money-hand-over.test.mjs`, `tests/reports/advance-and-the-new-payment.test.mjs`, `tests/reports/hand-over-with-a-later-due-date-or-a-temporary-rate.test.mjs`, `crates/twinpencils-core/tests/integration/issue_168_169_suite.rs`, `crates/twinpencils-core/tests/integration/issue_193_suite.rs`, and `crates/twinpencils-core/tests/integration/issues_194_195_suite.rs`.
