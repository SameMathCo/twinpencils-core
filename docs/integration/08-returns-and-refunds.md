# 8. Returned payments and refunds

Money that goes out again. The question that decides which option to use: **did the borrower's money ever count?**

| What happened | Use | Interest | Late? |
|---|---|---|---|
| The bank took the payment back: no funds, closed account, stop payment | `returnedDate` on the payment | As if the payment had never come | Yes, from the bill's due date |
| You sent money to the borrower | `refunds` on the payment, with the normal mode `CASH_REFUND` | The money counted until the day it went back | Only from the refund date |
| The payment was booked with the wrong amount | `refunds` with `mode: 'BACKDATED_REVERSAL'` | As if only the right amount had come | As if only the right amount had come |
| You sent money to the borrower and it belongs to no payment | An entry in `deposits` with `isAdhocRefund: true` | Like a refund | Like a refund |
| The entry itself was a mistake | `active: false`, or leave the entry out | As if it had never been there | As if it had never been there |

<!-- options: ServicingDeposit -->
| Option | What it does | Use it when | If you leave it out |
|---|---|---|---|
| `returnedDate` | The day the bank sent the payment back. **Reports for earlier days still count the payment.** From this day on it is gone, back to the day it was paid. | A returned or failed payment. | The payment was good |
| `returnEnteredDate` | The day your system learned of the return. With `asKnownOnDate` (page 3) you get the numbers as they were known on a day. | The bank's news came later than its date. | The same as `returnedDate` |
| `refunds` | Parts of this payment, or all of it, that you sent back. Together not more than the payment. | You returned money. | Nothing was sent back |
| `isAdhocRefund` | `true` turns the entry around: it is money **out**, on `effectiveDate`. | Money went back and you don't know which payment it belongs to, or it is the overpayment of a loan that is paid off. | `false` |
| `active` | `false` takes the entry out of every report, also for earlier days. | A payment that was entered by mistake. | `true` |

<!-- options: ServicingRefund -->
| Option | What it does | Use it when | If you leave it out |
|---|---|---|---|
| `id` | Your number for the refund. | Always | Required |
| `effectiveDate` | The day the money went out. | Always | Required |
| `amountCents` | How much was sent back, as a positive number. | Always | Required |
| `mode` | Whether the money counted until it went back. | The payment was wrong from the start. | `'CASH_REFUND'` |
| `reason` | A note. | You want to name the reason. | Empty |
| `enteredDate` | The day your system learned of the refund (page 3). | You want to repeat an old statement. | Known from `effectiveDate` |

<!-- values: RefundMode -->
| Value | What it does | Use it when |
|---|---|---|
| `CASH_REFUND` | The payment stays as it was until `effectiveDate`. From then on the loan looks as if only the rest had been paid. No bill gets late before that day. | You sent money back. |
| `BACKDATED_REVERSAL` | Lowers the payment from the day it was made. Interest and lateness are counted again from there. | The booking was wrong: $888.49 was entered and $788.49 came. |
| `REVERSAL` | Another name for `BACKDATED_REVERSAL`. The report always says `BACKDATED_REVERSAL`. | Old input. Write `BACKDATED_REVERSAL` in new code. |

## The same $888.49, taken back in three ways

Payments on February 1, March 1 and April 1. The March payment goes back on March 4.

```js
import { init, evaluateServicingLoan } from '@samemathco/twinpencils-core';
await init();

const loan = {
  id: 'EX-8',
  name: 'Returns and refunds',
  startDate: '2026-01-01',
  snapshotDate: '2026-03-04',
  principalCents: 1_000_000,
  annualRatePct: 12,
  termMonths: 12,
  contractPaymentCents: 88_849,
  billingModel: 'DAILY_SIMPLE_INTEREST',
  allocationStrategy: 'FIFO',
  convention: 'ACTUAL_365',
  roundingMode: 'ROUND_HALF_UP',
};
const pay = (effectiveDate) => ({ id: `P-${effectiveDate}`, effectiveDate, amountCents: 88_849 });
const look = (march, snapshotDate = '2026-03-04') => {
  const report = evaluateServicingLoan({ ...loan, snapshotDate, deposits: [pay('2026-02-01'), { ...pay('2026-03-01'), ...march }, pay('2026-04-01')] });
  return { payoff: report.summary.payoffQuoteCents, daysPastDue: report.highlights.daysPastDue, refunded: report.summary.totalRefundedCents };
};
const back = { id: 'R1', effectiveDate: '2026-03-04', amountCents: 88_849 };

look({ returnedDate: '2026-03-04' }); // => { payoff: 930_733, daysPastDue: 3, refunded: 0 }
look({ refunds: [back] }); // => { payoff: 930_653, daysPastDue: 0, refunded: 88_849 }
look({ refunds: [{ ...back, mode: 'BACKDATED_REVERSAL' }] }); // => { payoff: 930_733, daysPastDue: 3, refunded: 88_849 }
```

The refund costs 80 cents less: the money was there for three days. And the borrower is not late yet, because the bill opens again on the day of the refund.

A day earlier the payment still counts, unless it is taken out with `active`:

```js
look({ returnedDate: '2026-03-04' }, '2026-03-03').daysPastDue; // => 0
look({ active: false }, '2026-03-03').daysPastDue; // => 2
```

## Which bill opens again

A refund takes back the last thing the money did, in this order:

1. Money that was still held for the borrower.
2. Principal that the payment paid on top of its bills.
3. Principal that other payments paid only because they were larger than the bill. A payment meant for principal (`applyTo: ['PRINCIPAL']`) is left alone.
4. Money on bills that are not due yet, the last bill first.
5. The payment's own bills, the last one first.
6. The bills of other payments, the last payment first.

So it matters **which payment the refund is written on.** $100.00 that goes back on April 10 opens the April bill if it is written on the April payment, and the February bill if it is written on the February payment. The full rule with its reasons is [decision 0001](../decisions/0001-money-sent-back.md).

```js
const three = ['2026-02-01', '2026-03-01', '2026-04-01'].map(pay);
const refund = { id: 'R1', effectiveDate: '2026-04-10', amountCents: 10_000 };
const leftOnBills = (deposits) =>
  evaluateServicingLoan({ ...loan, snapshotDate: '2026-04-20', deposits }).bills.slice(0, 3).map((b) => b.remainingDueCents);
leftOnBills([three[0], three[1], { ...three[2], refunds: [refund] }]); // => [0, 0, 10_000]
leftOnBills([{ ...three[0], refunds: [refund] }, three[1], three[2]]); // => [10_000, 0, 0]
leftOnBills([...three, { ...refund, isAdhocRefund: true }]); // => [0, 0, 10_000]
```

## The overpayment of a loan that is paid off

Money that nothing was left to pay for is in `summary.unallocatedOverpaymentCents`. When you send it back, add the refund, and the number goes to 0:

```js
const quote = evaluateServicingLoan({ ...loan, snapshotDate: '2026-04-20', deposits: three }).summary.payoffQuoteCents;
const last = { id: 'PAYOFF', effectiveDate: '2026-04-20', amountCents: quote + 5000 };
const leftOver = (deposits) => evaluateServicingLoan({ ...loan, snapshotDate: '2026-05-10', deposits }).summary.unallocatedOverpaymentCents;
leftOver([...three, last]); // => 5000
leftOver([...three, { ...last, refunds: [{ id: 'R1', effectiveDate: '2026-05-01', amountCents: 5000 }] }]); // => 0
```

Next: [changes to the agreement](./09-changes.md).
