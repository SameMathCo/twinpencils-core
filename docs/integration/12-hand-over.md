# 12. Taking over a loan in the middle

## Do you need this?

If you have the whole history of a loan, don't use `opening`. Give the loan from its first day: it is easier to check, and nothing can get lost.

Use `opening` when
- the loan ran in another system and you have only its state on one day, or
- the history is long and you want to store the state of one day and go on from there.

<!-- options: ServicingLoanInput -->
| Option | What it does | Use it when | If you leave it out |
|---|---|---|---|
| `opening` | The state of the loan at the end of one day (`asOf`). The library goes on from there and makes no bills before that day, only the unpaid ones you list. | You take over a loan in the middle. | The loan starts new on `startDate` |

With `opening`, these fields no longer make bills: `startDate`, `principalCents`, `termMonths`, `firstDueDate`, `interestOnlyPeriods`. Leave the values of the signed agreement in them. `originationFeeRebateMethod` (page 11) still counts from them.

## From one report to the next

Every report has a `closingSnapshot`: the state of the loan at the end of `snapshotDate`, in the form that `opening` wants. Pass it on as it is, with

1. the payment now in force, if the loan has a `contractPaymentCents`: replace it with `closingSnapshot.regularPaymentCents`. A loan without `contractPaymentCents` stays without. The library takes the payment from the snapshot and works it out again after a later payout (`balanceModifications`), as in one run,
2. only what happened **after** that day. A payment, fee or change of that day or before is already in the state. If you give it again, the library emits `EVENT_ON_OR_BEFORE_OPENING` with the item's `id` and warns you so it is not overlooked.
3. A payment that is still held (`earlyInstallments: 'ON_DUE_DATE'`, page 7) is preserved automatically inside `closingSnapshot.heldPayments` (along with origination-fee rebate anchors `signedStartDate` and `earlierDueDates`).

```js
import { init, evaluateServicingLoan } from '@samemathco/twinpencils-core';
await init();

const loan = {
  id: 'EX-12',
  name: 'Hand-over',
  startDate: '2026-01-01',
  snapshotDate: '2026-04-20',
  principalCents: 1_000_000,
  annualRatePct: 12,
  termMonths: 12,
  contractPaymentCents: 88_849,
  billingModel: 'DAILY_SIMPLE_INTEREST',
  allocationStrategy: 'FIFO',
  convention: 'ACTUAL_365',
  roundingMode: 'ROUND_HALF_UP',
};
const pay = (d) => ({ id: `P-${d}`, effectiveDate: d, amountCents: 88_849 });
const before = [pay('2026-02-01'), pay('2026-03-01')]; // April was missed
const after = [pay('2026-05-02'), pay('2026-06-01')];

const first = evaluateServicingLoan({ ...loan, deposits: before });
const state = first.closingSnapshot;
const second = evaluateServicingLoan({ ...loan, opening: state, contractPaymentCents: state.regularPaymentCents, deposits: after, snapshotDate: '2026-06-10' });
const inOnePiece = evaluateServicingLoan({ ...loan, deposits: [...before, ...after], snapshotDate: '2026-06-10' });

const numbers = (r) => [r.summary.payoffQuoteCents, r.highlights.daysPastDue, r.summary.nextUpcomingDueDate, r.bills.at(-1).totalDueCents];
numbers(second); // => [690_042, 9, '2026-07-01', 90_704]
numbers(inOnePiece); // => [690_042, 9, '2026-07-01', 90_704]

evaluateServicingLoan({ ...loan, opening: state, deposits: [...before, ...after], snapshotDate: '2026-06-10' }).summary.payoffQuoteCents; // => 509_405
```

The last line shows the mistake of point 2: the February and March payments are given again, and the payoff is far too low.

Point 1 matters for a loan that was given without a payment, so that the library works it out. Here $1,000.00 more are paid out on April 10. That raises the payment, but only if the payment was not fixed at the hand-over:

```js
const { contractPaymentCents, ...unsigned } = { ...loan, convention: 'THIRTY_360' };
const paid = [...before, pay('2026-04-01')];
const payout = [{ id: 'A', effectiveDate: '2026-04-10', amountCents: 100_000 }];
const april5 = evaluateServicingLoan({ ...unsigned, deposits: paid, snapshotDate: '2026-04-05' }).closingSnapshot;
const goOn = { ...unsigned, opening: april5, balanceModifications: payout };
const lastBills = (l) => evaluateServicingLoan(l).bills.slice(-2).map((b) => b.totalDueCents);

lastBills({ ...unsigned, deposits: paid, balanceModifications: payout }); // => [100_523, 100_197]
lastBills(goOn); // => [100_523, 100_197]
lastBills({ ...goOn, contractPaymentCents: april5.regularPaymentCents }); // => [88_849, 197_890]
```

In the last line the payment stays at $888.49, and the payout waits for the last bill.

**Period numbers start consistently after a hand-over.** After a hand-over, `period: 1` in `paymentOverrides`, `dueDateOverrides`, `skippedPeriods`, and `perTermFees` is the first bill after `asOf`. Use dated changes (`PAYMENT`, `DUE_DATE`, `SKIP`, page 9) when you want to name a due date directly.

**TILA numbers.** `report.tila` of the second run is not the disclosure of the signed agreement. Keep the one of the first.

## From another system

What you must know depends on the billing model, because each model keeps interest in another place.

| Field of `opening` | `DAILY_SIMPLE_INTEREST` | `MONTHLY_ON_BALANCE` | `AMORTIZED` |
|---|---|---|---|
| `asOf`, `principalCents`, `nextDueDate`, `paymentsLeft` | Needed | Needed | Needed |
| `unpaidInterestCents` | **All** unpaid interest up to the day | Only the unpaid interest of bills that are due | 0. The interest is in the unpaid bills |
| `accruedSinceDueDateCents` and `interestChargedThrough` | Not used | Interest since the last due date, and that due date | The same |
| `unpaidBills` | `dueDate` and `remainingCents` of each bill that is not paid | The same | In addition `remainingPrincipalCents` and `remainingInterestCents` |
| `scheduledPrincipalCents` | Not used | Not used | The balance by the schedule, when extra money was paid |
| `paidAheadCents`, `unpaidFeesCents`, `setAsideCents` | When there are any | When there are any | When there are any |

The same loan on the same day, written by hand for each model:

```js
const takeOver = (billingModel, state) => evaluateServicingLoan({ ...loan, billingModel, deposits: [], opening: { asOf: '2026-04-20', nextDueDate: '2026-05-01', paymentsLeft: 9, ...state } }).summary.payoffQuoteCents;
const april = { dueDate: '2026-04-01', remainingCents: 88_849 };

takeOver('DAILY_SIMPLE_INTEREST', { principalCents: 840_975, unpaidInterestCents: 13_824, unpaidBills: [april] }); // => 854_799
takeOver('MONTHLY_ON_BALANCE', { principalCents: 841_514, unpaidInterestCents: 8415, accruedSinceDueDateCents: 5257, interestChargedThrough: '2026-04-01', unpaidBills: [april] }); // => 855_186
takeOver('AMORTIZED', { principalCents: 840_975, scheduledPrincipalCents: 760_697, accruedSinceDueDateCents: 4752, interestChargedThrough: '2026-04-01', unpaidBills: [{ ...april, remainingPrincipalCents: 80_278, remainingInterestCents: 8571 }] }); // => 854_298

const inOneRun = (billingModel) => evaluateServicingLoan({ ...loan, billingModel, deposits: before }).summary.payoffQuoteCents;
['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE', 'AMORTIZED'].map(inOneRun); // => [854_799, 855_186, 854_298]
```

**Check every loan you take over.** Evaluate it with `snapshotDate` = `asOf` and no payments. These numbers must be the ones of the old system: `summary.payoffQuoteCents`, `highlights.daysPastDue`, `summary.totalPastDueCents`, `summary.nextUpcomingDueDate`. If the payoff is off by the interest since the last due date, `accruedSinceDueDateCents` is missing or counted twice.

## The fields you fill in

<!-- options: ServicingOpeningState -->
| Option | What it does | Use it when | If you leave it out |
|---|---|---|---|
| `asOf` | The day of the state. The payments of this day are in it, the interest of this day is not yet. | Always | Required |
| `principalCents` | Principal that is still owed, without money that was set aside. | Always | Required |
| `unpaidInterestCents` | Interest that is owed and not paid; which part of it depends on the model. Below 0 it is a credit that lowers the next interest. | There is unpaid interest or a credit. | 0 |
| `accruedSinceDueDateCents` | Interest since the last due date, not yet on a bill. | `MONTHLY_ON_BALANCE` and `AMORTIZED`, when you take over between two due dates. | 0 |
| `interestChargedThrough` | The day up to which bills have charged interest: the last due date. | Always together with `accruedSinceDueDateCents`. Without it, this interest can be counted twice after the next due date. | `asOf` |
| `unpaidBills` | The bills that are due and not fully paid. They decide the days past due. | A bill is unpaid. | None: the loan counts as current |
| `nextDueDate` | The due date of the next bill. | Always, except after the last bill. | Required while `paymentsLeft` is above 0 |
| `paymentsLeft` | The number of bills after `asOf`, without the unpaid ones. | Always | Required |
| `paidAheadCents` | Money that is already on the next bill. | The borrower has paid part of it. | 0 |
| `unallocatedOverpaymentCents` | Overpayment credit held on the account as of `asOf` (e.g. after paying more than the payoff quote). Always carried in `closingSnapshot` across all 3 billing models (#350). | There is held overpayment credit. | 0 |
| `unpaidFeesCents` | Fees that are owed. | There are any. | 0 |
| `setAsideCents` | Principal that waits without interest until the last bill (`SET_ASIDE`, page 9). | There is any. | 0 |
| `scheduledPrincipalCents` | The balance the loan would have if each bill had been paid on time and nothing else. | `AMORTIZED`, when extra principal or a later bill was paid. | `principalCents` without the principal in `unpaidBills` |
| `regularPaymentCents` | The payment now in force. | `contractPaymentCents` is left out. When both are there, `contractPaymentCents` wins. | Calculated from `principalCents` and `termMonths` of the loan |
| `paymentFrequency` | How often bills come now. | A `FREQUENCY` change has taken place. | `paymentFrequency` of the loan |
| `currentAnnualRatePct` | The rate in force on `asOf`. It wins over the rate of the loan, with the warning `OPENING_RATE_OVERRIDES_CONTRACT_RATE` when they differ. | The rate is no longer the one that was signed. | The rate of the loan |
| `permanentAnnualRatePct`, `temporaryRateUntil` | The rate that comes back when a temporary one ends, and the day it ends. | A temporary rate is running. Give both, next to `currentAnnualRatePct`. | The current rate stays |
| `accrualSuspended` | No interest is counted until an `ACCRUAL_RESUME`. | Interest is stopped on `asOf`. | `false` |
| `dueDay`, `dueDays` | The due day, or the two of `SEMI_MONTHLY`. | The due day is the 29th, 30th or 31st and `nextDueDate` is in a short month. | `dueDay` and `dueDays` of the loan, else the day of `nextDueDate` |
| `interestOnlyPeriodsLeft` | How many bills from `nextDueDate` on ask only for interest. | The loan is still in its interest-only time. | 0 |

<!-- options: ServicingOpeningUnpaidBill -->
| Option | What it does | Use it when | If you leave it out |
|---|---|---|---|
| `dueDate`, `remainingCents` | The bill, and what is still missing on it. | Always | Required |
| `remainingPrincipalCents`, `remainingInterestCents` | How the missing amount is split. | Always with `AMORTIZED`. | All of it counts as principal |
| `pastDueSince` | Days past due are counted from here and not from `dueDate`. | The bill had been paid, and a refund or a return opened it again on this day. | `dueDate` |
| `delinquencySatisfied` | The bill does not make the loan past due, although something is missing. | Together with `delinquencyThresholdPctBps` (page 10), when the bill had reached that percentage. | Worked out from `originalTotalDueCents` |
| `delinquencyRemainingCents` | What the bill still needs to count as paid under `delinquencyThresholdPctBps`, when that is less than `remainingCents`. | An earlier payment counted for all of the bill before this one, so a part of it was free for this bill. `closingSnapshot` fills it in. | `remainingCents` |
| `originalTotalDueCents` | What the bill had asked for before any payment. | Part of it is paid, and a percentage is worked out from the bill: `delinquencyThresholdPctBps`, or a late fee in percent of the installment. | `remainingCents` |
| `chargedLateFeeCents` | The late fee that was already charged for this bill, so it is not charged again. New in 0.26.0. | `lateFeeRule` is set and the fee was charged before. | 0 |

## The fields only the library fills in

They are in `closingSnapshot` so that not a cent changes when a loan is handed over inside a billing period. Pass them on. Don't write them by hand, and leave them out when the state comes from another system.

<!-- options: ServicingOpeningState -->
| Field | What it holds |
|---|---|
| `accrualCarryExactNum`, `accrualCarryExactDen`, `accrualCarryBookedCents` | Daily interest before rounding, as a fraction, and the cents already booked for it. |
| `currentPeriodUnpaidInterestCents` | Daily interest: the part of `unpaidInterestCents` since the last due date. `MONTHLY_ON_BALANCE`: the part of it that a payment ahead of the due date was charged for the open month and didn't pay. |
| `currentPeriodPaidInterestCents` | Daily interest: the interest since the last due date that payments have already paid. `MONTHLY_ON_BALANCE`: the interest of the open month that a payment ahead of the due date paid. If the open month is skipped later (`SKIP` with `WAIVED` or `AT_END`, page 9), it goes on principal. |
| `currentPeriodStart`, `currentPeriodAnchorDay`, `currentPeriodClamp31st` | Where the open billing period began, its due day, and how a 31st counts in it. |
| `currentPeriodSplitDate`, `currentPeriodPreSplitInterestCents`, `currentPeriodPreSplitWholeShareInterestCents`, `currentPeriodStubPrincipalCents`, `currentPeriodSplitDeltas` | A change of the balance inside the open period: its day, the interest before it, the balance after it. `currentPeriodSplitDeltas` is new in 0.26.0. |
| `currentPeriodScheduledInterestCents`, `currentPeriodAnnualRatePct`, `currentPeriodPaymentFrequency`, `currentPeriodForcedByDays`, `currentPeriodPaymentCents`, `currentPeriodPaymentCount` | What a rate change or a new agreement inside the open period made of its interest, rate, length and payment (when the first future bill(s) kept a different payment from `regularPaymentCents`). |
| `nextBillDeferredInterestCents`, `atEndDeferredInterestCents` | Interest of a skipped month that waits for the next or the last bill (`SKIP`, page 9). |
| `delinquencyPaidAheadCents` | With `delinquencyThresholdPctBps`: extra delinquency-status credit carried forward onto `nextDueDate` beyond `paidAheadCents` when earlier payments satisfied bills within the percentage threshold. |
| `prepaidFuturePeriods` | `AMORTIZED`: bills that were paid before their time, so that a payoff gives back their interest. |
| `openBilledPrincipalCents` | `MONTHLY_ON_BALANCE` with `regularPaymentsCountFrom: 'DUE_DATE'` (page 4): principal of a bill that is due but not paid and earns no interest any more. |
| `addedInterestCents` | `AMORTIZED`: interest that a correction added and that is on no bill yet. |
| `pendingChanges` | Changes that were agreed on or before `asOf` and act on a later bill. If you give a change with the same `id` in `changes`, yours counts. |
| `heldPayments` | Payments held for a future due date (`earlyInstallments: 'ON_DUE_DATE'`, page 7) carried across the hand-over automatically. |
| `signedStartDate`, `earlierDueDates` | Original signed start date and prior bill due dates carried so origination-fee rebates keep the original schedule after a hand-over. |
| `withoutLateFees` | The same loan as if no late fee had ever been charged. `lateFeeRule.antiPyramiding` needs it (page 10). |

<!-- options: ServicingOpeningPrepaidPeriod -->
| Field | What it holds |
|---|---|
| `periodStart`, `dueDate` | The billing period that was paid before its time. |
| `openingBalanceCents`, `paidInterestCents` | The balance of that period, and the interest that was paid for it. |
| `chargedOn` | The day an early payment charged that period ahead (`MONTHLY_ON_BALANCE` with `creditUnusedDaysOnPayoff: 'SAME_DAY'` or `BY_DAYS` rate-change re-pricing). |
| `interestOnly` | `AMORTIZED`: true when this prepaid period is an interest-only period whose interest still lowers if later principal payments arrive before its due date. |

<!-- options: ServicingOpeningSplitDelta -->
| Field | What it holds |
|---|---|
| `date`, `deltaCents` | A day inside the open period, and how much the balance that bears interest changed on it. |

Next: [reading the report](./13-report.md).
