# 17. Rounding, timing and replay checks

The functions on this page look at one detail of a calculation. Most integrations do not need them. They help when another system is a few cents away and you want to know why.

| You want to | Function |
|---|---|
| See what every rounding makes of one number | `compareRoundingModes` |
| See what happens to the fractions of a cent over the whole loan | `simulateRoundingLifecycle` |
| Find out how another system rounds, from its interest amounts | `inferRoundingPolicy` |
| See what the time of a payment changes | `evaluatePaymentTiming` |
| Find out when another system credits payments | `inferPaymentTiming` |
| Replay daily interest payment by payment, without bills | `replayDsiLoan` |
| Compare the plan, the real course and the new plan of a daily interest loan | `evaluateDsiThreeView` |

```js
import {
  init, compareRoundingModes, simulateRoundingLifecycle, inferRoundingPolicy, evaluatePaymentTiming,
  inferPaymentTiming, replayDsiLoan, evaluateDsiThreeView,
} from '@samemathco/twinpencils-core';
await init();
```

## One number, every rounding

```js
const half = compareRoundingModes('101.925', 2);
half.rows.filter((r) => r.rounded === '101.93').map((r) => r.mode); // => ['ROUND_UP', 'ROUND_CEIL', 'ROUND_HALF_UP', 'ROUND_HALF_ODD', 'ROUND_HALF_CEIL', 'ROUND_TO_ODD']
```

Give the number as text. `101.925` as a JavaScript number is a little less than 101.925 and would hide exactly the case you look for. Page 5 says when to use which rounding.

<!-- arguments: compareRoundingModes -->
| Argument | What it does | Use it when |
|---|---|---|
| `inputDecimal` | The number, as text. | Always. |
| `decimals` | How many decimals to keep, 0 to 8. 2 rounds dollars to a cent. | Always. |

<!-- report: RoundingComparisonReport, RoundingComparisonRow -->
| Field | What it is and when to use it |
|---|---|
| `input`, `decimals` | What you put in. |
| `exactNumerator`, `exactDenominator` | The number as a fraction. It proves that nothing was lost on the way in. |
| `rows` | One line per rounding: |
| `mode`, `label` | The value for `roundingMode`, and its name. |
| `rounded`, `delta` | The result, and how far it is from the number. |

## Where do the fractions of a cent go?

A month of interest is never a whole number of cents. The rest can be dropped, collected, or stay in the balance. Over a year that makes a few cents.

```js
const life = (residuePolicy) => simulateRoundingLifecycle({ principalCents: 1_000_000, annualRatePct: 11.99, termMonths: 12, mode: 'ROUND_DOWN', residuePolicy });
['SWALLOWED', 'FLUSH_AT_THRESHOLD', 'FLUSH_AT_MATURITY', 'COMPOUND_IN_BALANCE'].map((p) => life(p).totalInterestCents); // => [66_122, 66_129, 66_129, 66_122]
```

<!-- options: RoundingSimulationInput -->
| Option | What it does | Use it when | If you leave it out |
|---|---|---|---|
| `principalCents`, `termMonths` | Amount and number of monthly payments (1 to 360). Each month is one twelfth of a year. | Always. | Required |
| `annualRatePct`, `annualRateBps` | The rate. | Give one. | 0% |
| `mode` | The rounding of each month's interest (page 5). | Always. | Required |
| `residuePolicy` | What happens to the fraction. | Always. | Required |
| `contractPaymentCents` | The signed payment. | The contract states it. | Calculated |

<!-- values: ResiduePolicy -->
| Value | What it does | Use it when |
|---|---|---|
| `'SWALLOWED'` | Each fraction is dropped. | Most systems: every month is rounded alone. `evaluateServicingLoan` does this too. |
| `'FLUSH_AT_THRESHOLD'` | Fractions are collected. When they make a cent, it is charged. | A system that carries fractions. For daily interest see `interestRoundingRule` on page 5. |
| `'FLUSH_AT_MATURITY'` | Fractions are collected and charged with the last payment. | The last payment of another system is some cents higher. |
| `'COMPOUND_IN_BALANCE'` | The fraction stays in the balance and earns interest. | Spreadsheets that show two decimals but calculate with more. |

<!-- report: RoundingSimulationReport, RoundingSimulationPeriod -->
| Field | What it is and when to use it |
|---|---|
| `mode`, `residuePolicy` | What you put in. |
| `regularPaymentCents`, `totalInterestCents` | The payment, and all interest. |
| `totalFlushedCents` | How many whole cents came from collected fractions. |
| `endingResidueMicroCents` | The fraction left at the end. 1,000,000 micro-cents are one cent. |
| `periods` | One line per month: |
| `period`, `openingCents`, `closingCents`, `principalCents`, `paymentCents` | The number of the month, the balance before and after, and the payment. |
| `exactInterestMicroCents`, `billedInterestCents` | The interest before rounding, and what was charged. |
| `flushedCents`, `residueMicroCents` | Cents added from fractions this month, and the fraction carried on. |

### How does the other system round?

Give `inferRoundingPolicy` the interest amounts of the other system, month by month from the first one. It tries every rounding with every way to treat fractions.

```js
const observed = life('FLUSH_AT_THRESHOLD').periods.map((p) => p.billedInterestCents);
const found = inferRoundingPolicy(1_000_000, 0, 12, observed, 11.99);
found.exactMatches.map((m) => [m.mode, m.residuePolicy]); // => [['ROUND_DOWN', 'FLUSH_AT_THRESHOLD'], ['ROUND_FLOOR', 'FLUSH_AT_THRESHOLD']]
```

Two answers are normal: `ROUND_DOWN` and `ROUND_FLOOR` are the same for amounts above zero. **More months give a clearer answer.** It works for loans with one twelfth of a year per month that are paid on time. When nothing matches, the difference is not the rounding. Go to page 14 and look for another cause.

<!-- arguments: inferRoundingPolicy -->
| Argument | What it does | Use it when |
|---|---|---|
| `principalCents`, `termMonths` | Amount and number of monthly payments. | Always. |
| `annualRateBps` | The rate in basis points. Put 0 when you give `annualRatePct`. | The rate has at most two decimals. |
| `observedInterestCents` | The interest of the other system for the first months, in order. | Always. Take at least six months. |
| `annualRatePct` | The rate in percent. It replaces `annualRateBps`. | The rate has more decimals. |
| `contractPaymentCents` | The signed payment. | It differs from the calculated one. |

<!-- report: RoundingForensicsReport, ForensicsCandidate -->
| Field | What it is and when to use it |
|---|---|
| `observedInterestCents` | What you put in. |
| `exactMatches` | All combinations that give every amount to the cent. |
| `closestCandidates` | The nearest ones when none is exact. |
| `diagnosis` | The result in a sentence. |
| `mode`, `residuePolicy` | One combination. |
| `exactMatch` | Whether it fits every month. |
| `maxAbsDeltaCents`, `totalAbsDeltaCents` | The largest difference in one month, and all of them together. |

## When does a payment count?

A payment comes in at 6:30 pm on a Saturday. Does it count on that day, the next day, or the next business day? The contract or your posting rules decide. `evaluatePaymentTiming` shows what each rule costs in one period.

```js
const saturday = {
  originationDate: '2026-01-01',
  periodEndDate: '2026-02-01',
  paymentCapturedAt: '2026-01-17T18:30:00-05:00',
  principalCents: 1_000_000,
  paymentAmountCents: 200_000,
  annualRatePct: 12,
  convention: 'ACTUAL_365',
  accrualStart: 'DAY0_INCLUSIVE_HALF_OPEN',
  cutoffHour: 17,
  cutoffMinute: 0,
};
const timing = evaluatePaymentTiming(saturday);
timing.outcomes.map((o) => [o.rule, o.effectiveDate, o.totalInterestCents]); // => [['SAME_DAY_ZEROTH_HOUR', '2026-01-17', 9231], ['SAME_DAY_END_OF_DAY', '2026-01-18', 9297], ['INTRADAY_PRO_RATA', '2026-01-17', 9282], ['NEXT_CALENDAR_DAY', '2026-01-18', 9297], ['NEXT_BUSINESS_DAY', '2026-01-20', 9428], ['CUTOFF_TIME_ROLLOVER', '2026-01-20', 9428]]
```

Monday, January 19 is a holiday, so the next business day is Tuesday. The two rules at the end cost the customer $1.97 more than the first one.

**`evaluateServicingLoan` does not know the time of day.** Decide the rule here, turn it into a day, and give that day as `effectiveDate` (page 7).

<!-- options: TimingEvaluationInput -->
| Option | What it does | Use it when | If you leave it out |
|---|---|---|---|
| `originationDate`, `periodEndDate` | The beginning and the end of the period. | Always. | Required |
| `paymentCapturedAt` | When the payment came in: a day, or a day with time and offset like `2026-01-17T18:30:00-05:00`. It must lie in the period. | Always. | Required |
| `principalCents`, `paymentAmountCents` | The balance, and the payment. It pays interest first, then principal. | Always. | Required |
| `annualRatePct`, `annualRateBps` | The rate. | Give one. | 0% |
| `cutoffHour`, `cutoffMinute` | The time up to which a payment still counts for the same day (0 to 23, 0 to 59). | Always. It matters only for `'CUTOFF_TIME_ROLLOVER'`. | Required |
| `accrualStart` | Which of the two end days of the period bear interest. | Always. Nearly every loan is `'DAY0_INCLUSIVE_HALF_OPEN'`. | Required |
| `ledgerTzOffsetMinutes` | The time zone of your books, in minutes from UTC. New York in winter is `-300`. | The payment has another offset, for example UTC. **Late in the evening this moves it to another day.** | The offset of `paymentCapturedAt` |
| `customHolidays` | More days on which you do not work, as dates. | Your company is closed on other days. | None |
| `convention` | Page 5. | Always. | `'ACTUAL_ACTUAL'` |
| `holidayCalendar` | Whose holidays count (page 7). | Payments run through the Federal Reserve: keep the default. | `'FEDERAL_RESERVE'` |

<!-- values: EffectiveDateRule -->
| Value | What it does | Use it when |
|---|---|---|
| `'SAME_DAY_ZEROTH_HOUR'` | Counts from the beginning of the day it came in. | The usual rule: credit on the day of receipt. `evaluateServicingLoan` does this with `effectiveDate`. |
| `'SAME_DAY_END_OF_DAY'` | Counts after the end of that day. The day still bears interest on the old balance. | The contract says that the day of payment bears interest. |
| `'INTRADAY_PRO_RATA'` | Splits the day at the second of the payment. | Accounts that count by the second. |
| `'NEXT_CALENDAR_DAY'` | Counts from the next day, also on weekends. | Posting over night, every day of the week. |
| `'NEXT_BUSINESS_DAY'` | Counts from the next day on which banks work. | Payments count when they are settled. |
| `'CUTOFF_TIME_ROLLOVER'` | Before the cutoff on a business day: the same day. Otherwise the next business day. | Your terms name a time, like 5 pm. |

<!-- values: AccrualStartConvention -->
| Value | What it does | Use it when |
|---|---|---|
| `'DAY0_INCLUSIVE_HALF_OPEN'` | The first day bears interest, the last does not. | Nearly always. |
| `'DAY1_EXCLUSIVE_HALF_OPEN'` | The first day does not, the last does. The number of days is the same. | The contract says that interest starts the day after. |
| `'BOTH_ENDPOINTS_INCLUSIVE'` | Both do. One day more. | To show what this mistake costs. |
| `'BOTH_ENDPOINTS_EXCLUSIVE'` | Neither does. One day less. | To show what this mistake costs. |

<!-- report: TimingEvaluationReport, TimingRuleOutcome, AccrualConventionRow -->
| Field | What it is and when to use it |
|---|---|
| `originationDate`, `periodEndDate`, `paymentCapturedAt`, `accrualStart` | What you put in. |
| `ledgerLocalTimestamp`, `timezoneShiftedDate` | The payment in the time zone of your books, and whether this moved it to another day. |
| `capturedDateIsBusinessDay`, `capturedDateIsHoliday` | What kind of day it was. |
| `outcomes` | One line per rule: |
| `rule`, `label`, `notes` | The rule, its name, and what it did here, in words. |
| `effectiveDate` | The day from which the payment counts. **Give this day to `evaluateServicingLoan`.** |
| `prePaymentDays`, `postPaymentDays` | Days on the old balance, and on the new one. |
| `intradayFractionPct` | How much of the day had passed. Only for `'INTRADAY_PRO_RATA'`. |
| `totalInterestCents`, `deltaVsZerothHourCents` | The interest of the period, and how much more than with the first rule. |
| `conventionMatrix` | What this payment would cost under each `accrualStart`: |
| `convention`, `totalDays`, `zerothHourInterestCents` | Which one, how many days bear interest, and the interest with the first rule. |

`inferPaymentTiming` works the other way round: you know the interest that the other system charged, and it says which rule gives that amount.

```js
const guess = inferPaymentTiming(saturday, 9297);
guess.exactMatches.map((m) => m.rule); // => ['SAME_DAY_END_OF_DAY', 'NEXT_CALENDAR_DAY']
```

<!-- arguments: inferPaymentTiming -->
| Argument | What it does | Use it when |
|---|---|---|
| `input` | The same input as for `evaluatePaymentTiming`. | Always. |
| `observedInterestCents` | The interest of the whole period in the other system. | Always. |

<!-- report: TimingForensicsReport, TimingForensicsCandidate -->
| Field | What it is and when to use it |
|---|---|
| `observedInterestCents` | What you put in. |
| `exactMatches`, `candidates` | The rules that give this amount, and all rules, the nearest first. |
| `diagnosis` | The result in a sentence, with hints when no rule fits. |
| `rule`, `label`, `effectiveDate` | One rule, its name, and the day it gives. |
| `expectedInterestCents`, `deltaCents`, `exactMatch` | The interest it gives, how far it is from yours, and whether it is the same. |

Two rules can give the same day, so test it with a second payment on another weekday.

## Daily interest without bills

`replayDsiLoan` runs through the payments of a daily interest loan: interest first, then principal. There are no bills, no fees, no late days and no changes except the rate. Use it to check one stretch by hand, or to test your own calculation against a small one. For a real loan use `evaluateServicingLoan`.

```js
const replay = replayDsiLoan({
  startDate: '2026-01-01',
  principalCents: 1_000_000,
  annualRatePct: 12,
  convention: 'ACTUAL_365',
  roundingMode: 'ROUND_HALF_UP',
  payments: [
    { id: 'P-1', date: '2026-02-01', amountCents: 88_849 },
    { id: 'P-2', date: '2026-03-04', amountCents: 5000 },
  ],
  asOf: '2026-03-20',
});
replay.steps.map((s) => [s.daysElapsed, s.accruedInterestCents, s.appliedInterestCents, s.appliedPrincipalCents, s.closingUnpaidInterestCents]); // => [[31, 10_192, 10_192, 78_657, 0], [31, 9390, 5000, 0, 4390]]
replay.payoffAsOfCents; // => 930_580
```

<!-- options: DsiInput, DsiReceipt, DsiRateSegment -->
| Option | What it does | Use it when | If you leave it out |
|---|---|---|---|
| `startDate`, `principalCents`, `convention`, `roundingMode` | First day, amount, day count and rounding (page 5). | Always. | Required |
| `annualRatePct`, `annualRateBps` | The rate. In `rateChanges`: the new rate. | Give one. | 0% |
| `payments` | The payments: `id`, `date`, `amountCents`. What is more than the whole debt is not used and not reported. | Always. | Required |
| `id`, `date`, `amountCents` | Of one payment: its name, day and amount. | Always. | Required |
| `principalOnly` | This payment pays principal only. The interest stays open. | The customer asked for it. | `false` |
| `rateChanges`, `effectiveDate` | Changes of the rate, each with its first day. | The rate changed. | None |
| `asOf` | The day up to which interest is counted. Not before the last payment. | You want the payoff on a day. | The day of the last payment |
| `openingUnpaidInterestCents` | Interest that was already open at the start. | You begin in the middle of a loan. | 0 |
| `interestRoundingRule` | When interest is rounded (page 5). | The ledger rounds once per billing period. | `'PER_PAYMENT'` |
| `dueDay`, `firstDueDate`, `dueDates`, `dueDateOverrides` | The due dates (page 3). They matter for `'WITHIN_BILLING_PERIOD'` and `'ACTUAL_ACTUAL_ICMA'` only. | With one of these two. | Every month on the start day |

<!-- report: DsiReport, DsiStep -->
| Field | What it is and when to use it |
|---|---|
| `startDate`, `asOf`, `convention`, `roundingMode` | What was used. |
| `steps` | One line per payment: |
| `id`, `date`, `paymentCents` | Which payment, its day and amount. |
| `daysElapsed`, `effectiveRateBps` | Days since the payment before, and the rate on that day. |
| `openingPrincipalCents`, `openingUnpaidInterestCents`, `accruedInterestCents` | The balance before, interest still open from before, and the new interest. |
| `appliedInterestCents`, `appliedPrincipalCents` | How the payment was split. |
| `closingPrincipalCents`, `closingUnpaidInterestCents` | What is left after it. |
| `shortfallCarried` | `true` when the payment did not cover the interest. The rest waits and earns no interest. |
| `totalAccruedInterestCents`, `totalPaidInterestCents`, `totalPaidPrincipalCents` | The sums. |
| `endingPrincipalCents`, `endingUnpaidInterestCents`, `payoffAsOfCents` | What is owed on `asOf`: principal, interest, both. |

### The plan, the real course, and the plan from here

`evaluateDsiThreeView` puts three schedules of a daily interest loan side by side: as signed, as really paid, and as it will go on if the rest is spread over the remaining payments. Use it to explain to a customer why the last payment is higher after late payments. The third schedule is a proposal and changes nothing in the contract. To really change the payment, use `MODIFY` (page 9).

```js
const three = evaluateDsiThreeView({
  startDate: '2026-01-01',
  asOfDate: '2026-04-20',
  principalCents: 1_000_000,
  annualRatePct: 12,
  termMonths: 12,
  convention: 'ACTUAL_365',
  roundingMode: 'ROUND_HALF_UP',
  payments: [
    { id: 'P-1', date: '2026-02-01', amountCents: 88_849 },
    { id: 'P-2', date: '2026-03-10', amountCents: 88_849 },
  ],
});
three.rows.slice(0, 5).map((r) => [r.term, r.termStatus, r.origPaymentCents, r.reAmortizedTotalPaymentCents]); // => [[1, 'PAID', 88_849, 88_849], [2, 'PAID', 88_849, 88_849], [3, 'DELINQUENT', 88_849, 6102], [4, 'CURRENT', 88_849, 98_494], [5, 'FUTURE', 88_849, 98_494]]
[three.originalTotalInterestCents, three.reAmortizedTotalInterestCents, three.interestDeltaCents]; // => [65_891, 70_384, 4493]
```

<!-- options: DsiReamortInput -->
| Option | What it does | Use it when | If you leave it out |
|---|---|---|---|
| `startDate`, `principalCents`, `termMonths`, `convention`, `roundingMode` | The loan: monthly, due on the start day, 1 to 360 payments. The payment is calculated. | Always. | Required |
| `asOfDate` | The day you look at the loan. Later payments are left out. | Always. | Required |
| `annualRatePct`, `annualRateBps` | The rate. | Give one. | 0% |
| `rateChanges`, `payments` | The rate changes and the payments, as for `replayDsiLoan`. | The rate changed; payments came in. | None |

<!-- report: DsiReamortReport, DsiThreeViewRow -->
| Field | What it is and when to use it |
|---|---|
| `startDate`, `asOfDate`, `convention`, `roundingMode` | What you put in. |
| `currentActiveTerm` | The number of the payment period in which `asOfDate` lies. `null` before the start. |
| `paidTermCount`, `delinquentTermCount` | How many payments are done, and how many are late. |
| `endingUnpaidInterestCents` | Interest owed on `asOfDate`. |
| `originalTotalInterestCents`, `reAmortizedTotalInterestCents`, `interestDeltaCents` | All interest as planned, as it will be now, and the difference. |
| `rows` | One line per payment: |
| `term`, `periodStart`, `dueDate` | The number of the payment, the first day of its period and its due date. |
| `origStartBalanceCents`, `origInterestCents`, `origPrincipalCents`, `origPaymentCents`, `origEndBalanceCents` | **As signed.** |
| `actualStartBalanceCents`, `actualInterestCents`, `actualPrincipalCents`, `actualEndBalanceCents` | **As really paid.** `null` when nothing was paid. |
| `actualDsiDays`, `lastPaymentDate` | The days for which interest was paid, and the day of the last payment on it. |
| `reAmortizedStartBalanceCents`, `reAmortizedInterestCents`, `reAmortizedPrincipalCents`, `reAmortizedTotalPaymentCents`, `reAmortizedEndBalanceCents` | **From here on**, with what is left spread over the payments that are left. |
| `reAmortizedDsiDays`, `reAmortizedPerDiemMicroCents` | The days of the period, and the interest of one day in micro-cents (1,000,000 are one cent). |
| `isCurrentActiveTerm`, `isDelinquent` | Whether `asOfDate` lies in it, and whether it is late. |
| `termStatus` | `'PAID'`, `'PARTIAL'` (some money came, not yet late), `'DELINQUENT'` (late), `'CURRENT'` (the running one), `'FUTURE'`. |

Next: [18. The fee ledger](./18-fee-ledger.md).
