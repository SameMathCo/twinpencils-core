# 16. APR and single calculations

`evaluateServicingLoan` does all of this by itself. Use the functions on this page when you need one number and have no whole loan: a schedule before signing, the APR of dated cash flows, the interest of one period, or the interest to give back on a precomputed loan.

| You want | Function |
|---|---|
| A payment and a schedule for a simple monthly loan | `calculateLoanSchedule` |
| The same with strict checks and a fixed exchange format | `calculateFixedMonthly` |
| The APR of any dated advances and payments | `calculateDatedApr` |
| The interest between two dates | `calculatePeriodInterest` |
| The unearned interest when a precomputed loan ends early | `calculatePrecomputedRebate` |
| To see what each day count makes of two dates | `compareCalendars` |
| To test whether a day count can be split at a date | `checkCalendarAdditivity` |
| To check the event log of a simple test loan against its product rules | `validateTransactionLog` |

```js
import {
  init, calculateLoanSchedule, calculateFixedMonthly, calculateDatedApr, calculatePeriodInterest,
  calculatePrecomputedRebate, compareCalendars, checkCalendarAdditivity, validateTransactionLog,
} from '@samemathco/twinpencils-core';
await init();
```

## A payment and a schedule

```js
const plan = calculateLoanSchedule('2026-01-01', 1_000_000, 1200, 12);
[plan.regularPaymentCents, plan.totalInterestCents, plan.schedule.length, plan.schedule[11].paymentCents]; // => [88_849, 66_186, 12, 88_847]
```

It is always the same kind of loan: monthly, 30E/360 (one month is one twelfth), rounded half to even, last payment adjusted. **Use it for a first quote.** For the loan you will service, use `evaluateServicingLoan`, because its contract can have another day count or another rounding, and then the payment differs.

<!-- arguments: calculateLoanSchedule -->
| Argument | What it does | Use it when |
|---|---|---|
| `startDate`, `principalCents`, `termMonths` | The first day, the amount in cents, and the number of monthly payments (1 to 360). | Always. |
| `annualRateBps` | The rate in basis points. 1200 is 12%. | The rate has at most two decimals. Otherwise put 0 here and use `annualRatePct`. |
| `annualRatePct` | The rate in percent. It replaces `annualRateBps`. | The rate has more decimals, like 12.345. |

`calculateFixedMonthly` gives the same numbers, but for a narrow, fixed request, and it never throws: a wrong request comes back as `ok: false` with a code. Use it when two systems exchange requests and answers and both must refuse the same mistakes. The exact rules are in [its contract](../../contracts/fixed-monthly/v1/README.md).

```js
const request = {
  version: 'fixed-monthly.v1',
  currency: 'USD',
  dayCount: '30E/360',
  rounding: 'HALF_EVEN',
  startDate: '2026-01-01',
  principalCents: 1_000_000,
  annualRateBps: 1200,
  termMonths: 12,
};
calculateFixedMonthly(request).regularPaymentCents; // => 88_849
calculateFixedMonthly({ ...request, termMonths: 13 }); // => { version: 'fixed-monthly.v1', ok: false, error: { code: 'OUT_OF_RANGE', field: 'termMonths' } }
```

<!-- options: FixedMonthlyInput -->
| Option | What it does | Use it when | If you leave it out |
|---|---|---|---|
| `version`, `currency`, `dayCount`, `rounding` | Fixed words: `'fixed-monthly.v1'`, `'USD'`, `'30E/360'`, `'HALF_EVEN'`. They say which rules both sides mean. | Always. | Refused (`REQUIRED`) |
| `startDate` | The first day. It must be the first of a month. | Always. | Refused |
| `principalCents`, `annualRateBps`, `termMonths` | $100 to $1,000,000; 0 to 3000 (30%); 1 to 12 payments. | Always. For longer loans use `calculateLoanSchedule`. | Refused |

<!-- report: FixedMonthlySchedule, FixedMonthlyPeriod, FixedMonthlyError -->
| Field | What it is and when to use it |
|---|---|
| `version`, `currency` | `'fixed-monthly.v1'` and `'USD'`. |
| `ok` | `true` with a schedule, `false` with an `error`. **Test it first.** |
| `regularPaymentCents` | The payment. |
| `totalInterestCents`, `totalPaymentCents` | All interest, and all payments together. |
| `schedule` | One line per payment: |
| `period`, `dueDate` | The number of the payment, and its due date. |
| `openingCents`, `closingCents` | The principal before and after it. |
| `interestCents`, `principalCents`, `paymentCents` | The split of the payment, and its amount. The last payment can differ by some cents. |
| `error` | Only with `ok: false`: `code` says what is wrong, `field` where (`'$'` is the request as a whole). |

<!-- values: FixedMonthlyErrorCode -->
| Value | What it does | Use it when |
|---|---|---|
| `'INVALID_OBJECT'` | The request is no object. | Check how you send it. |
| `'REQUIRED'` | A field is missing. | Add the field named in `field`. |
| `'UNSUPPORTED_VERSION'` | Another `version`. | Use `'fixed-monthly.v1'`. |
| `'UNKNOWN_FIELD'` | A field that does not exist here. | Remove it, or use `evaluateServicingLoan`. |
| `'UNSUPPORTED_VALUE'` | Another currency, day count or rounding. | Use `evaluateServicingLoan`. |
| `'INVALID_DATE'` | No date, or not the first of a month. | Correct `startDate`. |
| `'INVALID_INTEGER'` | An amount that is no whole number. | Send cents and basis points, not dollars and percent. |
| `'OUT_OF_RANGE'` | Outside the limits above. | Use `calculateLoanSchedule`. |

## The APR of dated cash flows

Use `calculateDatedApr` when money goes out or comes in on uneven days: a long first period, several advances, one single payment, or a loan of another system. It follows Appendix J of Regulation Z. For a loan you evaluate anyway, read `tila` in the report (page 13).

```js
const firsts = [...Array(12).keys()].map((i) => (i < 11 ? `2026-${String(i + 2).padStart(2, '0')}-01` : '2027-01-01'));
const flows = {
  advances: [{ date: '2026-01-01', amountCents: 1_000_000 }],
  payments: firsts.map((date) => ({ date, amountCents: 88_849 })),
  prepaidFinanceChargeCents: 30_000,
};
const apr = calculateDatedApr(flows);
[apr.annualPercentageRatePct, apr.financeChargeCents, apr.amountFinancedCents]; // => [17.8254, 96_188, 970_000]
```

The rate is 12%. The $300 fee at the start raises the APR to 17.8254%.

**Give the advances without taking off the fee**, and the fee in `prepaidFinanceChargeCents`. If you subtract it yourself and also give it here, it counts twice.

<!-- options: DatedAprInput, DatedCashFlow -->
| Option | What it does | Use it when | If you leave it out |
|---|---|---|---|
| `advances` | The money the customer gets, with its days. | Always. Several lines when the money goes out in parts. | Required |
| `payments` | What the customer pays, with its days. | Always. All scheduled payments, not those really made. | Required |
| `date`, `amountCents` | Day and amount of one of them. | Always. | Required |
| `prepaidFinanceChargeCents` | Finance charges paid at or before the start, for example an origination fee kept back from the money. | There is such a fee. | 0 |
| `unitPeriod` | The unit period of Appendix J: the usual distance between two payments. | You check another calculation that names its unit period, or the dates mislead. | Found from the dates. Normally right. |
| `customPeriodLength` | The length of the unit period, in days or months. | `unitPeriod` is `'CUSTOM_DAYS'` or `'CUSTOM_MONTHS'`. | Refused with these two |
| `singlePaymentBasis` | How a loan with one payment is counted. | A loan with one payment and a term under one year. | `'WHOLE_MONTHS'` |

<!-- values: AprUnitPeriod -->
| Value | What it does | Use it when |
|---|---|---|
| `'MONTHLY'` | 12 periods a year. | Payments every month. |
| `'SEMI_MONTHLY'` | 24 a year. | Twice a month, like the 1st and the 15th. |
| `'BI_WEEKLY'` | 26 a year. | Every 14 days. |
| `'WEEKLY'` | 52 a year. | Every 7 days. |
| `'EVERY_FOUR_WEEKS'` | 13 a year. | Every 28 days. |
| `'BI_MONTHLY'` | 6 a year. | Every two months. |
| `'QUARTERLY'` | 4 a year. | Every three months. |
| `'SEMI_ANNUAL'` | 2 a year. | Every six months. |
| `'ANNUAL'` | 1 a year. | Every year. |
| `'SINGLE_PAYMENT'` | The whole term is one period. | The loan is paid back at once. |
| `'CUSTOM_DAYS'` | A period of `customPeriodLength` days. | Another even distance, like 10 days. |
| `'CUSTOM_MONTHS'` | A period of `customPeriodLength` months. | Another even distance in months. |

```js
const once = { advances: [{ date: '2026-01-01', amountCents: 100_000 }], payments: [{ date: '2026-07-01', amountCents: 106_000 }] };
calculateDatedApr(once).annualPercentageRatePct; // => 12
calculateDatedApr({ ...once, singlePaymentBasis: 'ACTUAL_DAYS' }).annualPercentageRatePct; // => 12.0994
```

<!-- values: SinglePaymentBasis -->
| Value | What it does | Use it when |
|---|---|---|
| `'WHOLE_MONTHS'` | Counts whole months when the term is a whole number of months. January 1 to July 1 is half a year. The default. | The usual reading of Appendix J. |
| `'ACTUAL_DAYS'` | Counts the days: 181 of 365. | Your disclosures count the term in days. |

<!-- report: DatedAprReport -->
| Field | What it is and when to use it |
|---|---|
| `annualPercentageRatePct`, `annualPercentageRateBps` | **The APR.** The second one is rounded to a basis point. 0 when the payments do not even return the money. |
| `periodsPerYear` | How many unit periods a year has. Look here when the APR is not what you expect. |
| `startOfTerm` | The day of the first advance. |
| `totalAdvancesCents`, `amountFinancedCents` | The money given, and the same without the prepaid charge. |
| `totalOfPaymentsCents`, `financeChargeCents` | All payments, and what the credit costs in all. |
| `advanceCount`, `paymentCount` | How many of each were counted. |

## The interest between two dates

```js
const period = { startDate: '2027-01-10', endDate: '2027-03-01', principalCents: 1_000_000, annualRatePct: 12, convention: 'THIRTY_360' };
const by = (oddDaysPlacement) => { const r = calculatePeriodInterest({ ...period, oddDaysPlacement }); return [r.fullMonths, r.oddDays, r.interestCents]; };
by('UNIFIED'); // => [0, 51, 17_000]
by('BEFORE_FULL_MONTHS'); // => [1, 22, 17_333]
by('AFTER_FULL_MONTHS'); // => [1, 19, 16_333]
```

The same 50 days give three amounts. This matters for a long first period, where some states say which one to use.

<!-- options: PeriodInterestInput -->
| Option | What it does | Use it when | If you leave it out |
|---|---|---|---|
| `startDate`, `endDate`, `principalCents` | The period and the balance. The last day is not counted. | Always. | Required |
| `annualRatePct`, `annualRateBps` | The rate, in percent or in basis points. | Give one. | **0%, without a warning** |
| `convention`, `roundingMode` | Day count and rounding (page 5). | Give them always. | `'ACTUAL_ACTUAL'` and `'ROUND_HALF_EVEN'` |
| `oddDaysPlacement` | How the days beyond full months are counted. | The period is longer than a month and the state or the contract says how. Not possible with `'ACTUAL_ACTUAL_ICMA'` and `'THIRTY_ACTUAL'`. | `'UNIFIED'` |
| `ignoreLeapDay` | Leaves out February 29. | The contract says that leap days bear no interest. | `false` |
| `interestCompounding` | Interest on interest inside the period. | The contract asks for it. Most consumer loans do not. | `'NONE'` |
| `dueDay` | The day of the month from which the periods run. | With `'ACTUAL_ACTUAL_ICMA'`, or for due dates at the end of the month. | The day of `startDate` |

<!-- values: OddDaysPlacement -->
| Value | What it does | Use it when |
|---|---|---|
| `'UNIFIED'` | One count over the whole period, by the day count. The default. | Nothing else is written. |
| `'BEFORE_FULL_MONTHS'` | Counts full months back from the end. The odd days are at the beginning. A full month is one twelfth of a year, an odd day 1/360 (1/365 with `'ACTUAL_365'`). | New York (3 NYCRR 401.10) and Appendix J count this way. |
| `'AFTER_FULL_MONTHS'` | Counts full months from the start. The odd days are at the end. | Minnesota (Rule 2675.4170) counts this way. |

<!-- values: InterestCompounding -->
| Value | What it does | Use it when |
|---|---|---|
| `'NONE'` | Simple interest. The default. | Nearly all installment loans. |
| `'DAILY'` | Interest is added every day. | The contract says compounded daily. |
| `'MONTHLY'` | Interest is added every month. | The contract says compounded monthly. |
| `'SEMI_ANNUAL'` | Interest is added every six months. | Mortgages with a rate that is quoted this way, as in Canada. |

```js
const year = { startDate: '2026-01-01', endDate: '2027-01-01', principalCents: 1_000_000, annualRatePct: 12, convention: 'ACTUAL_365' };
['NONE', 'DAILY', 'MONTHLY', 'SEMI_ANNUAL'].map((interestCompounding) => calculatePeriodInterest({ ...year, interestCompounding }).interestCents); // => [120_000, 127_475, 126_825, 123_600]
```

<!-- report: PeriodInterestReport -->
| Field | What it is and when to use it |
|---|---|
| `startDate`, `endDate`, `principalCents`, `annualRatePct`, `convention`, `roundingMode`, `oddDaysPlacement`, `ignoreLeapDay`, `interestCompounding` | What was used, with the defaults filled in. |
| `fullMonths`, `oddDays` | How the period was cut. With `'UNIFIED'` all days are in `oddDays`. |
| `leapDaysIgnored` | How many leap days were left out. |
| `interestCents` | **The interest.** |
| `simpleInterestCents`, `compoundingDeltaCents` | The interest without compounding, and what compounding added. |
| `effectiveAnnualRatePct` | The yearly rate with compounding. |

## A precomputed loan that ends early

With precomputed interest the customer owes all interest from the start. When they pay off early, the part that is not yet earned goes back.

```js
const precomputed = { principalCents: 1_000_000, totalPrecomputedInterestCents: 66_188, totalMonths: 12, elapsedMonths: 4 };
calculatePrecomputedRebate({ ...precomputed, annualRatePct: 12 }).unearnedRebateCents; // => 30_950
calculatePrecomputedRebate({ ...precomputed, method: 'RULE_OF_78' }).unearnedRebateCents; // => 30_548
calculatePrecomputedRebate({ ...precomputed, method: 'RULE_OF_78', totalMonths: 72 }).warnings; // => ['RULE_OF_78_PROHIBITED_OVER_61_MONTHS']
```

<!-- options: PrecomputedRebateInput -->
| Option | What it does | Use it when | If you leave it out |
|---|---|---|---|
| `principalCents`, `totalPrecomputedInterestCents` | The amount, and all interest of the contract. | Always. | Required |
| `totalMonths`, `elapsedMonths` | The whole term (1 to 480), and the months that have passed. | Always. | Required |
| `annualRatePct`, `annualRateBps` | The rate of the contract. | With `'ACTUARIAL'`. | Refused with `'ACTUARIAL'` |
| `method` | How the earned part is counted. | The contract or the law names it. | `'ACTUARIAL'` |
| `roundingMode` | Page 5. | The contract says so. | `'ROUND_HALF_EVEN'` |

<!-- values: PrecomputedRebateMethod -->
| Value | What it does | Use it when |
|---|---|---|
| `'ACTUARIAL'` | Interest is earned on the balance that was still open. The default. | Nearly always. |
| `'RULE_OF_78'` | The first months earn the most: 12 of 78 parts in the first month of a year. The customer gets back less. | An old contract says so and the law allows it. Never for new consumer loans over 61 months (15 U.S.C. 1615). |

<!-- report: PrecomputedRebateReport -->
| Field | What it is and when to use it |
|---|---|
| `method`, `totalMonths`, `elapsedMonths`, `remainingMonths`, `totalPrecomputedInterestCents` | What was used, and the months left. |
| `earnedInterestCents`, `unearnedRebateCents` | What the lender keeps, and **what goes back to the customer**. |
| `warnings` | `RULE_OF_78_PROHIBITED_OVER_61_MONTHS`: this method is not allowed for such a consumer loan. `ACTUARIAL_RATE_DOES_NOT_MATCH_PRECOMPUTED_INTEREST`: the rate and the interest do not belong together, so check the input. |

## Looking at day counts

`compareCalendars` shows all day counts for two dates. Use it when two systems differ by a few cents and you want to see which day count the other one uses.

```js
const february = compareCalendars('2026-01-31', '2026-02-28', 1_000_000, 1200);
february.rows.map((r) => [r.convention, r.days, r.interestCents]); // => [['ACTUAL_ACTUAL', 28, 9205], ['ACTUAL_ACTUAL_ICMA', 28, 10_000], ['ACTUAL_360', 28, 9333], ['ACTUAL_365', 28, 9205], ['THIRTY_360', 28, 9333], ['THIRTY_360_US', 28, 9333], ['THIRTY_ACTUAL', 28, 9205]]
```

<!-- arguments: compareCalendars -->
| Argument | What it does | Use it when |
|---|---|---|
| `startDate`, `endDate` | The two dates. The last day is not counted. | Always. |
| `principalCents`, `annualRateBps` | The balance and the rate. | Always. |
| `roundingMode` | Page 5. `'ROUND_HALF_EVEN'` when left out. | You compare with a system that rounds in another way. |
| `annualRatePct` | The rate in percent. It replaces `annualRateBps`. | The rate has more than two decimals. |

<!-- report: CalendarComparisonReport, CalendarComparisonRow -->
| Field | What it is and when to use it |
|---|---|
| `startDate`, `endDate`, `principalCents`, `annualRateBps`, `roundingMode` | What you put in. |
| `actualDays`, `monthsBetween`, `crossesLeapYear` | Real days, whole months, and whether a leap year is touched. |
| `rows` | One line per day count: |
| `convention`, `label` | The value to use in this library, and its usual name. |
| `days`, `basisDays`, `yearFractionDecimal` | The days it counts, the days of its year, and the part of a year this makes. |
| `interestCents` | The interest it gives. |
| `anchorSchedulePreview` | The next due dates when the first date is the due day. It shows what happens at the end of a month. |

`checkCalendarAdditivity` splits a period at a day in the middle and tests whether the two parts add up to the whole. When they do not, a payment in the middle of a month changes the interest. That is a property of the day count and no error.

```js
const middle = checkCalendarAdditivity('2026-01-31', '2026-02-28', '2026-03-31');
middle.rows.filter((r) => !r.fractionAdditive).map((r) => [r.convention, r.daysSum, r.daysAc]); // => [['ACTUAL_ACTUAL_ICMA', 59, 59], ['THIRTY_360_US', 58, 60]]
```

<!-- arguments: checkCalendarAdditivity -->
| Argument | What it does | Use it when |
|---|---|---|
| `startDate`, `midDate`, `endDate` | The beginning, the day in the middle, and the end. | You choose a day count for loans with payments on any day. |

<!-- report: CalendarAdditivityReport, AdditivityRow -->
| Field | What it is and when to use it |
|---|---|
| `startDate`, `midDate`, `endDate` | What you put in. |
| `rows`, `convention`, `label` | One line per day count, with its value and its usual name. |
| `daysAb`, `daysBc`, `daysSum`, `daysAc` | Days of the first part, of the second, both together, and of the whole. |
| `daysAdditive`, `fractionAdditive` | Whether the days, and the parts of a year, add up. |

## Checking an event log

`validateTransactionLog` replays a list of events for one narrow kind of loan: monthly, up to 12 payments, all paid in full on the due date, and at most one change of the rate to zero. The product rules come from a second input, the catalog, so the log cannot allow itself anything. **Use it to test whether two systems apply the same rules, not to service loans.** The full rules are in [its contract](../../contracts/transaction-log/v1/README.md).

```js
const catalog = {
  version: 'fixed-installment-rules.v1',
  contractVersion: 'fixed-monthly.v1',
  receipts: 'FULL_ON_DUE_DATE',
  effective: 'AFTER_SAME_DAY_PAYMENT',
  recalculation: 'RECAST_REMAINING_KEEP_MATURITY',
  profiles: [{ id: 'relief.v1', rateToZero: 'PERMIT_ONCE' }, { id: 'locked.v1', rateToZero: 'PROHIBIT' }],
};
const log = {
  version: 'transaction-log.v1',
  productId: 'relief.v1',
  contract: request,
  asOf: '2026-02-15',
  events: [
    { id: 'P-1', sequence: 1, effectiveDate: '2026-02-01', type: 'payment', amountCents: 88_849 },
    { id: 'R-1', sequence: 2, effectiveDate: '2026-02-01', type: 'rate_change', annualRateBps: 0 },
  ],
};
const replayed = validateTransactionLog(log, catalog);
[replayed.status, replayed.asOfBalanceCents, replayed.change.regularPaymentCents]; // => ['CALCULATED', 921_151, 83_741]
validateTransactionLog({ ...log, productId: 'locked.v1' }, catalog); // => { at: 2, code: 'ZERO_PROHIBITED', status: 'RULE_VIOLATION', version: 'validation-result.v1' }
```

<!-- arguments: validateTransactionLog -->
| Argument | What it does | Use it when |
|---|---|---|
| `log` | The contract (a `calculateFixedMonthly` request), the product, the day, and the events with their numbers 1, 2, 3. | Always. |
| `catalog` | Which products exist and what they allow. Keep it apart from the log. | Always. |

<!-- report: TransactionLogResult/*, TransactionLogResult/CALCULATED, TransactionLogResult/other, TransactionLogRow, TransactionLogChange -->
| Field | What it is and when to use it |
|---|---|
| `version` | `'validation-result.v1'`. |
| `status` | `'CALCULATED'`, or the kind of failure (`TransactionLogFailureStatus`). |
| `code`, `at` | Only when it was not calculated: the reason, and the number of the event (0 when it is not about an event). |
| `productId`, `asOf`, `currency` | The product, the day, and `'USD'`. |
| `originalPaymentCents`, `maturityDate` | The payment at the start, and the last due date. |
| `asOfBalanceCents` | The principal on the day. |
| `totalInterestCents`, `totalPaymentCents` | All interest and all payments over the whole term. |
| `change` | The change of the rate, or `null`: |
| `eventId`, `effectiveDate`, `afterPeriod`, `fromBps`, `toBps` | Which event, when, after which payment, from which rate, to 0. |
| `remainingPrincipalCents`, `remainingMonths`, `regularPaymentCents` | What was left then, and the new payment. |
| `schedule` | The lines of `calculateFixedMonthly`, and in each: |
| `paymentId`, `annualRateBps` | Which payment paid it (`null`: not yet paid), and the rate. |

<!-- values: TransactionLogFailureStatus -->
| Value | What it does | Use it when |
|---|---|---|
| `'INVALID_INPUT'` | The log is not well formed. | Correct the sender. |
| `'AMBIGUOUS'` | The order of the events is not clear. | Number the events. |
| `'RULE_VIOLATION'` | The product does not allow this event. | A real disagreement about rules. Talk to the other side. |
| `'UNSUPPORTED'` | This function cannot do it, for example a part payment. | Use `evaluateServicingLoan`. |
| `'INDETERMINATE'` | Something is missing, for example a payment that was due. | Complete the log. It does not say that the customer did not pay. |

Next: [17. Rounding, timing and replay checks](./17-rounding-and-timing.md).
