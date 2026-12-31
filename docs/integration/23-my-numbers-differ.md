# 23. My numbers differ

A statement, a spreadsheet or another system shows other numbers than your report. Nearly always the reason is one setting, one date or one payment. This page helps you to find it.

## Find the first difference

Don't start with the balance. It is the sum of everything that happened before.

1. **Compare day one.** Run the loan on its `startDate` without payments. Compare the payment, the due dates, the number of bills and the APR with the signed contract. If one is off, a setting from the contract is wrong (page 2).
2. **Compare payment by payment.** For each payment compare interest, principal and fees. Stop at the first one that differs. `verifyLoan` does this and gives you `firstDifference`; `explainLoanDifferences` also names the likely cause (page 14).
3. **Look at what happened just before it:** a late payment, extra money, a fee, a change, a month end. Then use the tables below.
4. **Change one setting at a time.** When it fits, run a few other loans before you change the mapping for all of them. A setting that repairs one loan and breaks four others is not the reason.

## What the first payments tell you

The same loan and the same three payments, each on its due date, under different settings:

| Setting | Interest in payment 1 | 2 | 3 | How to recognize it |
|---|---|---|---|---|
| `ACTUAL_365` | $101.92 | $84.81 | $85.71 | Short February, long January. |
| `ACTUAL_360` | $103.33 | $86.01 | $86.93 | Always about 1.4% more than with 365 days. |
| `THIRTY_360`, or `MONTHLY_ON_BALANCE` | $100.00 | $92.12 | $84.15 | Every month is the same length. |
| `ROUND_DOWN` | $101.91 | $84.81 | $85.71 | A cent less now and then, never a cent more. |
| Rate in the wrong unit | $1.02 | $0.84 | $0.84 | A hundredth. `0.12` is not 12% but 0.12%, and so are `12` basis points. |
| No rate | Error thrown | — | — | A missing rate is refused. |

```js
import { init, evaluateServicingLoan } from '@samemathco/twinpencils-core';
await init();

const loan = {
  id: 'EX-23', name: 'Differences', startDate: '2026-01-01', snapshotDate: '2026-04-15',
  principalCents: 1_000_000, termMonths: 12, annualRatePct: 12, contractPaymentCents: 88_849,
  billingModel: 'DAILY_SIMPLE_INTEREST', convention: 'ACTUAL_365', roundingMode: 'ROUND_HALF_UP', allocationStrategy: 'FIFO',
};
const pay = (effectiveDate, amountCents = 88_849) => ({ id: `P-${effectiveDate}`, effectiveDate, amountCents });
const run = (more, march = '2026-03-01') => evaluateServicingLoan({ ...loan, deposits: [pay('2026-02-01'), pay(march), pay('2026-04-01')], ...more });
const interest = (more, march) => run(more, march).depositTraces.map((t) => t.allocatedInterestCents);

interest({}); // => [10_192, 8481, 8571]
interest({ convention: 'ACTUAL_360' }); // => [10_333, 8601, 8693]
interest({ convention: 'THIRTY_360' }); // => [10_000, 9212, 8415]
interest({ billingModel: 'MONTHLY_ON_BALANCE' }); // => [10_000, 9212, 8415]
interest({ roundingMode: 'ROUND_DOWN' }); // => [10_191, 8481, 8571]
interest({ annualRatePct: 0.12 }); // => [102, 84, 84]
```

**Payments on the due date don't show the billing model.** Daily interest and interest in advance give the same three numbers here. Look for a loan with a payment that came late or early. With the March payment nine days late:

```js
interest({}, '2026-03-10'); // => [10_192, 11_208, 6102]
interest({ billingModel: 'MONTHLY_ON_BALANCE' }, '2026-03-10'); // => [10_000, 9212, 8415]
interest({ billingModel: 'AMORTIZED' }, '2026-03-10'); // => [10_192, 8481, 8571]
```

Daily interest moves from one payment to the other. The other two models don't move at all.

## By what you see

### Before any payment

| You see | Look at | Page |
|---|---|---|
| The payment is a few cents off | Give the signed payment in `contractPaymentCents`. A calculated one depends on the day count and the rounding. | 6 |
| The last bill is far from the others | The signed payment does not fit the rate and the term, the first period is long, or a `balloonPaymentCents` is missing. | 6 |
| Due dates are off at the end of a month | `dueDay: 31` with a first bill in a short month. | 3 |
| Too few bills on a weekly or twice-a-month loan | `termMonths` is the number of payments, not of months. | 6 |
| The APR is too low | `originationFeeCents` or another finance charge is missing. | 6, 16 |
| The APR ignores a rate step that is in the contract | `plannedAtOrigination: true` on that step. | 6 |

### Interest

| You see | Look at | Page |
|---|---|---|
| It differs in February, or around the 31st | The day count: `THIRTY_360` against `THIRTY_360_US`, or 30 days against real days. | 5 |
| It differs in a leap year only | `ACTUAL_ACTUAL` divides by 366 there. | 5 |
| It starts at a late payment | `billingModel`, and for monthly interest `regularPaymentsCountFrom`. | 4 |
| It starts at an early payment | `billingModel`, for monthly interest `earlyPaymentWindowDays`, or `earlyInstallments` when the other system holds the money until the due date. | 4, 7 |
| It starts at extra money | Where the money went: `applyTo`, `excessTo`, `convertExcessToPrincipal`. For monthly interest also `partialMonths`. | 7, 4 |
| It starts on a day without a payment | A rate change, a pause or a new agreement is missing, or it has another date. | 9 |
| A cent now and then | `roundingMode` and `interestRoundingRule`. `inferRoundingPolicy` finds the rounding from the amounts. | 5, 17 |

### A payment

| You see | Look at | Page |
|---|---|---|
| It is not in the report | It is dated after `snapshotDate`, was entered after `asKnownOnDate`, or has `active: false`. | 3, 8 |
| Less went to principal than there | A fee was paid from it, or the order of payment is another one (`allocationStrategy`). | 7, 10 |
| The extra part paid the next bill, not principal | `convertExcessToPrincipal`, or `applyTo` and `excessTo` on this payment. | 7 |
| It counts on another day | The day received, the day posted and the day cleared are three days. The contract says which one counts. | 7 |

### What is owed

| You see | Look at | Page |
|---|---|---|
| The payoff is off by one day of interest | Who counts the payoff day itself? The library doesn't. | 3, 11 |
| The payoff is off by about a month of interest | A month was paid ahead (`creditUnusedDaysOnPayoff`), or the interest was fixed in advance (`AMORTIZED`). | 4, 11 |
| The payoff is off by the amount of a fee | An unpaid fee, or the part of the origination fee that is given back. | 10, 11 |
| The principal is right, but the amount past due is not | A fee took part of a payment: `feesCountTowardDelinquency`. | 10 |
| The days late differ | A small rest that the other system lets pass (`delinquencyThresholdCents`), or a new start agreed with the customer (`RE_AGE`). | 10, 9 |

### After a change or a hand-over

| You see | Look at | Page |
|---|---|---|
| The change is not in the report | `effectiveDate` is the day it was agreed, not the first bill it is for. | 3, 9 |
| Everything after a new agreement differs | What happened to the unpaid interest and to the bills past due: `unpaidInterest`, `pastDueBills`. | 9 |
| The payoff is far too low after a hand-over | Old payments are still in `deposits`. They are already in `opening`. | 12 |
| A skip or a printed due date is on the wrong bill | Bill numbers start at 1 again after a hand-over. | 12 |

## Two examples

A payoff that is one day of interest away, on this loan $2.50:

```js
const payoffOn = (snapshotDate) => run({ snapshotDate }).summary.payoffQuoteCents;
payoffOn('2026-04-16') - payoffOn('2026-04-15'); // => 250
```

A last bill that is far from the others, because the signed payment is $880.00 and the rate and the term need $888.49:

```js
const lastBill = (more) => evaluateServicingLoan({ ...loan, snapshotDate: loan.startDate, ...more }).bills.at(-1).totalDueCents;
[lastBill({}), lastBill({ contractPaymentCents: 88_000 })]; // => [88_552, 98_475]
```

## Differences that are right

- **The last bill** is some cents or dollars away from the others. It takes what the rounding of all payments left.
- **A few cents over the whole loan** when one system rounds per payment and the other per bill. Neither is wrong, unless the contract says which.
- **A bill of $0** after a skipped payment, or after money paid ahead.

Set `toleranceCents` only when you have explained the difference on some loans. A tolerance that is set too early also hides the next real mistake.

## When the library is wrong

That happens too. The fastest way to a fix is a small case:

1. Build the loan again with made-up data. Never put data of a real customer into an issue.
2. Take out payments and changes one by one, as long as the difference stays.
3. Work out the right number by hand from the words of the contract, and write down how.
4. Open an issue with the input, the number you get, the number you expect and `coreVersion()`.

If this guide led you to the wrong setting, that is a mistake in the guide. Open an issue for it as well.

Back to the [index](./README.md).
