# 3. Dates

Most wrong results come from a right date in the wrong field. Three questions sort them:

- **When did it happen?** `effectiveDate`. A payment, a fee, a refund, or the day a change was agreed.
- **Which bill is it for?** `dueDate`, `firstDueDate`, `billDueDate` or `period`.
- **When did we know about it?** `enteredDate`, and `asKnownOnDate` for the whole report.

## The dates of the loan

<!-- options: ServicingLoanInput -->
| Option | What it does | Use it when | If you leave it out |
|---|---|---|---|
| `startDate` | The day interest starts. | Always. Take the day the money went out if the agreement counts interest from there, not the day it was signed. | Required |
| `snapshotDate` | The day you look at the loan. Payments, fees and changes with a later `effectiveDate` are left out. Those of that same day count. | Always. For a payoff letter it is the payoff day. For the whole history of a closed loan, a day after the last payment. | Required |
| `firstDueDate` | The due date of the first bill. The first period may be longer or shorter than the others, and its interest follows. | The first bill is not exactly one period after `startDate`. | One period after `startDate` |
| `dueDay` | The day of the month for all later bills, 1 to 31. Short months use their last day. It has to fit `firstDueDate`. | Bills are due on the 29th, 30th or 31st and the first one falls in a short month. | The day of `firstDueDate`, or of `startDate` |
| `dueDays` | The two days of the month on a twice-a-month loan, for example `[15, 31]`. 31 means the last day of the month. | `paymentFrequency: 'SEMI_MONTHLY'` | Taken from the first due date and about half a month later |
| `dueDateOverrides` | Gives single bills another due date. The other bills keep theirs. | A date was printed differently from the start, for example because of a weekend. If the date was changed later by agreement, use the `DUE_DATE` change (page 9). | No bill moves |
| `preBillDays` | A bill counts as open this many days before it is due. It changes `bills[].openDate`, the status `OPEN` and the open-bill counts, and no amounts. | Your system sends the bill ahead, for example 21 days before. | 0: a bill opens on its due date |
| `asKnownOnDate` | Builds the report as you would have seen it on that day. Everything with a later `enteredDate` is left out. | You want to repeat an old statement or letter, before a correction came in. | Everything counts, whenever it was entered |

<!-- options: ServicingDueDateOverride -->
| Option | What it does | Use it when | If you leave it out |
|---|---|---|---|
| `period` | The number of the bill, from 1. With `opening` (page 12), 1 is the first bill after the hand-over. | Always | Required |
| `dueDate` | The new due date of that bill. | Always | Required |
| `reason` | A note. It changes nothing. | You want to keep the why. | No note |

```js
import { init, evaluateServicingLoan } from '@samemathco/twinpencils-core';
await init();

const loan = {
  id: 'EX-3',
  name: 'Dates',
  startDate: '2026-01-01',
  snapshotDate: '2026-02-20',
  principalCents: 1_000_000,
  annualRatePct: 12,
  termMonths: 12,
  contractPaymentCents: 88_849,
  billingModel: 'DAILY_SIMPLE_INTEREST',
  allocationStrategy: 'FIFO',
  convention: 'ACTUAL_365',
  roundingMode: 'ROUND_HALF_UP',
};
const dueDates = (options) => evaluateServicingLoan({ ...loan, ...options }).bills.slice(0, 4).map((b) => b.dueDate);

dueDates({}); // => ['2026-02-01', '2026-03-01', '2026-04-01', '2026-05-01']
dueDates({ firstDueDate: '2026-02-28' }); // => ['2026-02-28', '2026-03-28', '2026-04-28', '2026-05-28']
dueDates({ firstDueDate: '2026-02-28', dueDay: 31 }); // => ['2026-02-28', '2026-03-31', '2026-04-30', '2026-05-31']
dueDates({ paymentFrequency: 'SEMI_MONTHLY', termMonths: 24, firstDueDate: '2026-01-15', dueDays: [15, 31] }); // => ['2026-01-15', '2026-01-31', '2026-02-15', '2026-02-28']
dueDates({ dueDateOverrides: [{ period: 2, dueDate: '2026-03-02' }] }); // => ['2026-02-01', '2026-03-02', '2026-04-01', '2026-05-01']
```

## The day itself

A bill is due on its due date and late from the next day on. Interest is counted up to `snapshotDate`, and the day itself is not charged yet.

```js
const on = (snapshotDate) => evaluateServicingLoan({ ...loan, snapshotDate });
[on('2026-02-01').bills[0].status, on('2026-02-02').bills[0].status]; // => ['OPEN', 'PAST_DUE']
on('2026-01-01').summary.payoffQuoteCents; // => 1_000_000
on('2026-01-02').summary.payoffQuoteCents; // => 1_000_329
```

## Which date goes where

| You know | On | Field |
|---|---|---|
| The day a payment counts as received | `deposits[]` | `effectiveDate` |
| The day a payment bounced | `deposits[]` | `returnedDate` |
| The day money was sent back | `deposits[].refunds[]` | `effectiveDate` |
| The day a fee was charged | `fees[]` | `effectiveDate` |
| The day a change was **agreed** | `changes[]` | `effectiveDate` |
| The bill a skip or a new due date is **for** | `changes[]` | `dueDate` |
| The first bill with the new payment, rate or term | `changes[]` | `firstDueDate` |
| The day anything was typed into your system | on each of them | `enteredDate` |

## The mistake to avoid: a change dated on its bill

A skip of the April bill, agreed on March 20, has `effectiveDate: '2026-03-20'` and `dueDate: '2026-04-01'`. If you put the bill's date in both fields and look at the loan on March 25, the change has not happened yet: it is left out and emits `CHANGE_AFTER_SNAPSHOT`.

```js
const april = (effectiveDate) =>
  evaluateServicingLoan({
    ...loan,
    snapshotDate: '2026-03-25',
    changes: [{ type: 'SKIP', id: 'S1', effectiveDate, dueDate: '2026-04-01' }],
  }).bills[2].totalDueCents;

april('2026-03-20'); // => 0
april('2026-04-01'); // => 88_849
```

## What you knew, and when

A payment of February 1 was typed in on February 10. On February 5 the loan looked late. Both views are right, and you can have both.

```js
const deposits = [{ id: 'P1', effectiveDate: '2026-02-01', enteredDate: '2026-02-10', amountCents: 88_849 }];
const seen = (asKnownOnDate) => evaluateServicingLoan({ ...loan, snapshotDate: '2026-02-05', asKnownOnDate, deposits }).highlights.daysPastDue;
seen('2026-02-05'); // => 4
seen('2026-02-20'); // => 0
```

`asKnownOnDate` can be later than `snapshotDate`, as in the last line: "how should February 5 have looked, now that we know everything?" Set `enteredDate` on every payment, fee, refund and change that was typed in later than it happened. Month-end reports need it too (page 15).

Next: [billing models](./04-billing-models.md).
