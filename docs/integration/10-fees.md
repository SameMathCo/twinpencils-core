# 10. Fees and lateness

## Three places for a fee

| The fee | Put it in |
|---|---|
| Was charged on a day: a late fee, a returned-payment fee, a letter | `fees` |
| Belongs to a bill from the start: $5 with every bill | `perTermFees` |
| Follows a rule in the agreement, and the library should check it or charge it | `lateFeeRule` |

A fee that was kept back when the loan was paid out is none of these. That is `originationFeeCents` (page 6).

<!-- options: ServicingLoanInput -->
| Option | What it does | Use it when | If you leave it out |
|---|---|---|---|
| `fees` | Fees with a date. They stand next to the bills, not on them. | Your system charged a fee on a day. | None |
| `perTermFees` | Fees that belong to a bill, by its number. | The agreement has a fee in the schedule. | None |
| `lateFeeRule` | Works out for every bill if a late fee is owed, and compares it with `fees`. With `applyToLoan: true` it charges the fee as well. | You want to check the late fees of another system, or have none yet. | Nothing is checked |
| `feesCountTowardDelinquency` | `true`: a bill is only paid when its fees are paid too, so a payment of the regular amount can leave a bill open by the fee. | The agreement and the law of the loan allow it. For US consumer loans the default is the safe one (see "A late fee must not make the next payment late"). | `false` |
| `delinquencyThresholdCents` | A bill with this much or less open does not count as late. The money is still owed. | "We don't report a customer late for less than $10." | 0 |
| `delinquencyThresholdPctBps` | A bill does not count as late when this part of it is **paid**, in basis points of the bill: with `9000`, a payment of 90% is enough. The rest is still owed. Not together with `delinquencyThresholdCents`. | The policy counts "substantially a full payment". | Off |
| `amountsAsked` | Amounts from old statements. Each one is compared with what was really due (see "Checking old statements"). | You check the bills another system has sent. | Nothing is checked |

<!-- options: ServicingDatedFee -->
| Option | What it does | Use it when | If you leave it out |
|---|---|---|---|
| `id` | Your number for the fee. | Always | Required |
| `effectiveDate` | The day it was charged. | Always | Required |
| `amountCents` | The amount. | Always | Required |
| `kind` | What it was for. Only `LATE` fees are compared with `lateFeeRule`. | It is not a late fee. | `'LATE'` |
| `billDueDate` | The bill a late fee is for. | The fee was charged later than the next due date. Without it, the fee belongs to the bill whose month it falls in. | By its date |
| `waivedDate` | The day the fee was dropped. Only the **unpaid** part goes away. | A fee is taken off. If it was already paid, a waiver changes nothing and emits `WAIVED_FEE_ALREADY_PAID`: send the money back with a refund (page 8). To let the money count for the loan instead, as if there had been no fee, leave the fee out. | Not waived |
| `waiveEnteredDate` | The day your system learned of the waiver (page 3). | You want to repeat an old statement. | The same as `waivedDate` |
| `enteredDate` | The day your system learned of the fee (page 3). | You want to repeat an old statement. | Known from `effectiveDate` |
| `label` | A note. | You want to name the fee. | Nothing |

<!-- values: DatedFeeKind -->
| Value | What it does | Use it when |
|---|---|---|
| `LATE` | A late fee. | A payment was late. |
| `RETURNED_PAYMENT` | A fee for a payment that bounced. | The bank sent a payment back. |
| `OTHER` | Any other fee. | None of the two |

<!-- options: ServicingFeeItem -->
| Option | What it does | Use it when | If you leave it out |
|---|---|---|---|
| `period` | The number of the bill, from 1. A fee on a skipped bill is not charged. | Always | Required |
| `feeCents` | The amount. | Always | Required |
| `financeCharge` | `true` counts it into the APR and the finance charge of the disclosure. `false` keeps it out. | **Always say it** for a fee that is not a late fee. | Counted, with the warning `PER_TERM_FEE_FINANCE_CHARGE_ASSUMED` |
| `kind` | What the fee is for. A `LATE` fee is never part of the disclosure. | It is a late fee. | `LATE` if the label contains "late", else `OTHER` |
| `label` | A name for it. | Always useful | Nothing |

## Checking or charging late fees by the rule

<!-- options: ServicingLateFeeRule -->
| Option | What it does | Use it when | If you leave it out |
|---|---|---|---|
| `graceDays` | The days after the due date on which a payment is still in time. With 15, a bill of March 1 can be paid until March 16, and the fee is charged on March 17. | Always | Required |
| `calculation` | How the amount is worked out. | Always | Required |
| `applyToLoan` | `true` charges the fees that are owed and missing. They get an `id` such as `AUTO_LATE_2026-03-01`. | You have no fees yet, or want to see the loan as it should be. | `false`: only the check in `report.lateFees` |
| `extendGraceToBusinessDay` | If the last day of grace is a weekend or a holiday, the next business day still counts. | The agreement or the state law says so. | `false` |
| `holidayCalendar` | Which holidays count for that. | You follow federal offices, not the banks. | `'FEDERAL_RESERVE'` |
| `customHolidays` | More days that are not business days. | Your office was closed. | None |
| `maxOccurrencesPerPeriod` | 1, or 0 to switch the rule off. | You want to keep the rule in the input without using it. | 1 |
| `antiPyramiding` | `true`: a bill that is only open because an earlier late fee took part of a payment gets no late fee. | Leave it on for US consumer loans. | `true` |
| `assessWhileSuspended` | `true` charges late fees while interest is suspended (`ACCRUAL_SUSPEND`). | The agreement keeps them. | `false` |
| `assessOnSkipped` | A skipped bill is $0 and never gets a late fee. This only matters when the **last** bill is skipped without a new one: it stays due, and `true` allows its fee. | Rarely needed | `false` |

<!-- options: ServicingLateFeeCalculation -->
| Option | What it does | Use it when | If you leave it out |
|---|---|---|---|
| `mode` | The kind of calculation. | **Always write it.** Giving `flatCents` without `mode: 'FLAT_CENTS'`, or omitting `rateBps`/`ratePct` on percentage modes, is refused. | `'PERCENT_OF_UNPAID'` |
| `flatCents` | The amount for `FLAT_CENTS`. | "$15" | 0 |
| `ratePct`, `rateBps` | The percentage: `ratePct: 5` or `rateBps: 500` is 5%. `ratePct` wins when both are there. | "5% of ..." | 0 |
| `minCents`, `maxCents` | The fee is at least, or at most, this. | "5%, but not less than $5 and not more than $25" | No limit |

<!-- values: LateFeeCalcMode -->
| Value | What it does | Use it when |
|---|---|---|
| `FLAT_CENTS` | The same amount each time. | "A late fee of $15" |
| `PERCENT_OF_UNPAID` | A percentage of what is still open on the bill after the grace days. | "5% of the unpaid portion of the payment" |
| `PERCENT_OF_INSTALLMENT` | A percentage of the whole bill, even if only $1 is open. | "5% of the scheduled payment" |

<!-- values: HolidayCalendar -->
| Value | What it does | Use it when |
|---|---|---|
| `FEDERAL_RESERVE` | The days the Federal Reserve is closed. A holiday on a Saturday does not close the Friday before. | Payments go through the banks. |
| `FEDERAL_OFFICE_OPM` | The days federal offices are closed. A holiday on a Saturday closes the Friday before. | The agreement speaks of federal holidays. |

`report.lateFees` has one line for each bill that was open after its grace days, or that got a fee:

<!-- report: ServicingLateFeeCheck -->
| Field | What it is and when to use it |
|---|---|
| `billNo`, `dueDate` | The bill. |
| `lastGraceDate`, `feeDate` | The last day to pay without a fee, and the day the fee is charged. After a returned payment it can be the day of the return. |
| `unpaidDueCents` | What was open after the grace days. |
| `expectedFeeCents`, `chargedFeeCents` | What the rule says, and what `fees` has. |
| `status` | `MATCHES`: right. `MISSING`: a fee is owed and was not charged. `TOO_HIGH`: more was charged than the rule allows. `NOT_DUE`: charged, but the bill was paid in time. The last two are the ones to correct. |

```js
import { init, evaluateServicingLoan } from '@samemathco/twinpencils-core';
await init();

const loan = {
  id: 'EX-10',
  name: 'Fees',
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
};
const pay = (effectiveDate, amountCents = 88_849) => ({ id: `P-${effectiveDate}`, effectiveDate, amountCents });
const marchLate = [pay('2026-02-01'), pay('2026-03-20'), pay('2026-04-01')];
const run = (more) => evaluateServicingLoan({ ...loan, deposits: marchLate, ...more });
const fifteen = { graceDays: 15, calculation: { mode: 'FLAT_CENTS', flatCents: 1500 } };
const fee = (effectiveDate, amountCents) => [{ id: 'F1', effectiveDate, amountCents }];
const check = (more) => run({ lateFeeRule: fifteen, ...more }).lateFees.map((f) => `${f.dueDate} ${f.status}`);

check({}); // => ['2026-03-01 MISSING']
check({ fees: fee('2026-03-17', 1500) }); // => ['2026-03-01 MATCHES']
check({ fees: fee('2026-03-17', 2500) }); // => ['2026-03-01 TOO_HIGH']
check({ deposits: [pay('2026-02-01'), pay('2026-03-10'), pay('2026-04-01')], fees: fee('2026-03-11', 1500) }); // => ['2026-03-01 NOT_DUE']
run({ lateFeeRule: { graceDays: 15, applyToLoan: true, calculation: { mode: 'PERCENT_OF_UNPAID', ratePct: 5, minCents: 500, maxCents: 2500 } } }).feeLedger[0].amountCents; // => 2500
```

## A late fee must not make the next payment late

A borrower owes a $15.00 late fee and pays the regular $888.49. With the usual order (fees first) $15.00 goes to the fee, and the bill is $15.00 short. If that made the bill late again, one late payment would lead to a late fee every month. US rules forbid this for consumer loans (16 CFR 444.4).

So the default works like this: the bill counts as paid, and the $15.00 stays on the principal. The report shows it in `bills[].lateFeeCreditCents` and `summary.lateFeeCreditCents`, with the warning `LATE_FEE_COUNTED_ON_BILL`. The warning is no error. It tells you that principal is a little higher than a schedule without the fee.

```js
const withFee = { lateFeeRule: { ...fifteen, applyToLoan: true } };
const lateness = (more) => { const r = run(more); return [r.highlights.daysPastDue, r.summary.totalPastDueCents, r.summary.remainingPrincipalCents, r.warnings.map((w) => w.code)]; };
lateness({}); // => [0, 0, 761_223, []]
lateness(withFee); // => [0, 0, 762_728, ['LATE_FEE_COUNTED_ON_BILL']]
lateness({ ...withFee, feesCountTowardDelinquency: true }); // => [19, 1500, 762_728, []]
```

If the agreement pays fees **last,** use `customWaterfall: ['INTEREST', 'PRINCIPAL', 'FEES']` (page 7): then the fee stays open and the bill is paid in full.

## Small shortfalls

A payment that is $5.00 short leaves the bill open, and the loan is late from the next due date on. Two options change that. They only decide what counts as late. The money stays owed.

```js
const short = (cents) => ({ deposits: [pay('2026-02-01'), pay('2026-03-01', 88_849 - cents), pay('2026-04-01', 88_849 - cents)] });
run(short(500)).highlights.daysPastDue; // => 19
run({ ...short(500), delinquencyThresholdCents: 500 }).highlights.daysPastDue; // => 19
run({ ...short(500), delinquencyThresholdCents: 1000 }).highlights.daysPastDue; // => 0
run({ ...short(8000), delinquencyThresholdPctBps: 9000 }).highlights.daysPastDue; // => 0
run({ ...short(10_000), delinquencyThresholdPctBps: 9000 }).highlights.daysPastDue; // => 19
```

In cents, shortfalls add up: two payments that are each $5.00 short leave $10.00 open, because the second payment closes the first gap before it pays its own bill. In percent they don't: every payment of 90% or more is enough, month after month.

## Checking old statements

<!-- options: ServicingAmountAsked -->
| Option | What it does | Use it when | If you leave it out |
|---|---|---|---|
| `date` | The day of the statement. Payments of that day don't count yet. | Always | Required |
| `amountCents` | What the statement asked for. | Always | Required |
| `dueDate` | The due date printed on it. The bill due then is counted in. | The statement was sent before the due date, as most are. | Only what is due on or before `date` counts |
| `id` | Your number for the statement. It comes back in the result. | You check many. | Nothing |

<!-- report: ServicingAmountAskedCheck -->
| Field | What it is and when to use it |
|---|---|
| `id`, `date`, `dueDate`, `askedCents` | The statement, as you gave it. |
| `expectedCents` | What was due: open bills up to that date, and unpaid fees. |
| `differenceCents` | Asked minus expected. |
| `status` | `MATCHES`, `TOO_LOW` or `TOO_HIGH`. |
| `cause` | Only there when the library knows it. `LATE_FEE_COUNTED_ON_BILL`: the statement asked for too little, by exactly the fee money that was already paid. The other system counted that money twice, on the fee and on the bill. |

The borrower pays the late fee together with the March payment, $903.49. Three systems then print the April statement:

```js
const paidWithFee = { ...withFee, deposits: [pay('2026-02-01'), pay('2026-03-20', 90_349), pay('2026-04-01')] };
const statement = (id, amountCents) => ({ id, date: '2026-03-25', dueDate: '2026-04-01', amountCents });
run({ ...paidWithFee, amountsAsked: [statement('A', 88_849), statement('B', 90_349), statement('C', 87_349)] }).amountsAsked.map((a) => [a.id, a.status, a.differenceCents, a.cause]); // => [['A', 'MATCHES', 0, undefined], ['B', 'TOO_HIGH', 1500, undefined], ['C', 'TOO_LOW', -1500, 'LATE_FEE_COUNTED_ON_BILL']]
```

System B asks for the fee again. System C took the fee money off the April bill as well.

Next: [payoff](./11-payoff.md).
