# 5. Day counts and rounding

The day count turns a rate per year into interest for some days. The rounding mode turns a fraction of a cent into whole cents. Both are required: the library does not guess them.

<!-- options: ServicingLoanInput -->
| Option | What it does | Use it when | If you leave it out |
|---|---|---|---|
| `convention` | Which days are counted, and into how many days the year is divided. | Always. The agreement names it, often as "365-day year", "360-day year" or "twelve 30-day months". | Required |
| `roundingMode` | How a fraction of a cent of interest becomes whole cents. | Always | Required |
| `interestRoundingRule` | When interest is rounded: at each payment, once per billing period, or later. Daily model only: the other two ignore it. | Your system adds up exact interest and rounds once per bill. | `'PER_PAYMENT'` |

## Day counts

Interest on $10,000 at 12%:

| `convention` | January | February | All of 2026 | All of 2028, a leap year |
|---|---|---|---|---|
| `ACTUAL_365` | $101.92 | $92.05 | $1,200.00 | $1,203.29 |
| `ACTUAL_360` | $103.33 | $93.33 | $1,216.67 | $1,220.00 |
| `ACTUAL_ACTUAL` | $101.92 | $92.05 | $1,200.00 | $1,200.00 |
| `ACTUAL_ACTUAL_ICMA` | $100.00 | $100.00 | $1,200.00 | $1,200.00 |
| `THIRTY_360`, `THIRTY_360_US` | $100.00 | $100.00 | $1,200.00 | $1,200.00 |
| `THIRTY_ACTUAL` | $98.63 | $98.63 | $1,183.56 | $1,180.33 |

<!-- values: DayCountConvention -->
| Value | What it does | Use it when |
|---|---|---|
| `ACTUAL_365` | Real days, always divided by 365. | The agreement says "365-day year" or "1/365 of the annual rate for each day". The usual choice for a daily loan. |
| `ACTUAL_360` | Real days, divided by 360. Costs about 1.4% more interest than a 365-day year. | The agreement says "actual days, 360-day year". Common for business loans. Check that the law allows it for a consumer loan. |
| `ACTUAL_ACTUAL` | Real days, divided by the real length of the year: 366 for the days in a leap year. | The agreement says "the actual number of days in the year" or "365 (366 in a leap year)". |
| `ACTUAL_ACTUAL_ICMA` | Every full billing period is the same part of the year (1/12 for monthly bills). Inside a period the real days are counted. | A full month always costs the same, but a payment in the middle of the month counts by the day. |
| `THIRTY_360` | Every month has 30 days, the year 360. Published name: 30E/360. | The agreement says "twelve 30-day months" or "30/360" and names no other rule. |
| `THIRTY_360_US` | Months of 30 days and a year of 360, with the US rule for the end of a month. Published name: 30/360 (SIA). It is not the "Bond Basis" of ISDA, which has no rule for February. | The agreement or the system names the US rule. |
| `THIRTY_ACTUAL` | 30-day months, divided by the real length of the year. | Only to match a system that does this. No published standard has it, and a year costs less than its rate. |

Three things that surprise people:

- **With `MONTHLY_ON_BALANCE` a whole month is always 1/12 of the yearly rate,** whatever you set here. The day count is used for the parts of a month: `partialMonths: 'BY_DAYS'`, a payoff in the middle of a month, and interest after the last due date.
- **The end of the month depends on the due day.** For a loan due on the 31st, both 30/360 counts take February 28 to March 31 as 30 days. A function that sees only two dates cannot know the due day: `compareCalendars` counts 32 days for `THIRTY_360`. So calculate a loan with `evaluateServicingLoan`, not by adding up date pairs.
- **The calculated payment depends on it too.** Without `contractPaymentCents` this loan gets $888.26 with `ACTUAL_365`, $889.03 with `ACTUAL_360` and $888.49 with `THIRTY_360`. Give the signed payment (page 6).

```js
import { init, evaluateServicingLoan, compareCalendars, compareRoundingModes } from '@samemathco/twinpencils-core';
await init();

const interest = (from, to) =>
  Object.fromEntries(compareCalendars(from, to, 1_000_000, 1200, 'ROUND_HALF_UP').rows.map((r) => [r.convention, r.interestCents]));
interest('2026-01-01', '2026-02-01'); // => { ACTUAL_ACTUAL: 10_192, ACTUAL_ACTUAL_ICMA: 10_000, ACTUAL_360: 10_333, ACTUAL_365: 10_192, THIRTY_360: 10_000, THIRTY_360_US: 10_000, THIRTY_ACTUAL: 9863 }
interest('2026-02-01', '2026-03-01').ACTUAL_365; // => 9205
interest('2028-01-01', '2029-01-01').ACTUAL_365; // => 120_329

const loan = {
  id: 'EX-5',
  name: 'Day counts and rounding',
  startDate: '2026-01-01',
  snapshotDate: '2026-01-01',
  principalCents: 1_000_000,
  annualRatePct: 12,
  termMonths: 12,
  billingModel: 'DAILY_SIMPLE_INTEREST',
  allocationStrategy: 'FIFO',
  convention: 'ACTUAL_365',
  roundingMode: 'ROUND_HALF_UP',
};
const run = (more) => evaluateServicingLoan({ ...loan, ...more });
['ACTUAL_365', 'ACTUAL_360', 'THIRTY_360'].map((convention) => run({ convention }).summary.regularPaymentCents); // => [88_826, 88_903, 88_849]

const days = (convention) => compareCalendars('2026-02-28', '2026-03-31', 1_000_000, 1200).rows.find((r) => r.convention === convention).days;
[days('THIRTY_360'), days('THIRTY_360_US')]; // => [32, 30]
const dueOnThe31st = { startDate: '2026-01-31', snapshotDate: '2026-01-31', interestOnlyPeriods: 11, convention: 'THIRTY_360' };
run(dueOnThe31st).bills.slice(0, 3).map((b) => [b.dueDate, b.scheduledInterestCents]); // => [['2026-02-28', 10_000], ['2026-03-31', 10_000], ['2026-04-30', 10_000]]

const midMonth = (convention) => run({ billingModel: 'MONTHLY_ON_BALANCE', convention, snapshotDate: '2026-01-16' }).summary.accruedInterestToSnapshotCents;
[midMonth('ACTUAL_365'), midMonth('THIRTY_360')]; // => [4932, 5000]
```

## Rounding modes

| | 2.1 cents | 2.5 | 2.9 | 3.5 | -2.5 |
|---|---|---|---|---|---|
| `ROUND_HALF_UP` | 2 | 3 | 3 | 4 | -3 |
| `ROUND_HALF_EVEN` | 2 | 2 | 3 | 4 | -2 |
| `ROUND_HALF_DOWN` | 2 | 2 | 3 | 3 | -2 |
| `ROUND_DOWN` | 2 | 2 | 2 | 3 | -2 |
| `ROUND_UP` | 3 | 3 | 3 | 4 | -3 |
| `ROUND_TO_EVEN` | 2 | 2 | 2 | 4 | -2 |

<!-- values: RoundingMode -->
| Value | What it does | Use it when |
|---|---|---|
| `ROUND_HALF_UP` | To the nearest cent. Exactly half a cent goes away from zero. | The agreement says "to the nearest cent" and nothing more. |
| `ROUND_HALF_EVEN` | To the nearest cent. Exactly half a cent goes to the even neighbor. Also called banker's rounding. | The system rounds with a function that works like this, such as Python's `round` or .NET's `Math.Round`. |
| `ROUND_HALF_DOWN` | To the nearest cent. Exactly half a cent goes toward zero. | The rule says that half a cent is dropped. |
| `ROUND_DOWN` | Cuts the fraction off. | The rule says that fractions of a cent are dropped or not charged. |
| `ROUND_UP` | Every fraction becomes a whole cent, away from zero. | The rule says that fractions are rounded up. |
| `ROUND_CEIL`, `ROUND_FLOOR` | Up, or down, on the number line. The same as `ROUND_UP` and `ROUND_DOWN` above zero. Below zero they go the other way. | The system calls a ceiling or floor function, and negative amounts (interest corrections) have to match too. |
| `ROUND_HALF_CEIL`, `ROUND_HALF_FLOOR` | To the nearest cent, half a cent up, or down, on the number line. They differ from `ROUND_HALF_UP` and `ROUND_HALF_DOWN` only below zero. | The system rounds with JavaScript's `Math.round`, which is `ROUND_HALF_CEIL`. |
| `ROUND_HALF_ODD` | To the nearest cent. Exactly half a cent goes to the odd neighbor. | Only to match a system that does this. |
| `ROUND_TO_EVEN`, `ROUND_TO_ODD` | Every fraction, not only a half, goes to the even, or odd, neighbor. **This is not banker's rounding.** | Only to match a system that does this. |

`roundingMode` is used for interest, for late fees that are a percentage and for fee rebates. It is not used for the payment that the library calculates when you give none: that is always the nearest cent. `calculateFixedMonthly` and `calculateLoanSchedule` have no option for it and always use `ROUND_HALF_EVEN`.

```js
const at = (cents) => Object.fromEntries(compareRoundingModes(cents, 0).rows.map((r) => [r.mode, r.rounded]));
[at('2.5').ROUND_HALF_UP, at('2.5').ROUND_HALF_EVEN, at('2.9').ROUND_TO_EVEN]; // => ['3', '2', '2']
[at('-2.5').ROUND_HALF_UP, at('-2.5').ROUND_HALF_CEIL]; // => ['-3', '-2']
['ROUND_UP', 'ROUND_DOWN'].map((roundingMode) => run({ roundingMode }).summary.regularPaymentCents); // => [88_826, 88_826]
```

## When interest is rounded

It matters when there are several payments in a month. With one payment a month all three give nearly the same number.

<!-- values: DsiInterestRoundingRule -->
| Value | What it does | Use it when |
|---|---|---|
| `PER_PAYMENT` | Each stretch between two payments is rounded by itself. | The system posts interest in whole cents with every payment and starts again. |
| `WITHIN_BILLING_PERIOD` | Adds up the exact interest since the last due date, and books the difference to what is already booked. It starts again on each due date. | The system rounds the interest of a bill once, however many payments came in. |
| `KEEP_FRACTION` | Keeps the fraction of a cent **as long as some interest is unpaid.** A payment that covers all interest owed drops the fraction. On a loan that is paid on time it gives the same numbers as `PER_PAYMENT`. | The system carries the exact unpaid interest along while the customer is behind. |

A balance of $1,351.85 at 12% costs 44.44 cents a day. Over ten days that is $4.44:

```js
const tenDays = Array.from({ length: 10 }, (_, i) => `2026-01-${String(i + 2).padStart(2, '0')}`);
const tenDaysOfInterest = (interestRoundingRule, amountCents) => {
  const deposits = tenDays.map((effectiveDate) => ({ id: effectiveDate, effectiveDate, amountCents, applyTo: ['INTEREST'] }));
  const { summary } = run({ principalCents: 135_185, snapshotDate: '2026-01-11', interestRoundingRule, deposits });
  return summary.payoffQuoteCents - 135_185 + 10 * amountCents;
};
const rules = ['PER_PAYMENT', 'WITHIN_BILLING_PERIOD', 'KEEP_FRACTION'];
rules.map((rule) => tenDaysOfInterest(rule, 44)); // => [440, 444, 440]
rules.map((rule) => tenDaysOfInterest(rule, 40)); // => [440, 444, 444]
```

In the first line each payment pays all interest owed. In the second line 4 cents stay unpaid each day.

Don't know which rounding your system uses? `inferRoundingPolicy` finds it from a list of real interest amounts (page 17). The published names and sources of the day counts are in [STANDARDS.md](../STANDARDS.md#names-of-the-day-counts).

Next: [rates, payments and terms](./06-rates-payments-terms.md).
