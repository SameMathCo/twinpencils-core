# 20. Credit cards and home equity lines

On a card or a credit line the borrower takes money again and again, so there is no list of bills made at the start. Two functions cover it:

| You have | Function | What one call covers |
|---|---|---|
| A credit card, or another line with monthly statements | `evaluateRevolvingCycle` | One statement period |
| A home equity line (HELOC): years of drawing, then years of paying back | `evaluateHelocSchedule` | The whole plan, month by month |
| Either of them, and you want proof that it adds up | `certifyRevolvingAccount` | The same inputs |

```js
import { init, evaluateRevolvingCycle, evaluateHelocSchedule, certifyRevolvingAccount } from '@samemathco/twinpencils-core';
await init();
```

## One statement of a card

```js
const january = {
  cycleStartDate: '2026-01-01', cycleEndDate: '2026-01-31',
  buckets: [{ id: 'purchases', kind: 'PURCHASE', annualRatePct: 24, openingBalanceCents: 100_000 }],
  transactions: [
    { date: '2026-01-11', kind: 'CHARGE', bucketId: 'purchases', amountCents: 50_000 },
    { date: '2026-01-21', kind: 'PAYMENT', amountCents: 30_000 },
  ],
};
const statement = evaluateRevolvingCycle(january);
[statement.cycleDays, statement.totalInterestCents, statement.closingTotalCents, statement.newMinimumPaymentDueCents]; // => [31, 2_512, 122_512, 2_500]
```

The first and the last day both count, so January has 31 days. The balance was $1,000 for 10 days, $1,500 for 10 days and $1,200 for 11 days: $1,232.26 on average.

**The next statement starts where this one ends.** Take each bucket's `closingBalanceCents` as the next `openingBalanceCents`, `closingTotalCents` as `priorStatementBalanceCents` and `newMinimumPaymentDueCents` as `priorMinPaymentDueCents`. The next `cycleStartDate` is the day after `cycleEndDate`.

**Money above the balance is kept as a credit balance (12 CFR 1026.11).** When a customer pays more than is owed, `creditBalanceCents` holds the excess to carry into the next cycle's `openingCreditBalanceCents`:

```js
const tooMuch = evaluateRevolvingCycle({ ...january, transactions: [{ date: '2026-01-20', kind: 'PAYMENT', amountCents: 150_000 }] });
tooMuch.creditBalanceCents; // => 48_751
```

### No interest when the last statement was paid

Most cards charge no interest on purchases when the last statement was paid in full and this one is too. Both must be true:

```js
const grace = (paid, more = {}) => evaluateRevolvingCycle({
  ...january, priorStatementPaidInFull: true, priorStatementBalanceCents: 100_000,
  transactions: [{ date: '2026-01-20', kind: 'PAYMENT', amountCents: paid }], ...more,
}).totalInterestCents;
grace(100_000); // => 0
grace(99_999); // => 1_249
grace(100_000, { priorStatementPaidInFull: false }); // => 1_249
```

One cent short, and the interest of the whole month comes back.

### Which balance pays which rate

Every rate has its own bucket. The minimum payment goes to the lowest rate first, everything above it to the highest rate first (US rule: 12 CFR 1026.53).

```js
const mixed = evaluateRevolvingCycle({
  cycleStartDate: '2026-01-01', cycleEndDate: '2026-01-31', priorMinPaymentDueCents: 2_500,
  buckets: [
    { id: 'purchases', kind: 'PURCHASE', annualRatePct: 20, openingBalanceCents: 100_000 },
    { id: 'cash', kind: 'CASH_ADVANCE', annualRatePct: 30, openingBalanceCents: 50_000 },
    { id: 'promo', kind: 'PROMO', annualRatePct: 0, openingBalanceCents: 80_000 },
  ],
  transactions: [{ date: '2026-01-15', kind: 'PAYMENT', amountCents: 20_000 }],
});
mixed.buckets.map((b) => [b.id, b.paymentsMinimumCents, b.paymentsExcessCents]); // => [['purchases', 0, 0], ['cash', 0, 17_500], ['promo', 2_500, 0]]
```

<!-- options: RevolvingCycleInput -->
| Option | What it does | Use it when | If you leave it out |
|---|---|---|---|
| `cycleStartDate`, `cycleEndDate` | The first and last day of the statement. Both count. 1 to 366 days. | Always. | Required |
| `buckets` | One entry per rate, 1 to 32. | Always. | Required |
| `transactions` | What happened in the period. Dates outside of it are refused. | There were any. | None |
| `balanceMethod` | Which balance bears interest. | The agreement names another method. | `'AVERAGE_DAILY_BALANCE'` |
| `yearBasisDays` | Days in a year for the daily rate, 360 to 366. | The agreement divides by 360, or by 366 in a leap year. | 365 |
| `priorStatementPaidInFull` | `true`: the statement before this one was paid in full. | You offer a period without interest. | `false`: interest from the first day |
| `priorStatementBalanceCents` | The balance of the last statement. Payments of this period must reach it for a period without interest. | Together with `priorStatementPaidInFull`. | 0 |
| `priorMinPaymentDueCents` | The minimum payment of the last statement. It splits payments into the two parts above and decides on `lateFeeTriggered`. | From the second statement on. | 0: all money goes to the highest rate, and no fee is due |
| `minPaymentPctBps` | The next minimum payment as a part of the closing balance: 200 is 2%. | Your agreement has another percentage. | 200 |
| `minPaymentFloorCents` | The least it can be. It is never above the balance itself. | Your agreement has another amount. | 2,500 |
| `creditLimitCents` | The limit. It only sets `overLimit`, nothing is refused. | You want to know. | Not checked |
| `openingCreditBalanceCents` | Credit balance carried over from the prior cycle (12 CFR 1026.11); applied to charges and fees before new payments. | The prior cycle ended with `creditBalanceCents > 0`. | 0 |
| `roundingMode` | How cents are rounded (page 5). | Your system rounds in another way. | `'ROUND_HALF_EVEN'` |

<!-- values: RevolvingBalanceMethod -->
| Value | What it does | Use it when |
|---|---|---|
| `AVERAGE_DAILY_BALANCE` | Interest on the average balance of all days, rounded once. | The usual method. |
| `DAILY_BALANCE` | Interest of every day, rounded each day, then added up. Interest is not put on the balance each day. | The agreement works day by day. |
| `ADJUSTED_BALANCE` | Interest on the opening balance minus payments and credits. New charges bear none. | The agreement says so. The best one for the customer. |
| `PREVIOUS_BALANCE` | Interest on the opening balance. Payments don't help until the next period. | Old agreements. |

```js
const byMethod = (balanceMethod) => evaluateRevolvingCycle({ ...january, balanceMethod }).totalInterestCents;
['AVERAGE_DAILY_BALANCE', 'DAILY_BALANCE', 'ADJUSTED_BALANCE', 'PREVIOUS_BALANCE'].map(byMethod); // => [2_512, 2_519, 1_427, 2_038]
```

<!-- options: RevolvingBucketInput -->
| Option | What it does | Use it when | If you leave it out |
|---|---|---|---|
| `id` | Your name for the balance. Each one only once. | Always. | Required |
| `kind` | What kind of balance. | It is not from purchases. | `'PURCHASE'` |
| `openingBalanceCents` | The balance at the start of the period. | From the second statement on. | 0 |
| `annualRatePct`, `annualRateBps` | The rate of this balance. | Give one. | Required (refused if both are missing) |
| `graceEligible` | `true`: this balance can be free of interest when the statement is paid. | Your agreement differs from the usual rule. | `true` for `PURCHASE`, else `false` |

<!-- values: RevolvingBucketKind -->
| Value | What it does | Use it when |
|---|---|---|
| `PURCHASE` | The only kind that is free of interest by default when statements are paid in full. | Normal purchases. |
| `CASH_ADVANCE` | Interest from the first day. | Cash from a machine. |
| `BALANCE_TRANSFER` | Interest from the first day. | Debt moved from another card. |
| `PROMO` | Interest from the first day, usually with a rate of 0. The library does not know when the offer ends: move the balance to another bucket on that day. | A low rate for a time. |

<!-- options: RevolvingTransaction -->
| Option | What it does | Use it when | If you leave it out |
|---|---|---|---|
| `date` | The day it counts. On the same day charges, fees and credits come before payments. | Always. | Required |
| `kind` | What it is. | Always. | Required |
| `amountCents` | The amount, always positive. | Always. | Required |
| `bucketId` | The balance it belongs to. | Always, except for a `PAYMENT`. On a payment it is ignored: the split follows the rule above. | Refused, except for a payment |

<!-- values: RevolvingTxKind -->
| Value | What it does | Use it when |
|---|---|---|
| `CHARGE` | Raises the balance. | A purchase, a cash advance, a transfer. |
| `FEE` | Raises the balance too. It is counted in its own total. | A late fee, a yearly fee. |
| `CREDIT` | Lowers one balance. | A return, a correction. It does not count as a payment. |
| `PAYMENT` | Lowers the balances by the rule above. | Money from the customer. |

<!-- report: RevolvingCycleReport -->
| Field | What it is and when to use it |
|---|---|
| `cycleStartDate`, `cycleEndDate`, `cycleDays`, `balanceMethod` | The period, its days and the method. |
| `gracePeriodSatisfied` | `true`: both conditions are met, no interest on the balances that can be free of it. |
| `trailingInterestActive` | `true`: the last statement was not paid in full, so interest runs from the first day. This is why a customer who just paid everything still gets a small bill. |
| `openingTotalCents`, `totalChargesCents`, `totalFeesCents`, `totalCreditsCents`, `totalPaymentsCents`, `totalInterestCents`, `closingTotalCents` | The statement in one line: opening + charges + fees - credits - payments + interest = closing. |
| `creditBalanceCents` | Excess payments/credits above the balance owed at cycle close (12 CFR 1026.11). Pass as next cycle's `openingCreditBalanceCents`. |
| `minimumPaymentAllocatedCents`, `excessPaymentAllocatedCents` | How much of the payments went by each rule. |
| `newMinimumPaymentDueCents` | The minimum payment to print on this statement. |
| `lateFeeTriggered` | `true`: the payments of this period are below `priorMinPaymentDueCents`. The day within the period is not checked, and no fee is added. |
| `overLimit` | `true`: the closing balance is above `creditLimitCents`. |
| `buckets` | The same numbers for each balance on its own. |

<!-- report: RevolvingBucketResult -->
| Field | What it is and when to use it |
|---|---|
| `id`, `kind`, `annualRateBps` | The balance and its rate. |
| `graceEligible`, `graceApplied` | If it can be free of interest, and if it was. |
| `openingBalanceCents`, `chargesCents`, `feesCents`, `creditsCents`, `interestCents`, `closingBalanceCents` | The part of this balance in the statement. |
| `paymentsMinimumCents`, `paymentsExcessCents`, `totalPaymentsCents` | What it got by the lowest-rate rule, by the highest-rate rule, and together. |
| `creditBalanceUsedCents` | Prior credit balance applied to this bucket in the cycle. |
| `averageDailyBalanceCents` | Shown for every method, used only by the first one. |

## A home equity line

$20,000 are already drawn from a line of $50,000. For two years the borrower may draw more and pays only interest, then the balance is paid back over five years.

```js
const line = { startDate: '2026-01-01', creditLimitCents: 5_000_000, openingBalanceCents: 2_000_000, drawMonths: 24, repaymentMonths: 60, annualRatePct: 9 };
const heloc = evaluateHelocSchedule({ ...line, draws: [{ period: 2, amountCents: 1_000_000 }] });
[1, 2, 25].map((n) => [heloc.periods[n - 1].phase, heloc.periods[n - 1].paymentCents]); // => [['DRAW', 15_000], ['DRAW', 22_500], ['REPAYMENT', 62_275]]
evaluateHelocSchedule({ ...line, draws: [{ period: 2, amountCents: 3_500_000 }] }); // throws HELOC balance 5500000 exceeds creditLimitCents 5000000 at period 2
```

The payment jumps from $225.00 to $622.75 in month 25. Show this to the borrower early.

This is a plan in whole months. For a line with real payment dates, use one `evaluateRevolvingCycle` per statement, or `evaluateServicingLoan` once no more money can be drawn.

<!-- options: HelocScheduleInput -->
| Option | What it does | Use it when | If you leave it out |
|---|---|---|---|
| `startDate` | The first day. The first payment is due one month later. | Always. | Required |
| `creditLimitCents` | The most that can be owed. A draw above it is refused. | Always. | Required |
| `openingBalanceCents` | What is already drawn at the start. | The line is not empty. | 0 |
| `drawMonths`, `repaymentMonths` | The length of both phases, together 1 to 480 months. | Always. | Required |
| `annualRatePct`, `annualRateBps` | The rate at the start. | Give one. | Required (refused if both are missing) |
| `rateResets` | New rates later on. | The rate is variable. | The rate stays |
| `draws` | Money taken out, by month. | There are any, or you plan them. | None |
| `drawMinPctBps` | The payment while drawing as a part of the balance, never less than the interest: 100 is 1%. | The agreement asks for more than interest. | Only interest |
| `roundingMode` | How cents are rounded (page 5). | Your system rounds in another way. | `'ROUND_HALF_EVEN'` |

<!-- options: HelocDraw -->
| Option | What it does | Use it when | If you leave it out |
|---|---|---|---|
| `period` | The number of the month, 1 to `drawMonths`. The draw counts from the start of the month. | Always. | Required |
| `amountCents` | The amount. | Always. | Required |

<!-- options: HelocRateReset -->
| Option | What it does | Use it when | If you leave it out |
|---|---|---|---|
| `effectivePeriod` | The first month with the new rate. In the repayment phase the payment is worked out again. | Always. | Required |
| `annualRatePct`, `annualRateBps` | The new rate. | Give one. | Required (refused if both are missing) |

<!-- report: HelocScheduleReport -->
| Field | What it is and when to use it |
|---|---|
| `creditLimitCents`, `drawMonths`, `repaymentMonths` | From your input. |
| `peakBalanceCents` | The highest balance. |
| `balanceAtRepaymentStartCents` | What is paid back in the second phase. |
| `totalDrawsCents`, `totalInterestCents`, `totalPaymentCents` | The sums. The opening balance is not a draw. |
| `periods` | One line per month. |

<!-- report: HelocPeriodRow -->
| Field | What it is and when to use it |
|---|---|
| `period`, `dueDate`, `phase` | The month, its due date, and `'DRAW'` or `'REPAYMENT'`. |
| `annualRateBps` | The rate, rounded to basis points. The calculation uses the exact one. |
| `openingBalanceCents`, `drawCents`, `interestCents`, `principalCents`, `paymentCents`, `closingBalanceCents` | The month. Interest is worked out on the opening balance plus the draw. |

## Do the numbers add up?

```js
const proof = certifyRevolvingAccount({ cycle: january, heloc: line });
[proof.status, proof.invariants.length]; // => ['CERTIFIED', 3]
```

<!-- options: RevolvingCertificationInput -->
| Option | What it does | Use it when | If you leave it out |
|---|---|---|---|
| `cycle`, `heloc` | The inputs you gave to `evaluateRevolvingCycle` and `evaluateHelocSchedule`. | At least one of them. | Not checked |

<!-- report: RevolvingCertificationReport -->
| Field | What it is and when to use it |
|---|---|
| `status` | `'CERTIFIED'`, or `'INVARIANT_FAILED'`. Money above the balance, which is cut off, does not change it. |
| `allInvariantsProved` | `true` when all checks passed. |
| `invariants` | One line per check. |

<!-- report: RevolvingInvariantCheck -->
| Field | What it is and when to use it |
|---|---|
| `id` | The check: `INV_REVOLVING_BUCKET_CONSERVATION` (every balance adds up), `INV_CARD_ACT_EXCESS_ALLOCATION` (highest rate first) or `INV_HELOC_REPAYMENT_AMORTIZATION` (the line ends at 0). |
| `passed`, `detail` | The result, and the parts of the check. |

Next: [Business loans, advances and leases](./21-commercial.md)
