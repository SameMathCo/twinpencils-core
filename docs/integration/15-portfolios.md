# 15. Many loans, month end and owners

| You want to | Function |
|---|---|
| Evaluate many loans in one call | `evaluateServicingPortfolio` |
| Book a month: what was charged, paid and corrected | `monthEndTotals`, for many loans `monthEndPortfolioTotals` |
| Split payments between several owners of a loan | `splitBetweenOwners` |

```js
import {
  init, evaluateServicingLoan, evaluateServicingPortfolio, monthEndTotals, monthEndPortfolioTotals, splitBetweenOwners,
} from '@samemathco/twinpencils-core';
await init();

const terms = {
  name: 'Month end',
  startDate: '2026-01-01',
  snapshotDate: '2026-05-10',
  principalCents: 1_000_000,
  annualRatePct: 12,
  termMonths: 12,
  contractPaymentCents: 88_849,
  billingModel: 'DAILY_SIMPLE_INTEREST',
  allocationStrategy: 'FIFO',
  convention: 'ACTUAL_365',
  roundingMode: 'ROUND_HALF_UP',
};
const paid = (id, effectiveDate, more = {}) => ({ id, effectiveDate, amountCents: 88_849, ...more });
const loan = {
  ...terms,
  id: 'EX-15',
  deposits: [paid('P-1', '2026-02-01'), paid('P-2', '2026-03-01'), paid('P-3', '2026-04-01')],
};
```

## Many loans in one call

```js
const typo = { ...loan, id: 'EX-15-B', termMonth: 12 };
const book = evaluateServicingPortfolio([loan, typo], { include: ['SUMMARY', 'WARNINGS'] });
[book.totalLoans, book.succeeded, book.failed]; // => [2, 1, 1]
[book.totals.remainingPrincipalCents, book.totals.totalPastDueCents]; // => [760_697, 88_849]
book.items.map((item) => [item.loanId, item.status]); // => [['EX-15', 'OK'], ['EX-15-B', 'ERROR']]
book.items[1].error.slice(0, 44); // => 'EX-15-B (index 1): unknown field `termMonth`'
```

A loan with a mistake does not stop the others, and it is in no total. **Always look at `failed` before you use the totals.**

<!-- arguments: evaluateServicingPortfolio -->
| Argument | What it does | Use it when |
|---|---|---|
| `inputs` | A list of `ServicingLoanInput`. Each loan keeps its own `snapshotDate`. Duplicate loan `id` values are refused per item with `status: 'ERROR'`. | Always. |
| `options` | Settings for all loans of this call. | You need only some sections. |

<!-- options: ServicingPortfolioOptions -->
| Option | What it does | Use it when | If you leave it out |
|---|---|---|---|
| `include` | The sections every report gets (page 13). A loan with its own `include` keeps that. | Nearly always with many loans: a short report is much smaller and faster to pass on. | All sections |
| `certify` | Certifies every succeeded loan over its full unfiltered report and attaches `report.certificate` (page 14). | You want batch certification in a single portfolio pass. | `false` (`certificate` is omitted) |

<!-- report: ServicingPortfolioReport, ServicingPortfolioTotals, ServicingPortfolioItem/*, ServicingPortfolioItem/OK, ServicingPortfolioItem/ERROR -->
| Field | What it is and when to use it |
|---|---|
| `coreVersion` | The version of the library. Store it with the result. |
| `totalLoans`, `succeeded`, `failed` | How many came in, how many were calculated, how many were refused. |
| `totals`, `loanCount` | Sums over the loans that were calculated, and how many these are: |
| `remainingPrincipalCents`, `setAsideCents`, `accruedInterestCents`, `unpaidFeesCents` | What is owed, by part. |
| `totalPastDueCents`, `payoffQuoteCents` | What is late, and what would close all loans. |
| `items` | One line per loan, in the order you gave them. |
| `status` | `'OK'` or `'ERROR'`. |
| `loanId` | The `id` of the loan, or its place in the list (`loans[2]`) when it has none. |
| `report` | With `'OK'`: the same report as from `evaluateServicingLoan`. |
| `error` | With `'ERROR'`: what is wrong with the input, in words. |

## Month end

`monthEndTotals` answers: what did this loan look like on the last day of the month before, what happened in the month, and what does it look like now? For principal, interest and fees apart, and always so that opening plus corrections plus activity is the closing.

```js
const march = monthEndTotals({ loan, from: '2026-03-01', through: '2026-03-31' });
const line = (b) => [b.openingCents, b.corrections.netChangeCents, b.activity.chargedCents, -b.activity.paidCents, b.closingCents];
line(march.principal); // => [921_343, 0, 0, -80_368, 840_975]
line(march.interest); // => [8178, 0, 8598, -8481, 8295]
```

In March $85.98 of interest was charged and $84.81 was paid.

### Something from February is found in March

A payment of February 27 is found and entered on March 5. February is already closed, and its numbers must not change. So the payment belongs to March, but as a **correction** and not as business of March. Give the payment its real `effectiveDate` and the day it was entered in `enteredDate` (page 3). The library does the rest.

```js
const found = { ...loan, id: 'EX-15-C', deposits: [paid('P-1', '2026-02-01'), paid('P-2', '2026-02-27', { enteredDate: '2026-03-05' })] };
const closed = monthEndTotals({ loan: found, from: '2026-02-01', through: '2026-02-28' });
const next = monthEndTotals({ loan: found, from: '2026-03-01', through: '2026-03-31' });
closed.principal.closingCents === next.principal.openingCents; // => true
[next.principal.corrections.paidCents, next.principal.activity.paidCents]; // => [80_973, 0]
[next.interest.corrections.chargedCents, next.interest.activity.chargedCents]; // => [-26, 8565]
```

The payment came earlier than the books of February knew, so 26 cents too much interest had been charged for the last days of February. The correction takes them back.

**Without `enteredDate` February changes afterwards**, and the closing of February no longer fits the opening of March in books that were already sent out.

<!-- options: MonthEndTotalsInput, MonthEndPortfolioTotalsInput -->
| Option | What it does | Use it when | If you leave it out |
|---|---|---|---|
| `loan` | The loan with all its payments, changes and fees so far. `snapshotDate` is required but not used here. | `monthEndTotals`. | Required |
| `loans` | A list of such loans. | `monthEndPortfolioTotals`. | Required |
| `from`, `through` | The first and the last day of the period. Both count. | Always. It can be a month, a quarter or one day. | Required |
| `enteredThrough` | Counts what was entered up to this day. | You close March on April 3 and want payments of March that were entered on April 1 and 2 to count as March. | `through` |

<!-- report: MonthEndTotalsReport, MonthEndBucketRollforward, MonthEndBucketActivity -->
| Field | What it is and when to use it |
|---|---|
| `coreVersion`, `loanId`, `from`, `through`, `enteredThrough` | What was asked. |
| `principal`, `interest`, `fees` | The three parts of the books. Money set aside is in `principal`. |
| `openingCents` | The balance the day before `from`, as it was known on that day. **It is the closing of the period before.** |
| `corrections` | What was entered in this period but belongs to an earlier one. Book it apart. |
| `activity` | The business of this period. |
| `closingCents` | The balance at the end of `through`. |
| `chargedCents` | New interest or fees. In `principal`: interest or fees that were added to the balance. When unpaid interest is capitalized (`ADD_TO_PRINCIPAL`), the moved interest appears in `principal.*.chargedCents` and reduces `interest.*.chargedCents` (which can make `interest.*.chargedCents` negative in that period). |
| `paidCents` | What payments paid, without money that was sent back. Negative when a payment was returned. |
| `forgivenCents` | Given up with `FORGIVE`, or written off as a small balance. |
| `waivedCents` | Fees that were waived. |
| `refundedCents` | Money sent back to the customer. For your information: it is already left out of `paidCents`. |
| `correctedCents` | `interestAdjustments` and `balanceModifications`. |
| `netChangeCents` | Charged minus paid, forgiven and waived, plus corrected. |

```js
const all = monthEndPortfolioTotals({ loans: [loan, found, typo], from: '2026-03-01', through: '2026-03-31' });
[all.totalLoans, all.succeeded, all.failed, all.principal.closingCents]; // => [3, 2, 1, 1_681_345]
```

<!-- report: MonthEndPortfolioTotalsReport, MonthEndPortfolioItem/*, MonthEndPortfolioItem/OK, MonthEndPortfolioItem/ERROR -->
| Field | What it is and when to use it |
|---|---|
| `coreVersion`, `from`, `through`, `enteredThrough` | What was asked. |
| `totalLoans`, `succeeded`, `failed` | How many loans came in, were calculated, were refused. The totals hold only those that were calculated. |
| `principal`, `interest`, `fees` | The sums over all loans, built like those of one loan. |
| `items`, `loanId`, `status` | One line per loan: which one, and `'OK'` or `'ERROR'`. |
| `report`, `error` | The totals of this loan, or what is wrong with it. |

## Several owners

`splitBetweenOwners` divides the payments of one loan between its owners: a bank with 90% and a seller who kept 10%, or a first and a second owner when the loan was sold. It can take out a servicing fee first.

```js
const report = evaluateServicingLoan({ ...loan, fees: [{ id: 'F-1', effectiveDate: '2026-03-12', amountCents: 1500 }] });
const split = splitBetweenOwners({
  report,
  owners: [{ id: 'BANK', shareBps: 9000 }, { id: 'SELLER', shareBps: 1000 }],
  servicingFeeAnnualPct: 1,
  lateFeesTo: 'SERVICER',
});
split.payments.map((p) => [p.depositId, p.grossInterestCents, p.servicingFeeCents, p.netInterestCents]); // => [['P-1', 10_192, 849, 9343], ['P-2', 8481, 707, 7774], ['P-3', 8571, 714, 7857]]
split.ownerTotals.map((o) => [o.ownerId, o.interestCents, o.principalCents, o.totalCents]); // => [['BANK', 22_477, 214_023, 236_500], ['SELLER', 2497, 23_780, 26_277]]
[split.totalServicingFeeCents, split.totalServicerFeesCents]; // => [2270, 1500]
```

The first servicing fee is 1% of $10,000 for 31 of 365 days: $8.49.

**The parts always add up to the payment.** The library rounds the running total of each owner and not each payment, so no owner drifts away by more than a cent.

When the loan is sold, give both owners with the days on which they own it:

```js
const sold = splitBetweenOwners({
  report,
  owners: [{ id: 'FIRST', shareBps: 10_000, until: '2026-02-28' }, { id: 'SECOND', shareBps: 10_000, from: '2026-03-01' }],
});
sold.ownerTotals.map((o) => [o.ownerId, o.totalCents]); // => [['FIRST', 88_849], ['SECOND', 177_698]]
splitBetweenOwners({ report, owners: [{ id: 'BANK', shareBps: 9000 }] }); // throws must sum to 10000 bps
```

<!-- options: SplitBetweenOwnersInput, OwnerShareSpec, OwnerSplitCashFlow -->
| Option | What it does | Use it when | If you leave it out |
|---|---|---|---|
| `report` | The report of `evaluateServicingLoan`, with the section `DEPOSIT_TRACES`. Payments that count on `snapshotDate` are split. Returned payments are left out. | The normal way. | Give `payments` |
| `payments` | Your own list of cash flows. It replaces the payments of the report. | The split was already booked in another system, or you must show a payment and its return as two lines. | The payments of `report` |
| `owners` | Who owns which part, and when. On every payment day the shares must add up to 100%. | Always. | Required |
| `id`, `shareBps` | Name and share. 9000 is 90%. | Always. | Required |
| `from`, `until` | The first and the last day of this share. Both count. The day of the payment decides, not the day on which interest was earned. | A share was sold or bought. | From the first day, or until the end |
| `servicingFeeAnnualPct`, `servicingFeeAnnualBps` | The fee for servicing, a yearly part of the principal: 1 is 1%, 100 basis points are 1%. It is taken from the interest before the split. | The owners pay the servicer out of the interest. | No fee |
| `servicingFeeYearDays` | The days of the year for this fee. | The agreement says 360. | 365, or what `servicingFeeConvention` says |
| `servicingFeeConvention` | Counts the days of the fee by a day count (page 5). `'THIRTY_360'` makes each month one twelfth. | The agreement asks for one twelfth a month. | Real days |
| `lateFeesTo` | Who gets the fees that customers pay. | The servicer keeps late fees. | `'OWNERS'` |
| `roundingMode` | How the running totals are rounded (page 5). | The agreement says so. | `'ROUND_HALF_UP'` |
| `depositId`, `effectiveDate` | Of a cash flow: which payment, and its day. Give a return the same `depositId` as its payment, so the same servicing fee is given back. | With `payments`. | Required |
| `feesCents`, `interestCents`, `principalCents` | How it was split. Negative for a return. | With `payments`. | Required |
| `principalBeforeCents` | The principal before this payment. | You take a servicing fee. | No servicing fee for this payment |
| `daysInPeriod` | The days since the payment before. | You take a servicing fee. **Give it at least for the first payment**, when there is no `report`. | Counted from the payment before; 30 for the first one |

<!-- values: OwnerSplitFeesRecipient -->
| Value | What it does | Use it when |
|---|---|---|
| `'OWNERS'` | Fees are split like everything else. The default. | The agreement does not mention them. |
| `'SERVICER'` | Fees stay with the servicer (`servicerFeesCents`). | The agreement says that the servicer keeps late fees. |

<!-- report: SplitBetweenOwnersReport, OwnerSplitPaymentRow, OwnerPaymentShare, OwnerTotalSummary -->
| Field | What it is and when to use it |
|---|---|
| `coreVersion`, `loanId` | Version and loan. |
| `payments` | One line per payment. |
| `depositId`, `effectiveDate` | Which payment, and when. |
| `feesCents`, `grossInterestCents`, `principalCents` | The payment before the split. In `shares` and `ownerTotals`: the part of this owner. |
| `servicingFeeCents`, `netInterestCents` | The servicing fee, and the interest left for the owners. When the interest is smaller than the fee, the rest of the fee waits for the next payment. |
| `servicerFeesCents` | Late fees that the servicer keeps. |
| `shares`, `ownerId`, `shareBps` | The part of each owner of this day. |
| `interestCents`, `totalCents` | The interest of this owner, and everything together. **This is what you send to the owner.** |
| `ownerTotals` | One line per owner: the shares of all payments together. |
| `totalServicingFeeCents`, `totalServicerFeesCents` | What the servicer keeps in all. |

Next: [16. APR and single calculations](./16-apr-and-single-calculations.md).
