# 7. Payments

A payment is one entry in `deposits`. This page says where its money goes. Payments that come back are on page 8.

## One payment

<!-- options: ServicingDeposit -->
| Option | What it does | Use it when | If you leave it out |
|---|---|---|---|
| `id` | Your number for the payment. It has to be unique, and the report uses it. | Always | Required |
| `effectiveDate` | **The day the payment counts from.** Interest stops on that money on this day. | Always. Take the day the agreement credits a payment, usually the day it was received, not the day it cleared. | Required |
| `amountCents` | The whole amount that came in, before any refund. | Always | Required |
| `applyTo` | Which parts this one payment may pay, and in which order: `['PRINCIPAL']`, or for example `['INTEREST', 'PRINCIPAL', 'FEES']`. **A part that is not in the list gets nothing.** `['PRINCIPAL']` lowers the balance and does not pay a bill. | The borrower or the agreement says what the payment is for, such as "extra to principal". | The order of the loan |
| `excessTo` | What happens to the money above the bills that are due, for this payment. It goes ahead of `convertExcessToPrincipal`. | One payment is treated in another way than the rest. | The rule of the loan |
| `earlyPaymentWindowDays` | `earlyPaymentWindowDays` of the loan (page 4) for this payment only. Monthly model only. | The borrower asked to have an early payment counted as the next bill, or as extra money. | The rule of the loan |
| `extraPrincipalRule` | `partialMonths.extraPrincipal` of the loan (page 4) for this payment only. Monthly model only. | One prepayment is prorated and others are not. | The rule of the loan |
| `enteredDate` | The day your system learned of the payment. With `asKnownOnDate` (page 3) you get the numbers as they were known on a day. | You want to repeat an old statement. | Known from `effectiveDate` |
| `channel`, `note` | Notes. They come back in `report.depositTraces`. | You want to find the payment again. | Empty |
| `clearingDate` | A note: **it changes no number.** To count a payment from the day it cleared, put that day into `effectiveDate`. | You want to keep the date with the payment. | Nothing |

A payment dated after `snapshotDate` is not counted yet. A payment before `startDate` gives the warning `PAYMENT_BEFORE_START`. The order of payments on the same day is their order in the list (page 9 has the order of all events of a day).

## Which part is paid first

<!-- options: ServicingLoanInput -->
| Option | What it does | Use it when | If you leave it out |
|---|---|---|---|
| `deposits` | The list of payments. | The borrower has paid something. | No payment was made |
| `allocationStrategy` | Which bill, and which part of it, gets the money first. | Always | Required |
| `customWaterfall` | The order of `FEES`, `INTEREST` and `PRINCIPAL`. It counts **only with `allocationStrategy: 'CUSTOM_ORDER'`** (supplying it with another strategy, or omitting it with `'CUSTOM_ORDER'`, is refused). | The agreement names an order other than fees, interest, principal. | Required for `'CUSTOM_ORDER'`; otherwise fees, interest, principal |
| `waterfallScope` | With several bills due: finish one bill before the next, or pay one part of all bills before the next part. | A loan with interest set in advance. The other two models keep one sum of unpaid interest and refuse `'PER_BILL'`. | `'PER_BILL'` for `AMORTIZED`, `'ALL_DUE_BILLS'` for the others |

<!-- values: AllocationStrategy -->
| Value | What it does | Use it when |
|---|---|---|
| `FIFO` | The oldest bill first. Inside it fees, then interest, then principal. | The usual case |
| `LIFO` | The newest bill first. An old bill stays open, so the days past due keep growing. | The agreement pays the current month before old ones. |
| `CUSTOM_ORDER` | The oldest bill first, with the parts in the order of `customWaterfall`. A part that is missing in the list gets nothing. | Interest before fees, for example. |
| `EQUAL_DISTRIBUTION` | Shares the money evenly between the bills that are due. Works with `AMORTIZED` only: the other two treat it like `FIFO`. | The agreement says that a short payment is divided between the bills. |

<!-- values: WaterfallScope -->
| Value | What it does | Use it when |
|---|---|---|
| `PER_BILL` | Pays interest and principal of the oldest bill, then interest and principal of the next one. | The agreement pays off one installment after the other. |
| `ALL_DUE_BILLS` | Pays the fees of all bills due, then the interest of all, then principal. | The agreement says that all unpaid interest is paid before any principal. |

Both close the oldest bill first, so the days past due are the same. What differs is how much of a short payment is principal.

The same payment of $1,000.00 on March 10, with the bills of February and March unpaid and a late fee of $15.00:

```js
import { init, evaluateServicingLoan } from '@samemathco/twinpencils-core';
await init();

const loan = {
  id: 'EX-7',
  name: 'Payments',
  startDate: '2026-01-01',
  snapshotDate: '2026-03-20',
  principalCents: 1_000_000,
  annualRatePct: 12,
  termMonths: 12,
  contractPaymentCents: 88_849,
  billingModel: 'DAILY_SIMPLE_INTEREST',
  allocationStrategy: 'FIFO',
  convention: 'ACTUAL_365',
  roundingMode: 'ROUND_HALF_UP',
};
const run = (more) => evaluateServicingLoan({ ...loan, ...more });
const lateFee = { id: 'F1', effectiveDate: '2026-02-16', amountCents: 1500 };
const split = (more, amountCents = 100_000) => {
  const report = run({ fees: [lateFee], deposits: [{ id: 'P1', effectiveDate: '2026-03-10', amountCents }], ...more });
  const { allocatedFeesCents: fees, allocatedInterestCents: interest, allocatedPrincipalCents: principal } = report.depositTraces[0];
  return { fees, interest, principal, daysPastDue: report.highlights.daysPastDue };
};
split({}); // => { fees: 1500, interest: 22_356, principal: 76_144, daysPastDue: 19 }
split({ allocationStrategy: 'LIFO' }); // => { fees: 1500, interest: 22_356, principal: 76_144, daysPastDue: 47 }
split({ allocationStrategy: 'CUSTOM_ORDER', customWaterfall: ['INTEREST', 'PRINCIPAL', 'FEES'] }); // => { fees: 0, interest: 22_356, principal: 77_644, daysPastDue: 19 }
split({ allocationStrategy: 'CUSTOM_ORDER', customWaterfall: ['PRINCIPAL', 'INTEREST', 'FEES'] }); // => { fees: 0, interest: 0, principal: 100_000, daysPastDue: 19 }

const inAdvance = { billingModel: 'AMORTIZED', fees: [] };
split({ ...inAdvance, waterfallScope: 'PER_BILL' }, 90_000); // => { fees: 0, interest: 11_343, principal: 78_657, daysPastDue: 19 }
split({ ...inAdvance, waterfallScope: 'ALL_DUE_BILLS' }, 90_000); // => { fees: 0, interest: 18_673, principal: 71_327, daysPastDue: 19 }
split({ ...inAdvance, allocationStrategy: 'EQUAL_DISTRIBUTION' }, 90_000); // => { fees: 0, interest: 18_673, principal: 71_327, daysPastDue: 47 }
```

## Money above what is due

The question to answer from the agreement: **has the borrower paid the next month, or lowered the loan?** With a daily loan the balance is the same either way. What differs is whether a payment is due next month.

<!-- options: ServicingLoanInput -->
| Option | What it does | Use it when | If you leave it out |
|---|---|---|---|
| `convertExcessToPrincipal` | `true` puts all money above the bills due on principal (when nothing is due yet, an early payment still pays the next bill first). The next bill stays due in full and the loan ends earlier. | The agreement says that a prepayment does not delay the next payment. | `false`: the money pays the next bills ahead |
| `earlyInstallments` | When a payment that comes before its due date is booked. | Your system holds an early payment and posts it on the due date. | `'ON_RECEIPT'` |

<!-- values: DepositExcessPolicy -->
| Value | What it does | Use it when |
|---|---|---|
| `NEXT_BILLS` | Pays the next bills ahead, in order. | The borrower wants to be paid ahead. |
| `PRINCIPAL` | Lowers the principal. No bill is paid with it. | "Any extra goes to principal" |

<!-- values: EarlyInstallmentRule -->
| Value | What it does | Use it when |
|---|---|---|
| `ON_RECEIPT` | Books a payment on the day it arrives. | The usual case |
| `ON_DUE_DATE` | Holds an early payment and books it on the due date of the next open bill. Only a payment **up to the amount of that bill** and without `applyTo` is held. One cent more, and the whole payment is booked on the day it arrives. | The system applies payments on due dates only. |

While money is held, `summary.heldEarlyPaymentsCents` shows it, the payment's trace has `heldUntilDueDate`, and **`summary.payoffQuoteCents` does not take it off.** If the borrower pays the quote, the held money is left over on its due date and has to be returned.

```js
const paid = (deposits, more) => {
  const report = run({ snapshotDate: '2026-02-20', deposits, ...more });
  return { marchLeft: report.bills[1].remainingDueCents, nextDue: report.summary.nextUpcomingDueDate, principal: report.summary.remainingPrincipalCents };
};
const february = { id: 'P1', effectiveDate: '2026-02-01', amountCents: 88_849 + 50_000 };
paid([february]); // => { marchLeft: 38_849, nextDue: '2026-03-01', principal: 871_343 }
paid([{ ...february, excessTo: 'PRINCIPAL' }]); // => { marchLeft: 88_849, nextDue: '2026-03-01', principal: 871_343 }
paid([february], { convertExcessToPrincipal: true }); // => { marchLeft: 88_849, nextDue: '2026-03-01', principal: 871_343 }

const early = [
  { id: 'P1', effectiveDate: '2026-02-01', amountCents: 88_849 },
  { id: 'P2', effectiveDate: '2026-02-10', amountCents: 88_849 },
];
paid(early); // => { marchLeft: 0, nextDue: '2026-04-01', principal: 835_220 }
paid(early, { earlyInstallments: 'ON_DUE_DATE' }); // => { marchLeft: 88_849, nextDue: '2026-03-01', principal: 921_343 }
run({ snapshotDate: '2026-02-20', deposits: early, earlyInstallments: 'ON_DUE_DATE' }).summary.heldEarlyPaymentsCents; // => 88_849
paid([early[0], { ...early[1], amountCents: 88_850 }], { earlyInstallments: 'ON_DUE_DATE' }); // => { marchLeft: 0, nextDue: '2026-04-01', principal: 835_219 }
```

### Extra to principal: which of the three?

| The case | Use |
|---|---|
| The borrower sends a separate payment "to principal", also while a bill is open | `applyTo: ['PRINCIPAL']` on that payment |
| A payment pays the bill, and what is left goes to principal | `excessTo: 'PRINCIPAL'` on that payment |
| Every payment works like that | `convertExcessToPrincipal: true` on the loan |

## Corrections of interest

<!-- options: ServicingLoanInput -->
| Option | What it does | Use it when | If you leave it out |
|---|---|---|---|
| `interestAdjustments` | Adds or takes off interest on a day. No bill changes: the amount shows in the payoff and is settled by the next payments. | Your system booked a correction, a goodwill credit or interest that was missed. To forgive interest that is owed, use `FORGIVE` (page 9). | None |
| `interestAdjustmentCreditToPrincipal` | `true` puts the part of a credit that is larger than the interest owed on principal, on the same day. | The agreement or the settlement says that a credit lowers the balance. | `false`: the rest waits and pays later interest |

<!-- options: ServicingInterestAdjustment -->
| Option | What it does | Use it when | If you leave it out |
|---|---|---|---|
| `id` | Your number for the correction. | Always | Required |
| `effectiveDate` | The day it counts from. | Always | Required |
| `amountCents` | **Positive: the borrower owes more interest. Negative: a credit for the borrower.** | Always | Required |
| `reason` | A note. It comes back in `report.interestAdjustments`. | You want to name the reason. | Empty |
| `enteredDate` | The day your system learned of it (page 3). | You want to repeat an old statement. | Known from `effectiveDate` |

```js
const owes = (more) => {
  const { summary } = run({ snapshotDate: '2026-02-10', deposits: [{ id: 'P1', effectiveDate: '2026-02-01', amountCents: 88_849 }], ...more });
  return [summary.remainingPrincipalCents, summary.payoffQuoteCents];
};
const credit = { interestAdjustments: [{ id: 'I1', effectiveDate: '2026-02-10', amountCents: -50_000, reason: 'Settlement' }] };
owes({}); // => [921_343, 924_069]
owes(credit); // => [921_343, 874_069]
owes({ ...credit, interestAdjustmentCreditToPrincipal: true }); // => [874_069, 874_069]
```

The payoff of the day is the same. From then on the third loan costs less interest, because its principal is lower.

Next: [returned payments and refunds](./08-returns-and-refunds.md).
