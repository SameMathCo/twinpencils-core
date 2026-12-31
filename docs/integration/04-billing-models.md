# 4. Billing models: how interest is counted

`billingModel` decides more money than any other option. It says what a late payment costs, what an early one saves, and what extra money does.

<!-- values: BillingModel -->
| Value | What it does | Use it when |
|---|---|---|
| `DAILY_SIMPLE_INTEREST` | Counts interest day by day on the principal that is really left. A payment changes the count on the day it arrives. | The agreement says that interest accrues daily, or "on the unpaid principal until paid". Most US personal loans, auto loans and student loans. |
| `MONTHLY_ON_BALANCE` | Counts one month of interest for each bill, on the balance at the start of that month. Days inside the month don't matter, unless `partialMonths` or `earlyPaymentWindowDays` says so. | The agreement charges 1/12 of the yearly rate a month on the balance. Most US mortgages, and loans that promise the same interest every month whatever day you pay. |
| `AMORTIZED` | Fixes the interest of every bill from the schedule. Early, late and extra money does not change it. Only a payoff does. | The agreement adds the interest up in advance, or the schedule itself is the promise. |

## What late, early and extra money costs

The same loan under each model: $10,000 at 12%, twelve payments of $888.49 on the first of the month, looked at on May 1. Only the March payment differs. The last line adds $1,000 to principal on March 16.

| The March payment | Daily | Monthly | Monthly, from the due date | In advance |
|---|---|---|---|---|
| 9 days late | +$2.60 | 0 | 0 | 0 |
| arrives on April 1, the next due date | +$8.28 | +$8.05 | 0 | 0 |
| arrives on May 1 | +$17.04 | +$16.93 | 0 | 0 |
| 9 days early | -$2.76 | 0 | 0 | 0 |
| 20 days early | -$6.36 | -$9.91 | -$9.91 | 0 |
| $1,000 extra on March 16 | -$15.18 | -$20.10 | -$20.10 | 0 |

"Monthly, from the due date" is `MONTHLY_ON_BALANCE` with `regularPaymentsCountFrom: 'DUE_DATE'`. A late fee comes on top (page 10).

```js
import { init, evaluateServicingLoan } from '@samemathco/twinpencils-core';
await init();

const loan = {
  id: 'EX-4',
  name: 'Billing models',
  startDate: '2026-01-01',
  snapshotDate: '2026-05-01',
  principalCents: 1_000_000,
  annualRatePct: 12,
  termMonths: 12,
  contractPaymentCents: 88_849,
  billingModel: 'MONTHLY_ON_BALANCE',
  allocationStrategy: 'FIFO',
  convention: 'ACTUAL_365',
  roundingMode: 'ROUND_HALF_UP',
};
const pay = (effectiveDate, more) => ({ id: `P-${effectiveDate}`, effectiveDate, amountCents: 88_849, ...more });
const payoff = (march, options) =>
  evaluateServicingLoan({ ...loan, ...options, deposits: [pay('2026-02-01'), { ...pay(march), id: 'MARCH' }, pay('2026-04-01'), pay('2026-05-01')] }).summary.payoffQuoteCents;
const cost = (march, options) => payoff(march, options) - payoff('2026-03-01', options);

const models = [{ billingModel: 'DAILY_SIMPLE_INTEREST' }, {}, { regularPaymentsCountFrom: 'DUE_DATE' }, { billingModel: 'AMORTIZED' }];
const costs = (march) => models.map((m) => cost(march, m));

costs('2026-03-10'); // => [260, 0, 0, 0]
costs('2026-04-01'); // => [828, 805, 0, 0]
costs('2026-05-01'); // => [1704, 1693, 0, 0]
costs('2026-02-20'); // => [-276, 0, 0, 0]

const onTime = [pay('2026-02-01'), pay('2026-03-01'), pay('2026-04-01'), pay('2026-05-01')];
const extra = { id: 'EXTRA', effectiveDate: '2026-03-16', amountCents: 100_000, applyTo: ['PRINCIPAL'] };
const owes = (m, deposits) => evaluateServicingLoan({ ...loan, ...m, deposits }).summary.payoffQuoteCents;
models.map((m) => owes(m, [...onTime, extra]) + 100_000 - owes(m, onTime)); // => [-1518, -2010, -2010, 0]
```

## Not sure which one your system uses?

Look at real statements.

1. Take a month in which a payment came ten days late. Did the interest of the next bill go up? **Yes: daily.** No: go on.
2. Take a month after extra principal was paid. Did later interest go down? **Yes: monthly. No: in advance.**

`compareInterestMethods` runs one loan under two sets of rules and shows the first payment where they part (page 14).

## Options of the monthly model

<!-- options: ServicingLoanInput -->
| Option | What it does | Use it when | If you leave it out |
|---|---|---|---|
| `billingModel` | Picks one of the three models above. | Always | Required |
| `regularPaymentsCountFrom` | When a regular payment lowers the balance that interest is counted on: the day it arrives, or its due date. It only matters for a payment that arrives **on or after the next due date** (with `partialMonths: 'BY_DAYS'`, for any late one). Monthly model only: `'DUE_DATE'` is refused on the others. | The agreement says a late payment costs a late fee but no extra interest. | `'RECEIVED'` |
| `earlyPaymentWindowDays` | A payment that arrives up to this many days before a due date pays that bill, with its full month of interest. A payment that arrives earlier than that lowers the balance for the running month. 0 to 365. Monthly model only. | Your system draws this line somewhere else, or not at all (0). | 15 days for monthly bills, 7 for twice a month and every two weeks, 3 for weekly |
| `partialMonths` | What happens when a month is not a plain month: extra principal in the middle, or a first period of odd length. One word for both, or an object to set them apart. Monthly model only. | Extra principal has to count from the day it arrives, or a long first period has to be charged by its days. | `'WHOLE'` |
| `creditUnusedDaysOnPayoff` | When a month was paid ahead and the loan is paid off before that due date, `true` gives back the interest for the days not used. `'SAME_DAY'` gives back only what a payment on the payoff day itself was charged ahead (so splitting a payoff on one day costs the same as one payment). Monthly model only. | The agreement charges interest only up to the payoff day (`true`), or you want same-day split payoffs to match one payment (`'SAME_DAY'`). | `false`: the month stays charged in full |

<!-- values: RegularPaymentCountRule -->
| Value | What it does | Use it when |
|---|---|---|
| `RECEIVED` | The balance goes down when the money arrives. A payment that is a month late or more costs one month of interest on its principal part for each due date it passes. | The agreement charges interest on the balance that is really unpaid. |
| `DUE_DATE` | The balance goes down on the due date, paid or not. A late payment costs no extra interest until the loan's last due date has passed. | The agreement computes interest "as if every payment came on its due date". |

<!-- values: PartialMonthMode -->
| Value | What it does | Use it when |
|---|---|---|
| `WHOLE` | A month is a month. Extra principal lowers the interest of the whole month it arrives in. A first period of 45 days is charged as one month. | The agreement charges by the month only. |
| `BY_DAYS` | The month is split by days. Extra principal counts from its day. A first period of 45 days is charged for 45 days. | The agreement prorates, as FHA mortgages do for principal paid ahead. |

<!-- values: PartialMonthRule -->
| Value | What it does | Use it when |
|---|---|---|
| `WHOLE` | A month is a month, both for a period of odd length and for extra principal. | The agreement charges by the month only. |
| `BY_DAYS` | A period of odd length and extra principal both count by days. | The agreement prorates by days. |

<!-- options: PartialMonthRule/other -->
| Option | What it does | Use it when | If you leave it out |
|---|---|---|---|
| `periodLength` | The rule for periods of odd length: the first one, or one that a due-date change made longer or shorter. | The two cases follow different rules. | `'WHOLE'` |
| `extraPrincipal` | The rule for a balance that changes inside a month. `deposits[].extraPrincipalRule` sets it for one payment (page 7). | The two cases follow different rules. | `'WHOLE'` |

```js
const firstBill = (partialMonths) =>
  evaluateServicingLoan({ ...loan, snapshotDate: '2026-01-01', firstDueDate: '2026-02-15', partialMonths }).bills[0].scheduledInterestCents;
[firstBill('WHOLE'), firstBill({ periodLength: 'BY_DAYS' })]; // => [10_000, 14_795]

const january = (partialMonths) =>
  evaluateServicingLoan({
    ...loan,
    snapshotDate: '2026-02-01',
    partialMonths,
    deposits: [{ id: 'X', effectiveDate: '2026-01-16', amountCents: 100_000, applyTo: ['PRINCIPAL'] }],
  }).summary.accruedInterestToSnapshotCents;
[january('WHOLE'), january('BY_DAYS')]; // => [9000, 9484]

payoff('2026-02-14', {}) - payoff('2026-02-13', {}); // => 991
payoff('2026-02-14', { earlyPaymentWindowDays: 0 }) - payoff('2026-02-13', { earlyPaymentWindowDays: 0 }); // => 0
```

The last two lines show the line that `earlyPaymentWindowDays` draws. February 14 is 15 days before March 1, so it pays the March bill. February 13 is 16 days before, so the same payment lowers February's balance instead and saves $9.91. With the option at 0 both days are treated alike.

## Which options work with which model

Everything not listed here works with all three models.

| Option | Daily | Monthly | In advance |
|---|---|---|---|
| `regularPaymentsCountFrom: 'DUE_DATE'` | refused | works | refused |
| `earlyPaymentWindowDays`, `partialMonths`, `creditUnusedDaysOnPayoff` | no effect | works | no effect |
| `deposits[].earlyPaymentWindowDays`, `deposits[].extraPrincipalRule` | no effect | works | no effect |
| `interestRoundingRule` (page 5) | works | no effect | no effect |
| `waterfallScope: 'PER_BILL'` (page 7) | refused | refused | works, and is the default |
| `allocationStrategy: 'EQUAL_DISTRIBUTION'` (page 7) | no effect | no effect | works |

"No effect" means that the option is accepted, changes no number and gives no warning. Don't take a clean run as a sign that it was used.

Next: [day counts and rounding](./05-day-counts-and-rounding.md).
