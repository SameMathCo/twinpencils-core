# 6. Rates, payments and terms

What was signed: how much, at what rate, in how many payments. Changes that were agreed later are on page 9.

## The signed terms

<!-- options: ServicingLoanInput -->
| Option | What it does | Use it when | If you leave it out |
|---|---|---|---|
| `id`, `name` | Your names for the loan. They come back as `loanId` and `loanName`. No effect on the numbers. | Always. Use a number of your own, not a person's name: both end up in reports and logs. | Required |
| `description` | A note in the input. It does not come back in the report. | You want to keep a remark with the loan. | Nothing |
| `principalCents` | The amount the borrower owes on the first day, with any fee that was added to the loan. | Always | Required |
| `annualRatePct` | The interest rate in percent: `11.375`. Up to four decimals. | Always, or `annualRateBps`. It wins when both are there. | `annualRateBps` counts |
| `annualRateBps` | The rate a year in hundredths of a percent (basis points): `1200` is 12%. | Your system stores whole basis points. | Required when `annualRatePct` is missing too (refused otherwise) |
| `termMonths` | **The number of payments,** whatever `paymentFrequency` is. A one-year loan has 12, 24, 26 or 52. | Always | Required |
| `paymentFrequency` | How often a payment is due. | Payments are not monthly. | `'MONTHLY'` |
| `contractPaymentCents` | The regular payment printed in the agreement. | Always, when you have an agreement. The library would calculate it from the real days and may be some cents off. | The library calculates a level payment |
| `originationFeeCents` | A fee that was kept back from the money paid out. It counts as a prepaid finance charge: APR and finance charge go up, balance and bills do not change. | The borrower received less than `principalCents`. | 0 |
| `rateFloorBps`, `rateCapBps` | The rate never goes below, or above, this. A signed rate or a change that goes past it is held there with `RATE_CLAMPED_TO_FLOOR` or `RATE_CLAMPED_TO_CAP`. | The agreement names a lowest or highest rate. | No limit |

<!-- values: PaymentFrequency -->
| Value | What it does | Use it when |
|---|---|---|
| `MONTHLY` | 12 bills a year, on the same day of the month. | The usual case |
| `SEMI_MONTHLY` | 24 bills a year, on two days of the month. `dueDays` names them (page 3). | "On the 1st and the 15th" |
| `BI_WEEKLY` | A bill every 14 days, 26 a year. | "Every other Friday" |
| `WEEKLY` | A bill every 7 days, 52 a year. | "Every Friday" |

```js
import { init, evaluateServicingLoan } from '@samemathco/twinpencils-core';
await init();

const loan = {
  id: 'EX-6',
  name: 'Terms',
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
const lastDueDate = (more) => run(more).bills.at(-1).dueDate;

lastDueDate({ paymentFrequency: 'WEEKLY', termMonths: 12 }); // => '2026-03-26'
lastDueDate({ paymentFrequency: 'WEEKLY', termMonths: 52 }); // => '2026-12-31'

run({ contractPaymentCents: 88_849 }).tila.annualPercentageRatePct; // => 11.9504
const withFee = run({ contractPaymentCents: 88_849, originationFeeCents: 30_000 });
[withFee.tila.amountFinancedCents, withFee.tila.annualPercentageRatePct, withFee.bills[0].totalDueCents]; // => [970_000, 17.776, 88_849]
```

The first line is the usual mistake: a year of weekly payments needs `termMonths: 52`.

## Special schedules

<!-- options: ServicingLoanInput -->
| Option | What it does | Use it when | If you leave it out |
|---|---|---|---|
| `interestOnlyPeriods` | The first so many bills are interest only. `termMonths` includes them. | "Interest only for the first 6 months" | 0 |
| `recalculateAfterInterestOnly` | When the interest-only part ends, the payment is calculated again on what is left. | Extra principal was paid in that time and has to lower the payment, not shorten the loan. | `false`: the payment stays, the loan ends earlier |
| `balloonPaymentCents` | The part of the principal that is planned for the last bill. Every calculated payment leaves it there. | The agreement has a large last payment. Give it **even if `contractPaymentCents` is given:** a later change calculates the payment again and needs it. | Nothing is planned for the last bill |
| `rateOverrides` | A new rate from a date on. The payment is calculated again. | The rate steps up or down as signed, or follows an index. | The rate stays |
| `paymentOverrides` | Another amount for single bills. | "Three payments of $500, then $1,000" | Every bill has the regular amount |
| `skippedPeriods` | Numbers of the bills on which nothing is due, starting at 1. Interest goes on, the number of payments stays, and the last bill takes the difference. A number that matches no bill is ignored without a warning. | A month without a payment that was planned from the start. For one that was agreed later use a `SKIP` change (page 9): it also says what happens to the interest and can add a month. It is not part of the disclosure. For that, give the bill a `paymentOverrides` entry of 0 with `plannedAtOrigination: true`. | None |
| `termExtensionMonths` | Adds this many payments at the end. With `contractPaymentCents` the payment stays the same, so the new bills are $0 unless something is left to pay. | A longer term without a date or a record. Otherwise use a `TERM` change (page 9). | 0 |

<!-- options: ServicingRateOverride -->
| Option | What it does | Use it when | If you leave it out |
|---|---|---|---|
| `effectiveDate` | The first day that is charged at the new rate. | Always | Required |
| `annualRatePct`, `annualRateBps` | The new rate. `annualRatePct` wins. | Always one of them | 0% |
| `plannedAtOrigination` | `true` puts the step into the disclosure: APR, finance charge and payment schedule in `report.tila`. | The step was known on the day the loan was signed. | `false`: the disclosure is made without it |
| `enteredDate` | The day your system learned of the new rate. With `asKnownOnDate` you get the numbers as they were known on a day (page 3). | You want to repeat an old statement. | Known from the start |
| `ignoreFloor`, `ignoreCap` | This one step may go past `rateFloorBps` or `rateCapBps`. | A law or an agreement goes ahead of the limit. | `false` |
| `label` | A note. | You want to name the reason. | Nothing |

<!-- options: ServicingPaymentOverride -->
| Option | What it does | Use it when | If you leave it out |
|---|---|---|---|
| `period` | The number of the bill, starting at 1. A number that matches no bill gives the warning `UNUSED_PAYMENT_OVERRIDE`. | Always | Required |
| `paymentCents` | What is due on that bill. 0 is allowed. | Always | Required |
| `plannedAtOrigination` | `true` puts it into the disclosure. | It was known at signing. | `false` |
| `reason` | A note. | You want to name the reason. | Nothing |

### From the words of the agreement

| The agreement says | The input |
|---|---|
| "6% for six months, then 9%" | `annualRatePct: 6`, `rateOverrides: [{ effectiveDate: '2026-07-01', annualRatePct: 9, plannedAtOrigination: true }]` |
| "Interest only for three months" | `interestOnlyPeriods: 3` |
| "Three payments of $500, then payments of $1,000" | `contractPaymentCents: 100_000`, and `paymentOverrides` for the periods 1 to 3 with `plannedAtOrigination: true` |
| "Payments of $572.94 and a final payment of $4,572.99" | `contractPaymentCents: 57_294`, `balloonPaymentCents: 400_000` |
| "The rate will not be less than 5% or more than 18%" | `rateFloorBps: 500`, `rateCapBps: 1800` |
| "A $300 fee is taken out of the amount you receive" | `originationFeeCents: 30_000` |

### Why a balloon has to be named

With the signed payment the schedule looks right without `balloonPaymentCents`: the last bill takes what is left. The first time a payment is calculated again, the library has to know that $4,000 belongs to the last bill. Otherwise it spreads them:

```js
const balloonLoan = {
  contractPaymentCents: 57_294,
  snapshotDate: '2026-04-15',
  deposits: ['2026-02-01', '2026-03-01', '2026-04-01'].map((d) => ({ id: d, effectiveDate: d, amountCents: 57_294 })),
};
const newRate = { changes: [{ type: 'RATE', id: 'R1', effectiveDate: '2026-04-10', annualRatePct: 9 }] };
const nextAndLast = (more) => [run(more).bills[3].totalDueCents, run(more).bills.at(-1).totalDueCents];

nextAndLast(balloonLoan); // => [57_294, 457_299]
nextAndLast({ ...balloonLoan, ...newRate, balloonPaymentCents: 400_000 }); // => [55_712, 455_714]
nextAndLast({ ...balloonLoan, ...newRate }); // => [98_832, 98_827]
```

The rate went down, but without the balloon the payment nearly doubles.

### Interest only, then level payments

```js
const interestOnly = {
  interestOnlyPeriods: 3,
  snapshotDate: '2026-04-15',
  deposits: [
    { id: 'P1', effectiveDate: '2026-02-01', amountCents: 10_192 },
    { id: 'EXTRA', effectiveDate: '2026-02-01', amountCents: 300_000, applyTo: ['PRINCIPAL'] },
    { id: 'P2', effectiveDate: '2026-03-01', amountCents: 6444 },
    { id: 'P3', effectiveDate: '2026-04-01', amountCents: 7134 },
  ],
};
const paymentsAfter = (more) => run({ ...interestOnly, ...more }).bills.slice(3).map((b) => b.totalDueCents).filter(Boolean);

const kept = paymentsAfter({});
[kept.length, kept[0]]; // => [7, 116_758]
const recalculated = paymentsAfter({ recalculateAfterInterestOnly: true });
[recalculated.length, recalculated[0]]; // => [9, 81_730]
```

## Two ways to say the same thing

These lists on the loan are the short form. `changes` (page 9) is the full form.

| Short form | Full form | The difference |
|---|---|---|
| `rateOverrides` | `RATE` | The short form always calculates the payment again. `RATE` can also keep it, or lower it by the interest saved. Only the short form can be part of the disclosure. |
| `paymentOverrides` | `PAYMENT` | The short form is for single bills, by number. `PAYMENT` is for all bills from a due date on, until another one if you like. |
| `skippedPeriods` | `SKIP` | The short form has no date and no rule for the interest. |
| `termExtensionMonths` | `TERM` | The short form has no date. |

The rule: **known at signing, use the lists on this page. Agreed later, use `changes`.** Use one form for one event, never both.

```js
const sixThenNine = (plannedAtOrigination) =>
  run({ annualRatePct: 6, rateOverrides: [{ effectiveDate: '2026-07-01', annualRatePct: 9, plannedAtOrigination }] });
sixThenNine(true).tila.annualPercentageRatePct; // => 6.782
sixThenNine(false).tila.annualPercentageRatePct; // => 5.9753
sixThenNine(true).bills.slice(5, 8).map((b) => b.totalDueCents); // => [86_055, 86_810, 86_810]
```

Next: [payments](./07-payments.md).
