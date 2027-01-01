# 11. Payoff

## What closes the loan today

`summary.payoffQuoteCents` is the amount that closes the loan on `snapshotDate`. Pay exactly that on that day, and the loan is closed. One cent less leaves one cent open. For a payoff letter, set `snapshotDate` to the day the money will arrive, not to today. On a day with a same-day change (such as `MODIFY` dropping unpaid interest or a rate/term recalculation), deposits run in Phase 6 before changes in Phase 7 ([ADR 0011](../decisions/0011-same-day-event-order.md)), so quote the next day if the payoff should happen after the change takes effect.

| Part of the payoff | Field in `report.summary` |
|---|---|
| Principal that is left | `remainingPrincipalCents` |
| plus interest up to the day | `accruedInterestToSnapshotCents` |
| plus unpaid fees | `unpaidFeesCents` |
| plus principal and interest that were set aside (page 9) | `setAsideCents` |
| minus the part of the origination fee that goes back | `originationFeeRebateCents` |
| minus an interest credit that was not used up | `unusedInterestCreditCents` |
| minus interest that was paid ahead (model `AMORTIZED` only) | `unearnedInterestPaidCents` |

Money that is only held for a later due date (`earlyInstallments: 'ON_DUE_DATE'`, page 7) is **not** taken off. It stays the borrower's: `summary.heldEarlyPaymentsCents`.

`summary.perDiemMicroCents` is the interest of one day, in millionths of a cent. It is for the sentence "add $2.50 for each day after". Don't calculate a payoff from it. Ask for the day.

```js
import { init, evaluateServicingLoan, generatePayoffSchedule, calculatePayoffQuote } from '@samemathco/twinpencils-core';
await init();

const loan = {
  id: 'EX-11',
  name: 'Payoff',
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
  deposits: ['2026-02-01', '2026-03-01', '2026-04-01'].map((d) => ({ id: `P-${d}`, effectiveDate: d, amountCents: 88_849 })),
};
const quote = evaluateServicingLoan(loan).summary;
[quote.remainingPrincipalCents, quote.accruedInterestToSnapshotCents, quote.payoffQuoteCents]; // => [760_697, 4752, 765_449]

const afterwards = (amountCents, more) =>
  evaluateServicingLoan({ ...loan, ...more, snapshotDate: '2026-05-10', deposits: [...loan.deposits, { id: 'PAYOFF', effectiveDate: '2026-04-20', amountCents }] });
afterwards(quote.payoffQuoteCents).highlights.paidOffDate; // => '2026-04-20'
afterwards(quote.payoffQuoteCents - 1).summary.payoffQuoteCents; // => 1
afterwards(quote.payoffQuoteCents + 5000).summary.unallocatedOverpaymentCents; // => 5000
```

What was paid too much is in `summary.unallocatedOverpaymentCents`. When you have sent it back, write that down as a refund (page 8).

## Two options

<!-- options: ServicingLoanInput -->
| Option | What it does | Use it when | If you leave it out |
|---|---|---|---|
| `smallBalanceCents` | Drops a rest of this much or less, but only on or after the due date of the last bill. The amount is in `summary.writtenOffSmallBalanceCents`. | "We don't collect less than $5." Before the last due date, use a `FORGIVE` change instead. | 0: every cent stays owed |
| `originationFeeRebateMethod` | Gives part of `originationFeeCents` back when the loan is paid off early. It lowers the payoff. | The agreement promises it. | `'NONE'` |

<!-- values: OriginationFeeRebateMethod -->
| Value | What it does | Use it when |
|---|---|---|
| `NONE` | The fee is earned on the first day. | The agreement says "non-refundable", or nothing. |
| `PRO_RATA_TIME` | Gives back the share of the days that are left. | "You earn a refund in proportion to the time remaining." |
| `RULE_OF_78` | Gives back the share of the sum of the months that are left. The first months count most, so the borrower gets less. | The agreement names this method or "sum of the digits". On a consumer loan of more than 61 months US law forbids it for interest (15 USC 1615). Ask your lawyers before you use it for a fee. |

```js
const back = (originationFeeRebateMethod) => evaluateServicingLoan({ ...loan, originationFeeCents: 30_000, originationFeeRebateMethod }).summary.originationFeeRebateCents;
['NONE', 'PRO_RATA_TIME', 'RULE_OF_78'].map(back); // => [0, 21_041, 17_308]

const months = ['2026-05-01', '2026-06-01', '2026-07-01', '2026-08-01', '2026-09-01', '2026-10-01', '2026-11-01', '2026-12-01'];
const lastOneShort = [...loan.deposits, ...months.map((d) => ({ id: `P-${d}`, effectiveDate: d, amountCents: 88_849 })), { id: 'LAST', effectiveDate: '2027-01-01', amountCents: 88_252 }];
const atTheEnd = (smallBalanceCents) => evaluateServicingLoan({ ...loan, deposits: lastOneShort, snapshotDate: '2027-01-01', smallBalanceCents }).summary;
[atTheEnd(0).payoffQuoteCents, atTheEnd(500).payoffQuoteCents, atTheEnd(500).writtenOffSmallBalanceCents]; // => [300, 0, 300]
```

## The payoff for each day of a range

`generatePayoffSchedule(input, fromDate, throughDate)` gives the payoff for every day from one date to another, at most 366 days apart. Use it for a letter that is good through a date, or for a calendar on your website. It counts only payments and changes that are in the input, each from its own day. `snapshotDate` has to be in the input, but its value does not matter here.

<!-- arguments: generatePayoffSchedule -->
| Argument | What it is |
|---|---|
| `input` | The loan, as for `evaluateServicingLoan`. |
| `fromDate`, `throughDate` | The first and the last day. Both are included. |

<!-- report: PayoffScheduleReport, PayoffScheduleDay -->
| Field | What it is and when to use it |
|---|---|
| `days` | One line for each day. |
| `date`, `payoffQuoteCents` | The day, and the amount that closes the loan on it. **This is the number for the letter.** |
| `remainingPrincipalCents`, `accruedInterestCents`, `unpaidFeesCents` | The three main parts. With money set aside, a credit or a fee rebate they don't add up to the payoff: see the table at the top. |
| `loanId`, `fromDate`, `throughDate`, `coreVersion` | For your records. |

```js
generatePayoffSchedule(loan, '2026-04-29', '2026-05-02').days.map((d) => [d.date, d.payoffQuoteCents]); // => [['2026-04-29', 767_700], ['2026-04-30', 767_950], ['2026-05-01', 768_200], ['2026-05-02', 768_450]]
```

## Without a loan history

`calculatePayoffQuote` needs only a balance, a rate and two dates. It counts daily simple interest from one date to the other and adds fees. Use it for a quick check of one number, or when a balance and the date of the last payment are all you have. It knows nothing of bills, changes, or interest that was left unpaid before.

<!-- arguments: calculatePayoffQuote -->
| Argument | What it is |
|---|---|
| `principalCents` | The principal after the last payment. |
| `annualRateBps`, `annualRatePct` | The rate. `annualRatePct` is the last argument, may be left out, and wins when it is there. |
| `lastPaymentDate`, `payoffDate` | Interest is counted from the first date to the second. |
| `convention`, `roundingMode` | The day count, and how the interest is rounded to a cent (page 5). |
| `unpaidFeesCents` | Fees to add. 0 if you leave it out. |

<!-- report: PayoffQuoteReport -->
| Field | What it is and when to use it |
|---|---|
| `totalPayoffCents` | The payoff. |
| `principalCents`, `accruedInterestCents`, `unpaidFeesCents` | The parts of the payoff. |
| `accrualDays` | The days that were counted, by the rules of `convention`. |
| `perDiemMicroCents` | The interest of one day, in millionths of a cent. |
| `lastPaymentDate`, `payoffDate`, `convention`, `roundingMode` | What you put in, for your records. |

```js
const single = calculatePayoffQuote(760_697, 1200, '2026-04-01', '2026-04-20', 'ACTUAL_365', 'ROUND_HALF_UP');
[single.accrualDays, single.accruedInterestCents, single.totalPayoffCents]; // => [19, 4752, 765_449]
```

Next: [taking over a loan in the middle](./12-hand-over.md).
